use biwac_lexer::{TkKind, TkKindName};
use biwac_span::Span;

use biwac_ast::{AssignStmt, BlockStmt, ExprStmt, Exprs, ReturnStmt, Stmt};

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    pub(crate) fn consume_block_statement(&mut self) -> Result<BlockStmt, ParseError<'src>> {
        let begin = self
            .must_consume_next(vec![TkKindName::MarkLBrace])?
            .span
            .clone();

        let mut stmts: Vec<Stmt> = vec![];

        loop {
            if let Some(t) = self.peek() {
                if let TkKind::MarkRBrace = t.kind {
                    let end = t.span.clone();
                    self.next();
                    return Ok(BlockStmt {
                        stmts,
                        span: Span::merge(&begin, &end),
                    });
                } else {
                    let stmt = self.consume_statement()?;

                    stmts.push(stmt);
                }
            } else {
                return Err(ParseError::InvalidEOF {
                    mod_id: self.mod_id,
                    expecteds: vec![TkKindName::MarkRBrace],
                });
            }
        }
    }

    pub(crate) fn consume_statement(&mut self) -> Result<Stmt, ParseError<'src>> {
        if let Some(t) = self.peek().copied() {
            match t.kind {
                TkKind::KwIf => Ok(Stmt::If(self.consume_if_statement()?)),
                TkKind::KwWhile => Ok(Stmt::While(self.consume_while_statement()?)),
                TkKind::KwFor => Ok(Stmt::For(self.consume_for_statement()?)),
                TkKind::KwBreak | TkKind::KwContinue => self.consume_loop_control_statement(),
                // 文の位置の `match`。アームがブロック文なら `match` 文、値を返すなら式の文 (`;` は省ける)。
                // 以前は式としてしか読まなかったので、文のブロックの中ではアームに代入などを書けなかった。
                TkKind::KwMatch => match self.consume_match_expression_or_statement()? {
                    crate::ExprOrStmt::Stmt(m) => Ok(Stmt::Match(m)),
                    crate::ExprOrStmt::Expr(m) => {
                        let span = m.span.clone();
                        let end = match self.peek().copied() {
                            Some(t) if t.kind == TkKind::MarkSemiColon => {
                                self.next();
                                t.span.clone()
                            }
                            _ => span.clone(),
                        };
                        Ok(Stmt::Expr(ExprStmt {
                            span: Span::merge(&span, &end),
                            expr: Exprs::Primary(biwac_ast::Primary::Match(m)),
                        }))
                    }
                },
                TkKind::KwReturn => {
                    // "return" <expression> ";"
                    self.next();

                    // <expression>
                    let expr = self.consume_expression()?;

                    // ";"
                    let end = self.must_consume_semicolon()?.span.clone();

                    Ok(Stmt::Return(ReturnStmt {
                        expr,
                        span: Span::merge(&t.span, &end),
                    }))
                }
                TkKind::MarkLBrace => Ok(Stmt::Block(self.consume_block_statement()?)),
                TkKind::KwLet => Ok(Stmt::VarDecl(self.consume_variable_declaration_statment()?)),
                _ => {
                    let expr = self.consume_expression()?;

                    if let Some(t) = self.peek().copied()
                        && let Some(op) = crate::symbols::assign_operator(&t.kind)
                    {
                        // <primary> ( "=" | <compound-assign> ) <expression> ";"
                        self.next();

                        if let Exprs::Primary(dst) = expr {
                            // <expression>
                            let src = self.consume_expression()?;

                            // ";"
                            let end = self.must_consume_semicolon()?.span.clone();

                            Ok(Stmt::Assign(AssignStmt {
                                span: Span::merge(&dst.span(), &end),
                                dst,
                                op,
                                src,
                            }))
                        } else {
                            Err(ParseError::InvalidToken {
                                expecteds: vec![TkKindName::MarkSemiColon],
                                found: t.to_owned(),
                            })
                        }
                    } else {
                        // ";"
                        let end = self.must_consume_semicolon()?.span.clone();

                        Ok(Stmt::Expr(ExprStmt {
                            span: Span::merge(&expr.span(), &end),
                            expr,
                        }))
                    }
                }
            }
        } else {
            Err(ParseError::InvalidEOF {
                mod_id: self.mod_id,
                expecteds: vec![
                    TkKindName::KwLet,
                    TkKindName::KwIf,
                    TkKindName::KwWhile,
                    TkKindName::KwReturn,
                ],
            })
        }
    }
}
