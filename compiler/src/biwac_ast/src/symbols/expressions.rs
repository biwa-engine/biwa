use std::cell::OnceCell;

use biwac_span::{Span, VarId};

use crate::{Ident, Path, Stmt, VariantShape};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Primary {
    Literal(Literal),
    Variable(Variable),
    MemberAccess(MemberAccess),
    IfExpr(IfExpr),
    Match(MatchExpr),
    Block(BlockExpr),
    /// 呼び出し `<式> ( <引数列> )`。
    ///
    /// 呼び出しの形はこれ 1 つである (`docs/function-as-the-first-class-type-impl-status.md` §7)。
    /// 呼び先が何か (関数・関連関数・メソッド・関数型の値) は構文では決めない。
    ///
    /// - `f(x)`、`Foo::new(x)` — 呼び先はパスの変数
    /// - `x.bar(a)` — 呼び先はメンバアクセス `x.bar`。メソッドかメンバ (関数型) の値かは型推論が決める
    /// - `make()(x)` — 呼び先は任意の式
    Call(CallExpr),
    /// 無名関数 `fn(x, y: Int) -> Int { x + y }`。外側の局所変数は捕捉できない。
    FnLiteral(FnLiteral),
}

impl Primary {
    pub fn span(&self) -> Span {
        match self {
            Self::Literal(l) => l.span(),
            Self::Variable(v) => v.span().clone(),
            Self::MemberAccess(m) => m.span(),
            Self::IfExpr(i) => i.span.clone(),
            Self::Match(m) => m.span.clone(),
            Self::Block(b) => b.span.clone(),
            Self::Call(c) => c.span.clone(),
            Self::FnLiteral(f) => f.span.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variable {
    Path(Path),
    SelfVar(Span),
}

impl Variable {
    pub fn span(&self) -> Span {
        match self {
            Self::Path(path) => path.span(),
            Self::SelfVar(span) => span.clone(),
        }
    }
}

/// 無名関数 (関数リテラル)。
///
/// ```biwa
/// fn(x, y) { x + y }                     // 引数・戻り値の型は推論する
/// fn(x: Int, y: Foo) -> Bar { y.bar(x) } // 注釈も書ける
/// ```
///
/// 型引数は持たない (ジェネリックな無名関数は当面考えない)。
/// 本体から参照できるのは引数と本体の中の変数、それにグローバルな静的なもの (関数など) だけで、
/// 外側の局所変数を参照するとエラーになる (クロージャは未対応)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnLiteral {
    pub args: Vec<FnLiteralArg>,
    /// 最後の引数が可変長引数 (`fn(xs: Int...) { .. }`) なら、その `...` の位置。
    pub variadic: Option<Span>,
    /// `-> T` と書かれた戻り値の型。省略したら推論する (関数型 `fn(A)` の省略は Void だが、こちらは推論)。
    pub rtype: Option<crate::TypRepr>,
    pub stmts: Vec<Stmt>,
    pub expr: Option<Box<Exprs>>,
    pub span: Span,
}

/// 無名関数の引数。型は省略できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnLiteralArg {
    pub id: Ident,
    pub typ: Option<crate::TypRepr>,
    pub var_id: OnceCell<VarId>,
}

/// 呼び出し。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallExpr {
    pub callee: Box<Exprs>,
    pub args: Vec<Exprs>,
    /// 最後の実引数が展開 (`f(xs...)`) なら、その `...` の位置。
    pub spread: Option<Span>,
    pub span: Span,
}

// id . (member | methodcall ) . (member | methodcall) . ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAccess {
    pub left: Box<Exprs>,
    pub member: Ident,
}

impl MemberAccess {
    pub fn span(&self) -> Span {
        Span::merge(&self.left.span(), &self.member.span)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal {
    Integer(IntegerLiteral),
    Float(FloatLiteral),
    String(StringLiteral),
    Bool(BoolLiteral),
    Struct(StructLiteral),
}

impl Literal {
    pub fn span(&self) -> Span {
        match self {
            Self::Integer(i) => i.span.clone(),
            Self::Float(f) => f.span.clone(),
            Self::String(s) => s.span.clone(),
            Self::Bool(b) => b.span.clone(),
            Self::Struct(s) => s.span.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegerLiteral {
    pub val: u64,
    pub span: Span,
}

/// `1.5` のような浮動小数点数のリテラル。
///
/// `Float` は 32bit だが、値は `f64` で持つ。
/// 字句解析が `f64` で読むためで、狭めるのはコード生成の側である
/// (wasm は `f32.const` を出す)。
#[derive(Debug, Clone, PartialEq)]
pub struct FloatLiteral {
    pub val: f64,
    pub span: Span,
}

// AST の式は `Eq` を要求している。
// `f64` は NaN があるので普通は `Eq` にできないが、
// **リテラルとして NaN は書けない** (字句解析が読むのは数字と `.` だけ) ので、
// `PartialEq` は反射的であり `Eq` を名乗ってよい。
impl Eq for FloatLiteral {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoolLiteral {
    pub val: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringLiteral {
    pub val: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructLiteral {
    pub path: Path,
    pub members: Vec<(Ident, Box<Exprs>)>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exprs {
    Primary(Primary),
    Unary(UnaryExpr),
    Binary(BinaryExpr),
    /// 型変換 `<式> as <型>`。
    Cast(CastExpr),
}

impl Exprs {
    pub fn span(&self) -> Span {
        match self {
            Self::Primary(p) => p.span(),
            Self::Unary(u) => u.span.clone(),
            Self::Binary(b) => b.span(),
            Self::Cast(c) => c.span.clone(),
        }
    }
}

/// 型変換 `<式> as <型>`。
///
/// いま書けるのは数値の型 (`Int` / `Uint` / `Float`) どうしの変換だけで、
/// それ以外の組は型推論が弾く。構文としては変換先に型全般を読む
/// (将来、トレイトを実装した値として扱う注釈などにも使うため)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastExpr {
    pub expr: Box<Exprs>,
    pub typ: crate::TypRepr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOperator {
    Add, // +
    Sub, // -
    Mul, // *
    Div, // /
    Mod, // %
    Gt,  // >
    Lt,  // <
    Ge,  // >=
    Le,  // <=
    Eq,  // ==
    Ne,  // !=
    /// `a && b`。短絡評価する (`a` が偽なら `b` を評価しない)。
    And, // &&
    /// `a || b`。短絡評価する (`a` が真なら `b` を評価しない)。
    Or, // ||
    BitAnd, // &
    BitOr, // |
    BitXor, // ^
    /// 左シフト。右辺は左辺と別の整数型でもよく、結果は左辺の型になる。
    Shl, // <<
    /// 右シフト。`Int` は算術シフト、`Uint` は論理シフト。
    Shr, // >>
    /// `a --> b`: scene の連結 (`Scene[S]` を 2 つ取って `Scene[S]` を返す)。
    /// 名前解決の後に `biwac_scene` が lang item `scene_chain` の呼び出しに置き換えるので、
    /// 型推論より後の段には現れない。
    SceneChain, // -->
}

impl BinOperator {
    /// 比較演算子 (`== != < > <= >=`) か。比較は連鎖できない (`a < b < c` はエラー)。
    pub fn is_comparison(&self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Gt | Self::Le | Self::Ge
        )
    }

    /// 複合代入 (`op=`) にできる演算子か。
    pub fn is_compound_assignable(&self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Sub
                | Self::Mul
                | Self::Div
                | Self::Mod
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::Shl
                | Self::Shr
        )
    }
}

impl std::fmt::Display for BinOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Mod => "%",
            Self::Gt => ">",
            Self::Lt => "<",
            Self::Ge => ">=",
            Self::Le => "<=",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::And => "&&",
            Self::Or => "||",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::SceneChain => "-->",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryExpr {
    pub op: BinOperator,
    pub left: Box<Exprs>,
    pub right: Box<Exprs>,
}

impl BinaryExpr {
    pub fn span(&self) -> Span {
        Span::merge(&self.left.span(), &self.right.span())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOperator {
    Neg, // -
    /// 論理否定。`Bool` だけに使える (整数のビット反転には使わない)。
    Not, // !
}

impl std::fmt::Display for UnOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Neg => f.write_str("-"),
            Self::Not => f.write_str("!"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnaryExpr {
    pub op: UnOperator,
    pub right: Box<Exprs>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockExpr {
    pub stmts: Vec<Stmt>,
    pub expr: Box<Exprs>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfExpr {
    pub cond: Box<Exprs>,
    pub then: BlockExpr,
    // pub else_ifs: Vec<(Exprs, BlockExpr)>,
    pub els: BlockExpr,
    pub span: Span,
}

/// `match` の式形。すべてのアームが値を返す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchExpr {
    pub scrutinee: Box<Exprs>,
    pub arms: Vec<MatchExprArm>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchExprArm {
    pub pattern: Pattern,
    pub body: BlockExpr,
    pub span: Span,
}

/// パターン。
///
/// 今回はネストを入れない。バリアントのフィールドに書けるのは
/// 束縛かワイルドカードだけである。
/// これにより照合が「タグの一致 + 1 段の束縛」に閉じ、
/// 決定木を組まずに `SwitchInt` 1 つへ落とせる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    /// `_`
    Wildcard(Span),
    /// 単独の識別子。
    ///
    /// 束縛なのか unit バリアントなのかは構文からは決まらない。
    /// 名前解決が「その名前がバリアントに解決されるか」を見て振り分ける。
    /// rustc と同じ扱いである。
    Ident(IdentPattern),
    /// `Color::Red` / `Color::Rgb(r, g, b)` / `Color::Named { name = n, alpha }`
    Variant(VariantPattern),
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Self::Wildcard(span) => span.clone(),
            Self::Ident(b) => b.path.span(),
            Self::Variant(v) => v.span.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentPattern {
    /// セグメントが 1 つだけのパス。
    /// バリアントに解決された場合は `resolved_id` に入る。
    pub path: Path,
    /// 束縛だった場合に名前解決が入れる。
    pub var_id: OnceCell<VarId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantPattern {
    pub path: Path,
    pub fields: PatternFields,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternFields {
    /// `Color::Red`
    Unit,
    /// `Color::Rgb(r, g, _)`
    Tuple(Vec<Pattern>),
    /// `Color::Named { name = n, alpha }`
    ///
    /// 省略形 (`alpha`) は同名への束縛に展開済みで持つ。
    Struct(Vec<(Ident, Pattern)>),
}

impl PatternFields {
    pub fn shape(&self) -> VariantShape {
        match self {
            Self::Unit => VariantShape::Unit,
            Self::Tuple(_) => VariantShape::Tuple,
            Self::Struct(_) => VariantShape::Struct,
        }
    }
}
