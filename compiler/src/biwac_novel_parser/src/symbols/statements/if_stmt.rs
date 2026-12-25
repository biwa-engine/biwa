use biwac_span::Span;

use biwac_ast::{NovelBlockStmt, NovelIfStmt, NovelStmt};

use crate::{
    NovelLineKind, NovelParseError, NovelSourceStream,
    symbols::statements::ParsedNovelStmt,
    token::{NCodeTkKind, NCodeTkKindName, NCodeTokenOption},
};

impl<'src> NovelSourceStream<'src> {
    //  "if" <expression> "{" <END_OF_LINE>
    //      <statement>*
    //  "}" ( "else" "if" <expression> "{" <END_OF_LINE>
    //      <statement>*
    //  "}" )* ( "else" "{" <END_OF_LINE>
    //      <statement>*
    //  "}" )? <END_OF_LINE>
    //
    // `else` は閉じの `}` と同じ行に書く。`else if` の `if` も同じ行に書く
    // (条件式はほかの `#` 行と同じく、継続トークンで次の行へ続けられる)。
    // `else if ..` は `else { #if .. }` と同じ意味になる。
    //
    // 呼ぶ側が `indent_enter` を済ませている (`then` の行の字下げ)。
    pub(super) fn consume_if_statement(&mut self) -> Result<NovelIfStmt, NovelParseError> {
        let begin = self
            .must_consume_next(vec![NCodeTkKindName::KwIf])?
            .span
            .clone();

        let cond = self.consume_condition_expression()?;

        let (then, then_end) = self.consume_if_block()?;

        // 閉じの `}` の行の残り。
        let els = match self.peek_token()? {
            NCodeTokenOption::Some(t) if matches!(t.kind, NCodeTkKind::KwElse) => {
                self.next_token()?;
                match self.peek_token()? {
                    NCodeTokenOption::Some(t) if matches!(t.kind, NCodeTkKind::KwIf) => {
                        // `} else if ..` → `else { if .. }`
                        self.indent_enter();
                        let nested = self.consume_if_statement()?;
                        Some(NovelBlockStmt {
                            span: nested.span.clone(),
                            stmts: vec![NovelStmt::If(nested)],
                        })
                    }
                    _ => {
                        self.indent_enter();
                        let (els, _) = self.consume_if_block()?;
                        // `else` のブロックの後ろには何も書けない。
                        self.must_be_line_end()?;
                        Some(els)
                    }
                }
            }
            _ => {
                // `}` の後ろには何も書けない。
                self.must_be_line_end()?;
                None
            }
        };

        let end = els.as_ref().map(|e| e.span.clone()).unwrap_or(then_end);
        Ok(NovelIfStmt {
            span: Span::merge(&begin, &end),
            cond,
            then,
            els,
        })
    }

    // "{" <END_OF_LINE> <statement>* "}"
    //
    // 閉じの `}` の行は読み終えず、`}` の後ろから続きを読めるようにしておく。
    fn consume_if_block(&mut self) -> Result<(NovelBlockStmt, Span), NovelParseError> {
        // "{"
        let block_begin = self
            .must_consume_next(vec![NCodeTkKindName::MarkLBrace])?
            .span
            .clone();

        // <END_OF_LINE>
        self.must_be_line_end()?;

        let mut stmts = Vec::new();
        loop {
            let parsed = self.consume_statements()?;

            match parsed {
                ParsedNovelStmt::Stmts { stmts: ss } => {
                    stmts.extend(ss);
                }
                ParsedNovelStmt::ExitBlock { line_handler } => match line_handler.kind() {
                    NovelLineKind::BlockClose => {
                        let block_end = self.line_span(&line_handler);
                        return Ok((
                            NovelBlockStmt {
                                stmts,
                                span: Span::merge(&block_begin, &block_end),
                            },
                            block_end,
                        ));
                    }
                    _ => {
                        panic!("compiler bug");
                    }
                },
                ParsedNovelStmt::EndOfRange { span } => {
                    return Err(NovelParseError::CloseLineExpected { span });
                }
            }
        }
    }
}
