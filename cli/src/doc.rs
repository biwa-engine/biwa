//! `biwa doc`: ドキュメント (JSON と Markdown) を作る (中身は tools/doc の biwadoc)。

pub use biwadoc::cli::DocArgs;

/// 終了コードを返す (0: 作れた、2: 誤り)。
pub fn run(args: DocArgs) -> i32 {
    biwadoc::cli::run(&args) as i32
}
