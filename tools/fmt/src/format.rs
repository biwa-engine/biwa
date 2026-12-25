//! 整形の本体。
//!
//! 方針 (`docs/formatter.md`):
//!
//! - 改行は書いたまま残す。トークンの間に改行があれば残し、無ければ足さない。
//!   例外は chain の行頭の `.` で、前の行の末尾へ移す。
//! - 整えるのは、インデント・行の中の空白・行末の空白・空行・末尾の `,` だけ。
//! - scene の地の文は、行頭の「インデント幅 × 深さ」までの空白だけを置き換える。
//!   それより多い空白と行末の空白は本文なので残す (コンパイラと同じ規則)。
//! - native 実装の `{{ .. }}` の中身は、インデントをずらすだけで中は触らない。
//!
//! 流れ:
//!
//! 1. CST の葉 (トークン) を順に並べる ([`Tok`])。
//! 2. トークン列への編集 (末尾の `,` を足す・消す、行頭の `.` を移す) を決める ([`Edits`])。
//! 3. 編集後のトークン列を行に分ける ([`Line`])。
//! 4. 行ごとにインデントの深さを決める ([`indent`])。
//! 5. 行を書き出す。

use std::collections::{HashMap, HashSet};

use biwa_lsp_lexer::SyntaxKind as K;
use biwa_lsp_parser::BiwaLanguage;

use crate::Settings;

type Node = rowan::SyntaxNode<BiwaLanguage>;

/// CST の葉 1 つ。
#[derive(Debug, Clone)]
pub(crate) struct Tok {
    pub kind: K,
    pub text: String,
    /// 親ノードの種類。
    pub parent: K,
    /// 属性 `[[ .. ]]` の中か。
    pub in_attr: bool,
    /// 地の文の `$` 埋め込み式の中か。
    pub in_novel_expr: bool,
    /// 元のソースの byte offset。足したトークンは直前のトークンの終わり。
    pub start: usize,
    pub end: usize,
    /// 足したトークンか。
    pub synthetic: bool,
}

impl Tok {
    fn synthetic(kind: K, text: &str, at: usize, parent: K) -> Self {
        Self {
            kind,
            text: text.to_string(),
            parent,
            in_attr: false,
            in_novel_expr: false,
            start: at,
            end: at,
            synthetic: true,
        }
    }
}

pub(crate) fn is_trivia(k: K) -> bool {
    matches!(k, K::Whitespace | K::Newline | K::LineComment)
}

fn is_opener(k: K) -> bool {
    matches!(k, K::LParen | K::LBracket | K::LBrace | K::DoubleLBrace)
}

fn is_closer(k: K) -> bool {
    matches!(k, K::RParen | K::RBracket | K::RBrace | K::DoubleRBrace)
}

/// 地の文の行を作るトークン。
fn is_novel_kind(k: K) -> bool {
    matches!(k, K::NovelText | K::NovelDollar | K::NovelAt | K::NovelWait)
}

/// 二項演算子 (行末にあれば次の行は式の続き)。
fn is_binary_op(k: K) -> bool {
    matches!(
        k,
        K::Plus
            | K::Minus
            | K::Star
            | K::Slash
            | K::Percent
            | K::AmpAmp
            | K::PipePipe
            | K::EqEq
            | K::BangEq
            | K::Lt
            | K::Gt
            | K::LtEq
            | K::GtEq
            | K::Amp
            | K::Pipe
            | K::Caret
            | K::LtLt
            | K::GtGt
            | K::Eq
            | K::PlusEq
            | K::MinusEq
            | K::StarEq
            | K::SlashEq
            | K::PercentEq
            | K::AmpEq
            | K::PipeEq
            | K::CaretEq
            | K::LtLtEq
            | K::GtGtEq
            | K::FatArrow
            | K::Arrow
            | K::SceneArrow
            | K::KwAs
    )
}

/// 末尾の `,` を整える対象のリスト (開き括弧の親ノードの種類)。
fn is_list(parent: K, opener: K) -> bool {
    match parent {
        K::CallArgList
        | K::FunctionArgDecl
        | K::MethodArgDecl
        | K::StructLiteral
        | K::StructDef
        | K::EnumDef
        | K::VariantDecl
        | K::PatternStructFields
        | K::PatternTupleFields
        | K::MatchExpr
        | K::MatchStmt => true,
        K::FnLiteral => opener == K::LParen,
        _ => false,
    }
}

/// CST の葉を順に並べる。
pub(crate) fn collect_tokens(root: &Node) -> Vec<Tok> {
    let mut out = Vec::new();
    for t in root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        let parent = t.parent().map(|p| p.kind()).unwrap_or(K::Root);
        let mut in_attr = false;
        let mut in_novel_expr = false;
        for a in t.parent_ancestors() {
            match a.kind() {
                K::Attribute => in_attr = true,
                K::NovelEmbeddedExpr => in_novel_expr = true,
                _ => {}
            }
        }
        out.push(Tok {
            kind: t.kind(),
            text: t.text().to_string(),
            parent,
            in_attr,
            in_novel_expr,
            start: t.text_range().start().into(),
            end: t.text_range().end().into(),
            synthetic: false,
        });
    }
    out
}

/// 対応する括弧の位置。
fn match_brackets(toks: &[Tok]) -> Vec<Option<usize>> {
    let mut matching = vec![None; toks.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if is_opener(t.kind) {
            stack.push(i);
        } else if is_closer(t.kind)
            && let Some(o) = stack.pop()
        {
            matching[o] = Some(i);
            matching[i] = Some(o);
        }
    }
    matching
}

/// トークン列への編集。
#[derive(Default)]
struct Edits {
    deleted: HashSet<usize>,
    inserted_after: HashMap<usize, Vec<Tok>>,
}

impl Edits {
    fn insert_after(&mut self, i: usize, tok: Tok) {
        self.inserted_after.entry(i).or_default().push(tok);
    }
}

/// `i` の前の、トリビアでないトークン。
fn prev_significant(toks: &[Tok], i: usize) -> Option<usize> {
    (0..i).rev().find(|&j| !is_trivia(toks[j].kind))
}

/// `i` の後ろの、トリビアでないトークン。
fn next_significant(toks: &[Tok], i: usize) -> Option<usize> {
    (i + 1..toks.len()).find(|&j| !is_trivia(toks[j].kind))
}

/// `i` が行の最初のトークンか (前に空白しか無い)。
fn first_on_line(toks: &[Tok], i: usize) -> bool {
    for j in (0..i).rev() {
        match toks[j].kind {
            K::Whitespace => continue,
            K::Newline => return true,
            _ => return false,
        }
    }
    true
}

/// `a` から `b` (どちらも含まない) の間に改行があるか。
fn newline_between(toks: &[Tok], a: usize, b: usize) -> bool {
    toks[a + 1..b]
        .iter()
        .any(|t| t.kind == K::Newline || (t.kind == K::NativeBody && t.text.contains('\n')))
}

fn decide_edits(root: &Node, toks: &[Tok], matching: &[Option<usize>]) -> Edits {
    let mut edits = Edits::default();
    let by_start: HashMap<usize, usize> = toks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.start != t.end)
        .map(|(i, t)| (t.start, i))
        .collect();

    for i in 0..toks.len() {
        let t = &toks[i];

        // chain の行頭の `.` は前の行の末尾へ移す。
        if t.kind == K::Dot && first_on_line(toks, i) && !t.in_novel_expr {
            if let Some(j) = prev_significant(toks, i)
                && !is_novel_kind(toks[j].kind)
                && !toks[j].in_novel_expr
                && toks[j].kind != K::NativeBody
            {
                edits.deleted.insert(i);
                edits.insert_after(j, Tok::synthetic(K::Dot, ".", toks[j].end, K::PostfixExpr));
            }
            continue;
        }

        // 複数行のリストで、閉じ括弧が自分の行にあるなら、最後の要素の後ろに `,` を足す。
        if matches!(t.kind, K::RParen | K::RBracket | K::RBrace)
            && first_on_line(toks, i)
            && let Some(o) = matching[i]
            && is_list(toks[o].parent, toks[o].kind)
            && let Some(j) = prev_significant(toks, i)
            && j != o
            && toks[j].kind != K::Comma
            // 可変長引数 (`xs: T...`) の後ろには `,` を置けない。
            && toks[j].kind != K::Ellipsis
        {
            edits.insert_after(
                j,
                Tok::synthetic(K::Comma, ",", toks[j].end, toks[o].parent),
            );
            continue;
        }

        // 1 行のリストの末尾の `,` は消す。
        if t.kind == K::Comma
            && let Some(n) = next_significant(toks, i)
            && matches!(toks[n].kind, K::RParen | K::RBracket | K::RBrace)
            && let Some(o) = matching[n]
            && is_list(toks[o].parent, toks[o].kind)
            && !newline_between(toks, o, n)
        {
            edits.deleted.insert(i);
        }
    }

    // 複数行の match では、ブロックを本体に持つ腕の後ろにも `,` を置く。
    for arm in root.descendants().filter(|n| n.kind() == K::MatchArm) {
        let Some(m) = arm.parent() else { continue };
        let Some(open) = m
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| t.kind() == K::LBrace)
        else {
            continue;
        };
        let Some(&o) = by_start.get(&usize::from(open.text_range().start())) else {
            continue;
        };
        let Some(close) = matching[o] else { continue };
        if !newline_between(toks, o, close) {
            continue;
        }
        let Some(last) = arm
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| !is_trivia(t.kind()))
            .last()
        else {
            continue;
        };
        // 腕のノードが自分の `,` を含んでいることがある。
        if last.kind() == K::Comma {
            continue;
        }
        let Some(&j) = by_start.get(&usize::from(last.text_range().start())) else {
            continue;
        };
        let Some(n) = next_significant(toks, j) else {
            continue;
        };
        if n == close || toks[n].kind == K::Comma {
            continue;
        }
        edits.insert_after(j, Tok::synthetic(K::Comma, ",", toks[j].end, m.kind()));
    }

    edits
}

/// 編集を当てたトークン列。
fn apply_edits(toks: &[Tok], edits: &Edits) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    for (i, t) in toks.iter().enumerate() {
        if !edits.deleted.contains(&i) {
            out.push(t.clone());
        }
        if let Some(ins) = edits.inserted_after.get(&i) {
            out.extend(ins.iter().cloned());
        }
    }
    out
}

/// 1 行。
#[derive(Debug)]
pub(crate) enum Line {
    Blank,
    /// コメントだけの行。
    Comment(String),
    /// コードの行。
    Code {
        toks: Vec<Tok>,
        /// 行末コメント。
        comment: Option<String>,
        /// native 実装の `{{` の後ろの、同じ行の残り (ふつうは無い)。
        native_tail: Option<String>,
    },
    /// 地の文の行。元の行をそのまま持つ (行頭の空白を含む)。
    Novel {
        raw: String,
        chara: bool,
    },
    /// native 実装の中身の行。`opener` は `{{` のある行。
    NativeInner {
        raw: String,
        opener: usize,
    },
}

/// 編集後のトークン列を行に分ける。
fn split_lines(src: &str, toks: &[Tok]) -> Result<(Vec<Line>, Vec<usize>), String> {
    let mut lines = Vec::new();
    // 各行の元の行頭の byte offset (元のインデントを測るため)。
    let mut starts = Vec::new();
    let mut cur: Vec<Tok> = Vec::new();
    let mut cur_start = 0usize;
    let mut native_tail: Option<String> = None;

    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        match t.kind {
            K::Newline => {
                lines.push(finish_line(
                    src,
                    &cur,
                    cur_start,
                    t.start,
                    native_tail.take(),
                )?);
                starts.push(cur_start);
                cur.clear();
                cur_start = t.end;
            }
            K::NativeBody if t.text.contains('\n') => {
                let pieces: Vec<&str> = t.text.split('\n').collect();
                let first = pieces[0];
                if !first.trim().is_empty() {
                    native_tail = Some(first.trim_end().to_string());
                }
                lines.push(finish_line(
                    src,
                    &cur,
                    cur_start,
                    t.start,
                    native_tail.take(),
                )?);
                starts.push(cur_start);
                cur.clear();
                let opener = lines.len() - 1;
                let mut offset = t.start + first.len() + 1;
                for piece in &pieces[1..pieces.len() - 1] {
                    lines.push(Line::NativeInner {
                        raw: piece.to_string(),
                        opener,
                    });
                    starts.push(offset);
                    offset += piece.len() + 1;
                }
                let last = pieces[pieces.len() - 1];
                if !last.trim().is_empty() {
                    return Err("text before `}}` on the closing line of a native body".into());
                }
                cur_start = offset;
            }
            K::Eof => {}
            _ => cur.push(t.clone()),
        }
        i += 1;
    }
    if !cur.is_empty() || cur_start < src.len() {
        lines.push(finish_line(
            src,
            &cur,
            cur_start,
            src.len(),
            native_tail.take(),
        )?);
        starts.push(cur_start);
    }
    Ok((lines, starts))
}

fn finish_line(
    src: &str,
    toks: &[Tok],
    start: usize,
    end: usize,
    native_tail: Option<String>,
) -> Result<Line, String> {
    // 空白だけの地の文の断片は空白として扱う。
    let significant: Vec<&Tok> = toks
        .iter()
        .filter(|t| {
            t.kind != K::Whitespace && !(t.kind == K::NovelText && t.text.trim().is_empty())
        })
        .collect();
    let Some(first) = significant.first() else {
        return Ok(Line::Blank);
    };
    if is_novel_kind(first.kind) || first.in_novel_expr || first.parent == K::NovelCharaLine {
        if toks.iter().any(|t| t.synthetic) {
            return Err("internal error: edited a line of prose".into());
        }
        return Ok(Line::Novel {
            raw: src[start..end].to_string(),
            chara: first.kind == K::NovelAt,
        });
    }
    if significant.len() == 1 && first.kind == K::LineComment {
        return Ok(Line::Comment(first.text.trim_end().to_string()));
    }
    let mut code: Vec<Tok> = significant.into_iter().cloned().collect();
    let comment = match code.last() {
        Some(t) if t.kind == K::LineComment => {
            Some(code.pop().unwrap().text.trim_end().to_string())
        }
        _ => None,
    };
    if code.iter().any(|t| t.kind == K::LineComment) {
        return Err("internal error: a comment in the middle of a line".into());
    }
    Ok(Line::Code {
        toks: code,
        comment,
        native_tail,
    })
}

/// 括弧の前の要素が「値の終わり」か (`f(`・`Vec[` のように空白を置かない)。
fn is_operand_end(k: K) -> bool {
    matches!(
        k,
        K::Ident
            | K::KwSelf
            | K::KwSelfType
            | K::KwInt
            | K::KwUint
            | K::KwFloat
            | K::KwBool
            | K::KwFn
            | K::KwPub
            | K::KwImpl
            | K::KwSuper
            | K::KwPackage
            | K::RParen
            | K::RBracket
    )
}

/// 同じ行で隣り合う 2 つのトークンの間に空白を 1 つ置くか。
fn space_between(a: &Tok, b: &Tok) -> bool {
    // `{{` / `}}` と読まれないように。
    if (a.kind == K::LBrace && b.kind == K::LBrace) || (a.kind == K::RBrace && b.kind == K::RBrace)
    {
        return true;
    }
    if matches!(
        b.kind,
        K::Comma
            | K::Semi
            | K::RParen
            | K::RBracket
            | K::Dot
            | K::ColonColon
            | K::Colon
            | K::Ellipsis
    ) {
        return false;
    }
    if matches!(
        a.kind,
        K::LParen | K::LBracket | K::Dot | K::ColonColon | K::NovelHash | K::NovelDollar
    ) {
        return false;
    }
    // 単項演算子の後ろ。
    if matches!(a.kind, K::Minus | K::Bang | K::Plus) && a.parent == K::UnaryExpr {
        return false;
    }
    // 属性の中の `=` は詰める (`[[native(arch="wasm")]]`)。
    if (a.kind == K::Eq && a.in_attr) || (b.kind == K::Eq && b.in_attr) {
        return false;
    }
    match b.kind {
        K::LParen | K::LBracket => !is_operand_end(a.kind),
        K::RBrace => a.kind != K::LBrace,
        _ => true,
    }
}

/// インデントを決めるための、括弧 1 つぶんの文脈。
#[derive(Debug, Clone)]
struct Ctx {
    /// 開き括弧のある行の深さ。閉じ括弧で始まる行はこの深さに戻る。
    opener_level: usize,
    /// 中の行の深さ。
    content_level: usize,
    /// 開き括弧の種類。
    kind: K,
    /// 式の続きの行の深さ (続きの行が始まったら決まる)。
    cont_level: Option<usize>,
    /// 前の行が式の続きを求めて終わったか (`.` や二項演算子)。
    pending_cont: bool,
}

/// 各行の深さ。
pub(crate) struct Indents {
    pub levels: Vec<usize>,
    /// 行の始まりで一番内側の括弧の種類 (空行の扱いに使う)。
    pub ctx_kind: Vec<Option<K>>,
}

pub(crate) fn indent(lines: &[Line]) -> Indents {
    let n = lines.len();
    let mut levels = vec![0usize; n];
    let mut ctx_kind = vec![None; n];
    let root = Ctx {
        opener_level: 0,
        content_level: 0,
        kind: K::Root,
        cont_level: None,
        pending_cont: false,
    };
    let mut stack: Vec<Ctx> = vec![root];
    // コメントの行は後で決める。(行, 次の行が閉じ括弧で始まるときの深さ) を覚えておく。
    let mut content_before: Vec<usize> = vec![0; n];

    for (li, line) in lines.iter().enumerate() {
        let top = stack.last().unwrap();
        ctx_kind[li] = (stack.len() > 1).then_some(top.kind);
        content_before[li] = top.content_level;
        match line {
            Line::Blank | Line::Comment(_) | Line::NativeInner { .. } => {}
            Line::Novel { .. } => {
                let top = stack.last_mut().unwrap();
                levels[li] = top.content_level;
                top.cont_level = None;
                top.pending_cont = false;
            }
            Line::Code { toks, .. } => {
                let first = toks[0].kind;
                let last = toks.last().unwrap().kind;
                let starts_with_closer = is_closer(first);
                let level = if starts_with_closer {
                    stack.last().unwrap().opener_level
                } else {
                    let top = stack.last_mut().unwrap();
                    let cont = top.pending_cont || (is_binary_op(first) && first != K::Minus);
                    if cont {
                        *top.cont_level.get_or_insert(top.content_level + 1)
                    } else {
                        top.cont_level = None;
                        top.content_level
                    }
                };
                levels[li] = level;

                // この行で一番浅くなったところ。それより深い文脈はこの行で開いたもの。
                let mut min_depth = stack.len();
                // この行で開く括弧の基準の深さ。前の行から続く括弧をこの行で閉じたら、
                // その括弧を開いた行の深さに戻す (`} else if f(` の次の行の `b) {` の本体は、`}` の行と同じ基準)。
                let mut open_level = level;
                for t in toks {
                    if is_opener(t.kind) {
                        stack.push(Ctx {
                            opener_level: open_level,
                            content_level: open_level + 1,
                            kind: t.kind,
                            cont_level: None,
                            pending_cont: false,
                        });
                    } else if is_closer(t.kind) && stack.len() > 1 {
                        let closed = stack.pop().unwrap();
                        if stack.len() < min_depth {
                            min_depth = stack.len();
                            open_level = open_level.min(closed.opener_level);
                        }
                    }
                }
                let ends_cont = last == K::Dot || is_binary_op(last);
                let opened_here = stack.len() > min_depth;
                let top = stack.last_mut().unwrap();
                top.pending_cont = ends_cont;
                if ends_cont && top.cont_level.is_none() && opened_here {
                    // `child(Box::new().` — chain の頭は開き括弧の行にある。中の行は括弧の深さのまま。
                    top.cont_level = Some(top.content_level);
                }
            }
        }
    }

    // コメントの行は次のコードの行に合わせる。次が閉じ括弧で始まる行なら、閉じる前の中の深さ。
    let mut next: Option<usize> = None;
    for li in (0..n).rev() {
        match &lines[li] {
            Line::Comment(_) => {
                levels[li] = next.unwrap_or(content_before[li]);
            }
            Line::Code { toks, .. } => {
                next = Some(if is_closer(toks[0].kind) {
                    content_before[li]
                } else {
                    levels[li]
                });
            }
            Line::Novel { .. } => next = Some(levels[li]),
            Line::Blank | Line::NativeInner { .. } => {}
        }
    }

    Indents { levels, ctx_kind }
}

/// 元の行頭の空白の幅 (文字数)。
fn leading_width(src: &str, start: usize) -> usize {
    src[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count()
}

/// 地の文の行のうち、コンパイラがインデントとして読み飛ばす部分を除いた残り (本文)。
///
/// `biwac_novel_parser` と同じく、行頭から `limit` バイト未満の位置にある空白だけを読み飛ばす。
fn novel_content(raw: &str, limit: usize) -> Option<&str> {
    let mut cut = 0;
    for (i, c) in raw.char_indices() {
        if i < limit && c.is_whitespace() {
            cut = i + 1;
        } else {
            break;
        }
    }
    raw.is_char_boundary(cut).then(|| &raw[cut..])
}

pub(crate) fn render(src: &str, root: &Node, settings: &Settings) -> Result<String, String> {
    let toks = collect_tokens(root);
    let matching = match_brackets(&toks);
    let edits = decide_edits(root, &toks, &matching);
    let toks = apply_edits(&toks, &edits);
    let (lines, starts) = split_lines(src, &toks)?;
    let Indents { levels, ctx_kind } = indent(&lines);
    let w = settings.indent_width;

    let mut out: Vec<Option<String>> = Vec::with_capacity(lines.len());
    for (li, line) in lines.iter().enumerate() {
        let pad = " ".repeat(levels[li] * w);
        let text = match line {
            Line::Blank => None,
            Line::Comment(c) => Some(format!("{pad}{c}")),
            Line::Code {
                toks,
                comment,
                native_tail,
            } => {
                let mut s = pad.clone();
                for (k, t) in toks.iter().enumerate() {
                    if k > 0 && space_between(&toks[k - 1], t) {
                        s.push(' ');
                    }
                    s.push_str(&t.text);
                }
                if let Some(tail) = native_tail {
                    s.push_str(tail);
                }
                if let Some(c) = comment {
                    s.push(' ');
                    s.push_str(c);
                }
                Some(s)
            }
            Line::Novel { raw, chara } => {
                let content = if *chara {
                    Some(raw.trim_start())
                } else {
                    novel_content(raw, levels[li] * w)
                };
                match content {
                    Some(c) => Some(format!("{pad}{c}")),
                    // インデントとして読み飛ばす範囲が文字の途中で切れる (全角空白など)。そのまま残す。
                    None => Some(raw.clone()),
                }
            }
            Line::NativeInner { raw, opener } => {
                if raw.trim().is_empty() {
                    Some(raw.clone())
                } else {
                    let old = leading_width(src, starts[*opener]) as isize;
                    let new = (levels[*opener] * w) as isize;
                    let delta = new - old;
                    Some(shift(raw, delta))
                }
            }
        };
        out.push(text);
    }

    // 空行を整える。
    let mut result: Vec<String> = Vec::with_capacity(out.len());
    let mut i = 0;
    while i < out.len() {
        if out[i].is_some() {
            result.push(out[i].take().unwrap());
            i += 1;
            continue;
        }
        let run_start = i;
        while i < out.len() && out[i].is_none() {
            i += 1;
        }
        let run = i - run_start;
        // ファイルの先頭と末尾の空行は消す。
        if run_start == 0 || i == out.len() {
            continue;
        }
        // `{` の直後と `}` の直前の空行は消す。
        let after_open = matches!(&lines[run_start - 1], Line::Code { toks, .. } if toks.last().unwrap().kind == K::LBrace);
        let before_close =
            matches!(&lines[i], Line::Code { toks, .. } if toks[0].kind == K::RBrace);
        if after_open || before_close {
            continue;
        }
        // 式の途中 (`(` / `[` の中) の空行は 1 行にまとめる。
        let keep = match ctx_kind[run_start] {
            Some(K::LParen) | Some(K::LBracket) => 1,
            _ => run,
        };
        for _ in 0..keep {
            result.push(String::new());
        }
    }

    let mut s = result.join("\n");
    s.push('\n');
    Ok(s)
}

/// 行頭の空白を `delta` だけずらす。
fn shift(raw: &str, delta: isize) -> String {
    if delta >= 0 {
        format!("{}{raw}", " ".repeat(delta as usize))
    } else {
        let lead = raw.len() - raw.trim_start_matches(' ').len();
        let cut = lead.min((-delta) as usize);
        raw[cut..].to_string()
    }
}
