use biwac_lexer::{TkKind, TkKindName};
use biwac_span::Span;

use biwac_ast::{Exprs, UnOperator, UnaryExpr};

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    /// 前置の単項演算子 `-` `!`。後置 (`.` と呼び出し) より弱く、`as` より強い。
    pub(super) fn consume_unary_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        if let Some(t) = self.peek() {
            let op = match t.kind {
                TkKind::MarkMinus => UnOperator::Neg,
                TkKind::MarkNot => UnOperator::Not,
                _ => return self.consume_postfix_expression(),
            };
            let begin = t.span.clone();
            self.next();

            let expr = self.consume_unary_expression()?;
            let span = Span::merge(&begin, &expr.span());

            Ok(Exprs::Unary(UnaryExpr {
                op,
                right: Box::new(expr),
                span,
            }))
        } else {
            Err(ParseError::InvalidEOF {
                mod_id: self.mod_id,
                expecteds: vec![
                    TkKindName::Ident,
                    TkKindName::MarkMinus,
                    TkKindName::MarkNot,
                ],
            })
        }
    }
}
