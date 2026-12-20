use biwac_span::{Span, VarId};

use crate::{Expr, ExprId, Ident, Pattern, Primary, Ty};

#[derive(Debug, Clone)]
pub struct DecledVar {
    pub id: Ident,
    pub ty: Ty, // if not type annotated, Ty::Infer(InferTy)
}

#[derive(Debug, Clone)]
pub struct BlockStmt {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IfStmt {
    pub cond: Expr,
    pub then: BlockStmt,
    pub els: Option<BlockStmt>,
}

/// `match` の文形。アームの本体はブロック文である。
#[derive(Debug, Clone)]
pub struct MatchStmt {
    pub scrutinee: Expr,
    pub arms: Vec<MatchStmtArm>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct MatchStmtArm {
    pub pattern: Pattern,
    pub body: BlockStmt,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct WhileStmt {
    pub cond: Expr,
    pub stmts: BlockStmt,
}

/// `for x in iterable { .. }`。
///
/// 次と同じ意味だが、展開せずに型推論と MIR の構築が直接扱う
/// (展開先の 2 つの関数は lang item で、パスとして書けないため)。
///
/// ```biwa
/// let iter = iterator_from_iterable(iterable);   // lang item
/// while TRUE {
///     match iterator_next(iter) {                // lang item
///         Some(x) => { .. }
///         None => { break; }
///     }
/// }
/// ```
#[derive(Debug, Clone)]
pub struct ForStmt {
    /// ループ変数 `x`。
    pub var: VarId,
    pub iterable: Expr,
    pub stmts: BlockStmt,
    /// `iterator_from_iterable(iterable)` の呼び出しの式 id。
    /// 型推論がこの id で呼び出しのジェネリック引数 (`call_genargs`) と、イテレータの型 (`expr_tys`) を記録する。
    pub iter_call_id: ExprId,
    /// `iterator_next(iter)` の呼び出しの式 id。戻り値 (`Option[要素]`) の型もこの id で記録する。
    pub next_call_id: ExprId,
    /// 展開先の関数と `Some`。型推論が lang item から引いて埋める。
    pub resolved: std::cell::OnceCell<ForResolved>,
    pub span: Span,
}

/// [`ForStmt`] の展開に要る、lang item から引いたもの。
#[derive(Debug, Clone)]
pub struct ForResolved {
    /// `iterator_from_iterable`。
    pub iter_fn: biwac_span::ValDefId,
    /// `iterator_next`。
    pub next_fn: biwac_span::ValDefId,
    /// `Option` の `Some` の位置とフィールド名。MIR の構築が判別値の比較と取り出しに使う。
    pub some: crate::ResolvedVariant,
}

#[derive(Debug, Clone)]
pub struct VarDecl {
    pub id: VarId,
    pub init: Expr,
}

#[derive(Debug, Clone)]
pub struct ExprStmt {
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ReturnStmt {
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct AssignStmt {
    pub dst: Primary,
    /// 左辺の式の番号。左辺の型を型推論が記録する先で、MIR 構築が場所の型を引くのに使う
    /// (複合代入のシフトでは左右の型が違いうるので、右辺の型では代用できない)。
    pub dst_id: crate::ExprId,
    /// 複合代入 (`dst op= src`) なら、その演算子。`=` なら `None`。
    pub op: Option<biwac_ast::BinOperator>,
    pub src: Expr,
    pub span: Span,
}

// novel-specific statements

/// novel statement が展開された syscall の発行。
///
/// 中身は普通の呼び出し式で、型推論・MIR 構築は普通の呼び出しとして扱う。
/// 区別して残しているのは、novel statement から来たことを LSP などが見分けられるようにするためである。
/// (かつての TypeScript のターゲットは、ここに `yield` を置いて scene を中断させていた。
/// wasm ではブロッキング syscall がホスト側で待つので、コンパイラは中断を作らない。
/// `docs/execution-model.md` を参照)
#[derive(Debug, Clone)]
pub struct NovelSyscallStmt {
    pub call: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Block(BlockStmt),
    Expr(ExprStmt),
    Return(ReturnStmt),
    If(IfStmt),
    Match(MatchStmt),
    While(WhileStmt),
    For(ForStmt),
    /// `break;`。最も内側のループを抜ける (ループの外に無いことは名前解決が検査済み)。
    Break(Span),
    /// `continue;`。最も内側のループの次の周回へ進む。
    Continue(Span),
    VarDecl(VarDecl),
    Assign(AssignStmt),
    /// novel statement (生テキスト・`$` の埋め込み式・`>>`) の展開先。
    NovelSyscall(NovelSyscallStmt),
}
