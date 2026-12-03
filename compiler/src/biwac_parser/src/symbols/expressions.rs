pub mod arithmetic;
pub mod block;
pub mod equality;
pub mod multiplication;
pub mod postfix;
pub mod primary;
pub mod relational;
pub mod unary;

use biwac_ast::{BinOperator, BinaryExpr, Exprs};
use biwac_lexer::TkKind;

use crate::{ParseError, TokenStream};

impl<'t, 'src, 'i> TokenStream<'t, 'src, 'i> {
    pub(crate) fn consume_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        self.consume_scene_chain_expression()
    }

    /// `a --> b --> c` (scene の連結)。最も優先順位が低く、左結合である。
    fn consume_scene_chain_expression(&mut self) -> Result<Exprs, ParseError<'src>> {
        let mut left = self.consume_equality_expression()?;
        while let Some(t) = self.peek() {
            if !matches!(t.kind, TkKind::MarkSceneArrow) {
                break;
            }
            self.next();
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
