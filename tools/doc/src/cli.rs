//! コマンドラインの処理。`biwadoc` と `biwa doc` が共有する。

use std::path::{Path, PathBuf};

use clap::Args;

use crate::{Options, document_package, markdown};

#[derive(Debug, Clone, Args)]
pub struct DocArgs {
    /// JSON の出力先のファイル。省くと `<パッケージ>/.biwa_build/docs/docs.json`
    #[arg(long, value_name = "FILE")]
    pub json: Option<PathBuf>,

    /// Markdown の出力先のディレクトリ。省くと `<パッケージ>/.biwa_build/docs/md/`
    #[arg(long, value_name = "DIR")]
    pub markdown: Option<PathBuf>,

    /// 公開されていない項目 (`pub(package)`・`pub(super)`・private) も載せる
    #[arg(long)]
    pub private: bool,

    /// パッケージのディレクトリ (か、その中の場所)。省くと今のディレクトリ
    pub package: Option<PathBuf>,
}

/// 終了コードを返す (0: 作れた、2: 誤り)。警告は標準エラーに出す。
pub fn run(args: &DocArgs) -> u8 {
    match run_inner(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

fn run_inner(args: &DocArgs) -> Result<(), String> {
    let start = match &args.package {
        Some(p) => p.clone(),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let root = find_package_root(&start).ok_or_else(|| {
        format!(
            "no `{}` found in {} or its parents",
            biwac_base::METADATA_FILE_NAME,
            start.display()
        )
    })?;
    let (doc, warnings) = document_package(
        &root,
        Options {
            private: args.private,
        },
    )?;
    for w in &warnings {
        eprintln!("warning: {w}");
    }

    let docs_dir = root.join(".biwa_build").join("docs");
    let json_path = args
        .json
        .clone()
        .unwrap_or_else(|| docs_dir.join("docs.json"));
    let md_dir = args.markdown.clone().unwrap_or_else(|| docs_dir.join("md"));

    let json = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    if let Some(parent) = json_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&json_path, json + "\n").map_err(|e| format!("{}: {e}", json_path.display()))?;

    // 前回の出力 (消えた項目のページ) が残らないように、パッケージのディレクトリは作り直す。
    let pkg_md = md_dir.join(&doc.name);
    if pkg_md.is_dir() {
        std::fs::remove_dir_all(&pkg_md).map_err(|e| format!("{}: {e}", pkg_md.display()))?;
    }
    for (rel, text) in markdown::render(&doc) {
        let path = md_dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    eprintln!(
        "documented `{}`: {} and {}",
        doc.name,
        json_path.display(),
        pkg_md.display()
    );
    Ok(())
}

fn find_package_root(path: &Path) -> Option<PathBuf> {
    let start = if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        path.to_path_buf()
    };
    let start = std::fs::canonicalize(&start).unwrap_or(start);
    start
        .ancestors()
        .find(|dir| dir.join(biwac_base::METADATA_FILE_NAME).is_file())
        .map(Path::to_path_buf)
}
