use std::cell::OnceCell;

use biwac_span::{Span, VarId};

use crate::{Exprs, Ident, Pattern, Primary, TypDecl};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    Block(BlockStmt),
    Expr(ExprStmt),
    Return(ReturnStmt),
    If(IfStmt),
    Match(MatchStmt),
    While(WhileStmt),
    For(ForStmt),
    /// `break;`。最も内側のループを抜ける。
    Break(Span),
    /// `continue;`。最も内側のループの次の周回へ進む。
    Continue(Span),
    VarDecl(VarDecl),
    Assign(AssignStmt),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprStmt {
    pub expr: Exprs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnStmt {
    pub expr: Exprs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignStmt {
    pub dst: Primary,
    /// 複合代入 (`dst op= src`) なら、その演算子。`=` なら `None`。
    pub op: Option<crate::BinOperator>,
    pub src: Exprs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockStmt {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

/// `match` の文形。アームの本体はブロック文である。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchStmt {
    pub scrutinee: Exprs,
    pub arms: Vec<MatchStmtArm>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchStmtArm {
    pub pattern: Pattern,
    pub body: BlockStmt,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhileStmt {
    pub cond: Exprs,
    pub stmts: BlockStmt,
    pub span: Span,
}

/// `for x in iterable { .. }`。
///
/// 糖衣だが AST では展開しない。展開先が lang item の関数の呼び出しで、
/// それをパスとして書けないためである。型推論と MIR の構築が直接扱う。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForStmt {
    /// ループ変数。各周回でイテレータの次の要素に束縛される。
    pub id: Ident,
    pub var_id: OnceCell<VarId>,
    pub iterable: Exprs,
    pub stmts: BlockStmt,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarDecl {
    pub typ: TypDecl,
    pub id: Ident,
    pub init: Exprs,
    pub span: Span,
    pub var_id: OnceCell<VarId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfStmt {
    pub cond: Exprs,
    pub then: BlockStmt,
    pub els: Option<BlockStmt>,
    pub span: Span,
}
