# Biwa LSP

ノベルゲームを記述するための言語 Biwa言語 のLSP実装。

- [ ] Lexer and Parser
  - [x] Lexer
    - [x] Devide code mode and novel mode
    - [x] Code mode lexer
    - [ ] Novel mode lexer
      - [ ] Comment
  - [x] Parser
    - [x] Code mode parser
    - [x] Novel mode parser
    - [ ] Error tolerancy
- [ ] Syntax Highlight
  - [x] Keyword based highlight
  - [ ] Semantic highlight
    - [ ] Type highlight
- [ ] Semantic Analyzer
  - [ ] Name resolution
  - [ ] Type inferrence
  - [ ] Error report

## エディタ

- VSCode: [editors/vscode](editors/vscode/README.md) (`editors/vscode/build-and-install-extension.sh`)
- Neovim 0.11+ (Vim では syntax ファイルだけ): [editors/nvim](editors/nvim/README.md)

## 整形

`textDocument/formatting` に対応している。中身は formatter [biwafmt](../fmt/README.md) で、設定はエディタのタブ幅ではなく `biwa-package.json` の `"format"` を見る ([docs/formatter.md](../../docs/formatter.md))。

## エディタを通さずに診断を見る

```sh
cargo build --release -p biwa_lsp_server
target/release/biwa-lsp --check path/to/file.biwa ...
```

エディタに出るのと同じ診断 (構文・名前解決・型) を `ファイル:行:桁: メッセージ` で出す。1 つでもあれば終了コード 1。
