use biwac_base::BiwacError;
use biwac_span::Span;

use crate::token::{CharKind, NCodeTkKindName, NCodeToken};

use ariadne::{Color, Label, Report, ReportKind, Source};

#[derive(Debug, Clone)]
pub enum NovelParseError {
    InvalidToken {
        expecteds: Vec<NCodeTkKindName>,
        found: Box<NCodeToken>,
    },
    InvalidChar {
        expecteds: Vec<CharKind>,
        found: CharKind,
        span: Span,
    },
    InvalidLineEnd {
        expecteds: Vec<NCodeTkKindName>,
        span: Span,
    },
    LineEndExpected {
        found: Box<NCodeToken>,
    },
    GeneralCommandLineOnlyPrefix {
        span: Span,
    },
    InvalidCloseLine {
        span: Span,
    },
    CloseLineExpected {
        span: Span,
    },
    /// `#select { .. }` の中に、腕 (`<式> => {`) でも閉じる `}` でもない行がある。
    SelectArmExpected {
        span: Span,
    },
    /// `#select { }` に腕が 1 つも無い。
    EmptySelect {
        span: Span,
    },
    StringLiteralNotClosed {
        span: Span,
    },

    /// 比較演算子の連鎖 (`a < b < c`、`a == b == c`)。
    ChainedComparison {
        first: biwac_ast::BinOperator,
        first_span: Span,
        second: biwac_ast::BinOperator,
        second_span: Span,
    },

    /// 文字列リテラルの中の `\` に、知らない文字が続いている。
    ///
    /// 黙って `\` を残さないのは、あとから `\u` のような形を足したときに
    /// 既存のコードの意味が変わってしまうからである。
    UnknownEscape {
        found: char,
        span: Span,
    },

    /// `$` の後ろが埋め込み式の形になっていない。
    EmbeddedExpressionExpected {
        span: Span,
    },

    /// 埋め込み式の括弧が同じ行で閉じていない。
    EmbeddedExpressionNotClosed {
        span: Span,
    },

    /// 埋め込み式が呼び出しで終わっていない。
    ///
    /// どこまでが式でどこからが地の文かを決められないため、
    /// `$` の形は必ず `)` で終わらなければならない。
    EmbeddedExpressionMustEndWithCall {
        span: Span,
    },
}

impl BiwacError for NovelParseError {
    fn print_error_message(&self, ctx: &biwac_base::ErrorContext) {
        match self {
            Self::InvalidToken { expecteds, found } => {
                let modsrc = ctx.srcs.mods.get(&found.span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(found.span.begin());
                let end = modsrc.char_offset(found.span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Unexpected token found.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message(if expecteds.is_empty() {
                                format!(
                                    "Another token expected, but found {}.",
                                    found.kind.pattern()
                                )
                            } else if expecteds.len() == 1 {
                                format!(
                                    "Expected {}, but found {}.",
                                    format_token_kinds(expecteds),
                                    found.kind.pattern()
                                )
                            } else {
                                format!(
                                    "Expected one of {}, but found {}.",
                                    format_token_kinds(expecteds),
                                    found.kind.pattern()
                                )
                            })
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::InvalidChar {
                expecteds,
                found,
                span,
            } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Unexpected character found.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message(if expecteds.is_empty() {
                                format!(
                                    "Another character expected, but found {}.",
                                    found.pattern()
                                )
                            } else if expecteds.len() == 1 {
                                format!(
                                    "Expected {}, but found {}.",
                                    format_char_kinds(expecteds),
                                    found.pattern()
                                )
                            } else {
                                format!(
                                    "Expected one of {}, but found {}.",
                                    format_char_kinds(expecteds),
                                    found.pattern()
                                )
                            })
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::ChainedComparison {
                first,
                first_span,
                second,
                second_span,
            } => print_chained_comparison(ctx, *first, first_span, *second, second_span),
            Self::StringLiteralNotClosed { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Closing double quotation ( `\"` ) expected, but not found.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("`\"` expected")
                            .with_color(Color::Red),
                    )
                    .with_note("a string literal in a scene block must be closed on the same line")
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::UnknownEscape { found, span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message(format!("unknown escape `\\{found}` in a string literal"))
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("not an escape")
                            .with_color(Color::Red),
                    )
                    .with_note(format!(
                        "biwa understands {}; write `\\\\` for a backslash itself",
                        biwac_base::known_escapes()
                    ))
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::EmbeddedExpressionExpected { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("`$` must be followed by an embedded expression.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("an identifier or `(` is expected here")
                            .with_color(Color::Red),
                    )
                    .with_note(
                        "write `$(expr)` or `$name(..)`; to put a literal `$` in the text, write `\\$`",
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::EmbeddedExpressionNotClosed { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Closing `)` expected, but not found.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("this is never closed")
                            .with_color(Color::Red),
                    )
                    .with_note("an embedded expression must be closed on the same line")
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::EmbeddedExpressionMustEndWithCall { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("An embedded expression must end with a call.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("this does not end with `)`")
                            .with_color(Color::Red),
                    )
                    .with_note(
                        "otherwise the end of the expression cannot be told from the text \
                         that follows; write `$(player.hp)` instead of `$player.hp`",
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::InvalidLineEnd { expecteds, span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("The line ended in the middle of an expression.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message(if expecteds.is_empty() {
                                "More is expected here.".to_string()
                            } else {
                                format!("Expected {} here.", format_token_kinds(expecteds))
                            })
                            .with_color(Color::Red),
                    )
                    .with_note("a command line in a scene block must fit on one line")
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::LineEndExpected { found } => {
                let modsrc = ctx.srcs.mods.get(&found.span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(found.span.begin());
                let end = modsrc.char_offset(found.span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Unexpected token found.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message(format!(
                                "Expected the end of the line, but found {}.",
                                found.kind.pattern()
                            ))
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::GeneralCommandLineOnlyPrefix { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("This command line has no command.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("`#` must be followed by a statement.")
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::InvalidCloseLine { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("The line closing the scene block has something else on it.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("`}}` must be alone on its line.")
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::SelectArmExpected { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("Only choices can be written directly in `#select`.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("`<expression> => {` or `}` is expected here")
                            .with_color(Color::Red),
                    )
                    .with_note("a choice line has no `#`; write the text of the choice inside its `{ .. }`")
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::EmptySelect { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("`#select` has no choices.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("write at least one `<expression> => { .. }`")
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
            Self::CloseLineExpected { span } => {
                let modsrc = ctx.srcs.mods.get(&span.module()).unwrap();

                let file_name = modsrc.modu.file_name();
                let begin = modsrc.char_offset(span.begin());
                let end = modsrc.char_offset(span.end());

                Report::build(ReportKind::Error, (file_name.as_str(), begin..end))
                    .with_message("This scene block is not closed.")
                    .with_label(
                        Label::new((file_name.as_str(), begin..end))
                            .with_message("`}}` expected")
                            .with_color(Color::Red),
                    )
                    .finish()
                    .print((file_name.as_str(), Source::from(&modsrc.src)))
                    .unwrap();
            }
        }
    }
}

fn format_token_kinds(kinds: &[NCodeTkKindName]) -> String {
    if kinds.is_empty() {
        "".to_string()
    } else if kinds.len() == 1 {
        kinds[0].to_string()
    } else if kinds.len() == 2 {
        format!("{} or {}", kinds.first().unwrap(), kinds.last().unwrap())
    } else {
        format!(
            "{} or {}",
            kinds[..kinds.len() - 1]
                .iter()
                .map(|kind| kind.to_string())
                .collect::<Vec<_>>()
                .join(", "),
            kinds[kinds.len() - 1..][0]
        )
    }
}

fn format_char_kinds(kinds: &[CharKind]) -> String {
    if kinds.is_empty() {
        "".to_string()
    } else if kinds.len() == 1 {
        kinds[0].pattern().to_string()
    } else if kinds.len() == 2 {
        format!(
            "{} or {}",
            kinds.first().unwrap().pattern(),
            kinds.last().unwrap().pattern()
        )
    } else {
        format!(
            "{} or {}",
            kinds[..kinds.len() - 1]
                .iter()
                .map(|kind| kind.pattern().to_string())
                .collect::<Vec<_>>()
                .join(", "),
            kinds[kinds.len() - 1..][0].pattern()
        )
    }
}

/// 比較の連鎖の診断。通常コードとノベル DSL で同じ文面にする。
pub fn print_chained_comparison(
    ctx: &biwac_base::ErrorContext,
    first: biwac_ast::BinOperator,
    first_span: &Span,
    second: biwac_ast::BinOperator,
    second_span: &Span,
) {
    let modsrc = ctx.srcs.mods.get(&second_span.module()).unwrap();

    let file_name = modsrc.modu.file_name();
    let first_range = modsrc.char_offset(first_span.begin())..modsrc.char_offset(first_span.end());
    let second_range =
        modsrc.char_offset(second_span.begin())..modsrc.char_offset(second_span.end());

    Report::build(
        ReportKind::Error,
        (file_name.as_str(), second_range.clone()),
    )
    .with_message("Comparison operators cannot be chained.")
    .with_label(
        Label::new((file_name.as_str(), first_range))
            .with_message(format!("`{first}` is here"))
            .with_color(Color::Blue),
    )
    .with_label(
        Label::new((file_name.as_str(), second_range))
            .with_message(format!("`{second}` cannot follow another comparison"))
            .with_color(Color::Red),
    )
    .with_note("Split it with `&&` (`a < b && b < c`) or add parentheses.")
    .finish()
    .print((file_name.as_str(), Source::from(&modsrc.src)))
    .unwrap();
}
