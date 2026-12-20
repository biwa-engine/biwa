use biwac_span::Span;

use biwac_ast::{NovelBlockStmt, NovelSelectArm, NovelSelectStmt};

use crate::{
    NovelLineKind, NovelLineOption, NovelParseError, NovelSourceStream,
    symbols::statements::ParsedNovelStmt, token::NCodeTkKindName,
};

impl<'src> NovelSourceStream<'src> {
    //  "select" "{" <END_OF_LINE>
    //      ( <expression> "=>" "{" <END_OF_LINE>
    //          <statement>*
    //        "}" )+
    //  "}"
    //
    //  腕の行 (`<式> => {`) には `#` を付けない。腕の中はノベルモード (`#if` の中身と同じ)。
    //  呼ぶ側が `indent_enter` を済ませている (腕の行の字下げ)。
    pub(super) fn consume_select_statement(&mut self) -> Result<NovelSelectStmt, NovelParseError> {
        let begin = self
            .must_consume_next(vec![NCodeTkKindName::KwSelect])?
            .span
            .clone();
        self.must_consume_next(vec![NCodeTkKindName::MarkLBrace])?;
        self.must_be_line_end()?;

        let mut arms = Vec::new();
        loop {
            let line = match self.next_line_as_select_arm() {
                Ok(NovelLineOption::Some(line)) => line,
                Ok(NovelLineOption::None { span }) => {
                    return Err(NovelParseError::CloseLineExpected { span });
                }
                Err(span) => return Err(NovelParseError::SelectArmExpected { span }),
            };
            if let NovelLineKind::BlockClose = line.kind() {
                self.indent_return();
                let end = self.line_span(&line);
                // `}` の後ろには何も書けない。
                self.must_be_line_end()?;
                let span = Span::merge(&begin, &end);
                if arms.is_empty() {
                    return Err(NovelParseError::EmptySelect { span });
                }
                return Ok(NovelSelectStmt {
                    arms,
                    var_id: std::cell::OnceCell::new(),
                    span,
                });
            }
            arms.push(self.consume_select_arm()?);
        }
    }

    // <expression> "=>" "{" <END_OF_LINE> <statement>* "}"
    fn consume_select_arm(&mut self) -> Result<NovelSelectArm, NovelParseError> {
        // 構造体リテラルは取らない (`x => {` の `{` を構造体リテラルと読まないように)。
        let selector = self.consume_condition_expression()?;
        self.must_consume_next(vec![NCodeTkKindName::MarkFatArrow])?;
        let body_begin = self
            .must_consume_next(vec![NCodeTkKindName::MarkLBrace])?
            .span
            .clone();
        self.must_be_line_end()?;
        self.indent_enter();

        let mut stmts = Vec::new();
        loop {
            match self.consume_statements()? {
                ParsedNovelStmt::Stmts { stmts: ss } => stmts.extend(ss),
                ParsedNovelStmt::ExitBlock { line_handler } => match line_handler.kind() {
                    NovelLineKind::BlockClose => {
                        let body_end = self.line_span(&line_handler);
                        return Ok(NovelSelectArm {
                            span: Span::merge(&selector.span(), &body_end),
                            selector,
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
