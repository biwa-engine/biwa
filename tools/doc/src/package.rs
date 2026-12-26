//! パッケージを読む: `biwa-package.json`、モジュールの木 (`mod` 宣言をたどる)、宣言の一覧。
//!
//! v1 は CST だけを見る (コンパイラの名前解決は使わない)。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use biwa_lsp_lexer::SyntaxKind;
use biwa_lsp_parser::language::{SyntaxNode, SyntaxToken};

use crate::Warning;
use crate::model::Visibility;
use crate::source::SourceFile;

pub type FileIdx = usize;
pub type ModIdx = usize;
pub type DefIdx = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Module(ModIdx),
    Struct,
    Enum,
    Trait,
    TypeAlias,
    Function,
}

/// モジュールの直下の宣言 (名前を持つもの)。
pub struct Def {
    pub kind: DefKind,
    pub name: String,
    pub vis: Visibility,
    /// 宣言のあるモジュール。ルートモジュールは自分自身。
    pub parent: ModIdx,
    pub file: FileIdx,
    /// 宣言のノード (`mod` なら `ModDecl`、ルートモジュールなら無い)。
    pub node: Option<SyntaxNode>,
}

pub struct Module {
    pub def: DefIdx,
    /// パッケージのルートからのモジュールの名前の並び (ルートは空)。
    pub path: Vec<String>,
    pub file: FileIdx,
    pub parent: Option<ModIdx>,
    /// 直下の宣言 (子モジュールを含む)。
    pub items: Vec<DefIdx>,
    pub imports: Vec<Import>,
    pub impls: Vec<SyntaxNode>,
}

/// パスの区切り 1 つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Package,
    Super,
    SelfType,
    Name(String),
}

impl Seg {
    pub fn text(&self) -> &str {
        match self {
            Self::Package => "package",
            Self::Super => "super",
            Self::SelfType => "Self",
            Self::Name(n) => n,
        }
    }
}

pub fn render_path(segs: &[Seg]) -> String {
    segs.iter().map(Seg::text).collect::<Vec<_>>().join("::")
}

pub struct Import {
    pub vis: Visibility,
    /// glob なら `*` の手前まで。
    pub path: Vec<Seg>,
    pub glob: bool,
    /// このモジュールで見える名前 (`as` の名前か、パスの最後)。glob なら無い。
    pub name: Option<String>,
    pub node: SyntaxNode,
    pub file: FileIdx,
}

pub struct Pkg {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// 依存パッケージの名前と、書かれた版。
    pub deps: BTreeMap<String, serde_json::Value>,
    pub files: Vec<SourceFile>,
    pub modules: Vec<Module>,
    pub defs: Vec<Def>,
}

impl Pkg {
    pub fn root(&self) -> ModIdx {
        0
    }
}

/// パッケージのディレクトリ (`biwa-package.json` のある所) から読む。
pub fn load(root_dir: &Path, warnings: &mut Vec<Warning>) -> Result<Pkg, String> {
    let meta_path = root_dir.join(biwac_base::METADATA_FILE_NAME);
    let meta_text =
        std::fs::read_to_string(&meta_path).map_err(|e| format!("{}: {e}", meta_path.display()))?;
    let meta: serde_json::Value =
        serde_json::from_str(&meta_text).map_err(|e| format!("{}: {e}", meta_path.display()))?;
    let field = |k: &str| meta.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let name = field("name").ok_or_else(|| format!("{}: no `name`", meta_path.display()))?;
    let version = field("version").unwrap_or_default();
    let description = field("description").filter(|d| !d.is_empty());
    let mut deps = BTreeMap::new();
    if let Some(list) = meta.get("dependencies").and_then(|d| d.as_array()) {
        for d in list {
            if let Some(n) = d.get("name").and_then(|n| n.as_str()) {
                deps.insert(
                    n.to_string(),
                    d.get("version").cloned().unwrap_or(serde_json::Value::Null),
                );
            }
        }
    }

    let src = root_dir.join("src");
    let lib = src.join("lib.biwa");
    let main = src.join("main.biwa");
    let root_file = match (lib.is_file(), main.is_file()) {
        (true, false) => lib,
        (false, true) => main,
        (true, true) => {
            return Err(format!(
                "{}: both lib.biwa and main.biwa exist",
                src.display()
            ));
        }
        (false, false) => {
            return Err(format!(
                "{}: neither lib.biwa nor main.biwa exists",
                src.display()
            ));
        }
    };

    let mut pkg = Pkg {
        name,
        version,
        description,
        deps,
        files: Vec::new(),
        modules: Vec::new(),
        defs: Vec::new(),
    };
    let mut loader = Loader {
        pkg: &mut pkg,
        root_dir,
        warnings,
    };
    loader.load_module(&root_file, Vec::new(), None, None)?;
    Ok(pkg)
}

struct Loader<'a> {
    pkg: &'a mut Pkg,
    root_dir: &'a Path,
    warnings: &'a mut Vec<Warning>,
}

impl Loader<'_> {
    /// モジュール 1 つ (とその子) を読む。`decl` は親の `mod` 宣言 (def の番号)。
    fn load_module(
        &mut self,
        file_path: &Path,
        path: Vec<String>,
        parent: Option<ModIdx>,
        decl: Option<DefIdx>,
    ) -> Result<ModIdx, String> {
        let text = std::fs::read_to_string(file_path)
            .map_err(|e| format!("{}: {e}", file_path.display()))?;
        let rel = file_path
            .strip_prefix(self.root_dir)
            .unwrap_or(file_path)
            .to_string_lossy()
            .replace('\\', "/");
        let file = self.pkg.files.len();
        self.pkg
            .files
            .push(SourceFile::parse(rel, text, self.warnings));
        let m = self.pkg.modules.len();
        let def = match decl {
            Some(d) => d,
            None => {
                self.pkg.defs.push(Def {
                    kind: DefKind::Module(m),
                    name: self.pkg.name.clone(),
                    vis: Visibility::Public,
                    parent: m,
                    file,
                    node: None,
                });
                self.pkg.defs.len() - 1
            }
        };
        if let DefKind::Module(ref mut slot) = self.pkg.defs[def].kind {
            *slot = m;
        }
        self.pkg.modules.push(Module {
            def,
            path: path.clone(),
            file,
            parent,
            items: Vec::new(),
            imports: Vec::new(),
            impls: Vec::new(),
        });

        let root = self.pkg.files[file].root.clone();
        for node in root.children() {
            let kind = match node.kind() {
                SyntaxKind::FunctionDef => DefKind::Function,
                SyntaxKind::StructDef => DefKind::Struct,
                SyntaxKind::EnumDef => DefKind::Enum,
                SyntaxKind::TraitDef => DefKind::Trait,
                SyntaxKind::TypeAliasDef => DefKind::TypeAlias,
                SyntaxKind::ImplBlock => {
                    self.pkg.modules[m].impls.push(node);
                    continue;
                }
                SyntaxKind::ImportDecl => {
                    if let Some(i) = parse_import(&node, file) {
                        self.pkg.modules[m].imports.push(i);
                    }
                    continue;
                }
                SyntaxKind::ModDecl => {
                    self.load_child(&node, m, file, &path)?;
                    continue;
                }
                _ => continue,
            };
            let Some(name) = name_token(&node) else {
                continue;
            };
            self.pkg.defs.push(Def {
                kind,
                name: name.text().to_string(),
                vis: visibility_of(&node),
                parent: m,
                file,
                node: Some(node),
            });
            let d = self.pkg.defs.len() - 1;
            self.pkg.modules[m].items.push(d);
        }
        Ok(m)
    }

    fn load_child(
        &mut self,
        node: &SyntaxNode,
        m: ModIdx,
        file: FileIdx,
        path: &[String],
    ) -> Result<(), String> {
        let Some(name) = name_token(node) else {
            return Ok(());
        };
        let name = name.text().to_string();
        let mut child_path = path.to_vec();
        child_path.push(name.clone());
        let mut fs_path: PathBuf = self.root_dir.join("src");
        for seg in &child_path {
            fs_path.push(seg);
        }
        fs_path.set_extension("biwa");
        if !fs_path.is_file() {
            let f = &self.pkg.files[file];
            self.warnings.push(f.warning_at(
                usize::from(node.text_range().start()),
                format!("module file `{}` not found", fs_path.display()),
            ));
            return Ok(());
        }
        self.pkg.defs.push(Def {
            kind: DefKind::Module(usize::MAX),
            name,
            vis: visibility_of(node),
            parent: m,
            file,
            node: Some(node.clone()),
        });
        let d = self.pkg.defs.len() - 1;
        self.pkg.modules[m].items.push(d);
        self.load_module(&fs_path, child_path, Some(m), Some(d))?;
        Ok(())
    }
}

/// 宣言の名前 (直下の最初の識別子)。
pub fn name_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == SyntaxKind::Ident)
}

/// 直下の `Visibility` ノードの可視性。無ければ private。
pub fn visibility_of(node: &SyntaxNode) -> Visibility {
    match node.children().find(|c| c.kind() == SyntaxKind::Visibility) {
        Some(v) => parse_visibility(&v),
        None => Visibility::Private,
    }
}

pub fn parse_visibility(v: &SyntaxNode) -> Visibility {
    let kinds: Vec<SyntaxKind> = v
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .map(|t| t.kind())
        .collect();
    if kinds.contains(&SyntaxKind::KwPackage) {
        Visibility::Package
    } else if kinds.contains(&SyntaxKind::KwSuper) {
        Visibility::Super
    } else {
        Visibility::Public
    }
}

/// `IdentPath` ノードを区切りの並びにする。2 つ目は `::*` で終わるか。
pub fn parse_path(node: &SyntaxNode) -> (Vec<Seg>, bool) {
    let mut segs = Vec::new();
    let mut glob = false;
    for t in node.children_with_tokens().filter_map(|e| e.into_token()) {
        match t.kind() {
            SyntaxKind::KwPackage => segs.push(Seg::Package),
            SyntaxKind::KwSuper => segs.push(Seg::Super),
            SyntaxKind::KwSelfType => segs.push(Seg::SelfType),
            SyntaxKind::KwSelf => segs.push(Seg::Name("self".to_string())),
            SyntaxKind::Ident => segs.push(Seg::Name(t.text().to_string())),
            SyntaxKind::Star => glob = true,
            _ => {}
        }
    }
    (segs, glob)
}

fn parse_import(node: &SyntaxNode, file: FileIdx) -> Option<Import> {
    let path_node = node
        .children()
        .find(|c| c.kind() == SyntaxKind::IdentPath)?;
    let (path, glob) = parse_path(&path_node);
    // `as` の後ろの識別子。
    let mut after_as = false;
    let mut alias = None;
    for t in node.children_with_tokens().filter_map(|e| e.into_token()) {
        match t.kind() {
            SyntaxKind::KwAs => after_as = true,
            SyntaxKind::Ident if after_as => alias = Some(t.text().to_string()),
            _ => {}
        }
    }
    let name = if glob {
        None
    } else {
        alias.or_else(|| path.last().map(|s| s.text().to_string()))
    };
    Some(Import {
        vis: visibility_of(node),
        path,
        glob,
        name,
        node: node.clone(),
        file,
    })
}
