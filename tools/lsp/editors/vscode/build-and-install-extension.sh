#!/bin/sh
# biwa-lsp をビルドし、VSCode 拡張機能 (.vsix) に同梱してインストールする。
# どのディレクトリから実行してもよい。
set -eu

cd "$(dirname "$0")"

# Rust バイナリをビルド, 配置
cargo build --manifest-path ../../Cargo.toml --release -p biwa_lsp_server
mkdir -p bin
cp ../../target/release/biwa-lsp bin/biwa-lsp

# 拡張機能の依存関係をインストール (package-lock.json のとおりに入れる)
npm ci

# 拡張機能をビルド, インストール
npx vsce package --no-dependencies
code --install-extension biwa-lang-0.1.0.vsix
