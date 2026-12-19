use biwac_lexer::TkKindName;
use biwac_span::Span;

use biwac_ast::{ForStmt, Stmt, WhileStmt};

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    // "while" <expression> <block-statement>
    pub fn consume_while_statement(&mut self) -> Result<WhileStmt, ParseError<'src>> {
        let begin = self
            .must_consume_next(vec![TkKindName::KwWhile])?
            .span
            .clone();
        let cond = self.consume_condition_expression()?;
        let stmts = self.consume_block_statement()?;

        Ok(WhileStmt {
            span: Span::merge(&begin, &stmts.span),
            cond,
            stmts,
        })
    }

    // "for" <identifier> "in" <expression> <block-statement>
    //
    // 式は `while` の条件と同じく構造体リテラルを取らない
    // (`for x in v {` の `v {` を構造体リテラルと読まないように)。
    pub fn consume_for_statement(&mut self) -> Result<ForStmt, ParseError<'src>> {
        let begin = self
            .must_consume_next(vec![TkKindName::KwFor])?
            .span
            .clone();
        let id = self.consume_identifier()?;
        self.must_consume_next(vec![TkKindName::KwIn])?;
        let iterable = self.consume_condition_expression()?;
        let stmts = self.consume_block_statement()?;

        Ok(ForStmt {
            span: Span::merge(&begin, &stmts.span),
            id,
            var_id: std::cell::OnceCell::new(),
            iterable,
            stmts,
        })
    }

    // ( "break" | "continue" ) ";"
    pub fn consume_loop_control_statement(&mut self) -> Result<Stmt, ParseError<'src>> {
        let t = self.must_consume_next(vec![TkKindName::KwBreak, TkKindName::KwContinue])?;
        let is_break = t.kind == biwac_lexer::TkKind::KwBreak;
        let begin = t.span.clone();
        let end = self.must_consume_semicolon()?.span.clone();
        let span = Span::merge(&begin, &end);
        Ok(if is_break {
            Stmt::Break(span)
        } else {
            Stmt::Continue(span)
        })
    }
}
