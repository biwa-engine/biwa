# Biwa Language Server (VSCode Extension)

まとめてビルドしてインストールする (どこから実行してもよい):

```
tools/lsp/editors/vscode/build-and-install-extension.sh
```

手で行う場合:

```
# 1. Rust バイナリをビルド・配置 (変更のたびに必要)
cargo build --manifest-path tools/lsp/Cargo.toml --release -p biwa_lsp_server
mkdir -p tools/lsp/editors/vscode/bin
cp tools/lsp/target/release/biwa-lsp tools/lsp/editors/vscode/bin/biwa-lsp

# 2. 拡張機能の依存関係をインストール (初回、または package.json 変更時)
cd tools/lsp/editors/vscode && npm ci

# 3. VSCode で editors/vscode/ フォルダを開き、F5 → Extension Development Host で .biwa ファイルを開く
#    アウトプットパネル "Biwa Language Server" でサーバログ確認可能

# または VSIX でインストール
npx vsce package --no-dependencies
code --install-extension biwa-lang-0.1.0.vsix
```

拡張機能本体 (`src/extension.ts`) は esbuild で `dist/extension.js` に
`vscode-languageclient` ごとバンドルしている (`npm run compile` / `esbuild.js`)。
`node_modules` はパッケージに含めない (`.vscodeignore`) ので、バンドルせずに
`out/` を `main` にすると `vsce package` 後に
`Cannot find module 'vscode-languageclient/node'` で activate に失敗する。

- Node.js 22 以上が要る (`@vscode/vsce` 4.x の要件)。
- `vscode-languageclient` 12 は VSCode 1.91 以上が要るので、`engines.vscode` を `^1.91.0` にしている。
  `@types/vscode` は `engines.vscode` より新しくできない (`vsce` が拒む) ので `~1.91.0` に揃える。
- `@vscode/vsce` 4.1.1 が引き込む `minimatch` 10.x には既知の脆弱性 (GHSA-g3hv-75wg-m249 など) があるので、
  `package.json` の `overrides` で修正済みの 11.x に上げている。`vsce` が直ったら外してよい。

## License

MIT-Licensed. See [./LICENSE].
