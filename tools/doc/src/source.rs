//! 1 ファイル分のソース: CST、行の位置、doc コメントの取り出し。

use std::cell::RefCell;
use std::collections::HashSet;

use biwa_lsp_lexer::SyntaxKind;
use biwa_lsp_parser::language::{SyntaxNode, SyntaxToken};
use rowan::TextSize;

use crate::Warning;

pub struct SourceFile {
    /// パッケージのルートからの相対パス (`src/option.biwa`)。
    pub rel_path: String,
    pub root: SyntaxNode,
    line_starts: Vec<usize>,
    /// ファイルの全トークン (出てくる順)。
    tokens: Vec<SyntaxToken>,
    /// doc として使った `///` のトークンの位置 (使われなかったものを警告するため)。
    used: RefCell<HashSet<usize>>,
}

pub fn is_trivia(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::Whitespace | SyntaxKind::Newline | SyntaxKind::LineComment
    )
}

/// コメントのトークンが outer doc (`///`。`////` は普通のコメント) か。
fn is_outer_doc(text: &str) -> bool {
    text.starts_with("///") && !text.starts_with("////")
}

/// コメントのトークンが inner doc (`//!`) か。
fn is_inner_doc(text: &str) -> bool {
    text.starts_with("//!")
}

impl SourceFile {
    pub fn parse(rel_path: String, text: String, warnings: &mut Vec<Warning>) -> Self {
        let text = biwac_base::normalize_newlines(text);
        let parsed = biwa_lsp_parser::parse(&text);
        let root = parsed.syntax();
        let mut line_starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let tokens: Vec<SyntaxToken> = root
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .collect();
        let file = Self {
            rel_path,
            root,
            line_starts,
            tokens,
            used: RefCell::new(HashSet::new()),
        };
        if let Some(e) = parsed.errors.first() {
            warnings.push(file.warning_at(
                e.start,
                format!(
                    "syntax error: {}{} (the documentation of this file may be incomplete)",
                    e.message,
                    if parsed.errors.len() > 1 {
                        format!(" (and {} more)", parsed.errors.len() - 1)
                    } else {
                        String::new()
                    }
                ),
            ));
        }
        file
    }

    /// byte offset の行 (1 から)。
    pub fn line_of(&self, offset: usize) -> usize {
        match self.line_starts.binary_search(&offset) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }

    pub fn warning_at(&self, offset: usize, message: String) -> Warning {
        let line = self.line_of(offset);
        let column = offset - self.line_starts[line - 1] + 1;
        Warning {
            file: self.rel_path.clone(),
            line,
            column,
            message,
        }
    }

    fn token_index(&self, offset: TextSize) -> Option<usize> {
        self.tokens
            .binary_search_by_key(&offset, |t| t.text_range().start())
            .ok()
    }

    /// `node` の最初の trivia でないトークン。
    pub fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
        node.descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| !is_trivia(t.kind()))
    }

    /// 宣言の doc コメント。
    ///
    /// `start` (宣言の最初のトークン) の前に並ぶ `///` と、`start` から `name` (宣言の名前の
    /// トークン) までの間の `///` (属性と宣言の間に書いたもの) を集める。
    /// 間の普通のコメント (`//`) は読み飛ばす。
    pub fn outer_docs(&self, start: &SyntaxToken, name: Option<&SyntaxToken>) -> Option<String> {
        let begin = self.token_index(start.text_range().start())?;
        let mut picked = Vec::new();
        let mut i = begin;
        while i > 0 {
            i -= 1;
            let t = &self.tokens[i];
            if !is_trivia(t.kind()) {
                break;
            }
            if t.kind() == SyntaxKind::LineComment && is_outer_doc(t.text()) {
                picked.push(i);
            }
        }
        picked.reverse();
        if let Some(name) = name
            && let Some(end) = self.token_index(name.text_range().start())
        {
            for (j, t) in self.tokens.iter().enumerate().take(end).skip(begin) {
                if t.kind() == SyntaxKind::LineComment && is_outer_doc(t.text()) {
                    picked.push(j);
                }
            }
        }
        if picked.is_empty() {
            return None;
        }
        let lines: Vec<&str> = picked
            .iter()
            .map(|&j| &self.tokens[j].text()[3..])
            .collect();
        self.used.borrow_mut().extend(picked);
        Some(unindent(&lines))
    }

    /// ファイルの先頭 (最初のトークンより前) の `//!`。
    pub fn inner_docs(&self) -> Option<String> {
        let lines: Vec<&str> = self
            .tokens
            .iter()
            .take_while(|t| is_trivia(t.kind()))
            .filter(|t| t.kind() == SyntaxKind::LineComment && is_inner_doc(t.text()))
            .map(|t| &t.text()[3..])
            .collect();
        if lines.is_empty() {
            None
        } else {
            Some(unindent(&lines))
        }
    }

    /// 使われなかった doc コメントの警告。
    ///
    /// - ファイルの先頭でない `//!`。
    /// - 何にも付かなかった `///` (scene の中は普通のコメントなので除く)。
    pub fn unused_doc_warnings(&self, warnings: &mut Vec<Warning>) {
        let used = self.used.borrow();
        let mut at_top = true;
        for (i, t) in self.tokens.iter().enumerate() {
            if !is_trivia(t.kind()) {
                at_top = false;
            }
            if t.kind() != SyntaxKind::LineComment {
                continue;
            }
            let offset = usize::from(t.text_range().start());
            if is_inner_doc(t.text()) {
                if !at_top {
                    warnings.push(
                        self.warning_at(
                            offset,
                            "`//!` is only read at the top of a file (before any item); \
                         it is ignored here"
                                .to_string(),
                        ),
                    );
                }
                continue;
            }
            if !is_outer_doc(t.text()) || used.contains(&i) || in_scene(t) {
                continue;
            }
            let message = match next_item_kind(&self.tokens[i + 1..]) {
                Some(SyntaxKind::ModDecl) => {
                    "a doc comment on `mod` is ignored; write `//!` at the top of the module's file"
                }
                Some(SyntaxKind::ImplBlock) => {
                    "a doc comment on an impl block is ignored; document its items instead"
                }
                _ => "this doc comment is not attached to anything biwadoc documents",
            };
            warnings.push(self.warning_at(offset, message.to_string()));
        }
    }
}

fn in_scene(t: &SyntaxToken) -> bool {
    t.parent_ancestors()
        .any(|n| n.kind() == SyntaxKind::SceneDef)
}

/// `tokens` の最初の trivia でないトークンが始める宣言のノードの種類。
fn next_item_kind(tokens: &[SyntaxToken]) -> Option<SyntaxKind> {
    let t = tokens.iter().find(|t| !is_trivia(t.kind()))?;
    t.parent_ancestors()
        .map(|n| n.kind())
        .find(|k| matches!(k, SyntaxKind::ModDecl | SyntaxKind::ImplBlock))
        .filter(|_| {
            // そのノードの最初のトークンであること (中の途中のトークンではない)。
            t.parent_ancestors()
                .find(|n| matches!(n.kind(), SyntaxKind::ModDecl | SyntaxKind::ImplBlock))
                .and_then(|n| SourceFile::first_token(&n))
                .is_some_and(|f| f == *t)
        })
}

/// `///` の後ろの行を、共通の字下げを取り除いてつなぐ (rustdoc と同じ)。
fn unindent(lines: &[&str]) -> String {
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    let out: Vec<&str> = lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                &l[indent..]
            }
        })
        .collect();
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::unindent;

    #[test]
    fn unindent_removes_the_common_indentation() {
        assert_eq!(unindent(&[" a", "", "   b"]), "a\n\n  b");
        assert_eq!(unindent(&["a", " b"]), "a\n b");
    }
}
