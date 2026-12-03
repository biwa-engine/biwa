use biwac_ast::{NovelEndSceneStmt, NovelSceneGotoStmt};
use biwac_span::Span;

use crate::{NovelParseError, NovelSourceStream, token::NCodeTkKindName};

impl<'src> NovelSourceStream<'src> {
    // "endscene" <expression> <END_OF_LINE>
    pub(crate) fn consume_end_scene_statment(
        &mut self,
    ) -> Result<NovelEndSceneStmt, NovelParseError> {
        // "endscene"
        let begin = self
            .must_consume_next(vec![NCodeTkKindName::KwEndScene])?
            .span
            .clone();

        // <expression>
        let expr = self.consume_expression()?;

        // <END_OF_LINE>
        self.must_be_line_end()?;

        Ok(NovelEndSceneStmt {
            span: Span::merge(&begin, &expr.span()),
            expr,
        })
    }
}

impl<'src> NovelSourceStream<'src> {
    // "-->" <expression> <END_OF_LINE>
    //
    // 今の scene を終え、<expression> (`Scene[S]`) を始める。
    pub(crate) fn consume_scene_goto_statement(
        &mut self,
    ) -> Result<NovelSceneGotoStmt, NovelParseError> {
        let begin = self
            .must_consume_next(vec![NCodeTkKindName::MarkSceneArrow])?
            .span
            .clone();
        let expr = self.consume_expression()?;
        self.must_be_line_end()?;
        Ok(NovelSceneGotoStmt {
            span: Span::merge(&begin, &expr.span()),
            expr,
        })
    }
}
