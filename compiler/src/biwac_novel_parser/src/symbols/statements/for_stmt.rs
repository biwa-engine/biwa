use biwac_span::Span;

use biwac_ast::{NovelBlockStmt, NovelForStmt};

use crate::{
    NovelLineKind, NovelParseError, NovelSourceStream, symbols::statements::ParsedNovelStmt,
    token::NCodeTkKindName,
};

impl<'src> NovelSourceStream<'src> {
    //  "for" <identifier> "in" <expression> "{" <END_OF_LINE>
    //      <statement>*
    //  "}"
    pub(super) fn consume_for_statement(&mut self) -> Result<NovelForStmt, NovelParseError> {
        let begin = self
            .must_consume_next(vec![NCodeTkKindName::KwFor])?
            .span
            .clone();

        let id = self.consume_identifier()?;
        self.must_consume_next(vec![NCodeTkKindName::KwIn])?;
        // `#if` の条件と同じく、構造体リテラルは取らない (`v {` を構造体リテラルと読まないように)。
        let iterable = self.consume_condition_expression()?;

        // "{"
        let body_begin = self
            .must_consume_next(vec![NCodeTkKindName::MarkLBrace])?
            .span
            .clone();

        // <END_OF_LINE>
        self.must_be_line_end()?;

        let mut stmts = Vec::new();
        loop {
            match self.consume_statements()? {
                ParsedNovelStmt::Stmts { stmts: ss } => stmts.extend(ss),
                ParsedNovelStmt::ExitBlock { line_handler } => match line_handler.kind() {
                    NovelLineKind::BlockClose => {
                        let body_end = self.line_span(&line_handler);
                        return Ok(NovelForStmt {
                            span: Span::merge(&begin, &body_end),
                            id,
                            var_id: std::cell::OnceCell::new(),
                            iterable,
                            body: NovelBlockStmt {
                                stmts,
                                span: Span::merge(&body_begin, &body_end),
                            },
                        });
                    }
                    _ => panic!("compiler bug"),
                },
                ParsedNovelStmt::EndOfRange { span } => {
                    return Err(NovelParseError::CloseLineExpected { span });
                }
            }
        }
    }
}
