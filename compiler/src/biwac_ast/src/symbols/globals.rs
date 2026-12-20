use std::cell::OnceCell;

use biwac_span::{
    GenDefId, ImplId, LocalGenDefId, Span, TraitAssocDefId, TraitDefId, TyDefId, ValDefId, VarId,
    VariantDefId,
};

use crate::{Attrs, Exprs, Ident, NovelStmt, Path, RetTypRepr, Stmt, TypRepr, VarDecl};

#[derive(Debug, Clone)]
pub struct GenArgDeclItem<I> {
    pub id: Ident,
    pub def_id: OnceCell<I>,
    /// `[T: A && B[Int]]` の制限。無ければ空。
    ///
    /// trait は型ではないが、書かれ方は型とまったく同じ
    /// (パスとジェネリック引数) なので [`TypRepr`] で受ける。
    /// trait であることの検査は名前解決が行う。
    pub bounds: Vec<TypRepr>,
}

#[derive(Debug, Clone)]
pub struct GenArgsDecl<I> {
    pub genargs: Vec<GenArgDeclItem<I>>,
    pub span: Span,
}

/// 可視性。
///
/// 何も書かなければ `Private` (定義したモジュールとその子孫から見える)。
/// 書ける場所・書けない場所はパーサが決める
/// (enum の variant とそのフィールド、trait の項目、trait impl の項目には書けない)。
/// 今はまだ構文として受理するだけで、検査には使っていない
/// (`docs/symbol-visibility-impl-status.md`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visibility {
    /// 何も書かない。
    Private,
    /// `pub(super)`: 親モジュールとその子孫から見える。
    Super(Span),
    /// `pub(package)`: このパッケージの中から見える。
    Package(Span),
    /// `pub`: 祖先が許す範囲で、どこからでも見える。
    Public(Span),
}

impl Visibility {
    /// 書かれた可視性の span。`Private` (何も書かない) なら `None`。
    pub fn span(&self) -> Option<&Span> {
        match self {
            Self::Private => None,
            Self::Super(span) | Self::Package(span) | Self::Public(span) => Some(span),
        }
    }
}

//  子モジュールの宣言
//  ```biwa
//  mod foo;
//  pub mod bar;
//  ```
//
//  `foo` の実体は、このモジュールのディレクトリにある `foo.biwa` である
//  (ルートモジュールなら `src/foo.biwa`、`src/a.biwa` なら `src/a/foo.biwa`)。
//  宣言とファイルの対応はパッケージローダーが確かめる。
#[derive(Debug, Clone)]
pub struct ModDecl {
    pub vis: Visibility,
    pub id: Ident,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<TyDefId>,
    pub members: Vec<StructMemberDecl>,
    pub genargs: Option<GenArgsDecl<GenDefId>>,
    pub attrs: Attrs,
}

/// struct のメンバ。`pub name: String` など。
#[derive(Debug, Clone)]
pub struct StructMemberDecl {
    pub vis: Visibility,
    pub id: Ident,
    pub typ: TypRepr,
}

//  enum
//  ```
//  enum Color {
//    Red,
//    Rgb(Int, Int, Int),
//    Named { name: String, alpha: Int },
//  }
//  ```
#[derive(Debug, Clone)]
pub struct EnumDef {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<TyDefId>,
    /// 宣言順。添字がそのままタグの値になるので、並べ替えてはならない。
    pub variants: Vec<VariantDecl>,
    pub genargs: Option<GenArgsDecl<GenDefId>>,
    pub attrs: Attrs,
}

#[derive(Debug, Clone)]
pub struct VariantDecl {
    pub id: Ident,
    pub def_id: OnceCell<VariantDefId>,
    pub fields: VariantFieldsDecl,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum VariantFieldsDecl {
    /// `Red`
    Unit,
    /// `Rgb(Int, Int, Int)`
    ///
    /// 名前は `_0`, `_1` に正規化してある。
    /// 名前を持つ形に揃えておけば、MIR も backend も struct と同じ経路を通れる。
    /// interner を持っているのはパーサだけなので、そこで付ける。
    Tuple(Vec<(Ident, TypRepr)>),
    /// `Named { name: String }`
    Struct(Vec<(Ident, TypRepr)>),
}

impl VariantFieldsDecl {
    pub fn shape(&self) -> VariantShape {
        match self {
            Self::Unit => VariantShape::Unit,
            Self::Tuple(_) => VariantShape::Tuple,
            Self::Struct(_) => VariantShape::Struct,
        }
    }
}

/// バリアントの書き方。
///
/// 宣言と、構築・パターンの書き方が一致しているかの検査にだけ使う。
/// 型としての意味は持たない (フィールドはどの形でも名前を持つ形に正規化される)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariantShape {
    Unit,
    Tuple,
    Struct,
}

impl std::fmt::Display for VariantShape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unit => "unit",
            Self::Tuple => "tuple",
            Self::Struct => "struct",
        })
    }
}

//  type alias
//  ```
//  type Foo[T] = Bar[T, Int];
//       ^^^
//       |  ^^^ genargs
//       ident
//  ```
#[derive(Debug, Clone)]
pub struct TypeAlias {
    pub vis: Visibility,
    pub ident: Ident,
    pub def_id: OnceCell<TyDefId>,
    pub genargs: Option<GenArgsDecl<GenDefId>>,
    pub right: TypRepr,
    pub attrs: Attrs,
}

//  native type alias
//  ```
//  type Foo[T] = {{
//      native type implementation
//  }};
//  ```
#[derive(Debug, Clone)]
pub struct NativeTypeAlias {
    pub vis: Visibility,
    pub ident: Ident,
    pub def_id: OnceCell<TyDefId>,
    pub genargs: Option<GenArgsDecl<GenDefId>>,
    pub native: String,
    pub native_span: Span,
    pub attrs: Attrs,
}

#[derive(Debug)]
pub enum Globals {
    Import(ImportDecl),
    Mod(ModDecl),
    FnDef(FnDef),
    VarDecl(VarDecl),
    TypeDef(TypeDef),
    TraitDef(TraitDef),
    ImplBlock(ImplBlock),
    NativeFnDef(NativeFnDef),
    NativeCode(NativeCode),
    NovelScene(NovelScene),
}

//  import
//  ```biwa
//  import a::b;          // `b` を import する
//  pub import a::b;      // `b` を re-export する (可視性は `b` の可視性を超えられない)
//  import a::*;          // `a` の見える子をすべて import する (glob)
//  pub import a::*;      // glob の re-export (各々を元の可視性との狭い方で)
//  ```
//  `docs/useful-import-patterns-impl-status.md`
#[derive(Debug, Clone)]
pub struct ImportDecl {
    /// 何も書かなければ `Private` (ただの import)。書けば re-export になる。
    pub vis: Visibility,
    /// glob (`*`) なら、`path` は `*` の手前まで (`super::*` ならセグメントの無いパス)。
    pub path: Path,
    pub glob: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FnDef {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<ValDefId>,
    pub args: ArgDeclList,
    pub stmts: Vec<Stmt>,
    pub expr: Option<Exprs>,
    pub rtype: RetTypRepr,
    pub span: Span,
    pub attrs: Attrs,
    pub genargs: Option<GenArgsDecl<LocalGenDefId>>,
}

#[derive(Debug, Clone)]
pub struct NativeFnDef {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<ValDefId>,
    pub args: ArgDeclList,
    pub rtype: RetTypRepr,
    pub native: String,
    pub native_span: Span,
    pub span: Span,
    pub attrs: Attrs,
    pub genargs: Option<GenArgsDecl<LocalGenDefId>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgDecl {
    pub typ: TypRepr,
    pub id: Ident,
    pub span: Span,
    pub var_id: OnceCell<VarId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgDeclList {
    pub args: Vec<ArgDecl>,
    /// 最後の引数が可変長引数 (`xs: T...`) なら、その `...` の位置。
    pub variadic: Option<Span>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodArgDeclList {
    pub self_span: Span,
    pub args: Vec<ArgDecl>,
    /// 最後の引数が可変長引数 (`xs: T...`) なら、その `...` の位置。
    pub variadic: Option<Span>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct MethodDef {
    pub vis: Visibility,
    pub def_id: OnceCell<ValDefId>,
    pub id: Ident,
    pub args: MethodArgDeclList, // 第一引数がselfであるのは自明なので含まない
    pub stmts: Vec<Stmt>,
    pub expr: Option<Exprs>,
    pub rtype: RetTypRepr,
    pub span: Span,
    pub attrs: Attrs,
    pub genargs: Option<GenArgsDecl<LocalGenDefId>>,
}

#[derive(Debug, Clone)]
pub struct NativeMethodDef {
    pub vis: Visibility,
    pub def_id: OnceCell<ValDefId>,
    pub id: Ident,
    pub args: MethodArgDeclList, // 第一引数がselfであるのは自明なので含まない
    pub rtype: RetTypRepr,
    pub native: String,
    pub native_span: Span,
    pub span: Span,
    pub attrs: Attrs,
    pub genargs: Option<GenArgsDecl<LocalGenDefId>>,
}

#[derive(Debug, Clone)]
pub struct ImplBlock {
    pub impl_id: OnceCell<ImplId>,
    pub assoc_fns: Vec<FnDef>,
    pub methods: Vec<MethodDef>,
    pub native_assoc_fns: Vec<NativeFnDef>,
    pub native_methods: Vec<NativeMethodDef>,
    pub genargs_decl: Option<GenArgsDecl<LocalGenDefId>>,
    pub self_typ: TypRepr,
    /// `impl[T] Foo[T]: Bar[T, Int]` の `Bar[T, Int]`。
    /// trait を実装しない普通の impl なら `None`。
    pub trait_typ: Option<TypRepr>,
    /// 関連型の定義 (`type Iter = VecIterator[T];`)。trait impl の中にだけ書ける。
    pub assoc_tys: Vec<ImplAssocTyDef>,
    pub span: Span,
}

//  trait 宣言
//  ```biwa
//  trait Gyao {
//    fn gyao(self) -> Gyoe;
//
//    fn guee(aaa: Aaa) -> Self;
//  }
//  ```
//
//  項目は本体を持たない。`;` で終わる。
#[derive(Debug, Clone)]
pub struct TraitDef {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<TraitDefId>,
    /// `Self` を表す暗黙のジェネリック引数。
    ///
    /// trait の宣言の中では `Self` はまだ何の型でもないので、
    /// ジェネリック引数として扱っておく。
    /// 名前解決 (`TraitDefResolveCtx`) が採番する。
    pub self_gen: OnceCell<GenDefId>,
    /// 宣言順。添字がそのまま `TraitAssocOwner::index` になるので
    /// 並べ替えてはならない。
    pub items: Vec<TraitItemDecl>,
    /// 関連型の宣言 (`type Item;`、`type Iter: Iterator;`)。宣言順。
    pub assoc_tys: Vec<TraitAssocTyDecl>,
    pub genargs: Option<GenArgsDecl<GenDefId>>,
    pub attrs: Attrs,
    pub span: Span,
}

/// trait の関連型の宣言 `type Name: Bound && Bound;`。
#[derive(Debug, Clone)]
pub struct TraitAssocTyDecl {
    pub id: Ident,
    /// 関連型が満たすべき制限。書き方はジェネリック引数の制限と同じ (`&&` 区切り)。
    pub bounds: Vec<TypRepr>,
    pub span: Span,
}

/// trait impl の関連型の定義 `type Name = Type;`。
#[derive(Debug, Clone)]
pub struct ImplAssocTyDef {
    pub id: Ident,
    pub typ: TypRepr,
    /// trait の中での関連型の位置 (宣言順)。名前解決が埋める。
    pub index: OnceCell<u32>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TraitItemDecl {
    pub id: Ident,
    pub def_id: OnceCell<TraitAssocDefId>,
    pub args: TraitItemArgs,
    pub rtype: RetTypRepr,
    pub genargs: Option<GenArgsDecl<LocalGenDefId>>,
    pub attrs: Attrs,
    pub span: Span,
}

/// trait の項目が取る引数。
///
/// `self` を取るならメソッド形式、取らないなら関連関数形式である。
/// どちらであるかは実装側と一致していなければならない。
#[derive(Debug, Clone)]
pub enum TraitItemArgs {
    /// `fn guee(aaa: Aaa) -> Self;`
    Assoc(ArgDeclList),
    /// `fn gyao(self) -> Gyoe;`
    Method(MethodArgDeclList),
}

#[derive(Debug, Clone)]
pub enum TypeDef {
    Struct(StructDef),
    Enum(EnumDef),
    TypeAlias(TypeAlias),
    NativeTypeAlias(NativeTypeAlias),
}

/// NativeCode
/// 以下のようにネイティブコードを直接書きたく、
/// かつそれが他のbiwaコード自体からは名前で参照されないようなもの
/// の場合に使われる
/// 元々のネイティブコードにおいて順序がどうなるべきか、
/// biwaのレベルではわからないため、
/// 必ずファイルの先頭に展開されることを保証する
/// つまりimportなどに使用できることになる
/// 逆にネイティブコードにおいて他のシンボルとの順序関係が重視されるものに関しては
/// そもそもこの NativeCode 方式を使うべきでないし、
/// 型や関数のnative実装はサポートされているためそれで事足りるはずである
///  ```biwa
///  [[native(arch="arch_name")]]
///  {{
///      ...
///  }}
///  ```
#[derive(Debug, Clone)]
pub struct NativeCode {
    pub native: String,
    pub native_span: Span,
    pub attrs: Attrs,
}

// biwa言語がノベルゲーム記述用言語であるための
// 最も特徴的な機能として scene がある。
// scene 内では、
// - 直接記述したテキストがメッセージウィンドウに出力され、
// - プレフィックスに続いて通常のsyntaxに近いコードの制御命令が使える
//
//  ```biwa
//  scene scene1(game: MyGame) -> MyGame {{
//      Hello!
//      #foo()
//      #if cond {
//          By the way...
//      }
//  }}
//  ```
// novel scene は通常のASTにおける 文 <statement>
// の列と同様であり、
// これはパース段階で変換できる
#[derive(Debug, Clone)]
pub struct NovelScene {
    pub vis: Visibility,
    pub id: Ident,
    pub def_id: OnceCell<ValDefId>,
    pub args: ArgDeclList,
    pub rtype: RetTypRepr,
    pub stmts: Vec<NovelStmt>,
    pub span: Span,
    pub attrs: Attrs,
    /// `scene a = b --> c;` (連結で定義した scene) なら、右辺の scene のパスの列 (`Exprs::Primary(Variable::Path)`)。
    /// このとき `args`・`stmts` は空で、`rtype` は Void。本体を持たず、使う位置で連結に展開される (`biwac_scene`)。
    pub chain: Option<Vec<Exprs>>,
}
