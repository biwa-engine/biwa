use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use biwac_ast::{AbsolutePathHeader, Globals, ModAst, Path, PathSegmentResolution};
use biwac_base::{IdentInterner, InternedIdent, ModId, PackageId};
use biwac_dependency_metadata::{
    DepMetadata, DepMetadataModuleView, ExternalChildKind, ExternalChildRef, PackageModuleView,
};
use biwac_hir::{TyTraitImpl, Visibility};
use biwac_span::{DefIdKind, TraitAssocDefId, TraitDefId, TyDefId};
use biwac_trait_solver::{Solved, TraitEnv, TraitSolveError};

use crate::{
    ModuleNameTree, ModuleNameTreeItem, NameTree, ResolveError, TyNameTree,
    lowering::def_id_kind_from_path,
    name_tree::AssocNameTreeItemKind,
    resolving::{context::ResolveCtx, import_table::ModuleImports},
};

#[derive(Debug)]
pub struct ModuleResolveCtx<'t> {
    global_tree: &'t NameTree,
    self_pkg_name: InternedIdent,
    module: &'t ModuleNameTree,
    imports: HashMap<InternedIdent, &'t Path>,
    /// glob import のパス (`*` の手前まで)。名前は作らない (入る名前は import の表にある) が、
    /// パス自体は解決して、途中のセグメントが見えるかを確かめる。
    glob_imports: Vec<&'t Path>,
    ty_index: &'t HashMap<TyDefId, &'t TyNameTree>,
    mod_index: &'t HashMap<ModId, &'t ModuleNameTree>,
    interner: &'t IdentInterner,
    /// 型に対する trait impl の表。
    ///
    /// 直接の関連アイテムが空振りしたときのフォールバックに使う。
    /// def collection の途中 (Step 2/3/4) ではまだ出来ていないので `None`。
    trait_impls: Option<&'t HashMap<TyDefId, Vec<TyTraitImpl>>>,
    /// 自パッケージの trait が宣言した項目。宣言順。
    /// `T::guee()` の解決に使う。
    trait_items: Option<&'t HashMap<TraitDefId, Vec<(InternedIdent, TraitAssocDefId)>>>,
    /// 自パッケージの trait が宣言した関連型。射影 (`T::Item`) の解決に使う。
    /// trait の関連型の制限を解決し終えるまでは `None`。
    trait_assoc_tys: Option<&'t HashMap<TraitDefId, TraitAssocTys>>,
    /// このモジュールで使える trait。
    /// [`Self::prepare_trait_scope`] が埋める。
    traits_in_scope: RefCell<Vec<TraitDefId>>,
}

impl<'t> ModuleResolveCtx<'t> {
    pub(crate) fn new(
        global_tree: &'t NameTree,
        self_pkg_name: InternedIdent,
        module_tree: &'t ModuleNameTree,
        module_ast: &'t ModAst,
        ty_index: &'t HashMap<TyDefId, &'t TyNameTree>,
        mod_index: &'t HashMap<ModId, &'t ModuleNameTree>,
        interner: &'t IdentInterner,
    ) -> Result<Self, Vec<ResolveError>> {
        let mut imports = HashMap::new();
        let mut glob_imports = Vec::new();
        let mut errors = Vec::new();
        for g in &module_ast.globals {
            if let Globals::Import(import_decl) = g
                && import_decl.glob
                && !import_decl.path.segments.is_empty()
            {
                glob_imports.push(&import_decl.path);
            }
            // glob import は名前を作らない (入る名前は import の表にある)。
            if let Globals::Import(import_decl) = g
                && !import_decl.glob
            {
                let imported_ident = &import_decl.path.segments.last().unwrap().ident;
                match imports.entry(imported_ident.id) {
                    Entry::Vacant(e) => {
                        e.insert(&import_decl.path);
                    }
                    Entry::Occupied(e) => {
                        errors.push(ResolveError::DuplicatedSymbolName {
                            name: imported_ident.id,
                            // span1 は先に来た方
                            span1: e.get().segments.last().unwrap().span(),
                            span2: import_decl.path.segments.last().unwrap().span(),
                        });
                    }
                }

                if let Some(item) = module_tree.children.get(&imported_ident.id) {
                    errors.push(ResolveError::DuplicatedSymbolAndDefIdName {
                        name: imported_ident.id,
                        span: imported_ident.span.clone(),
                        def_id_kind: match item {
                            ModuleNameTreeItem::Mod(module) => DefIdKind::Mod(module.mod_id),
                            ModuleNameTreeItem::Ty(ty) => DefIdKind::Ty(ty.def_id),
                            ModuleNameTreeItem::Val(val_def_id) => DefIdKind::Val(*val_def_id),
                            ModuleNameTreeItem::Trait(def_id) => DefIdKind::Trait(*def_id),
                        },
                    });
                }
            }
        }

        if errors.is_empty() {
            Ok(Self {
                global_tree,
                self_pkg_name,
                module: module_tree,
                imports,
                glob_imports,
                ty_index,
                mod_index,
                interner,
                trait_impls: None,
                trait_items: None,
                trait_assoc_tys: None,
                traits_in_scope: RefCell::new(Vec::new()),
            })
        } else {
            Err(errors)
        }
    }

    /// フォールバックに使う trait impl の表を渡す。
    ///
    /// def collection の途中では表がまだ出来ていないので、
    /// 本番の名前解決パスでだけ呼ぶ。
    pub(crate) fn with_trait_impls(
        mut self,
        trait_impls: &'t HashMap<TyDefId, Vec<TyTraitImpl>>,
        trait_items: &'t HashMap<TraitDefId, Vec<(InternedIdent, TraitAssocDefId)>>,
    ) -> Self {
        self.trait_impls = Some(trait_impls);
        self.trait_items = Some(trait_items);
        self
    }

    /// trait が宣言した関連型の名前 (宣言順)。自パッケージは表から、外部は `.biwameta` から引く。
    pub(crate) fn trait_assoc_ty_names(
        &self,
        trait_def_id: TraitDefId,
    ) -> Vec<Option<InternedIdent>> {
        if trait_def_id.pkg().is_self() {
            return self
                .trait_assoc_tys
                .and_then(|m| m.get(&trait_def_id))
                .map(|t| t.decls.iter().map(|(n, _)| Some(*n)).collect())
                .unwrap_or_default();
        }
        self.global_tree
            .ext_pkg_data
            .get(&trait_def_id.pkg())
            .map(|dep| dep.trait_assoc_ty_names(trait_def_id.local_idx(), self.interner))
            .unwrap_or_default()
    }

    /// 自パッケージの trait の関連型の表を渡す。
    pub(crate) fn with_trait_assoc_tys(
        mut self,
        trait_assoc_tys: &'t HashMap<TraitDefId, TraitAssocTys>,
    ) -> Self {
        self.trait_assoc_tys = Some(trait_assoc_tys);
        self
    }

    /// 型が `name` という関連アイテムを持つか。
    ///
    /// 固有の impl の項目 (名前ツリー) と、自パッケージの trait impl の項目を見る。
    /// struct のメンバ名との衝突の検査に使う。
    pub(crate) fn ty_has_assoc_item(&self, ty: TyDefId, name: InternedIdent) -> bool {
        self.ty_index
            .get(&ty)
            .is_some_and(|t| t.children.borrow().contains_key(&name))
            || self
                .trait_impls
                .and_then(|m| m.get(&ty))
                .is_some_and(|imps| imps.iter().any(|i| i.vals.contains_key(&name)))
    }

    /// import をすべて解決し、このモジュールで使える trait を集める。
    ///
    /// import は名前で引かれたときに初めて解決されるので、
    /// ここで明示的に回す必要がある。
    /// trait の import は名前で参照されないまま
    /// 「その trait をスコープに入れる」ためだけに書かれるからである。
    pub(crate) fn prepare_trait_scope(&self, errors: &mut Vec<ResolveError>) -> Vec<TraitDefId> {
        let mut scope = Vec::new();

        // このモジュールで宣言された trait。
        for item in self.module.children.values() {
            if let ModuleNameTreeItem::Trait(def_id) = item {
                scope.push(*def_id);
            }
        }

        // glob import で入った trait。
        if let Some(table) = self.global_tree.imports.get(&self.module.mod_id) {
            for entry in table.glob.values() {
                if let DefIdKind::Trait(def_id) = entry.kind {
                    scope.push(def_id);
                }
            }
        }

        // glob import のパス。入る名前は import の表にあるが、パスの途中が見えるかはここで確かめる。
        for path in &self.glob_imports {
            if let Err(e) = self.resolve_path(path) {
                errors.push(e);
            }
        }

        // import された trait。
        for path in self.imports.values() {
            match self.resolve_path(path) {
                Ok(()) => {
                    if let Ok(DefIdKind::Trait(def_id)) = def_id_kind_from_path(path) {
                        scope.push(def_id);
                    }
                }
                Err(e) => errors.push(e),
            }
        }

        scope.sort_by_key(|t| t.value());
        scope.dedup();
        *self.traits_in_scope.borrow_mut() = scope.clone();
        scope
    }
}

impl ModuleResolveCtx<'_> {
    fn local_tree_ctx(&self) -> LocalTreeCtx<'_> {
        LocalTreeCtx {
            from: self.module.mod_id,
            mod_index: self.mod_index,
            imports: &self.global_tree.imports,
            ty_index: self.ty_index,
            ext_pkg_data: &self.global_tree.ext_pkg_data,
            interner: self.interner,
            trait_env: ModuleTraitEnv {
                trait_impls: self.trait_impls,
                trait_items: self.trait_items,
                ext_pkg_data: &self.global_tree.ext_pkg_data,
                interner: self.interner,
                in_scope: self.traits_in_scope.borrow().clone(),
            },
        }
    }
}

impl ResolveCtx for ModuleResolveCtx<'_> {
    fn lookup_assoc_ty(
        &self,
        traits: &[TraitDefId],
        name: &biwac_ast::Ident,
    ) -> Result<(TraitDefId, u32, Vec<TraitDefId>), ResolveError> {
        // (trait, 位置, 制限, trait のジェネリック引数の数)
        let mut matched: Vec<(TraitDefId, u32, Vec<TraitDefId>, usize)> = Vec::new();

        for trait_def_id in traits {
            let found = if trait_def_id.pkg().is_self() {
                self.trait_assoc_tys
                    .and_then(|m| m.get(trait_def_id))
                    .and_then(|t| {
                        t.decls
                            .iter()
                            .position(|(n, _)| *n == name.id)
                            .map(|i| (i as u32, t.decls[i].1.clone(), t.genarg_count))
                    })
            } else {
                self.global_tree
                    .ext_pkg_data
                    .get(&trait_def_id.pkg())
                    .and_then(|dep| {
                        dep.trait_assoc_ty(
                            trait_def_id.local_idx(),
                            name.id,
                            trait_def_id.pkg(),
                            self.interner,
                        )
                    })
            };
            if let Some((index, bounds, genarg_count)) = found {
                matched.push((*trait_def_id, index, bounds, genarg_count));
            }
        }

        match matched.as_slice() {
            [(t, index, bounds, genarg_count)] => {
                // 射影は trait のジェネリック引数を運べるが、名前解決が制限から写す部分はまだ無い。
                if *genarg_count != 0 {
                    return Err(ResolveError::AssocTyOfGenericTraitUnsupported {
                        name: name.clone(),
                    });
                }
                Ok((*t, *index, bounds.clone()))
            }
            [] => Err(ResolveError::AssocTyNotFound { name: name.clone() }),
            _ => Err(ResolveError::AmbiguousAssocTy {
                name: name.clone(),
                candidates: matched.iter().map(|(t, ..)| *t).collect(),
            }),
        }
    }

    fn trait_shape(&self, trait_def_id: TraitDefId) -> Option<(usize, usize)> {
        if trait_def_id.pkg().is_self() {
            self.trait_assoc_tys
                .and_then(|m| m.get(&trait_def_id))
                .map(|t| (t.decls.len(), t.genarg_count))
        } else {
            self.global_tree
                .ext_pkg_data
                .get(&trait_def_id.pkg())
                .and_then(|dep| dep.trait_shape(trait_def_id.local_idx()))
        }
    }

    fn lookup_trait_assoc(
        &self,
        bounds: &[TraitDefId],
        segment: &biwac_ast::PathSegment,
    ) -> Result<TraitAssocDefId, ResolveError> {
        let mut matched = Vec::new();

        for trait_def_id in bounds {
            let found = if trait_def_id.pkg().is_self() {
                self.trait_items
                    .and_then(|m| m.get(trait_def_id))
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|(name, _)| *name == segment.ident.id)
                            .map(|(_, id)| *id)
                    })
            } else {
                self.global_tree
                    .ext_pkg_data
                    .get(&trait_def_id.pkg())
                    .and_then(|dep| {
                        dep.trait_item(
                            trait_def_id.local_idx(),
                            segment.ident.id,
                            trait_def_id.pkg(),
                            self.interner,
                        )
                    })
            };

            if let Some(id) = found {
                matched.push((*trait_def_id, id));
            }
        }

        match matched.as_slice() {
            [(_, id)] => Ok(*id),
            [] => Err(ResolveError::TraitAssocNotFound {
                segment: segment.clone(),
            }),
            _ => Err(ResolveError::AmbiguousTraitAssoc {
                segment: segment.clone(),
                candidates: matched.into_iter().map(|(t, _)| t).collect(),
            }),
        }
    }

    fn resolve_path(&self, path: &Path) -> Result<(), ResolveError> {
        // If already resolved, fast path.
        for (i, segment) in path.segments.iter().enumerate() {
            match segment.resolved_id.get() {
                Some(PathSegmentResolution::Ok(_)) => {
                    if i + 1 == path.segments.len() {
                        return Ok(());
                    } else {
                        continue;
                    }
                }
                Some(PathSegmentResolution::Err) => {
                    return Err(ResolveError::PathResolutionFailed {
                        path: Box::new(path.clone()),
                    });
                }
                None => {
                    break;
                }
            }
        }

        match &path.abs_header {
            Some(AbsolutePathHeader::Package(_)) => {
                let self_package = &self.global_tree.packages.get(&self.self_pkg_name).unwrap();
                resolve_path_in_module(
                    path,
                    0,
                    &self_package.root_module_tree,
                    &self.local_tree_ctx(),
                )
            }

            Some(AbsolutePathHeader::Super { depth, span }) => {
                // `super` の数だけ親を辿り、そこからの相対パスとして解決する。
                let mut module = self.module;
                for _ in 0..*depth {
                    let Some(parent) = module.parent else {
                        path.segments[0]
                            .resolved_id
                            .set(PathSegmentResolution::Err)
                            .unwrap();
                        return Err(ResolveError::SuperBeyondRoot { span: span.clone() });
                    };
                    module = self
                        .mod_index
                        .get(&parent)
                        .expect("compiler bug: parent module is not indexed");
                }
                resolve_path_in_module(path, 0, module, &self.local_tree_ctx())
            }

            Some(AbsolutePathHeader::SelfTyp(self_typ)) => Err(ResolveError::UnexpectedSelfType {
                span: self_typ.span.clone(),
            }),

            None => {
                let first_segment_ident = &path.segments[0].ident;
                if self.module.children.contains_key(&first_segment_ident.id) {
                    // Relative path found in current module - resolve properly.
                    resolve_path_in_module(path, 0, self.module, &self.local_tree_ctx())
                } else {
                    match self.imports.get(&first_segment_ident.id) {
                        Some(import_path) => match self.resolve_path(import_path) {
                            Ok(()) => {
                                let imported_kind = def_id_kind_from_path(import_path).unwrap();
                                path.segments[0]
                                    .resolved_id
                                    .set(PathSegmentResolution::Ok(imported_kind.clone()))
                                    .unwrap();

                                if path.segments.len() == 1 {
                                    return Ok(());
                                }

                                // 2 つ目以降のセグメントは、import が指すものの中を辿る。
                                resolve_rest(path, 1, &imported_kind, &self.local_tree_ctx())
                            }
                            Err(e) => {
                                path.segments[0]
                                    .resolved_id
                                    .set(PathSegmentResolution::Err)
                                    .unwrap();

                                Err(e)
                            }
                        },
                        None if let Some(entry) = self
                            .global_tree
                            .imports
                            .get(&self.module.mod_id)
                            .and_then(|t| t.glob.get(&first_segment_ident.id)) =>
                        {
                            // glob import で入った名前。表は名前解決の前に作ってある。
                            path.segments[0]
                                .resolved_id
                                .set(PathSegmentResolution::Ok(entry.kind.clone()))
                                .unwrap();
                            if path.segments.len() == 1 {
                                Ok(())
                            } else {
                                resolve_rest(path, 1, &entry.kind, &self.local_tree_ctx())
                            }
                        }
                        None => {
                            if let Some(package) =
                                self.global_tree.packages.get(&first_segment_ident.id)
                            {
                                if path.segments.len() == 1 {
                                    path.segments[0]
                                        .resolved_id
                                        .set(PathSegmentResolution::Ok(DefIdKind::Package(
                                            package.pkg_id,
                                        )))
                                        .unwrap();

                                    Ok(())
                                } else {
                                    resolve_path_in_module(
                                        path,
                                        1,
                                        &package.root_module_tree,
                                        &self.local_tree_ctx(),
                                    )
                                }
                            } else if let Some(view) =
                                self.global_tree.ext_pkg_views.get(&first_segment_ident.id)
                            {
                                let pkg_id = view.pkg_id();
                                path.segments[0]
                                    .resolved_id
                                    .set(PathSegmentResolution::Ok(DefIdKind::Package(pkg_id)))
                                    .unwrap();
                                if path.segments.len() == 1 {
                                    Ok(())
                                } else {
                                    resolve_path_in_ext_pkg(
                                        path,
                                        1,
                                        view.as_ref(),
                                        self.interner,
                                        &self.local_tree_ctx(),
                                    )
                                }
                            } else {
                                path.segments[0]
                                    .resolved_id
                                    .set(PathSegmentResolution::Err)
                                    .unwrap();
                                Err(ResolveError::IdentNotFound {
                                    ident: first_segment_ident.clone(),
                                })
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 自パッケージの名前ツリーを辿るあいだ持ち回る参照。
///
/// `ty_index` だけでは足りないのは、型エイリアスの右辺が
/// 外部パッケージの型を指しうるためである
/// (`type CharacterBiwa = std::game::Character[P]` のような形)。
/// その場合 canonical な型はローカルのツリーに居ないので、
/// 依存メタデータ側に降りて関連アイテムを引く必要がある。
struct LocalTreeCtx<'t> {
    /// パスを書いたモジュール。可視性はここから見えるかで判定する。
    from: ModId,
    /// モジュールの親を辿るのに使う (可視性の判定)。
    mod_index: &'t HashMap<ModId, &'t ModuleNameTree>,
    /// モジュールごとの import の表。子が無い名前は、そのモジュールの表 (re-export・glob) を引く。
    imports: &'t HashMap<ModId, ModuleImports>,
    ty_index: &'t HashMap<TyDefId, &'t TyNameTree>,
    ext_pkg_data: &'t HashMap<PackageId, Arc<DepMetadata>>,
    interner: &'t IdentInterner,
    trait_env: ModuleTraitEnv<'t>,
}

impl LocalTreeCtx<'_> {
    /// パスのセグメント `segment` が指す項目 (可視性 `vis`) が、パスを書いたモジュールから見えるか。
    ///
    /// 祖先による頭打ちは、途中のモジュールのセグメントごとにこれを呼ぶことで効く
    /// (`docs/symbol-visibility-impl-status.md` §5.3)。
    fn check_visible(
        &self,
        vis: Visibility,
        segment: &biwac_ast::PathSegment,
        kind: DefIdKind,
    ) -> Option<ResolveError> {
        let parent_of = |m: ModId| self.mod_index.get(&m).and_then(|t| t.parent);
        if vis.is_visible_from(self.from, parent_of) {
            None
        } else {
            Some(ResolveError::InvisibleItem {
                segment: segment.clone(),
                kind,
                vis,
            })
        }
    }
}

/// 見えない項目を辿ったときの戻り値。
///
/// 項目は見つかっているので、セグメントには解決結果を入れたまま先も辿る
/// (同じパスを何度も解決しても、エラーが 1 度だけになるように)。
/// その先の結果にかかわらず、可視性のエラーを返す。
fn with_visibility_error(
    result: Result<(), ResolveError>,
    vis_err: Option<ResolveError>,
) -> Result<(), ResolveError> {
    match vis_err {
        Some(e) => Err(e),
        None => result,
    }
}

/// 1 つのモジュールに閉じた [`TraitEnv`]。
struct ModuleTraitEnv<'t> {
    trait_impls: Option<&'t HashMap<TyDefId, Vec<TyTraitImpl>>>,
    trait_items: Option<&'t HashMap<TraitDefId, Vec<(InternedIdent, TraitAssocDefId)>>>,
    ext_pkg_data: &'t HashMap<PackageId, Arc<DepMetadata>>,
    interner: &'t IdentInterner,
    in_scope: Vec<TraitDefId>,
}

impl TraitEnv for ModuleTraitEnv<'_> {
    fn trait_impls_of(&self, ty: TyDefId) -> Vec<TyTraitImpl> {
        let mut out: Vec<TyTraitImpl> = self
            .trait_impls
            .and_then(|m| m.get(&ty))
            .cloned()
            .unwrap_or_default();

        // trait impl は対象の型のパッケージに載るとは限らない
        // (自分の trait を他パッケージの型に実装できる) ので、
        // 依存すべてを見る必要がある。
        for (pkg_id, dep) in self.ext_pkg_data {
            out.extend(dep.trait_impls_for(ty, *pkg_id, self.interner));
        }

        out
    }

    fn traits_in_scope(&self) -> &[TraitDefId] {
        &self.in_scope
    }

    // 同じ trait の impl が trait のジェネリック引数違いで複数ある (`W::make(..)`) ときに、
    // solver がその trait の項目を返すのに使う。
    fn trait_item(&self, trait_def_id: TraitDefId, name: InternedIdent) -> Option<TraitAssocDefId> {
        if trait_def_id.pkg().is_self() {
            return self
                .trait_items?
                .get(&trait_def_id)?
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, id)| *id);
        }
        self.ext_pkg_data.get(&trait_def_id.pkg())?.trait_item(
            trait_def_id.local_idx(),
            name,
            trait_def_id.pkg(),
            self.interner,
        )
    }

    // 名前解決の側では使わない。
    //
    // `T::guee()` は `ModuleResolveCtx::lookup_trait_assoc` が直接引くので
    // solver を通らない (制限は fn / impl の文脈が持っているため)。

    fn bounds_of_local_gen(&self, _def_id: biwac_span::LocalGenDefId) -> Vec<biwac_hir::TraitCond> {
        Vec::new()
    }
}

/// 直接の関連アイテムが見つからなかったときの、trait 越しの解決。
fn solve_assoc_fallback(
    ty_def_id: TyDefId,
    segment: &biwac_ast::PathSegment,
    ctx: &LocalTreeCtx<'_>,
) -> Result<DefIdKind, ResolveError> {
    match biwac_trait_solver::solve_assoc(ty_def_id, segment.ident.id, &ctx.trait_env) {
        Ok(Solved::Impl(val_def_id)) => Ok(DefIdKind::Val(val_def_id)),
        // 同じ trait の impl が trait のジェネリック引数違いで複数ある (`W::from(x)`)。
        // どれを呼ぶかは型推論が trait のジェネリック引数を推論してから決まるので、
        // `T::guee` と同じく trait の項目として残す。
        Ok(Solved::ByTraitArgs { assoc, .. }) => Ok(DefIdKind::TraitAssoc(assoc)),
        // 具体の型に対する解決なので、実装が決まらないことはない。
        Ok(Solved::Deferred { .. }) => Err(ResolveError::TraitAssocNotFound {
            segment: segment.clone(),
        }),
        Err(TraitSolveError::NotInScope { candidates }) => Err(ResolveError::TraitNotInScope {
            segment: segment.clone(),
            candidates,
        }),
        Err(TraitSolveError::Ambiguous { candidates }) => Err(ResolveError::AmbiguousTraitAssoc {
            segment: segment.clone(),
            candidates,
        }),
        Err(_) => Err(ResolveError::TraitAssocNotFound {
            segment: segment.clone(),
        }),
    }
}

/// Resolves path starting at `depth` within a module tree.
/// Sets `resolved_id` on each path segment and navigates into child modules or type children.
fn resolve_path_in_module(
    path: &Path,
    depth: usize,
    module: &ModuleNameTree,
    ctx: &LocalTreeCtx<'_>,
) -> Result<(), ResolveError> {
    let segment = &path.segments[depth];
    match module.children.get(&segment.ident.id) {
        Some(item) => {
            let def_id_kind = module_item_to_def_id_kind(item);
            let vis_err = module
                .child_visibility(segment.ident.id)
                .and_then(|vis| ctx.check_visible(vis, segment, def_id_kind.clone()));
            segment
                .resolved_id
                .set(PathSegmentResolution::Ok(def_id_kind))
                .unwrap();

            let result = if path.segments.len() == depth + 1 {
                Ok(())
            } else {
                match item {
                    ModuleNameTreeItem::Mod(child_module) => {
                        resolve_path_in_module(path, depth + 1, child_module, ctx)
                    }
                    ModuleNameTreeItem::Ty(ty_tree) => {
                        resolve_path_in_ty(path, depth + 1, ty_tree, ctx)
                    }
                    // 値と trait はどちらもここで終端である。
                    // trait の項目をパスから直接引く構文は無い。
                    ModuleNameTreeItem::Val(_) | ModuleNameTreeItem::Trait(_) => {
                        path.segments[depth + 1]
                            .resolved_id
                            .set(PathSegmentResolution::Err)
                            .unwrap();
                        Err(ResolveError::PathResolutionFailed {
                            path: Box::new(path.clone()),
                        })
                    }
                }
            };
            with_visibility_error(result, vis_err)
        }
        None => match ctx
            .imports
            .get(&module.mod_id)
            .and_then(|t| t.get(segment.ident.id))
        {
            // そのモジュールの import が作った名前 (re-export や glob)。
            // 見えるかは import の表の可視性で判定する。
            Some(entry) => {
                let vis_err = ctx.check_visible(entry.vis, segment, entry.kind.clone());
                segment
                    .resolved_id
                    .set(PathSegmentResolution::Ok(entry.kind.clone()))
                    .unwrap();
                let result = if path.segments.len() == depth + 1 {
                    Ok(())
                } else {
                    resolve_rest(path, depth + 1, &entry.kind, ctx)
                };
                with_visibility_error(result, vis_err)
            }
            None => {
                segment.resolved_id.set(PathSegmentResolution::Err).unwrap();
                Err(ResolveError::PathResolutionFailed {
                    path: Box::new(path.clone()),
                })
            }
        },
    }
}

/// パスの `depth` 番目以降を、`kind` (その手前のセグメントが指すもの) の中で解決する。
///
/// import・re-export・glob で入った名前の先を辿るのに使う。
fn resolve_rest(
    path: &Path,
    depth: usize,
    kind: &DefIdKind,
    ctx: &LocalTreeCtx<'_>,
) -> Result<(), ResolveError> {
    let fail = || {
        path.segments[depth]
            .resolved_id
            .set(PathSegmentResolution::Err)
            .unwrap();
        Err(ResolveError::PathResolutionFailed {
            path: Box::new(path.clone()),
        })
    };
    match kind {
        DefIdKind::Ty(ty_id) if ty_id.pkg().is_self() => match ctx.ty_index.get(ty_id) {
            Some(ty_tree) => resolve_path_in_ty(path, depth, ty_tree, ctx),
            None => fail(),
        },
        // 外部パッケージの型: assoc アイテム解決
        DefIdKind::Ty(ty_id) => match ctx.ext_pkg_data.get(&ty_id.pkg()) {
            Some(dep_arc) => {
                let view = DepMetadataModuleView::new_for_sym_idx(
                    Arc::clone(dep_arc),
                    ty_id.local_idx(),
                    ty_id.pkg(),
                );
                resolve_path_in_ext_ty(
                    path,
                    depth,
                    ty_id.local_idx(),
                    &view,
                    ty_id.pkg(),
                    ctx.interner,
                    ctx,
                )
            }
            None => fail(),
        },
        DefIdKind::Mod(mod_id) if mod_id.is_self_pkg() => match ctx.mod_index.get(mod_id) {
            Some(mod_tree) => resolve_path_in_module(path, depth, mod_tree, ctx),
            None => fail(),
        },
        // 外部パッケージのモジュール: PackageModuleView 経由で解決
        DefIdKind::Mod(mod_id) => {
            let pkg_id = PackageId::new(mod_id.pkg_id_bits());
            match ctx.ext_pkg_data.get(&pkg_id) {
                Some(dep_arc) => {
                    let sub_view = DepMetadataModuleView::new_for_sym_idx(
                        Arc::clone(dep_arc),
                        mod_id.sym_idx(),
                        pkg_id,
                    );
                    resolve_path_in_ext_pkg(path, depth, &sub_view, ctx.interner, ctx)
                }
                None => fail(),
            }
        }
        _ => fail(),
    }
}

/// Resolves path starting at `depth` within a type's associated items.
/// Follows alias_target if the type is an alias.
fn resolve_path_in_ty(
    path: &Path,
    depth: usize,
    ty_tree: &TyNameTree,
    ctx: &LocalTreeCtx<'_>,
) -> Result<(), ResolveError> {
    // Follow alias chain to find the canonical type's children.
    let alias_target = *ty_tree.alias_target.borrow();

    // 右辺が外部パッケージの型を指すエイリアスは、
    // canonical な型がローカルのツリーに居ない。
    // `type C = std::game::Character[P]; C::new(..)` を引けるように、
    // 依存メタデータの view に降りて関連アイテムを解決する。
    if let Some(canonical_id) = alias_target
        && !canonical_id.pkg().is_self()
    {
        let pkg_id = canonical_id.pkg();
        let Some(dep_arc) = ctx.ext_pkg_data.get(&pkg_id) else {
            path.segments[depth]
                .resolved_id
                .set(PathSegmentResolution::Err)
                .unwrap();
            return Err(ResolveError::PathResolutionFailed {
                path: Box::new(path.clone()),
            });
        };

        let view = DepMetadataModuleView::new_for_sym_idx(
            Arc::clone(dep_arc),
            canonical_id.local_idx(),
            pkg_id,
        );

        return resolve_path_in_ext_ty(
            path,
            depth,
            canonical_id.local_idx(),
            &view,
            pkg_id,
            ctx.interner,
            ctx,
        );
    }

    let canonical_tree = match alias_target {
        Some(canonical_id) => ctx.ty_index.get(&canonical_id).copied().unwrap_or(ty_tree),
        None => ty_tree,
    };

    let segment = &path.segments[depth];
    let children = canonical_tree.children.borrow();
    match children.get(&segment.ident.id) {
        Some(assoc_tree) => {
            // TODO: segment に genargs: Option<Vec<TypRepr>> を持たせて解決
            let (def_id_kind, vis) = match assoc_tree.find_matched(None, segment) {
                Ok(item) => (
                    match item.kind {
                        AssocNameTreeItemKind::Val(def_id) => DefIdKind::Val(def_id),
                        AssocNameTreeItemKind::Variant(def_id) => DefIdKind::Variant(def_id),
                    },
                    item.vis,
                ),
                Err(e) => {
                    segment.resolved_id.set(PathSegmentResolution::Err).unwrap();
                    return Err(e);
                }
            };
            let vis_err = ctx.check_visible(vis, segment, def_id_kind.clone());

            segment
                .resolved_id
                .set(PathSegmentResolution::Ok(def_id_kind))
                .unwrap();

            let result = if path.segments.len() == depth + 1 {
                Ok(())
            } else {
                path.segments[depth + 1]
                    .resolved_id
                    .set(PathSegmentResolution::Err)
                    .unwrap();
                Err(ResolveError::PathResolutionFailed {
                    path: Box::new(path.clone()),
                })
            };
            with_visibility_error(result, vis_err)
        }
        None => {
            // 直接の impl に無い。ここで初めて trait を探す。
            drop(children);
            match solve_assoc_fallback(canonical_tree.def_id, segment, ctx) {
                Ok(def_id_kind) => {
                    segment
                        .resolved_id
                        .set(PathSegmentResolution::Ok(def_id_kind))
                        .unwrap();

                    if path.segments.len() == depth + 1 {
                        Ok(())
                    } else {
                        path.segments[depth + 1]
                            .resolved_id
                            .set(PathSegmentResolution::Err)
                            .unwrap();
                        Err(ResolveError::PathResolutionFailed {
                            path: Box::new(path.clone()),
                        })
                    }
                }
                Err(e) => {
                    segment.resolved_id.set(PathSegmentResolution::Err).unwrap();
                    Err(e)
                }
            }
        }
    }
}

pub(crate) fn module_item_to_def_id_kind(item: &ModuleNameTreeItem) -> DefIdKind {
    match item {
        ModuleNameTreeItem::Mod(module) => DefIdKind::Mod(module.mod_id),
        // 型の位置では alias を canonical な型に潰さない。
        //
        // 潰すと `type MyGame = Game[MyState]` の [MyState] が失われてしまう
        // (ここは TyDefId しか運べないため)。
        // alias 自身の TyDefId のまま HIR まで運び、
        // lowering の最後で alias_expansion が右辺ごと置き換える。
        //
        // 一方、関連アイテムの解決 (resolve_path_in_ty) は
        // `PairIntT::new` を `Pair::new` に解決する必要があるので
        // 引き続き alias_target を辿る。
        ModuleNameTreeItem::Ty(ty) => DefIdKind::Ty(ty.def_id),
        ModuleNameTreeItem::Val(val_def_id) => DefIdKind::Val(*val_def_id),
        ModuleNameTreeItem::Trait(def_id) => DefIdKind::Trait(*def_id),
    }
}

// ============================================================
// 外部パッケージ解決ヘルパー
// ============================================================

/// 外部パッケージ内のモジュールをパスで辿る。
/// `depth` = path.segments 内の開始インデックス (パッケージ名セグメントの次)。
fn resolve_path_in_ext_pkg(
    path: &Path,
    depth: usize,
    view: &dyn PackageModuleView,
    interner: &IdentInterner,
    trait_ctx: &LocalTreeCtx<'_>,
) -> Result<(), ResolveError> {
    let segment = &path.segments[depth];
    match view.lookup_child(segment.ident.id, interner) {
        None => {
            segment.resolved_id.set(PathSegmentResolution::Err).unwrap();
            Err(ResolveError::PathResolutionFailed {
                path: Box::new(path.clone()),
            })
        }
        Some(child_ref) => {
            let def_id_kind = ext_child_ref_to_def_id_kind(&child_ref);
            let vis_err = trait_ctx.check_visible(child_ref.vis, segment, def_id_kind.clone());
            segment
                .resolved_id
                .set(PathSegmentResolution::Ok(def_id_kind.clone()))
                .unwrap();

            // その先は、指すもの (モジュール・型) の中を辿る。
            // re-export は別のパッケージのシンボルを指しうるので、view はそのパッケージのものを作り直す
            // (`resolve_rest`)。値・バリアント・trait の先にセグメントがあれば解決できない。
            let result = if path.segments.len() == depth + 1 {
                Ok(())
            } else {
                resolve_rest(path, depth + 1, &def_id_kind, trait_ctx)
            };
            with_visibility_error(result, vis_err)
        }
    }
}

/// 外部パッケージの型の assoc アイテムをパスで解決する。
/// `local_ty_idx` = その型のシンボルインデックス。
fn resolve_path_in_ext_ty(
    path: &Path,
    depth: usize,
    local_ty_idx: u32,
    view: &dyn PackageModuleView,
    pkg_id: PackageId,
    interner: &IdentInterner,
    trait_ctx: &LocalTreeCtx<'_>,
) -> Result<(), ResolveError> {
    let segment = &path.segments[depth];
    match view.lookup_assoc(local_ty_idx, segment.ident.id, interner) {
        None => {
            // 外部パッケージの型でも、自パッケージが trait を実装していれば引ける。
            let ty_def_id = TyDefId::new(biwac_span::DefId::new(
                pkg_id,
                biwac_span::PackageLocalDefId::new(local_ty_idx),
            ));
            match solve_assoc_fallback(ty_def_id, segment, trait_ctx) {
                Ok(def_id_kind) => {
                    segment
                        .resolved_id
                        .set(PathSegmentResolution::Ok(def_id_kind))
                        .unwrap();
                    if path.segments.len() == depth + 1 {
                        Ok(())
                    } else {
                        path.segments[depth + 1]
                            .resolved_id
                            .set(PathSegmentResolution::Err)
                            .unwrap();
                        Err(ResolveError::PathResolutionFailed {
                            path: Box::new(path.clone()),
                        })
                    }
                }
                Err(e) => {
                    segment.resolved_id.set(PathSegmentResolution::Err).unwrap();
                    Err(e)
                }
            }
        }
        Some(child_ref) => {
            let def_id_kind = ext_child_ref_to_def_id_kind(&child_ref);
            let vis_err = trait_ctx.check_visible(child_ref.vis, segment, def_id_kind.clone());
            segment
                .resolved_id
                .set(PathSegmentResolution::Ok(def_id_kind))
                .unwrap();

            let result = if path.segments.len() == depth + 1 {
                Ok(())
            } else {
                // assoc アイテムの先をさらに辿ることは現時点でサポートしない
                path.segments[depth + 1]
                    .resolved_id
                    .set(PathSegmentResolution::Err)
                    .unwrap();
                Err(ResolveError::PathResolutionFailed {
                    path: Box::new(path.clone()),
                })
            };
            with_visibility_error(result, vis_err)
        }
    }
}

/// `ExternalChildRef` を `DefIdKind` に変換する。
/// 外部モジュール (`Mod`) は `ModId::new_ext` でエンコードした `DefIdKind::Mod` として記録する。
pub(crate) fn ext_child_ref_to_def_id_kind(child_ref: &ExternalChildRef) -> DefIdKind {
    match child_ref.kind {
        ExternalChildKind::Ty => DefIdKind::Ty(child_ref.as_ty_def_id()),
        ExternalChildKind::Val => DefIdKind::Val(child_ref.as_val_def_id()),
        ExternalChildKind::Variant => DefIdKind::Variant(child_ref.as_variant_def_id()),
        ExternalChildKind::Trait => DefIdKind::Trait(child_ref.as_trait_def_id()),
        ExternalChildKind::Mod => {
            DefIdKind::Mod(ModId::new_ext(child_ref.pkg_id.value(), child_ref.sym_idx))
        }
    }
}

/// 自パッケージの trait の関連型の宣言 (名前解決で射影を解くための表)。
#[derive(Debug, Clone, Default)]
pub(crate) struct TraitAssocTys {
    /// trait のジェネリック引数の数。
    pub(crate) genarg_count: usize,
    /// 宣言順の (名前, 制限の trait)。
    pub(crate) decls: Vec<(InternedIdent, Vec<TraitDefId>)>,
}
