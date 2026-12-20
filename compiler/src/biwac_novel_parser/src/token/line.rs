use biwac_span::Span;

use crate::NovelSourceStream;
use crate::scan::{LineMode, find_line_comment};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NovelLineKind {
    RawNovel,       // 生ノベルテキスト
    GeneralCommand, // # 行
    CharaCommand,   // @ 行
    BlockClose,     // } 行
}

#[derive(Debug, Clone)]
pub(crate) struct NovelLineHandler {
    // idx は NovelSourceStream が保持する src の中での byte index であることに注意
    // 行頭からではない
    begin_idx: usize,
    end_idx: usize,
    kind: NovelLineKind,
    last_token_continues_over_line: bool,
    // 行末コメントを切り落としたために、範囲の外に出てしまった地の文の改行があるか。
    // 範囲はソースの連続したバイト列なので、コメントの後ろの改行は範囲に入れられない。
    // 地の文はこれを見て改行を書き足す (`text // c` が次の行とつながらないように)。
    newline_cut_by_comment: bool,
}

impl NovelLineHandler {
    pub(super) fn new(begin_idx: usize, end_idx: usize, kind: NovelLineKind) -> Self {
        Self {
            begin_idx,
            end_idx,
            kind,
            last_token_continues_over_line: false,
            newline_cut_by_comment: false,
        }
    }

    #[inline]
    pub(crate) fn newline_cut_by_comment(&self) -> bool {
        self.newline_cut_by_comment
    }

    #[inline]
    pub(crate) fn begin_idx(&self) -> usize {
        self.begin_idx
    }

    #[inline]
    pub(crate) fn end_idx(&self) -> usize {
        self.end_idx
    }

    #[inline]
    pub(super) fn proceed_to(&mut self, idx: usize) {
        self.begin_idx = idx;
    }

    #[inline]
    pub(super) fn is_line_end(&self) -> bool {
        self.begin_idx >= self.end_idx
    }

    #[inline]
    pub(super) fn is_end_and_not_continued(&self) -> bool {
        (self.begin_idx >= self.end_idx) && !self.last_token_continues_over_line
    }

    #[inline]
    pub(crate) fn kind(&self) -> &NovelLineKind {
        &self.kind
    }

    #[inline]
    pub(super) fn set_last_token_continues_over_line(&mut self, b: bool) {
        self.last_token_continues_over_line = b;
    }

    #[inline]
    pub(super) fn last_token_continues_over_line(&self) -> bool {
        self.last_token_continues_over_line
    }
}

#[derive(Debug)]
pub(crate) enum NovelLineOption {
    Some(NovelLineHandler),
    None { span: Span },
}

impl<'src> NovelSourceStream<'src> {
    #[inline]
    pub(crate) fn line_str(&self, line_handler: &NovelLineHandler) -> &str {
        &self.src[line_handler.begin_idx..line_handler.end_idx]
    }

    pub(crate) fn line_span(&self, line_handler: &NovelLineHandler) -> Span {
        Span::new(
            self.span.module(),
            self.span.begin() + line_handler.begin_idx,
            self.span.begin() + line_handler.end_idx,
        )
    }

    //
    //  ```biwa
    //  scene foo(g: MyGame) -> MyGame {{
    //      #bar()
    //      #if baz() {
    //          Hello!
    //      }
    //  }}
    //  ```
    //
    //  次の行を返す。
    //
    //  次の行は読み飛ばす (通常のソースコードと同じく、区切りのためだけにある):
    //  - `//` で始まる行 (行コメント)
    //  - 空行 (空白文字だけの行も含む)
    //    空行を表示したいときは `$endl()` と書く。
    //
    //  scene の本文は `{{` の直後から始まるので、1 行目は `{{` の行の残りである。
    //  字句解析がそこを空白だけだと保証しているので、1 行目は必ずここで読み飛ばされる。
    pub(crate) fn next_line(&mut self) -> NovelLineOption {
        loop {
            if self.next_line_begin_idx >= self.src.len() {
                return NovelLineOption::None {
                    span: self.span_from(
                        if self.src.is_empty() {
                            0
                        } else {
                            self.src.len() - 1
                        },
                        0,
                    ),
                };
            }

            let remain_str = &self.src[self.next_line_begin_idx..];
            let raw_next_line = match remain_str.find('\n') {
                Some(line_end_idx) => &remain_str[..=line_end_idx],
                None => remain_str,
            };

            let start_trimmed_line = raw_next_line.trim_start();

            // `//` で始まる行と空行は、行ごと無視する。
            if start_trimmed_line.is_empty() || start_trimmed_line.starts_with("//") {
                self.next_line_begin_idx += raw_next_line.len();
                continue;
            }

            let both_trimmed_line = start_trimmed_line.trim_end();

            // #, @, } 行の場合の値を初期値に
            let mut start_trimmed_len = raw_next_line.len() - start_trimmed_line.len() + 1;

            let (kind, trimmed_next_line) = match start_trimmed_line.chars().next() {
                Some('#') => (NovelLineKind::GeneralCommand, &both_trimmed_line[1..]),
                Some('@') => (NovelLineKind::CharaCommand, &both_trimmed_line[1..]),
                Some('}') => (NovelLineKind::BlockClose, &both_trimmed_line[1..]),
                Some(_) | None => {
                    // 現在のインデント位置または空白文字でなくなるまで、
                    // 先頭をtrimする
                    start_trimmed_len = 0;
                    for (i, c) in raw_next_line.char_indices() {
                        if i < self.indent_depth() && c.is_whitespace() {
                            start_trimmed_len = i + 1;
                        } else {
                            break;
                        }
                    }

                    // trim_end せずに最後の改行を残す
                    (NovelLineKind::RawNovel, &raw_next_line[start_trimmed_len..])
                }
            };

            // 行の種類によらず、 `//` で行コメント開始。
            //
            // どこからがコメントかは行を頭から走査して決める
            // (`crate::scan`)。文字列の中の `//` はコメントではないし、
            // 地の文の `"` はそもそも文字列を開かない。
            let mode = match kind {
                NovelLineKind::RawNovel => LineMode::Novel,
                _ => LineMode::Code,
            };
            let (next_line, comment_cut) = match find_line_comment(trimmed_next_line, mode) {
                Some(at) => (trimmed_next_line[..at].trim_end(), true),
                None => (trimmed_next_line, false),
            };

            let mut line_handler = NovelLineHandler::new(
                self.next_line_begin_idx + start_trimmed_len,
                self.next_line_begin_idx + start_trimmed_len + next_line.len(),
                kind,
            );
            line_handler.newline_cut_by_comment =
                kind == NovelLineKind::RawNovel && comment_cut && raw_next_line.ends_with('\n');

            self.next_line_begin_idx += raw_next_line.len();
            self.current_line = line_handler.clone();
            return NovelLineOption::Some(line_handler);
        }
    }

    // `#select { .. }` の中の次の行を、コードの行として返す (腕の行 `<式> => {` には `#` を付けない)。
    //
    // 空行とコメントだけの行は飛ばす。`}` で始まれば BlockClose、それ以外は GeneralCommand にする。
    // `#` で始まる行はここでは書けないので `Err` に行の span を返す。
    pub(crate) fn next_line_as_select_arm(&mut self) -> Result<NovelLineOption, Span> {
        loop {
            if self.next_line_begin_idx >= self.src.len() {
                return Ok(self.next_line());
            }
            let remain_str = &self.src[self.next_line_begin_idx..];
            let raw_next_line = match remain_str.find('\n') {
                Some(line_end_idx) => &remain_str[..=line_end_idx],
                None => remain_str,
            };
            let start_trimmed_line = raw_next_line.trim_start();
            let start_trimmed_len = raw_next_line.len() - start_trimmed_line.len();
            let code = match find_line_comment(start_trimmed_line, LineMode::Code) {
                Some(at) => start_trimmed_line[..at].trim_end(),
                None => start_trimmed_line.trim_end(),
            };
            if code.is_empty() {
                self.next_line_begin_idx += raw_next_line.len();
                continue;
            }
            let begin = self.next_line_begin_idx + start_trimmed_len;
            if code.starts_with('#') {
                return Err(self.span_of(begin, begin + code.len()));
            }
            let (kind, skip) = if code.starts_with('}') {
                (NovelLineKind::BlockClose, 1)
            } else {
                (NovelLineKind::GeneralCommand, 0)
            };
            let line_handler = NovelLineHandler::new(begin + skip, begin + code.len(), kind);
            self.next_line_begin_idx += raw_next_line.len();
            self.current_line = line_handler.clone();
            return Ok(NovelLineOption::Some(line_handler));
        }
    }

    // 継続トークンで終わった `#` 行の続きとして、次の行を返す。
    //
    // 空行とコメントだけの行は飛ばす (地の文の行と同じく、区切りのためだけにある)。
    //
    // 行内である限り( next_line_begin_idx が同じである限り )、
    // 必ず同じ結果を返す
    pub(super) fn next_line_as_continuing_command(&self) -> Option<(NovelLineHandler, usize)> {
        let mut line_begin_idx = self.next_line_begin_idx;

        while line_begin_idx < self.src.len() {
            let remain_str = &self.src[line_begin_idx..];
            let raw_next_line = match remain_str.find('\n') {
                Some(line_end_idx) => &remain_str[..=line_end_idx],
                None => remain_str,
            };
            let start_trimmed_line = raw_next_line.trim_start();
            let start_trimmed_len = raw_next_line.len() - start_trimmed_line.len();

            // 継続行は必ずコード行である。
            let next_line = match find_line_comment(start_trimmed_line, LineMode::Code) {
                Some(at) => start_trimmed_line[..at].trim_end(),
                None => start_trimmed_line.trim_end(),
            };

            if next_line.is_empty() {
                line_begin_idx += raw_next_line.len();
                continue;
            }

            return Some((
                NovelLineHandler::new(
                    line_begin_idx + start_trimmed_len,
                    line_begin_idx + start_trimmed_len + next_line.len(),
                    NovelLineKind::GeneralCommand,
                ),
                //  次の次の行の開始 idx を返す
                line_begin_idx + raw_next_line.len(),
            ));
        }

        None
    }
}
