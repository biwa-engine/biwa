use biwac_span::Span;

use crate::{AssignStmt, ExprStmt, Exprs, VarDecl};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NovelStmt {
    Expr(ExprStmt),
    If(NovelIfStmt),
    /// `#for x in e {` .. `}`。
    For(NovelForStmt),
    /// `#break`。
    Break(Span),
    /// `#continue`。
    Continue(Span),
    /// `#select { <式> => { .. } .. }` (選択肢。`docs/select.md`)。
    Select(NovelSelectStmt),
    VarDecl(VarDecl),
    Assign(AssignStmt),
    /// Message Window に積む内容。生テキストか `$` の埋め込み式。
    ContentPush(NovelContent),
    /// `>>`。積んだ内容をまとめて出し、クリックを待つ。
    ContentFlushAndWait(NovelFlush),
    NovelEndScene(NovelEndSceneStmt),
    /// `#--> <expression>`: 今の scene を終え、`<expression>` (`Scene[S]`) を始める。
    SceneGoto(NovelSceneGotoStmt),
}

/// Message Window に積む 1 つの内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NovelContent {
    /// 行に直接書かれたテキスト。
    Text { text: String, span: Span },
    /// `$...` の埋め込み式。
    Expr { expr: Exprs, span: Span },
}

impl NovelContent {
    pub fn span(&self) -> &Span {
        match self {
            Self::Text { span, .. } | Self::Expr { span, .. } => span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelFlush {
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelIfStmt {
    pub cond: Exprs,
    pub then: NovelBlockStmt,
    pub els: Option<NovelBlockStmt>,
    pub span: Span,
}

/// `#for x in e {` .. `}`。意味は通常のコードの `for` と同じ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelForStmt {
    pub id: crate::Ident,
    pub var_id: std::cell::OnceCell<biwac_span::VarId>,
    pub iterable: Exprs,
    pub body: NovelBlockStmt,
    pub span: Span,
}

/// `#select { <式> => { .. } .. }`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelSelectStmt {
    /// 1 つ以上。宣言順がそのまま選択肢の番号になる。
    pub arms: Vec<NovelSelectArm>,
    /// 選んだ番号を入れる隠れた変数 (`let __select = selection_wait(..)`)。名前解決が振る。
    pub var_id: std::cell::OnceCell<biwac_span::VarId>,
    pub span: Span,
}

/// `<式> => { .. }` (腕の行に `#` は付けない)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelSelectArm {
    /// 選択肢 (`dyn Selector` に変換される値)。
    pub selector: Exprs,
    /// 選んだときに進むノベルモードの本文。
    pub body: NovelBlockStmt,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelBlockStmt {
    pub stmts: Vec<NovelStmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelEndSceneStmt {
    pub expr: Exprs,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NovelSceneGotoStmt {
    pub expr: Exprs,
    pub span: Span,
}
