# biwafmt

Biwa のソースの formatter。仕様は [docs/formatter.md](../../docs/formatter.md)。

```sh
cargo build --release
target/release/biwafmt [--check] [paths...]
```

- ライブラリとして `biwa fmt` (cli) と biwa-lsp の `textDocument/formatting` からも使う。
- 構文木は tools/lsp の lossless な CST (`biwa_lsp_parser`) を使う。

## テスト

```sh
cargo test
```

- `tests/format.rs`: 整形の規則。
- `tests/repo.rs`: リポジトリの `.biwa` (library・examples・compiler/assets) をすべて整形でき、2 回かけても変わらないこと。
