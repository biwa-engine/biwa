//! `biwafmt [--check] [paths...]`
//!
//! - パスを省くと、今のディレクトリの属するパッケージの `src/` 以下を整形する。
//! - ディレクトリは、その下の `.biwa` をすべて整形する (`.biwa_build` などの隠しディレクトリと `target` は見ない)。
//! - `-` は標準入力を整形して標準出力に書く。
//! - 設定 (`"format"`) は、ファイルごとに親をたどって見つけた `biwa-package.json` から読む。

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "biwafmt", version, about = "Format Biwa source files")]
struct Args {
    /// 書き換えず、整形されていないファイルを表示する。1 つでもあれば終了コード 1
    #[arg(long)]
    check: bool,

    /// 標準入力 (`-`) のとき、設定を探す基準にするパス
    #[arg(long, value_name = "PATH")]
    stdin_filepath: Option<PathBuf>,

    /// 整形するファイルかディレクトリ。`-` は標準入力
    paths: Vec<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    ExitCode::from(
        biwafmt::cli::run(args.check, args.stdin_filepath.as_deref(), &args.paths).exit_code(),
    )
}
