//! コマンドラインの処理。`biwafmt` と `biwa fmt` が共有する。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::{Settings, format_source, settings_for};

/// [`run`] の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// すべて整形済み (または書き換えた)。終了コード 0。
    Formatted,
    /// `--check` で、整形されていないファイルがあった。終了コード 1。
    NeedsFormatting,
    /// 誤りがあった (内容は標準エラーに出した)。終了コード 2。
    Failed,
}

impl Outcome {
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Formatted => 0,
            Self::NeedsFormatting => 1,
            Self::Failed => 2,
        }
    }
}

/// 整形する。`check` なら書き換えず、整形されていないファイルを表示する。
pub fn run(check: bool, stdin_filepath: Option<&Path>, paths: &[PathBuf]) -> Outcome {
    match run_inner(check, stdin_filepath, paths) {
        Ok(true) => Outcome::Formatted,
        Ok(false) => Outcome::NeedsFormatting,
        Err(()) => Outcome::Failed,
    }
}

#[allow(clippy::result_unit_err)]
fn run_inner(check: bool, stdin_filepath: Option<&Path>, paths: &[PathBuf]) -> Result<bool, ()> {
    if paths.iter().any(|p| p.as_os_str() == "-") {
        if paths.len() != 1 {
            eprintln!("error: `-` (standard input) cannot be combined with other paths");
            return Err(());
        }
        return run_stdin(check, stdin_filepath);
    }

    let targets: Vec<PathBuf> = if paths.is_empty() {
        let cwd = std::env::current_dir().map_err(|e| eprintln!("error: {e}"))?;
        let Some(root) = crate::find_package_root(&cwd) else {
            eprintln!(
                "error: no `{}` found in this directory or its parents; give the files to format",
                biwac_base::METADATA_FILE_NAME
            );
            return Err(());
        };
        vec![root.join("src")]
    } else {
        paths.to_vec()
    };

    let mut files = Vec::new();
    for t in &targets {
        if t.is_dir() {
            collect_biwa_files(t, &mut files);
        } else if t.is_file() {
            files.push(t.clone());
        } else {
            eprintln!("error: {}: no such file or directory", t.display());
            return Err(());
        }
    }
    files.sort();

    let mut ok = true;
    let mut failed = false;
    for file in &files {
        match format_file(file, check) {
            Ok(true) => {}
            Ok(false) => {
                ok = false;
                println!("{}", file.display());
            }
            Err(e) => {
                failed = true;
                eprintln!("error: {}: {e}", file.display());
            }
        }
    }
    if failed { Err(()) } else { Ok(ok) }
}

/// 1 ファイルを整形する。戻り値は「整形済みだったか」。
fn format_file(file: &Path, check: bool) -> Result<bool, String> {
    let settings = settings_for(file)?;
    let src = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let out = format_source(&src, &settings).map_err(|e| e.to_string())?;
    if out == src {
        return Ok(true);
    }
    if !check {
        std::fs::write(file, &out).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

fn run_stdin(check: bool, stdin_filepath: Option<&Path>) -> Result<bool, ()> {
    let settings = match stdin_filepath {
        Some(p) => settings_for(p).map_err(|e| eprintln!("error: {e}"))?,
        None => match std::env::current_dir() {
            Ok(cwd) => settings_for(&cwd).map_err(|e| eprintln!("error: {e}"))?,
            Err(_) => Settings::default(),
        },
    };
    let mut src = String::new();
    std::io::stdin()
        .read_to_string(&mut src)
        .map_err(|e| eprintln!("error: {e}"))?;
    let out = format_source(&src, &settings).map_err(|e| eprintln!("error: <stdin>: {e}"))?;
    if check {
        return Ok(out == src);
    }
    std::io::stdout()
        .write_all(out.as_bytes())
        .map_err(|e| eprintln!("error: {e}"))?;
    Ok(true)
}

/// ディレクトリの下の `.biwa` を集める。隠しディレクトリ (`.biwa_build` など) と `target` は見ない。
pub fn collect_biwa_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name.starts_with('.') || name == "target" {
                continue;
            }
            collect_biwa_files(&path, out);
        } else if path
            .extension()
            .is_some_and(|e| e == biwac_base::BIWA_EXTENSION)
        {
            out.push(path);
        }
    }
}
