//! biwadoc の出力 (JSON) の形。仕様は `docs/biwadoc.md`。
//!
//! rustdoc の JSON (`rustdoc-types`) にならい、パッケージの全項目を平たい `index` に持ち、
//! 木はモジュールの `items` で表す。デザインの情報は持たない。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// JSON の形の版。形を変えたら上げる。
pub const FORMAT_VERSION: u32 = 1;

/// 項目の Id。パッケージ名から始まる完全パス (`std::option::Option::unwrap`)。
pub type Id = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Package {
    pub format_version: u32,
    /// `biwa-package.json` の `name` / `version` / `description`。
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// ルートモジュールの Id (= パッケージ名)。
    pub root: Id,
    /// `--private` で、公開されていない項目も含めたか。
    pub includes_private: bool,
    /// すべての項目。
    pub index: BTreeMap<Id, Item>,
    /// 依存パッケージ。Id がその名前で始まる参照は、そのパッケージの項目を指す。
    pub external_packages: BTreeMap<String, ExternalPackage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalPackage {
    /// `biwa-package.json` の依存に書かれた版 (書かれたままの JSON)。
    pub version: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: Id,
    pub name: String,
    pub kind: ItemKind,
    pub visibility: Visibility,
    /// doc コメントの Markdown (解釈しない)。doc コメントが無ければ無い。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
    /// 属性 (`[[..]]` の中身。`serialize`、`native(arch="wasm")` など)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<String>,
    /// 定義の位置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// 宣言の 1 行 (biwafmt で整えたもの)。`pub fn map[U](self, f: fn(T) -> U) -> Option[U]`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub inner: Inner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Module,
    Struct,
    Enum,
    Variant,
    Field,
    Trait,
    TypeAlias,
    Function,
    AssocType,
}

impl ItemKind {
    /// Markdown のファイル名の前に付ける種類 (`struct.Foo.md`)。ページを持たない種類は `None`。
    pub fn page_prefix(self) -> Option<&'static str> {
        match self {
            Self::Struct => Some("struct"),
            Self::Enum => Some("enum"),
            Self::Trait => Some("trait"),
            Self::TypeAlias => Some("type"),
            Self::Function => Some("fn"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// `pub`。
    Public,
    /// `pub(package)`。
    Package,
    /// `pub(super)`。
    Super,
    /// 何も書いていない (モジュールの中だけ)。
    Private,
    /// 可視性を書けず、外側と同じになるもの (enum の variant、trait の項目、trait impl の項目)。
    Inherited,
}

impl Visibility {
    /// ソースに書く形 (`pub ` など、後ろに空白を付ける)。
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Public => "pub ",
            Self::Package => "pub(package) ",
            Self::Super => "pub(super) ",
            Self::Private | Self::Inherited => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// パッケージのルートからの相対パス (`src/option.biwa`)。区切りは `/`。
    pub file: String,
    /// 1 から数える。
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Inner {
    Module(Module),
    Struct(Struct),
    Enum(Enum),
    Variant(Variant),
    Field(Field),
    Trait(Trait),
    TypeAlias(TypeAlias),
    Function(Function),
    AssocType(AssocType),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    /// このモジュールに載る項目 (子モジュールと、展開した re-export を含む)。
    pub items: Vec<Id>,
    /// 展開しなかった re-export (`pub import ..;`)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reexports: Vec<Reexport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reexport {
    /// このモジュールで見える名前。glob なら無い。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 書かれたパス (`driver::Scene`、glob なら `prelude::*` の `prelude`)。
    pub path: String,
    /// 指す先の Id。わからなければ無い。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Id>,
    pub glob: bool,
    pub visibility: Visibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Struct {
    pub generics: Vec<Generic>,
    /// フィールドの Id。
    pub fields: Vec<Id>,
    pub impls: Vec<Impl>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Enum {
    pub generics: Vec<Generic>,
    pub variants: Vec<Id>,
    pub impls: Vec<Impl>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Variant {
    /// `A`
    Unit,
    /// `B(Int, String)`
    Tuple { types: Vec<Type> },
    /// `C { name: String }`。フィールドの Id。
    Struct { fields: Vec<Id> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    #[serde(rename = "type")]
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trait {
    pub generics: Vec<Generic>,
    /// 関数と関連型の Id。
    pub items: Vec<Id>,
    /// この trait を実装している impl。
    pub implementors: Vec<Impl>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeAlias {
    pub generics: Vec<Generic>,
    /// 右辺の型。native の型 (`= {{ .. }}`) なら無い。
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<Type>,
    pub native: bool,
    pub impls: Vec<Impl>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Function {
    pub generics: Vec<Generic>,
    /// `self` を取るか (メソッドの形)。
    pub has_self: bool,
    pub params: Vec<Param>,
    /// 戻り値の型。省略 (void) なら無い。
    #[serde(rename = "return", default, skip_serializing_if = "Option::is_none")]
    pub ret: Option<Type>,
    /// 本体が native 実装 (`{{ .. }}`) か。
    pub native: bool,
    /// 本体を持たない宣言 (trait の関数) か。
    pub declaration: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    /// 可変長引数 (`xs: T...`) か。
    pub variadic: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssocType {
    /// trait の宣言の境界 (`type Item: A && B;`)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<Type>,
    /// impl の定義の右辺 (`type Item = Int;`)。
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<Type>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Generic {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<Type>,
}

/// impl ブロック。独立した項目にはせず、型の `impls` と trait の `implementors` に入れる。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Impl {
    pub generics: Vec<Generic>,
    /// trait impl の trait。inherent impl なら無い。
    #[serde(rename = "trait", default, skip_serializing_if = "Option::is_none")]
    pub trait_: Option<Type>,
    #[serde(rename = "for")]
    pub for_: Type,
    /// 関数と関連型の Id。
    pub items: Vec<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// 型。文字列でなく構造で持つ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Type {
    /// `Int` / `Uint` / `Float` / `Bool`。
    Primitive { name: String },
    /// 型引数 (`T`)。
    Generic { name: String },
    /// `Self`。
    #[serde(rename = "self")]
    SelfType,
    /// パスで書いた型 (`Option[T]`)。`id` は指す項目 (わからなければ無い)。
    Path {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<Type>,
    },
    /// trait object (`dyn Trait[A]`)。
    Dyn {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<Type>,
    },
    /// 関数型 (`fn(A, B...) -> C`)。
    Fn {
        params: Vec<Type>,
        variadic: bool,
        #[serde(rename = "return", default, skip_serializing_if = "Option::is_none")]
        ret: Option<Box<Type>>,
    },
}

impl Type {
    /// ソースに書く形。
    pub fn render(&self) -> String {
        fn args(a: &[Type]) -> String {
            if a.is_empty() {
                String::new()
            } else {
                let inner: Vec<String> = a.iter().map(Type::render).collect();
                format!("[{}]", inner.join(", "))
            }
        }
        match self {
            Self::Primitive { name } | Self::Generic { name } => name.clone(),
            Self::SelfType => "Self".to_string(),
            Self::Path { path, args: a, .. } => format!("{path}{}", args(a)),
            Self::Dyn { path, args: a, .. } => format!("dyn {path}{}", args(a)),
            Self::Fn {
                params,
                variadic,
                ret,
            } => {
                let mut ps: Vec<String> = params.iter().map(Type::render).collect();
                if *variadic && let Some(last) = ps.last_mut() {
                    last.push_str("...");
                }
                let mut s = format!("fn({})", ps.join(", "));
                if let Some(r) = ret {
                    s.push_str(" -> ");
                    s.push_str(&r.render());
                }
                s
            }
        }
    }
}

/// 型引数の宣言を書く形 (`[T: A && B, U]`)。無ければ空。
pub fn render_generics(generics: &[Generic]) -> String {
    if generics.is_empty() {
        return String::new();
    }
    let items: Vec<String> = generics
        .iter()
        .map(|g| {
            if g.bounds.is_empty() {
                g.name.clone()
            } else {
                let b: Vec<String> = g.bounds.iter().map(Type::render).collect();
                format!("{}: {}", g.name, b.join(" && "))
            }
        })
        .collect();
    format!("[{}]", items.join(", "))
}

impl Impl {
    /// impl の見出し (`impl[T] Option[T]: Serialize`)。
    pub fn header(&self) -> String {
        let mut s = format!(
            "impl{} {}",
            render_generics(&self.generics),
            self.for_.render()
        );
        if let Some(t) = &self.trait_ {
            s.push_str(": ");
            s.push_str(&t.render());
        }
        s
    }
}
