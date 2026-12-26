use std::process::ExitCode;

use clap::Parser;

/// Biwa のパッケージのドキュメント (JSON と Markdown) を作る。
#[derive(Debug, Parser)]
#[command(name = "biwadoc", version)]
struct Args {
    #[command(flatten)]
    args: biwadoc::cli::DocArgs,
}

fn main() -> ExitCode {
    let args = Args::parse();
    ExitCode::from(biwadoc::cli::run(&args.args))
}
