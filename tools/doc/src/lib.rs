//! Biwa のドキュメント生成 (biwadoc)。
//!
//! `///` と `//!` に書いた Markdown を読み、パッケージの項目の木を JSON と Markdown に出す。
//! 仕様は `docs/biwadoc.md`。

mod build;
pub mod cli;
pub mod markdown;
pub mod model;
mod package;
mod resolve;
mod source;

use std::path::Path;

pub use build::Options;

/// 警告 (ドキュメントは作れるが、書き方に問題があるもの)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// パッケージのルートからの相対パス。
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}",
            self.file, self.line, self.column, self.message
        )
    }
}

/// パッケージ (`biwa-package.json` のあるディレクトリ) のドキュメントを作る。
pub fn document_package(
    root: &Path,
    opts: Options,
) -> Result<(model::Package, Vec<Warning>), String> {
    let mut warnings = Vec::new();
    let pkg = package::load(root, &mut warnings)?;
    let doc = build::build(&pkg, opts, &mut warnings);
    Ok((doc, warnings))
}
