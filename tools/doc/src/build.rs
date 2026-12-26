//! 読んだパッケージから、出力 ([`model::Package`]) を組み立てる。
//!
//! 1. 自分の場所で載る宣言 (公開されたモジュールをたどって届くもの) を決める。
//! 2. モジュールごとに載せる項目を決める。re-export (`pub import`) は、指す先が自分の場所で
//!    載るならリンクにし、載らない (private なモジュールの中にある) なら展開する (Rust と同じ)。
//! 3. 項目を作る。impl は型の `impls` と trait の `implementors` に入れる。

use std::collections::{BTreeMap, HashMap, HashSet};

use biwa_lsp_lexer::SyntaxKind;
use biwa_lsp_parser::language::{SyntaxElement, SyntaxNode, SyntaxToken};
use rowan::NodeOrToken;

use crate::Warning;
use crate::model::{self, Id, Inner, Item, ItemKind, Type, Visibility};
use crate::package::{DefIdx, DefKind, FileIdx, ModIdx, Pkg, Seg, name_token, parse_path};
use crate::resolve::Target;
use crate::source::{SourceFile, is_trivia};

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// 公開されていない項目も載せる。
    pub private: bool,
}

pub fn build(pkg: &Pkg, opts: Options, warnings: &mut Vec<Warning>) -> model::Package {
    let mut b = Builder {
        pkg,
        opts,
        warnings,
        canonical: HashMap::new(),
        placements: Vec::new(),
        extra_docs: HashMap::new(),
        module_items: HashMap::new(),
        pending_reexports: Vec::new(),
        primary: HashMap::new(),
        index: BTreeMap::new(),
        implementors: HashMap::new(),
        visited: HashSet::new(),
    };
    let root = pkg.root();
    let root_id = pkg.name.clone();
    b.mark_canonical(root, &root_id);
    b.placements.push((pkg.modules[root].def, root_id.clone()));
    b.place_contents(root, &root_id);
    for (d, id) in &b.placements {
        let primary = b.canonical.get(d).cloned().unwrap_or_else(|| id.clone());
        b.primary.entry(*d).or_insert(primary);
    }
    b.build_items();
    for f in &pkg.files {
        mark_attached_docs(f);
        f.unused_doc_warnings(b.warnings);
    }

    model::Package {
        format_version: model::FORMAT_VERSION,
        name: pkg.name.clone(),
        version: pkg.version.clone(),
        description: pkg.description.clone(),
        root: root_id,
        includes_private: opts.private,
        index: b.index,
        external_packages: pkg
            .deps
            .iter()
            .map(|(n, v)| (n.clone(), model::ExternalPackage { version: v.clone() }))
            .collect(),
    }
}

/// 展開しなかった re-export。指す先の Id は、すべての項目の場所が決まってから求める。
struct PendingReexport {
    module_id: Id,
    m: ModIdx,
    import: usize,
    target: Option<Target>,
}

/// 型の参照を解決するときの文脈。
#[derive(Clone)]
struct Scope {
    m: ModIdx,
    generics: Vec<String>,
}

impl Scope {
    fn with_generics(&self, more: &[model::Generic]) -> Self {
        let mut s = self.clone();
        s.generics.extend(more.iter().map(|g| g.name.clone()));
        s
    }
}

struct Builder<'a> {
    pkg: &'a Pkg,
    opts: Options,
    warnings: &'a mut Vec<Warning>,
    /// 自分の場所 (定義したパス) で載る宣言。
    canonical: HashMap<DefIdx, Id>,
    /// 載せる宣言とその Id (展開した re-export を含む)。
    placements: Vec<(DefIdx, Id)>,
    /// 展開した re-export に書いた doc (元の doc の後ろに足す)。
    extra_docs: HashMap<Id, String>,
    /// モジュールの Id → 載せる項目の Id。
    module_items: HashMap<Id, Vec<Id>>,
    pending_reexports: Vec<PendingReexport>,
    /// 宣言の代表の Id (自分の場所で載ればそれ、無ければ最初に展開した場所)。型の参照が指す。
    primary: HashMap<DefIdx, Id>,
    index: BTreeMap<Id, Item>,
    /// trait → それを実装している impl。
    implementors: HashMap<DefIdx, Vec<model::Impl>>,
    visited: HashSet<(ModIdx, Id)>,
}

impl Builder<'_> {
    fn shown(&self, vis: Visibility) -> bool {
        self.opts.private || matches!(vis, Visibility::Public | Visibility::Inherited)
    }

    // ── 1. 自分の場所で載る宣言 ──────────────────────────────────────────────

    fn mark_canonical(&mut self, m: ModIdx, id: &str) {
        let pkg = self.pkg;
        for &d in &pkg.modules[m].items {
            let def = &pkg.defs[d];
            if !self.shown(def.vis) {
                continue;
            }
            let child = format!("{id}::{}", def.name);
            self.canonical.insert(d, child.clone());
            if let DefKind::Module(mm) = def.kind {
                self.mark_canonical(mm, &child);
            }
        }
    }

    // ── 2. 載せる項目 ────────────────────────────────────────────────────────

    /// モジュール `m` の中身を、Id `id` のモジュールに載せる。
    /// glob の re-export を展開するときは、別のモジュールの中身を今のモジュールに載せる。
    fn place_contents(&mut self, m: ModIdx, id: &Id) {
        if !self.visited.insert((m, id.clone())) {
            return;
        }
        let pkg = self.pkg;
        for &d in &pkg.modules[m].items {
            let def = &pkg.defs[d];
            if !self.shown(def.vis) {
                continue;
            }
            let child = format!("{id}::{}", def.name);
            self.place(d, child, id);
        }
        for (i, import) in pkg.modules[m].imports.iter().enumerate() {
            // 可視性を書いた import だけが re-export。
            if import.vis == Visibility::Private || !self.shown(import.vis) {
                continue;
            }
            let target = pkg.resolve(m, &import.path);
            let inline = match &target {
                Some(Target::Def(t)) => !self.canonical.contains_key(t),
                _ => false,
            };
            if !inline {
                if target.is_none() {
                    let f = &pkg.files[import.file];
                    self.warnings.push(f.warning_at(
                        usize::from(import.node.text_range().start()),
                        "cannot resolve this re-export; it is listed without a link".to_string(),
                    ));
                }
                self.pending_reexports.push(PendingReexport {
                    module_id: id.clone(),
                    m,
                    import: i,
                    target,
                });
                continue;
            }
            let Some(Target::Def(t)) = target else {
                unreachable!()
            };
            if import.glob {
                match pkg.defs[t].kind {
                    DefKind::Module(mm) => self.place_contents(mm, id),
                    _ => self.pending_reexports.push(PendingReexport {
                        module_id: id.clone(),
                        m,
                        import: i,
                        target: Some(Target::Def(t)),
                    }),
                }
                continue;
            }
            let name = import.name.clone().unwrap_or_default();
            let child = format!("{id}::{name}");
            let f = &pkg.files[import.file];
            if let Some(first) = SourceFile::first_token(&import.node)
                && let Some(docs) = f.outer_docs(&first, None)
            {
                self.extra_docs.insert(child.clone(), docs);
            }
            self.place(t, child, id);
        }
    }

    fn place(&mut self, d: DefIdx, id: Id, module_id: &Id) {
        let items = self.module_items.entry(module_id.clone()).or_default();
        if items.contains(&id) {
            return;
        }
        items.push(id.clone());
        self.placements.push((d, id.clone()));
        if let DefKind::Module(mm) = self.pkg.defs[d].kind {
            self.module_items.entry(id.clone()).or_default();
            self.place_contents(mm, &id);
        }
    }

    // ── 3. 項目を作る ────────────────────────────────────────────────────────

    fn id_of(&self, t: &Target) -> Option<Id> {
        match t {
            Target::Def(d) => self.primary.get(d).cloned(),
            Target::Member(d, rest) => self
                .primary
                .get(d)
                .map(|p| format!("{p}::{}", rest.join("::"))),
            Target::External(v) => Some(v.join("::")),
        }
    }

    fn insert(&mut self, item: Item, file: &SourceFile, offset: usize) {
        if self.index.contains_key(&item.id) {
            self.warnings.push(file.warning_at(
                offset,
                format!(
                    "`{}` is documented twice; the second one is dropped",
                    item.id
                ),
            ));
            return;
        }
        self.index.insert(item.id.clone(), item);
    }

    fn build_items(&mut self) {
        let pkg = self.pkg;
        // 型ごとの impl。
        let mut impls_of: HashMap<DefIdx, Vec<(ModIdx, SyntaxNode)>> = HashMap::new();
        let mut foreign: Vec<(ModIdx, SyntaxNode)> = Vec::new();
        for (m, module) in pkg.modules.iter().enumerate() {
            for node in &module.impls {
                let for_ty = node.children().find(|c| c.kind() == SyntaxKind::TypeRepr);
                let target = for_ty
                    .and_then(|t| type_path(&t))
                    .and_then(|p| pkg.resolve(m, &p));
                match target {
                    Some(Target::Def(d))
                        if matches!(
                            pkg.defs[d].kind,
                            DefKind::Struct | DefKind::Enum | DefKind::TypeAlias
                        ) =>
                    {
                        impls_of.entry(d).or_default().push((m, node.clone()));
                    }
                    _ => foreign.push((m, node.clone())),
                }
            }
        }

        let placements = self.placements.clone();
        for (d, id) in &placements {
            let def = &pkg.defs[*d];
            let file = &pkg.files[def.file];
            let is_primary = self.primary.get(d) == Some(id);
            let item = match def.kind {
                DefKind::Module(mm) => self.module_item(mm, id),
                _ => {
                    let node = def.node.clone().expect("non-module defs have a node");
                    let scope = Scope {
                        m: def.parent,
                        generics: Vec::new(),
                    };
                    let impls = impls_of.get(d).cloned().unwrap_or_default();
                    self.def_item(*d, &node, id, &scope, &impls, is_primary)
                }
            };
            let mut item = item;
            if let Some(extra) = self.extra_docs.get(id) {
                item.docs = Some(match item.docs.take() {
                    Some(docs) => format!("{docs}\n\n{extra}"),
                    None => extra.clone(),
                });
            }
            let offset = def
                .node
                .as_ref()
                .map(|n| usize::from(n.text_range().start()))
                .unwrap_or(0);
            self.insert(item, file, offset);
        }

        // 型がこのパッケージに無い impl (`impl Int: Serialize`)。項目は impl を書いたモジュールの下に置く。
        for (m, node) in &foreign {
            let module_path = self.module_def_path(*m);
            let scope = Scope {
                m: *m,
                generics: Vec::new(),
            };
            // 載せる先は trait の implementors だけなので、このパッケージの公開された trait の impl に限る。
            let trait_ty = node
                .children()
                .filter(|c| c.kind() == SyntaxKind::TypeRepr)
                .nth(1);
            let local_trait = trait_ty
                .and_then(|t| type_path(&t))
                .and_then(|p| pkg.resolve(*m, &p))
                .is_some_and(|t| matches!(t, Target::Def(d) if pkg.defs[d].kind == DefKind::Trait));
            if local_trait {
                self.build_impl(node, &module_path, &scope, true);
            }
        }

        // trait に implementors を入れる。
        let implementors = std::mem::take(&mut self.implementors);
        for (d, id) in &placements {
            if let Some(list) = implementors.get(d)
                && let Some(Item {
                    inner: Inner::Trait(t),
                    ..
                }) = self.index.get_mut(id)
            {
                t.implementors = list.clone();
            }
        }

        // 展開しなかった re-export。
        let pending = std::mem::take(&mut self.pending_reexports);
        for p in pending {
            let import = &pkg.modules[p.m].imports[p.import];
            let file = &pkg.files[import.file];
            let docs =
                SourceFile::first_token(&import.node).and_then(|t| file.outer_docs(&t, None));
            let target = p.target.as_ref().and_then(|t| self.id_of(t));
            if let Some(Item {
                inner: Inner::Module(module),
                ..
            }) = self.index.get_mut(&p.module_id)
            {
                module.reexports.push(model::Reexport {
                    name: import.name.clone(),
                    path: crate::package::render_path(&import.path),
                    target,
                    glob: import.glob,
                    visibility: import.vis,
                    docs,
                });
            }
        }
    }

    /// モジュールの定義の場所のパス (載っていなくても)。
    fn module_def_path(&self, m: ModIdx) -> Id {
        let mut s = self.pkg.name.clone();
        for p in &self.pkg.modules[m].path {
            s.push_str("::");
            s.push_str(p);
        }
        s
    }

    fn module_item(&self, mm: ModIdx, id: &Id) -> Item {
        let pkg = self.pkg;
        let module = &pkg.modules[mm];
        let def = &pkg.defs[module.def];
        let file = &pkg.files[module.file];
        Item {
            id: id.clone(),
            name: id.rsplit("::").next().unwrap_or(id).to_string(),
            kind: ItemKind::Module,
            visibility: def.vis,
            docs: file.inner_docs(),
            attrs: Vec::new(),
            source: Some(model::Source {
                file: file.rel_path.clone(),
                line: 1,
            }),
            signature: None,
            inner: Inner::Module(model::Module {
                items: self.module_items.get(id).cloned().unwrap_or_default(),
                reexports: Vec::new(),
            }),
        }
    }

    fn source_of(&self, file: FileIdx, node: &SyntaxNode) -> model::Source {
        let f = &self.pkg.files[file];
        let offset = SourceFile::first_token(node)
            .map(|t| usize::from(t.text_range().start()))
            .unwrap_or_else(|| usize::from(node.text_range().start()));
        model::Source {
            file: f.rel_path.clone(),
            line: f.line_of(offset),
        }
    }

    fn docs_of(&self, file: FileIdx, node: &SyntaxNode) -> Option<String> {
        let f = &self.pkg.files[file];
        let first = SourceFile::first_token(node)?;
        f.outer_docs(&first, name_token(node).as_ref())
    }

    /// 宣言 (モジュール以外) の項目と、その中の項目 (フィールド・variant・impl の関数など)。
    fn def_item(
        &mut self,
        d: DefIdx,
        node: &SyntaxNode,
        id: &Id,
        scope: &Scope,
        impls: &[(ModIdx, SyntaxNode)],
        is_primary: bool,
    ) -> Item {
        let pkg = self.pkg;
        let def = &pkg.defs[d];
        let file = def.file;
        let generics = self.generics_of(node, scope);
        let inner_scope = scope.with_generics(&generics);
        let (kind, inner, signature) = match def.kind {
            DefKind::Struct => {
                let fields = self.struct_fields(node, id, file, &inner_scope);
                let impls = self.impls_for(impls, id, is_primary);
                (
                    ItemKind::Struct,
                    Inner::Struct(model::Struct {
                        generics,
                        fields,
                        impls,
                    }),
                    signature(node, SigShape::Braced),
                )
            }
            DefKind::Enum => {
                let variants = self.enum_variants(node, id, file, &inner_scope);
                let impls = self.impls_for(impls, id, is_primary);
                (
                    ItemKind::Enum,
                    Inner::Enum(model::Enum {
                        generics,
                        variants,
                        impls,
                    }),
                    signature(node, SigShape::Braced),
                )
            }
            DefKind::Trait => {
                let items = self.trait_items(node, id, file, &inner_scope);
                (
                    ItemKind::Trait,
                    Inner::Trait(model::Trait {
                        generics,
                        items,
                        implementors: Vec::new(),
                    }),
                    signature(node, SigShape::Braced),
                )
            }
            DefKind::TypeAlias => {
                let native = has_token(node, SyntaxKind::DoubleLBrace);
                let ty = if native {
                    None
                } else {
                    node.children()
                        .find(|c| c.kind() == SyntaxKind::TypeRepr)
                        .map(|t| self.convert_type(&t, &inner_scope))
                };
                let impls = self.impls_for(impls, id, is_primary);
                (
                    ItemKind::TypeAlias,
                    Inner::TypeAlias(model::TypeAlias {
                        generics,
                        ty,
                        native,
                        impls,
                    }),
                    signature(
                        node,
                        if native {
                            SigShape::NativeType
                        } else {
                            SigShape::Semi
                        },
                    ),
                )
            }
            DefKind::Function => (
                ItemKind::Function,
                Inner::Function(self.function(node, generics, &inner_scope)),
                signature(node, SigShape::Fn),
            ),
            DefKind::Module(_) => unreachable!(),
        };
        Item {
            id: id.clone(),
            name: id.rsplit("::").next().unwrap_or(&def.name).to_string(),
            kind,
            visibility: def.vis,
            docs: self.docs_of(file, node),
            attrs: attributes(node),
            source: Some(self.source_of(file, node)),
            signature,
            inner,
        }
    }

    fn generics_of(&self, node: &SyntaxNode, scope: &Scope) -> Vec<model::Generic> {
        let Some(decl) = node
            .children()
            .find(|c| c.kind() == SyntaxKind::GenericsArgDecl)
        else {
            return Vec::new();
        };
        // 境界の中でも、宣言した型引数どうしを参照できる。
        let names: Vec<String> = decl
            .children()
            .filter(|c| c.kind() == SyntaxKind::GenericsArgItem)
            .filter_map(|i| name_token(&i).map(|t| t.text().to_string()))
            .collect();
        let mut s = scope.clone();
        s.generics.extend(names);
        decl.children()
            .filter(|c| c.kind() == SyntaxKind::GenericsArgItem)
            .filter_map(|i| {
                let name = name_token(&i)?.text().to_string();
                let bounds = i
                    .children()
                    .filter(|c| c.kind() == SyntaxKind::TypeRepr)
                    .map(|t| self.convert_type(&t, &s))
                    .collect();
                Some(model::Generic { name, bounds })
            })
            .collect()
    }

    fn convert_type(&self, node: &SyntaxNode, scope: &Scope) -> Type {
        let first = node.children_with_tokens().find(|e| !is_trivia(e.kind()));
        let args = |n: &SyntaxNode| -> Vec<Type> {
            n.children()
                .find(|c| c.kind() == SyntaxKind::GenericsArgList)
                .map(|l| {
                    l.children()
                        .filter(|c| c.kind() == SyntaxKind::TypeRepr)
                        .map(|t| self.convert_type(&t, scope))
                        .collect()
                })
                .unwrap_or_default()
        };
        match first {
            Some(NodeOrToken::Token(t)) => match t.kind() {
                SyntaxKind::KwInt
                | SyntaxKind::KwUint
                | SyntaxKind::KwFloat
                | SyntaxKind::KwBool => Type::Primitive {
                    name: t.text().to_string(),
                },
                SyntaxKind::KwFn => {
                    let mut params = Vec::new();
                    let mut ret = None;
                    let mut variadic = false;
                    let mut after_arrow = false;
                    for e in node.children_with_tokens() {
                        match e {
                            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Arrow => {
                                after_arrow = true
                            }
                            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Ellipsis => {
                                variadic = true
                            }
                            NodeOrToken::Node(n) if n.kind() == SyntaxKind::TypeRepr => {
                                let ty = self.convert_type(&n, scope);
                                if after_arrow {
                                    ret = Some(Box::new(ty));
                                } else {
                                    params.push(ty);
                                }
                            }
                            _ => {}
                        }
                    }
                    Type::Fn {
                        params,
                        variadic,
                        ret,
                    }
                }
                SyntaxKind::KwDyn => {
                    let path = node.children().find(|c| c.kind() == SyntaxKind::IdentPath);
                    let (segs, _) = path.as_ref().map(parse_path).unwrap_or_default();
                    Type::Dyn {
                        path: crate::package::render_path(&segs),
                        id: self.resolve_id(scope, &segs),
                        args: args(node),
                    }
                }
                _ => Type::Path {
                    path: collapse(node),
                    id: None,
                    args: Vec::new(),
                },
            },
            Some(NodeOrToken::Node(n)) if n.kind() == SyntaxKind::IdentPath => {
                let (segs, _) = parse_path(&n);
                if segs == [Seg::SelfType] {
                    return Type::SelfType;
                }
                if let [Seg::Name(name)] = segs.as_slice()
                    && scope.generics.contains(name)
                {
                    return Type::Generic { name: name.clone() };
                }
                Type::Path {
                    path: crate::package::render_path(&segs),
                    id: self.resolve_id(scope, &segs),
                    args: args(node),
                }
            }
            _ => Type::Path {
                path: collapse(node),
                id: None,
                args: Vec::new(),
            },
        }
    }

    fn resolve_id(&self, scope: &Scope, segs: &[Seg]) -> Option<Id> {
        // `T::Item` (型引数の関連型) は解決しない。
        if let Some(Seg::Name(n)) = segs.first()
            && scope.generics.contains(n)
        {
            return None;
        }
        self.pkg.resolve(scope.m, segs).and_then(|t| self.id_of(&t))
    }

    fn function(
        &self,
        node: &SyntaxNode,
        generics: Vec<model::Generic>,
        scope: &Scope,
    ) -> model::Function {
        let mut has_self = false;
        let mut params: Vec<model::Param> = Vec::new();
        if let Some(args) = node.children().find(|c| {
            matches!(
                c.kind(),
                SyntaxKind::FunctionArgDecl | SyntaxKind::MethodArgDecl
            )
        }) {
            let mut name = None;
            for e in args.children_with_tokens() {
                match e {
                    NodeOrToken::Token(t) => match t.kind() {
                        SyntaxKind::KwSelf => has_self = true,
                        SyntaxKind::Ident => name = Some(t.text().to_string()),
                        SyntaxKind::Ellipsis => {
                            if let Some(p) = params.last_mut() {
                                p.variadic = true;
                            }
                        }
                        _ => {}
                    },
                    NodeOrToken::Node(n) if n.kind() == SyntaxKind::TypeRepr => {
                        params.push(model::Param {
                            name: name.take().unwrap_or_default(),
                            ty: self.convert_type(&n, scope),
                            variadic: false,
                        });
                    }
                    _ => {}
                }
            }
        }
        let ret = node
            .children()
            .find(|c| c.kind() == SyntaxKind::TypeRepr)
            .map(|t| self.convert_type(&t, scope));
        let native = has_token(node, SyntaxKind::DoubleLBrace);
        let declaration = !native && !node.children().any(|c| c.kind() == SyntaxKind::BlockStmt);
        model::Function {
            generics,
            has_self,
            params,
            ret,
            native,
            declaration,
        }
    }

    /// struct のフィールド (`StructDef` の直下に `Visibility? Ident : TypeRepr ,` が並ぶ)。
    fn struct_fields(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        file: FileIdx,
        scope: &Scope,
    ) -> Vec<Id> {
        let mut out = Vec::new();
        for f in fields_in(node, true) {
            if !self.shown(f.vis) {
                continue;
            }
            out.push(self.field_item(&f, owner, file, scope));
        }
        out
    }

    fn field_item(&mut self, f: &FieldDecl, owner: &Id, file: FileIdx, scope: &Scope) -> Id {
        // フィールドはメソッドと同じ名前を持てるので、Id に `{field}` を挟んで分ける。
        let id = format!("{owner}::{{field}}::{}", f.name.text());
        let src = &self.pkg.files[file];
        let docs = src.outer_docs(&f.start, Some(&f.name));
        let ty = self.convert_type(&f.ty, scope);
        let offset = usize::from(f.start.text_range().start());
        let item = Item {
            id: id.clone(),
            name: f.name.text().to_string(),
            kind: ItemKind::Field,
            visibility: f.vis,
            docs,
            attrs: Vec::new(),
            source: Some(model::Source {
                file: src.rel_path.clone(),
                line: src.line_of(offset),
            }),
            signature: Some(format!(
                "{}{}: {}",
                f.vis.prefix(),
                f.name.text(),
                collapse(&f.ty)
            )),
            inner: Inner::Field(model::Field { ty }),
        };
        self.insert(item, src, offset);
        id
    }

    fn enum_variants(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        file: FileIdx,
        scope: &Scope,
    ) -> Vec<Id> {
        let mut out = Vec::new();
        for v in node
            .children()
            .filter(|c| c.kind() == SyntaxKind::VariantDecl)
        {
            let Some(name) = name_token(&v) else {
                continue;
            };
            let id = format!("{owner}::{}", name.text());
            let shape = if has_token(&v, SyntaxKind::LParen) {
                model::Variant::Tuple {
                    types: v
                        .children()
                        .filter(|c| c.kind() == SyntaxKind::TypeRepr)
                        .map(|t| self.convert_type(&t, scope))
                        .collect(),
                }
            } else if has_token(&v, SyntaxKind::LBrace) {
                let fields = fields_in(&v, false);
                model::Variant::Struct {
                    fields: fields
                        .iter()
                        .map(|f| self.field_item(f, &id, file, scope))
                        .collect(),
                }
            } else {
                model::Variant::Unit
            };
            let src = &self.pkg.files[file];
            let item = Item {
                id: id.clone(),
                name: name.text().to_string(),
                kind: ItemKind::Variant,
                visibility: Visibility::Inherited,
                docs: self.docs_of(file, &v),
                attrs: Vec::new(),
                source: Some(self.source_of(file, &v)),
                signature: Some(collapse(&v)),
                inner: Inner::Variant(shape),
            };
            self.insert(item, src, usize::from(v.text_range().start()));
            out.push(id);
        }
        out
    }

    fn trait_items(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        file: FileIdx,
        scope: &Scope,
    ) -> Vec<Id> {
        let mut out = Vec::new();
        for c in node.children() {
            let id = match c.kind() {
                SyntaxKind::TraitItemDecl => {
                    self.fn_item(&c, owner, file, scope, Visibility::Inherited)
                }
                SyntaxKind::TraitAssocTyDecl => self.assoc_type_item(&c, owner, file, scope),
                _ => continue,
            };
            if let Some(id) = id {
                out.push(id);
            }
        }
        out
    }

    fn fn_item(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        file: FileIdx,
        scope: &Scope,
        vis: Visibility,
    ) -> Option<Id> {
        let name = name_token(node)?;
        let id = format!("{owner}::{}", name.text());
        let generics = self.generics_of(node, scope);
        let inner_scope = scope.with_generics(&generics);
        let function = self.function(node, generics, &inner_scope);
        let src = &self.pkg.files[file];
        let item = Item {
            id: id.clone(),
            name: name.text().to_string(),
            kind: ItemKind::Function,
            visibility: vis,
            docs: self.docs_of(file, node),
            attrs: attributes(node),
            source: Some(self.source_of(file, node)),
            signature: signature(node, SigShape::Method),
            inner: Inner::Function(function),
        };
        self.insert(item, src, usize::from(node.text_range().start()));
        Some(id)
    }

    fn assoc_type_item(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        file: FileIdx,
        scope: &Scope,
    ) -> Option<Id> {
        let name = name_token(node)?;
        let id = format!("{owner}::{}", name.text());
        let types: Vec<Type> = node
            .children()
            .filter(|c| c.kind() == SyntaxKind::TypeRepr)
            .map(|t| self.convert_type(&t, scope))
            .collect();
        let inner = if node.kind() == SyntaxKind::ImplAssocTyDef {
            model::AssocType {
                bounds: Vec::new(),
                ty: types.into_iter().next(),
            }
        } else {
            model::AssocType {
                bounds: types,
                ty: None,
            }
        };
        let src = &self.pkg.files[file];
        let item = Item {
            id: id.clone(),
            name: name.text().to_string(),
            kind: ItemKind::AssocType,
            visibility: Visibility::Inherited,
            docs: self.docs_of(file, node),
            attrs: Vec::new(),
            source: Some(self.source_of(file, node)),
            signature: Some(collapse_until(node, |e| e.kind() == SyntaxKind::Semi)),
            inner: Inner::AssocType(inner),
        };
        self.insert(item, src, usize::from(node.text_range().start()));
        Some(id)
    }

    fn impls_for(
        &mut self,
        impls: &[(ModIdx, SyntaxNode)],
        owner: &Id,
        is_primary: bool,
    ) -> Vec<model::Impl> {
        let mut out = Vec::new();
        for (m, node) in impls {
            let scope = Scope {
                m: *m,
                generics: Vec::new(),
            };
            if let Some((imp, trait_def)) = self.build_impl_inner(node, owner, &scope, false) {
                if is_primary && let Some(t) = trait_def {
                    self.implementors.entry(t).or_default().push(imp.clone());
                }
                out.push(imp);
            }
        }
        out
    }

    fn build_impl(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        scope: &Scope,
        foreign: bool,
    ) -> Option<model::Impl> {
        let (imp, trait_def) = self.build_impl_inner(node, owner, scope, foreign)?;
        if let Some(t) = trait_def {
            self.implementors.entry(t).or_default().push(imp.clone());
        }
        Some(imp)
    }

    /// impl を 1 つ作る。`owner` はその中の関数の Id の頭。
    /// 2 つ目の値は、このパッケージの trait の impl ならその trait。
    /// 載せない (trait が公開されていない、載せる関数が無い) なら `None`。
    fn build_impl_inner(
        &mut self,
        node: &SyntaxNode,
        owner: &Id,
        scope: &Scope,
        foreign: bool,
    ) -> Option<(model::Impl, Option<DefIdx>)> {
        let pkg = self.pkg;
        let m = scope.m;
        let file = pkg.modules[m].file;
        let generics = self.generics_of(node, scope);
        let scope = scope.with_generics(&generics);
        let tys: Vec<SyntaxNode> = node
            .children()
            .filter(|c| c.kind() == SyntaxKind::TypeRepr)
            .collect();
        let for_ = self.convert_type(tys.first()?, &scope);
        let (trait_, trait_def) = match tys.get(1) {
            Some(t) => {
                let ty = self.convert_type(t, &scope);
                let resolved = type_path(t).and_then(|p| pkg.resolve(m, &p));
                let def = match resolved {
                    Some(Target::Def(d)) if pkg.defs[d].kind == DefKind::Trait => {
                        if !self.primary.contains_key(&d) {
                            // 公開されていない trait の impl は載せない。
                            return None;
                        }
                        Some(d)
                    }
                    _ => None,
                };
                (Some(ty), def)
            }
            None => (None, None),
        };
        let prefix = match (&trait_, foreign) {
            (None, false) => owner.clone(),
            (Some(t), false) => format!("{owner}::{{impl {}}}", t.render()),
            (Some(t), true) => format!("{owner}::{{impl {} for {}}}", t.render(), for_.render()),
            (None, true) => format!("{owner}::{{impl {}}}", for_.render()),
        };
        let mut items = Vec::new();
        for c in node.children() {
            let id = match c.kind() {
                SyntaxKind::FunctionDef | SyntaxKind::MethodDef => {
                    let vis = if trait_.is_some() {
                        Visibility::Inherited
                    } else {
                        crate::package::visibility_of(&c)
                    };
                    if !self.shown(vis) {
                        continue;
                    }
                    self.fn_item(&c, &prefix, file, &scope, vis)
                }
                SyntaxKind::ImplAssocTyDef => self.assoc_type_item(&c, &prefix, file, &scope),
                _ => continue,
            };
            if let Some(id) = id {
                items.push(id);
            }
        }
        if trait_.is_none() && items.is_empty() {
            return None;
        }
        Some((
            model::Impl {
                generics,
                trait_,
                for_,
                items,
                source: Some(self.source_of(file, node)),
            },
            trait_def,
        ))
    }
}

/// 載せなかった項目 (公開されていないもの) の doc も、宣言に付いていれば「使った」とする
/// (付く先のある doc を「何にも付いていない」と警告しないため)。
fn mark_attached_docs(file: &SourceFile) {
    for node in file.root.descendants() {
        match node.kind() {
            SyntaxKind::FunctionDef
            | SyntaxKind::MethodDef
            | SyntaxKind::StructDef
            | SyntaxKind::EnumDef
            | SyntaxKind::VariantDecl
            | SyntaxKind::TraitDef
            | SyntaxKind::TraitItemDecl
            | SyntaxKind::TraitAssocTyDecl
            | SyntaxKind::TypeAliasDef
            | SyntaxKind::ImplAssocTyDef
            | SyntaxKind::ImportDecl => {
                if let Some(first) = SourceFile::first_token(&node) {
                    file.outer_docs(&first, name_token(&node).as_ref());
                }
            }
            _ => {}
        }
        if matches!(node.kind(), SyntaxKind::StructDef | SyntaxKind::VariantDecl) {
            for f in fields_in(&node, node.kind() == SyntaxKind::StructDef) {
                file.outer_docs(&f.start, Some(&f.name));
            }
        }
    }
}

/// `TypeRepr` がパスで書いた型なら、そのパス。
fn type_path(node: &SyntaxNode) -> Option<Vec<Seg>> {
    let p = node
        .children()
        .find(|c| c.kind() == SyntaxKind::IdentPath)?;
    if has_token(node, SyntaxKind::KwDyn) {
        return None;
    }
    Some(parse_path(&p).0)
}

fn has_token(node: &SyntaxNode, kind: SyntaxKind) -> bool {
    node.children_with_tokens()
        .any(|e| e.as_token().is_some_and(|t| t.kind() == kind))
}

struct FieldDecl {
    vis: Visibility,
    /// doc コメントを探し始めるトークン (可視性か名前)。
    start: SyntaxToken,
    name: SyntaxToken,
    ty: SyntaxNode,
}

/// `{ .. }` の中の `Visibility? Ident : TypeRepr` の並び。
/// `skip_first_ident` でないときは、最初の識別子 (variant の名前) を読み飛ばす。
fn fields_in(node: &SyntaxNode, struct_def: bool) -> Vec<FieldDecl> {
    let mut out = Vec::new();
    let mut inside = false;
    let mut vis: Option<(Visibility, SyntaxToken)> = None;
    let mut name: Option<SyntaxToken> = None;
    for e in node.children_with_tokens() {
        match e {
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::LBrace => inside = true,
            _ if !inside => {}
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::Visibility => {
                if let Some(first) = SourceFile::first_token(&n) {
                    vis = Some((crate::package::parse_visibility(&n), first));
                }
            }
            NodeOrToken::Token(t) if t.kind() == SyntaxKind::Ident => name = Some(t),
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::TypeRepr => {
                if let Some(name) = name.take() {
                    let (v, start) = match vis.take() {
                        Some((v, s)) => (v, s),
                        None => (
                            if struct_def {
                                Visibility::Private
                            } else {
                                Visibility::Inherited
                            },
                            name.clone(),
                        ),
                    };
                    out.push(FieldDecl {
                        vis: v,
                        start,
                        name,
                        ty: n,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// 属性 (`[[..]]`) の中身。
fn attributes(node: &SyntaxNode) -> Vec<String> {
    node.children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .map(|a| {
            let s = collapse(&a);
            s.trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_string()
        })
        .collect()
}

/// ノードの文字列を 1 行にする (コメントを除き、空白と改行の並びを空白 1 つにする)。
/// 複数行で書いたリストの末尾の `,` と、括弧の内側の空白は除く。
pub fn collapse(node: &SyntaxNode) -> String {
    let s = collapse_until(node, |_| false);
    s.replace(", }", " }")
        .replace(", )", ")")
        .replace(", ]", "]")
        .replace("( ", "(")
        .replace(" )", ")")
        .replace("[ ", "[")
        .replace(" ]", "]")
}

/// [`collapse`] と同じだが、`stop` に当たった要素 (直下の子) の手前までにする。属性は除く。
fn collapse_until(node: &SyntaxNode, stop: impl Fn(&SyntaxElement) -> bool) -> String {
    let mut out = String::new();
    let mut space = false;
    let push = |t: &SyntaxToken, out: &mut String, space: &mut bool| {
        if is_trivia(t.kind()) {
            *space = true;
            return;
        }
        if *space && !out.is_empty() {
            out.push(' ');
        }
        *space = false;
        out.push_str(t.text());
    };
    for e in node.children_with_tokens() {
        if stop(&e) {
            break;
        }
        match e {
            NodeOrToken::Token(t) => push(&t, &mut out, &mut space),
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::Attribute => {}
            NodeOrToken::Node(n) => {
                for t in n.descendants_with_tokens().filter_map(|e| e.into_token()) {
                    push(&t, &mut out, &mut space);
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
enum SigShape {
    /// `struct` / `enum` / `trait`: `{` の手前まで。
    Braced,
    /// 関数: 本体の手前まで。
    Fn,
    /// impl・trait の中の関数: 本体 (か `;`) の手前まで。
    Method,
    /// 型エイリアス: `;` の手前まで。
    Semi,
    /// native の型 (`type A = {{ .. }};`): `=` の手前まで。
    NativeType,
}

/// 宣言の 1 行。biwafmt で整える (整えられなければ 1 行にしただけのもの)。
fn signature(node: &SyntaxNode, shape: SigShape) -> Option<String> {
    let is_body = |e: &SyntaxElement| match e {
        NodeOrToken::Node(n) => n.kind() == SyntaxKind::BlockStmt,
        NodeOrToken::Token(t) => matches!(t.kind(), SyntaxKind::DoubleLBrace | SyntaxKind::Semi),
    };
    let raw = match shape {
        SigShape::Braced => collapse_until(node, |e| e.kind() == SyntaxKind::LBrace),
        SigShape::Fn | SigShape::Method => collapse_until(node, is_body),
        SigShape::Semi => collapse_until(node, |e| e.kind() == SyntaxKind::Semi),
        SigShape::NativeType => collapse_until(node, |e| e.kind() == SyntaxKind::Eq),
    };
    if raw.is_empty() {
        return None;
    }
    let (wrapped, line, suffix) = match shape {
        SigShape::Braced | SigShape::Fn => (format!("{raw} {{}}\n"), 0, " {}"),
        SigShape::Method => (format!("impl X {{\n{raw} {{}}\n}}\n"), 1, " {}"),
        SigShape::Semi => (format!("{raw};\n"), 0, ";"),
        SigShape::NativeType => (format!("{raw} = Int;\n"), 0, " = Int;"),
    };
    let formatted = biwafmt::format_source(&wrapped, &biwafmt::Settings::default())
        .ok()
        .and_then(|out| {
            let l = out.lines().nth(line)?.trim().to_string();
            l.strip_suffix(suffix).map(str::to_string)
        });
    Some(formatted.unwrap_or(raw))
}
