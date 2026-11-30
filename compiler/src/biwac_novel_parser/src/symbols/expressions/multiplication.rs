use biwac_ast::{BinOperator, BinaryExpr, Exprs};

use crate::{NCodeTokenOption, NovelParseError, NovelSourceStream, token::NCodeTkKind};

impl<'src> NovelSourceStream<'src> {
    /// `*` `/` `%` の並びを読む。**左結合**である (`a - b - c` は `(a - b) - c`)。
    ///
    /// 右辺を自分自身の再帰で読むと右結合になってしまう (issue #33) ので、
    /// 1 つ上の優先順位の式を読んでは左へ畳み込む。
    pub(super) fn consume_multiplication_expression(&mut self) -> Result<Exprs, NovelParseError> {
        let mut left = self.consume_unary_expression()?;

        while let NCodeTokenOption::Some(t) = self.peek_token()? {
            let op = match t.kind {
                NCodeTkKind::MarkAsterisk => BinOperator::Mul,
                NCodeTkKind::MarkSlash => BinOperator::Div,
                NCodeTkKind::MarkPercent => BinOperator::Mod,
                _ => break,
            };
            self.next_token()?;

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
