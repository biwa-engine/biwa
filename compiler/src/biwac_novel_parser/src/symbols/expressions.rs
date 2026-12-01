mod arithmetic;
mod equality;
mod multiplication;
mod postfix;
mod primary;
mod relational;
mod unary;

use biwac_ast::{BinOperator, BinaryExpr, Exprs};

use crate::{NCodeTokenOption, NovelParseError, NovelSourceStream, token::NCodeTkKind};

impl<'src> NovelSourceStream<'src> {
    pub(crate) fn consume_expression(&mut self) -> Result<Exprs, NovelParseError> {
        self.consume_scene_chain_expression()
    }

    /// `a --> b --> c` (scene の連結)。最も優先順位が低く、左結合である。
    fn consume_scene_chain_expression(&mut self) -> Result<Exprs, NovelParseError> {
        let mut left = self.consume_equality_expression()?;
        while let NCodeTokenOption::Some(t) = self.peek_token()? {
            if !matches!(t.kind, NCodeTkKind::MarkSceneArrow) {
                break;
            }
            self.next_token()?;
            let right = self.consume_equality_expression()?;
            left = Exprs::Binary(BinaryExpr {
                op: BinOperator::SceneChain,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }
}
