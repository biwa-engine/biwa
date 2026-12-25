//! `biwa-package.json` の `"format"` を読む。

use std::path::{Path, PathBuf};

/// 整形の設定。`biwa-package.json` の `"format"` に書く。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// インデント 1 段の空白の数 (`"indent_width"`)。
    ///
    /// コンパイラも同じ値で scene の地の文のインデントを読む ([`biwac_base::FormatSettings`])。
    pub indent_width: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            indent_width: biwac_base::FormatSettings::DEFAULT_INDENT_WIDTH,
        }
    }
}

/// `path` (ファイルかディレクトリ) から親をたどって `biwa-package.json` のあるディレクトリを探す。
pub fn find_package_root(path: &Path) -> Option<PathBuf> {
    let start = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let start = std::fs::canonicalize(&start).unwrap_or(start);
    start
        .ancestors()
        .find(|dir| dir.join(biwac_base::METADATA_FILE_NAME).is_file())
        .map(Path::to_path_buf)
}

/// `path` の属するパッケージの設定。パッケージが見つからなければ既定値。
pub fn settings_for(path: &Path) -> Result<Settings, String> {
    match find_package_root(path) {
        Some(root) => read_settings(&root.join(biwac_base::METADATA_FILE_NAME)),
        None => Ok(Settings::default()),
    }
}

/// `biwa-package.json` から `"format"` を読む。項目が無ければ既定値。
pub fn read_settings(metadata_path: &Path) -> Result<Settings, String> {
    let text = std::fs::read_to_string(metadata_path)
        .map_err(|e| format!("{}: {e}", metadata_path.display()))?;
    parse_settings(&text).map_err(|e| format!("{}: {e}", metadata_path.display()))
}

pub fn parse_settings(json: &str) -> Result<Settings, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut settings = Settings::default();
    let Some(format) = value.get("format") else {
        return Ok(settings);
    };
    let format = format.as_object().ok_or("`format` must be an object")?;
    if let Some(width) = format.get("indent_width") {
        let width = width
            .as_u64()
            .filter(|w| *w >= 1)
            .ok_or("`format.indent_width` must be an integer of 1 or more")?;
        settings.indent_width = width as usize;
    }
    if let Some(use_tab) = format.get("use_tab")
        && use_tab.as_bool() == Some(true)
    {
        return Err("`format.use_tab` is not supported yet".to_string());
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_without_format() {
        assert_eq!(
            Settings::default(),
            parse_settings(r#"{"name": "x"}"#).unwrap()
        );
        assert_eq!(4, Settings::default().indent_width);
    }

    #[test]
    fn reads_indent_width() {
        let s = parse_settings(r#"{"format": {"indent_width": 2}}"#).unwrap();
        assert_eq!(2, s.indent_width);
    }

    #[test]
    fn rejects_zero() {
        assert!(parse_settings(r#"{"format": {"indent_width": 0}}"#).is_err());
    }
}
