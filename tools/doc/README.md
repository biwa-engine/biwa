# biwadoc

Biwa のドキュメント生成。`///` と `//!` の Markdown を読み、パッケージの項目の木を JSON と Markdown に出す。仕様は [docs/biwadoc.md](../../docs/biwadoc.md)。

```sh
cargo build --release
target/release/biwadoc [--json <file>] [--markdown <dir>] [--private] [<package dir>]
```

- ライブラリとして `biwa doc` (cli) からも使う。
- 構文木は tools/lsp の lossless な CST (`biwa_lsp_parser`) を使う。シグネチャは biwafmt (tools/fmt) で整える。
- JSON の型は `src/model.rs`。Markdown は JSON の形 (`model::Package`) だけから作る (`src/markdown.rs`)。

## テスト

```sh
cargo test
```

- `tests/doc.rs`: `tests/fixtures/sample` (doc コメントを付けられる場所をひととおり使ったパッケージ) を読んだ結果。
- `tests/repo.rs`: std と example のドキュメントが警告なしで作れること。
