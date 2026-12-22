#!/bin/sh
# biwa-lsp をビルドし、このプラグインの bin/ に置く。どのディレクトリから実行してもよい。
set -eu

cd "$(dirname "$0")"
cargo build --manifest-path ../../Cargo.toml --release -p biwa_lsp_server
mkdir -p bin
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) cp ../../target/release/biwa-lsp.exe bin/biwa-lsp.exe ;;
  *) cp ../../target/release/biwa-lsp bin/biwa-lsp ;;
esac
echo "biwa-lsp installed to $(pwd)/bin"
