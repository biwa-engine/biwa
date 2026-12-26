//! リポジトリの中のパッケージ (std と example) のドキュメントが作れること。

use std::path::Path;

use biwadoc::{Options, document_package};

fn repo() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn std_and_the_example_are_documented_without_warnings() {
    for dir in ["library/std", "examples/example"] {
        let root = repo().join(dir);
        if !root.join("biwa-package.json").is_file() {
            // std は submodule なので、取ってきていなければ飛ばす。
            eprintln!("skip: {} is not checked out", root.display());
            continue;
        }
        for private in [false, true] {
            let (pkg, warnings) = document_package(&root, Options { private })
                .unwrap_or_else(|e| panic!("{dir}: {e}"));
            assert!(
                warnings.is_empty(),
                "{dir} (private: {private}): {warnings:#?}"
            );
            // Markdown のページは、どれも別のファイルになる。
            let files = biwadoc::markdown::render(&pkg);
            let mut paths: Vec<_> = files.iter().map(|(p, _)| p.clone()).collect();
            paths.sort();
            paths.dedup();
            assert_eq!(paths.len(), files.len(), "{dir}: two pages share a file");
        }
    }
}
