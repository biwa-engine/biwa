//! `biwa fmt`: ソースを整形する (formatter は tools/fmt の biwafmt)。

use std::path::PathBuf;

use clap::Args;

#[derive(Debug, Args)]
pub struct FmtArgs {
    /// 書き換えず、整形されていないファイルを表示する。1 つでもあれば終了コード 1
    #[arg(long)]
    check: bool,

    /// 整形するファイルかディレクトリ。省くと、今のディレクトリの属するパッケージの `src/` 以下。`-` は標準入力
    paths: Vec<PathBuf>,
}

/// 終了コードを返す (0: 整形済み・書き換えた、1: `--check` で整形されていないものがあった、2: 誤り)。
pub fn run(args: FmtArgs) -> i32 {
    biwafmt::cli::run(args.check, None, &args.paths).exit_code() as i32
}
