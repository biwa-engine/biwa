use biwac_lexer::TkKind;

use biwac_ast::{BinOperator, BinaryExpr, Exprs};

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    /// `*` `/` `%` の並びを読む。**左結合**である (`a - b - c` は `(a - b) - c`)。
    ///
    /// 右辺を自分自身の再帰で読むと右結合になってしまう (issue #33) ので、
    /// 1 つ上の優先順位の式を読んでは左へ畳み込む。
    pub(super) fn consume_multiplication_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        let mut left = self.consume_unary_expression()?;

        while let Some(t) = self.peek() {
            let op = match t.kind {
                TkKind::MarkAsterisk => BinOperator::Mul,
                TkKind::MarkSlash => BinOperator::Div,
                TkKind::MarkPercent => BinOperator::Mod,
                _ => break,
            };
            self.next();

            let right = self.consume_unary_expression()?;
            left = Exprs::Binary(BinaryExpr {
                op,
                left: Box::new(left),
                right: Box::new(right),
            });
        }

        Ok(left)
    }
}
