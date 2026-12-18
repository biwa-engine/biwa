//! フォントの候補の列 (`text_font` property と `sys_content_push_text` の `font`)。
//!
//! std (`library/std/src/game/runtime/font.biwa`) が作る文字列を解析する。CSS の font-family の文字列ではない。
//!
//! - 候補を `\n` で区切る。前の候補ほど優先。
//! - 候補は種類と値を `\t` で区切る:
//!   - `files\t<path>\t<path>...`: 同梱したフォントファイルの組 (`assets/` 基準の相対パス。1 つ以上)
//!   - `generic\t<name>`: 汎用ファミリー。`serif` / `sans-serif` / `monospace`
//!
//! どの候補にも無い字は、整形する側がエンジンの既定 (sans-serif) で描く。

use std::sync::Arc;

use crate::image::normalize_asset_path;

/// CSS Fonts の汎用ファミリー (の一部)。実体は端末のフォント。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenericFamily {
    Serif,
    SansSerif,
    Monospace,
}

/// 候補 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FontCandidate {
    /// 同梱したフォントファイルの組 (太さ違いなど)。パスは検査して均したもの。空ではない。
    Files(Vec<String>),
    Generic(GenericFamily),
}

/// 候補の列。空ではない。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontStack {
    pub candidates: Vec<FontCandidate>,
}

/// 書式で持ち回るときの形 (文字の断片ごとに複製されるので共有する)。
pub type SharedFontStack = Arc<FontStack>;

impl FontStack {
    /// std の形式を解析する。空文字列は `Ok(None)` (指定なし)。
    pub fn parse(value: &str) -> Result<Option<Self>, String> {
        if value.is_empty() {
            return Ok(None);
        }
        let mut candidates = Vec::new();
        for line in value.split('\n') {
            let mut fields = line.split('\t');
            match fields.next() {
                Some("files") => {
                    let paths = fields.map(normalize_asset_path).collect::<Result<Vec<_>, _>>()?;
                    if paths.is_empty() {
                        return Err(format!("font files without a path: {value:?}"));
                    }
                    candidates.push(FontCandidate::Files(paths));
                }
                Some("generic") => {
                    let generic = match (fields.next(), fields.next()) {
                        (Some("serif"), None) => GenericFamily::Serif,
                        (Some("sans-serif"), None) => GenericFamily::SansSerif,
                        (Some("monospace"), None) => GenericFamily::Monospace,
                        _ => return Err(format!("unknown generic font family: {line:?}")),
                    };
                    candidates.push(FontCandidate::Generic(generic));
                }
                _ => return Err(format!("malformed font: {value:?}")),
            }
        }
        Ok(Some(Self { candidates }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_files_and_generic_families() {
        let stack = FontStack::parse("files\tfonts/A-Regular.ttf\t./fonts/A-Bold.ttf\ngeneric\tserif").unwrap().unwrap();
        assert_eq!(
            stack.candidates,
            vec![
                FontCandidate::Files(vec!["fonts/A-Regular.ttf".into(), "fonts/A-Bold.ttf".into()]),
                FontCandidate::Generic(GenericFamily::Serif),
            ]
        );
        assert_eq!(FontStack::parse("").unwrap(), None);
    }

    #[test]
    fn rejects_malformed_values() {
        assert!(FontStack::parse("files").is_err());
        assert!(FontStack::parse("files\t../x.ttf").is_err());
        assert!(FontStack::parse("generic\tcursive").is_err());
        assert!(FontStack::parse("Noto Sans JP").is_err());
    }
}
