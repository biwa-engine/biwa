use std::cell::OnceCell;

use biwac_ast::{
    BinOperator, BoolLiteral, FloatLiteral, IntegerLiteral, StringLiteral, UnOperator, VariantShape,
};
use biwac_base::InternedIdent;
use biwac_span::{Span, TraitAssocDefId, TyDefId, ValDefId, VarId, VariantDefId};

use crate::{Ident, Stmt, Ty};

// ExprId
// function local expression id
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(usize);

#[derive(Debug, Clone)]
pub struct Expr {
    pub expr: ExprVal,
    pub id: ExprId,
}

impl ExprId {
    pub fn new(id: usize) -> Self {
        Self(id)
    }

    pub fn value(&self) -> usize {
        self.0
    }
}

#[derive(Debug, Clone)]
pub enum ExprVal {
    Primary(Primary),
    Unary(UnaryExpr),
    Binary(BinaryExpr),
    /// 型変換 `<式> as <型>`。
    Cast(CastExpr),
}

impl Expr {
    pub fn span(&self) -> Span {
        match &self.expr {
            ExprVal::Primary(p) => p.span(),
            ExprVal::Unary(u) => u.span.clone(),
            ExprVal::Binary(b) => b.span(),
            ExprVal::Cast(c) => c.span.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Primary {
    Literal(Literal),
    Variable(Variable), // TODO: support using external module variables
    MemberAccess(MemberAccess),
    IfExpr(IfExpr),
    Match(MatchExpr),
    Block(BlockExpr),
    /// 呼び出し `<式> ( <引数列> )`。呼び出しの形はこれ 1 つである。
    ///
    /// 呼び先が何か (関数・関連関数・trait の項目・メソッド・関数型の値) は
    /// 型推論が呼び先の式の形と型から決め、[`Call::target`] に書く
    /// (`docs/function-as-the-first-class-type-impl-status.md` §7)。
    Call(Call),
    /// 無名関数。型推論は外側の関数と同じ文脈で行い、その後でトップレベルの関数に持ち上げる
    /// ([`Lambda::lifted`])。持ち上げた後は、その関数への参照 (値) として扱う。
    Lambda(Lambda),
    /// enum のバリアントの構築。
    ///
    /// 構文の上では関数呼び出し・構造体リテラル・変数参照のいずれかだが、
    /// パスがバリアントに解決されたものは lowering でこれになる。
    VariantCtor(VariantCtor),
}

#[derive(Debug, Clone)]
pub struct BlockExpr {
    pub stmts: Vec<Stmt>,
    pub expr: Box<Expr>,
    pub span: Span,
}

/// enum のバリアントの構築。
///
/// 親の enum とフィールドの宣言順は **型推論が埋める** (`resolved`)。
/// 外部パッケージの enum は lowering の時点ではまだ HIR に載っていない
/// (`TyCtx` が `.biwameta` から遅延ロードする) ので、
/// 自パッケージと外部で経路を分けないためにここで解決を遅らせている。
#[derive(Debug, Clone)]
pub struct VariantCtor {
    pub variant: VariantDefId,
    /// 書かれたとおりの実引数。
    pub fields: VariantCtorFields,
    /// 書き方。宣言と一致しているかを型推論が検査する。
    pub shape: VariantShape,
    pub span: Span,
    pub resolved: OnceCell<ResolvedVariant>,
}

#[derive(Debug, Clone)]
pub enum VariantCtorFields {
    /// `Color::Red`
    Unit,
    /// `Color::Rgb(a, b, c)` — 宣言順の位置で対応する
    Positional(Vec<Expr>),
    /// `Color::Named { name = x }` — 名前で対応する
    Named(Vec<(Ident, Expr)>),
}

/// 型推論が解決したバリアントの素性。
#[derive(Debug, Clone)]
pub struct ResolvedVariant {
    pub enum_def_id: TyDefId,
    /// 宣言順の添字。そのままタグの値になる。
    pub index: u32,
    /// 宣言順のフィールド名。
    pub field_names: Vec<InternedIdent>,
}

/// `match` の式形。
#[derive(Debug, Clone)]
pub struct MatchExpr {
    pub scrutinee: Box<Expr>,
    pub arms: Vec<MatchExprArm>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct MatchExprArm {
    pub pattern: Pattern,
    pub body: BlockExpr,
    pub span: Span,
}

/// 名前解決済みのパターン。
///
/// 今回はネストを入れないので、バリアントのフィールドに対しては
/// 「束縛する」か「無視する」かのどちらかしかない。
#[derive(Debug, Clone)]
pub enum Pattern {
    /// `_`。何にでも当たり、何も束縛しない。
    Wildcard(Span),
    /// バリアントに解決されなかった単独の識別子。何にでも当たり、値を束縛する。
    Binding(VarId, Span),
    Variant(VariantPattern),
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Self::Wildcard(span) => span.clone(),
            Self::Binding(_, span) => span.clone(),
            Self::Variant(v) => v.span.clone(),
        }
    }

    /// このパターンが必ず当たるか。網羅性の判定に使う。
    pub fn is_irrefutable(&self) -> bool {
        matches!(self, Self::Wildcard(_) | Self::Binding(_, _))
    }
}

/// `VariantCtor` と同じ理由で、解決は型推論に任せる。
#[derive(Debug, Clone)]
pub struct VariantPattern {
    pub variant: VariantDefId,
    pub fields: PatternFields,
    pub shape: VariantShape,
    pub span: Span,
    pub resolved: OnceCell<ResolvedVariant>,
}

#[derive(Debug, Clone)]
pub enum PatternFields {
    Unit,
    /// `Color::Rgb(r, _, b)`
    Positional(Vec<FieldBinding>),
    /// `Color::Named { name = n, alpha }`
    Named(Vec<(Ident, FieldBinding)>),
}

/// バリアントのフィールド 1 つに対する束縛。
///
/// ネストしたパターンは入れないので、束縛か無視のどちらかしかない。
#[derive(Debug, Clone)]
pub enum FieldBinding {
    /// `_`
    Ignore(Span),
    Bind(VarId, Span),
}

impl FieldBinding {
    pub fn var_id(&self) -> Option<VarId> {
        match self {
            Self::Ignore(_) => None,
            Self::Bind(var_id, _) => Some(*var_id),
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Self::Ignore(span) | Self::Bind(_, span) => span.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct IfExpr {
    pub cond: Box<Expr>,
    pub then: BlockExpr,
    // pub else_ifs: Vec<(Expr, BlockExpr)>,
    pub els: BlockExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub id: VarIdKind,
    pub span: Span,
}

/// 変数・パスで指した値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarIdKind {
    /// 局所変数 (引数・`let`・`self`・パターンの束縛)。
    Local(VarId),
    /// 関数・scene・native の関数、および呼び出し位置に型の書かれていない関連関数
    /// (`Self::new`)。
    Fn(ValDefId),
    /// 型を通した関連関数 (`Character::new`)。
    ///
    /// `self_ty` は**呼び出し位置に書かれた型**である。
    /// 型エイリアスが型引数を書き込んでいることがあるので残す。
    ///
    /// ```text
    /// type CharacterBiwa = Character[BiwaCharacterProps];
    /// CharacterBiwa::new(..)   // self_ty = Character[BiwaCharacterProps]
    /// ```
    ///
    /// パスの最後のセグメントだけを見ると `Character::new` に潰れてしまい、
    /// `BiwaCharacterProps` がどこにも残らない。
    /// エイリアスの展開 (`alias_expansion`) はこの `self_ty` にも及ぶので、
    /// 推論の時点では右辺に置き換わっている。
    ///
    /// なお呼び出し位置に型引数を書く構文はまだ無いので、
    /// エイリアスを経由しない `Character::new` の `self_ty` は
    /// 型引数が空のままである。使えるかどうかは推論側が判断する。
    Assoc { def_id: ValDefId, self_ty: Ty },
    /// trait 越しで、まだ実装が決まっていない項目 (`T::guee`)。
    ///
    /// `self_ty` は呼び出し位置に書かれた型で、`TyKind::LocGen` である。
    /// 実装は単相化で決まる。
    TraitAssoc { assoc: TraitAssocDefId, self_ty: Ty },
}

impl Primary {
    pub fn span(&self) -> Span {
        match self {
            Self::Literal(l) => l.span(),
            Self::Variable(v) => v.span.clone(),
            Self::MemberAccess(m) => m.span.clone(),
            Self::IfExpr(i) => i.span.clone(),
            Self::Match(m) => m.span.clone(),
            Self::VariantCtor(v) => v.span.clone(),
            Self::Block(b) => b.span.clone(),
            Self::Call(c) => c.span.clone(),
            Self::Lambda(l) => l.span.clone(),
        }
    }
}

#[derive(Debug, Clone)]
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

#[derive(Debug, Clone)]
pub struct StructLiteral {
    pub tid: TyDefId,
    pub members: Vec<(Ident, Expr)>,
    pub span: Span,
}

/// 無名関数 `fn(x, y: Int) -> Int { .. }`。
///
/// 本体から外側の局所変数は参照できない (名前解決が弾いている)。
/// 引数と本体の変数の `VarId` は外側の関数と通しで振られている。
#[derive(Debug, Clone)]
pub struct Lambda {
    pub args: Vec<LambdaArg>,
    /// 最後の引数が可変長引数か (`fn(xs: Int...) { .. }`)。真なら最後の引数の型は `VarArgs[T]`。
    pub variadic: bool,
    /// `-> T` と書かれた戻り値の型。`None` なら推論する。
    pub rty: Option<Ty>,
    pub stmts: Vec<Stmt>,
    pub expr: Option<Box<Expr>>,
    pub span: Span,
    /// 型推論の後で持ち上げた先のトップレベルの関数。
    ///
    /// 持ち上げた関数は外側の定義のジェネリック引数 (と制限) をそのまま引き継ぐ。
    pub lifted: OnceCell<ValDefId>,
}

/// 無名関数の引数。
#[derive(Debug, Clone)]
pub struct LambdaArg {
    pub id: Ident,
    /// 書かれた型。`None` なら推論する。
    pub ty: Option<Ty>,
    pub var_id: VarId,
}

/// 呼び出し `<式> ( <引数列> )`。
#[derive(Debug, Clone)]
pub struct Call {
    pub callee: Box<Expr>,
    pub args: Vec<Expr>,
    pub span: Span,
    /// 最後の実引数が展開 `xs...` なら、その `...` の位置。
    pub spread: Option<Span>,
    /// 可変長引数に渡す列の型と、展開の写し (`va_from_iterable`) の呼び出しを記録するための番号。
    ///
    /// 呼び先が可変長のときだけ使う。型推論がこの番号に `VarArgs[T]` の型
    /// (と写しの呼び出しのジェネリック引数) を記録する。
    pub varargs_id: ExprId,
    /// 型推論が埋める呼び先の分類。
    pub target: OnceCell<CallTarget>,
    /// 型推論が埋める、可変長引数への渡し方。呼び先が可変長でなければ空のまま。
    pub varargs: OnceCell<VarArgsPass>,
}

/// 可変長引数への実引数の渡し方 (`docs/varargs.md`)。
///
/// 添字は [`Call::args`] の中の位置 (メソッドの受け手は含まない)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarArgsPass {
    /// `args[start..]` を列 `Array[T]` (`array` は lang item `array`) にまとめ
    /// (`array.new_fixed`)、`from_array` (lang item `va_from_array`) で包む。0 個もありうる。
    Pack {
        start: usize,
        array: TyDefId,
        from_array: ValDefId,
    },
    /// 最後の実引数 (展開 `xs...`) が `VarArgs[T]` なので、そのまま渡す。
    Spread,
    /// 最後の実引数 (展開 `xs...`) が `VarArgs` でない `Iterable` なので、
    /// `from_iterable` (lang item `va_from_iterable`) で `VarArgs[T]` に写して渡す。
    SpreadIterable { from_iterable: ValDefId },
}

/// 型推論が決めた、呼び出しの呼び先の分類。
///
/// MIR の構築はこれに従って種類別の呼び出しを出す。
#[derive(Debug, Clone, Copy)]
pub enum CallTarget {
    /// 呼び先が静的に決まる関数・関連関数 (`foo(..)`、`Foo::new(..)`、scene)。
    /// 呼び先は [`VarIdKind::Fn`] / [`VarIdKind::Assoc`] のパスの値。MIR では直接呼び出し。
    Static(ValDefId),
    /// trait 越しで実装が単相化まで決まらない項目 (`T::guee(..)`)。
    /// 呼び先は [`VarIdKind::TraitAssoc`] のパスの値。
    TraitItem(TraitAssocDefId),
    /// メソッド (`x.bar(..)`)。呼び先は [`MemberAccess`] で、その左辺が受け手 (第 1 引数) になる。
    Method(MethodTarget),
    /// 関数型の値の呼び出し (局所変数・関数型のメンバ・任意の式)。
    /// 呼び先を値として評価して呼ぶ。MIR では間接呼び出し。
    Value,
}

/// メソッド呼び出しの解決先。
#[derive(Debug, Clone, Copy)]
pub enum MethodTarget {
    /// 実装が確定している。
    Direct(ValDefId),
    /// レシーバがジェネリック引数なので、実装は単相化で決まる。
    Trait(TraitAssocDefId),
}

#[derive(Debug, Clone)]
pub struct MemberAccess {
    pub left: Box<Expr>,
    pub member: Ident,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct BinaryExpr {
    pub op: BinOperator,
    pub left: Box<Expr>,
    pub right: Box<Expr>,
}

impl BinaryExpr {
    pub fn span(&self) -> Span {
        Span::merge(&self.left.span(), &self.right.span())
    }
}

/// 型変換 `<式> as <型>`。
///
/// いま書けるのは `Int` / `Uint` / `Float` どうしの変換だけで、型推論が検査する。
#[derive(Debug, Clone)]
pub struct CastExpr {
    pub expr: Box<Expr>,
    /// 変換先の型。
    pub ty: crate::Ty,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct UnaryExpr {
    pub op: UnOperator,
    pub right: Box<Expr>,
    pub span: Span,
}
