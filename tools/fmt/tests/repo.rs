//! リポジトリにある `.biwa` (std・example・コンパイラの fixture) をすべて整形できること。
//!
//! 整形の前後でトークン列が変わらないこと (`format_source` の中で確かめる) と、
//! 2 回かけても結果が変わらないことを見る。構文エラーのあるファイル (エラーの fixture) は飛ばす。

use std::path::Path;

use biwafmt::{FormatError, format_source, settings_for};

#[test]
fn formats_every_biwa_file_in_the_repository() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["library", "examples", "compiler/assets"] {
        biwafmt::cli::collect_biwa_files(&repo.join(dir), &mut files);
    }
    assert!(!files.is_empty());

    let mut formatted = 0;
    for file in &files {
        let src = std::fs::read_to_string(file).unwrap();
        let settings = settings_for(file).unwrap();
        match format_source(&src, &settings) {
            Ok(out) => {
                let again = format_source(&out, &settings)
                    .unwrap_or_else(|e| panic!("{}: second run failed: {e}", file.display()));
                assert_eq!(out, again, "{}: not idempotent", file.display());
                formatted += 1;
            }
            Err(FormatError::Syntax(_)) => {}
            Err(e) => panic!("{}: {e}", file.display()),
        }
    }
    assert!(formatted > 0);
}
