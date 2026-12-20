use biwac_span::Span;

use crate::Path;

// NOTE:
// 以下のTypDeclなどはいずれも、
// 変数などの型の宣言を表す(決してユーザ定義型そのものの定義を表すものではない)。
// 型推論において、
// 型Tは、型変数?Xであるか、型名Nであるかだが、
// 任意の型名Nは多相パラメータ<>を持つと考える。
// T = ?X
//   | N<T1, ..., Tn>
// しかし、このパースの段階においては
// パラメータを持つのはユーザ定義型のみであるとわかっているので、
// `struct DefTyp`のみ`genargs`を持つ

/// Type declaration, especially for variable declataion.
/// Variables often do not have explicit type representation.
/// If not, we mark as `Any` and must inter its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypDecl {
    Any,
    Typ(TypRepr),
}

/// Representation of type.
/// fn foo[T](idx: Uint, vec: Vec[T]) -> T? { let b: Bool = FALSE; ... }
///                ^^^^       ^^^^^^     ^^          ^^^^
///                |          |          |           |
/// All of them are representation of types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypRepr {
    pub val: TypReprVal,
    pub span: Span,
}

impl TypRepr {
    pub fn new_def_typ(path: Path, genargs: Option<Vec<TypRepr>>) -> Self {
        TypRepr {
            span: if let Some(genargs) = &genargs
                && !genargs.is_empty()
            {
                Span::merge(&path.span(), &genargs.last().unwrap().span)
            } else {
                path.span()
            },
            val: TypReprVal::Defined(DefTyp {
                path,
                genargs,
                proj_traits: std::cell::OnceCell::new(),
            }),
        }
    }
}

/// RetTypRepr は関数の戻り値の表明子
/// 無い場合、つまり Void の場合、
/// その位置を示すspanのみ持つ
///  ```biwa
///  fn foo() -> Int { ... }
///              ^^^
///  fn bar() { ... }
///          ^
///  ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetTypRepr {
    Typ(TypRepr),
    Void(Span),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypReprVal {
    Primitive(PrimTyp),

    // NOTE:
    // `T`のようなジェネリクス型も、
    // Path が1つの <identifier> のみのDefTypとしてパースされる
    // (パース時にはその意味論は決定できない)
    Defined(DefTyp),

    // `Self` type in impl-block.
    SelfTyp,

    /// `Self::Item` (関連型の射影)。
    SelfProj(SelfProjTyp),

    /// 関数型 `fn(A, B) -> C` / `fn(A)` (戻り値が Void)。
    ///
    /// 型の中に量化子は持てない (`fn[T](T) -> T` は書けない)。
    /// 多相性は rank 1 に限るためである (`docs/function-as-the-first-class-type.md`)。
    Fn(FnTyp),

    /// trait object `dyn Trait` / `dyn Trait[A]` (`docs/trait-object.md`)。
    Dyn(DynTyp),
}

/// trait object の型 `dyn Path[Args]`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynTyp {
    /// trait の名前。
    pub path: Path,
    /// trait のジェネリック引数。
    pub genargs: Option<Vec<TypRepr>>,
}

/// 関数型 `fn(A, B) -> C`。`rty` が `None` なら戻り値は Void。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnTyp {
    pub args: Vec<TypRepr>,
    pub rty: Option<Box<TypRepr>>,
    /// 最後の引数が可変長引数か (`fn(Int, String...) -> R`)。
    pub variadic: bool,
}

/// Primitive(built-in) types like `Int`, `Uint`, `Float`, `Bool` ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrimTyp {
    Uint,
    Int,
    Float,
    Bool,
    // String,
}

/// User-defined types such as `struct Foo`, `enum Bar`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefTyp {
    pub path: Path,
    pub genargs: Option<Vec<TypRepr>>,
    /// 関連型の射影 (`T::Item`、`T::Iter::Item`) なら、先頭の後ろの各セグメントの関連型を宣言している
    /// trait と、その中での関連型の位置 (宣言順)。
    ///
    /// パースの時点では `T::Item` とモジュールのパス (`std::Foo`) を区別できないので、
    /// 名前解決が先頭をジェネリック引数と解決したときに埋める。
    pub proj_traits: std::cell::OnceCell<Vec<(biwac_span::TraitDefId, u32)>>,
}

/// `Self::Item`、`Self::Iter::Item` (trait の宣言・trait impl の中の関連型の射影)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfProjTyp {
    /// `Self` の後ろの関連型の名前。1 つ以上。
    pub names: Vec<crate::Ident>,
    /// 各名前の関連型を宣言している trait と、その中での位置。名前解決が埋める。
    pub traits: std::cell::OnceCell<Vec<(biwac_span::TraitDefId, u32)>>,
}

/// Generic argument like `T`
#[derive(Debug, Clone)]
pub struct GenArg {
    pub id: String,
}
