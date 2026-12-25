use biwac_lexer::{TkKind, TkKindName};
use biwac_span::Span;

use biwac_ast::{BlockExpr, BlockStmt, Exprs, IfExpr, IfStmt, Primary, Stmt};

use crate::{ExprOrStmt, ParseError, TokenStream};

// `else if` は `else { if .. }` の糖衣構文である。
// AST には `else` のブロックの中に入れ子の `if` が 1 つだけある形で入れる。
// こうすると名前解決以降は何も変えなくてよい (LSP の lowering も同じ形に下ろしている)。

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    /// 次のトークンが `if` なら (`else` の直後で) `else if` の連鎖である。
    fn at_else_if(&mut self) -> bool {
        matches!(self.peek(), Some(t) if t.kind == TkKind::KwIf)
    }

    // "if" <expression> <block-statement> ("else" ("if" .. | <block-statement>))?
    pub(super) fn consume_if_expression_or_statement(
        &mut self,
    ) -> Result<ExprOrStmt<IfExpr, IfStmt>, ParseError<'src>> {
        let begin = self.must_consume_next(vec![TkKindName::KwIf])?.span.clone();

        let cond = self.consume_condition_expression()?;

        match self.consume_block_expression_or_statement()? {
            ExprOrStmt::Expr(then) => {
                self.must_consume_next(vec![TkKindName::KwElse])?;

                let els = self.consume_else_block_expression()?;

                Ok(ExprOrStmt::Expr(IfExpr {
                    span: Span::merge(&begin, &els.span),
                    cond: Box::new(cond),
                    then,
                    els,
                }))
            }
            ExprOrStmt::Stmt(then) => Ok(ExprOrStmt::Stmt(
                self.finish_if_statement(begin, cond, then)?,
            )),
        }
    }

    // "if" <expression> <block-statement> ("else" ("if" .. | <block-statement>))?
    pub(super) fn consume_if_statement(&mut self) -> Result<IfStmt, ParseError<'src>> {
        let begin = self.must_consume_next(vec![TkKindName::KwIf])?.span.clone();

        let cond = self.consume_condition_expression()?;

        let then = self.consume_block_statement()?;

        self.finish_if_statement(begin, cond, then)
    }

    /// 文の形の `if` の `then` の後ろ (`else` があればそれも) を読む。
    fn finish_if_statement(
        &mut self,
        begin: Span,
        cond: Exprs,
        then: BlockStmt,
    ) -> Result<IfStmt, ParseError<'src>> {
        if let Some(t) = self.peek()
            && let TkKind::KwElse = t.kind
        {
            self.next();

            let els = if self.at_else_if() {
                // `else if ..` → `else { if .. }`
                let nested = self.consume_if_statement()?;
                BlockStmt {
                    span: nested.span.clone(),
                    stmts: vec![Stmt::If(nested)],
                }
            } else {
                self.consume_block_statement()?
            };

            Ok(IfStmt {
                span: Span::merge(&begin, &els.span),
                cond,
                then,
                els: Some(els),
            })
        } else {
            Ok(IfStmt {
                span: Span::merge(&begin, &then.span),
                cond,
                then,
                els: None,
            })
        }
    }

    /// 式の形の `if` の `else` の後ろ。`else if ..` なら、入れ子の `if` も式の形でなければならない
    /// (どの枝も値を返し、最後は `else` で終わる)。
    fn consume_else_block_expression(&mut self) -> Result<BlockExpr, ParseError<'src>> {
        if !self.at_else_if() {
            return self.consume_block_expression();
        }

        // "if" <expression> <block-expression> "else" ("if" .. | <block-expression>)
        let begin = self.must_consume_next(vec![TkKindName::KwIf])?.span.clone();
        let cond = self.consume_condition_expression()?;
        let then = self.consume_block_expression()?;
        self.must_consume_next(vec![TkKindName::KwElse])?;
        let els = self.consume_else_block_expression()?;

        let span = Span::merge(&begin, &els.span);
        let nested = IfExpr {
            span: span.clone(),
            cond: Box::new(cond),
            then,
            els,
        };
        Ok(BlockExpr {
            stmts: vec![],
            expr: Box::new(Exprs::Primary(Primary::IfExpr(nested))),
            span,
        })
    }
}
