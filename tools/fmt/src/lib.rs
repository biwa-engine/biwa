//! Biwa のソースの formatter (biwafmt)。
//!
//! 仕様は `docs/formatter.md`。

pub mod cli;
pub mod config;
mod format;
mod verify;

pub use config::{Settings, find_package_root, read_settings, settings_for};

/// 整形できなかった理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// 構文エラーがある (整形しない)。(byte offset, メッセージ)。
    Syntax(Vec<(usize, String)>),
    /// 整形の前後でトークン列が変わってしまった (formatter の不具合)。
    Changed(String),
    /// その他 (formatter が扱えない形)。
    Unsupported(String),
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(errors) => {
                write!(f, "syntax error")?;
                if let Some((_, msg)) = errors.first() {
                    write!(f, ": {msg}")?;
                }
                if errors.len() > 1 {
                    write!(f, " (and {} more)", errors.len() - 1)?;
                }
                Ok(())
            }
            Self::Changed(msg) => write!(
                f,
                "formatting would change the program ({msg}); this is a bug in biwafmt"
            ),
            Self::Unsupported(msg) => write!(f, "cannot format: {msg}"),
        }
    }
}

impl std::error::Error for FormatError {}

/// ソース全体を整形する。改行は `\n` にそろえる。
pub fn format_source(src: &str, settings: &Settings) -> Result<String, FormatError> {
    let src = biwac_base::normalize_newlines(src.to_string());
    let parsed = biwa_lsp_parser::parse(&src);
    if !parsed.errors.is_empty() {
        return Err(FormatError::Syntax(
            parsed
                .errors
                .iter()
                .map(|e| (e.start, e.message.clone()))
                .collect(),
        ));
    }
    let root = parsed.syntax();
    let out = format::render(&src, &root, settings).map_err(FormatError::Unsupported)?;

    // 安全装置: 構文エラーが無く、トークン列が変わっていないこと。
    // (`BIWAFMT_SKIP_VERIFY` は formatter 自身のデバッグ用。)
    if std::env::var_os("BIWAFMT_SKIP_VERIFY").is_some() {
        return Ok(out);
    }
    let reparsed = biwa_lsp_parser::parse(&out);
    if !reparsed.errors.is_empty() {
        return Err(FormatError::Changed(format!(
            "the result has a syntax error: {}",
            reparsed.errors[0].message
        )));
    }
    verify::same_tokens(&verify::tokens_of(&src), &verify::tokens_of(&out))
        .map_err(FormatError::Changed)?;
    Ok(out)
}

/// 整形すると変わるか。
pub fn is_formatted(src: &str, settings: &Settings) -> Result<bool, FormatError> {
    let normalized = biwac_base::normalize_newlines(src.to_string());
    Ok(format_source(src, settings)? == normalized)
}
