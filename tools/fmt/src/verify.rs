//! 整形の前後で意味が変わっていないかを確かめる。
//!
//! 空白とコメント以外のトークン列を比べる。整形が変えてよいものは比べる前に揃える:
//!
//! - 閉じ括弧の直前の `,` と、match の腕の間の `,` (末尾の `,` を足す・消すため)。
//! - 行頭の地の文の前の空白 (インデントを置き換えるため。本文の側は整形が残す)。
//! - native 実装の中身の各行の行頭の空白 (インデントをずらすため)。

use biwa_lsp_lexer::SyntaxKind as K;

use crate::format::{Tok, collect_tokens, is_trivia};

fn normalized(toks: &[Tok]) -> Vec<(K, String)> {
    let sig: Vec<(usize, &Tok)> = toks
        .iter()
        .enumerate()
        .filter(|(_, t)| !is_trivia(t.kind) && t.kind != K::Eof)
        .collect();
    let mut out = Vec::new();
    for (k, (i, t)) in sig.iter().enumerate() {
        match t.kind {
            K::Comma => {
                let next_is_closer = sig
                    .get(k + 1)
                    .is_some_and(|(_, n)| matches!(n.kind, K::RParen | K::RBracket | K::RBrace));
                let between_arms = matches!(t.parent, K::MatchExpr | K::MatchStmt | K::MatchArm);
                if next_is_closer || between_arms {
                    continue;
                }
                out.push((t.kind, t.text.clone()));
            }
            K::NovelText => {
                let at_line_start = *i == 0
                    || toks[..*i]
                        .iter()
                        .rev()
                        .find(|p| p.kind != K::Whitespace)
                        .is_none_or(|p| p.kind == K::Newline);
                let text = if at_line_start {
                    t.text.trim_start().to_string()
                } else {
                    t.text.clone()
                };
                if !text.is_empty() {
                    out.push((t.kind, text));
                }
            }
            K::NativeBody => {
                let text: Vec<&str> = t.text.split('\n').map(str::trim_start).collect();
                out.push((t.kind, text.join("\n")));
            }
            _ => out.push((t.kind, t.text.clone())),
        }
    }
    out
}

/// 違っていれば、最初に違うところの説明を返す。
pub(crate) fn same_tokens(before: &[Tok], after: &[Tok]) -> Result<(), String> {
    let a = normalized(before);
    let b = normalized(after);
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            return Err(format!(
                "token #{i} changed: {:?} {:?} -> {:?} {:?}",
                x.0, x.1, y.0, y.1
            ));
        }
    }
    if a.len() != b.len() {
        return Err(format!("token count changed: {} -> {}", a.len(), b.len()));
    }
    Ok(())
}

pub(crate) fn tokens_of(src: &str) -> Vec<Tok> {
    collect_tokens(&biwa_lsp_parser::parse(src).syntax())
}
