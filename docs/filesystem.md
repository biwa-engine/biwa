# FileSystem SubSystem

ゲームのファイル (セーブデータ、プレイをまたぐデータ) を読み書きする仕組み。ABI 5 で入った。
セーブ/ロード全体の設計の一部で、ファイルの部分だけを先に作ったものである。

## 決めたこと

- **ファイル単位で丸ごと読み書きする。**
  - 書き込みは一時ファイルに書いてから置き換えるので、途中で落ちても前の版が残る。
  - fd を使う POSIX 風の API (open / read / write / close) は、大きなファイルを流す用途が出たら足す。
- **パスは、ゲームごとの置き場所の下の論理的な相対パスである。**
  - `/` で区切る。各部分は `[A-Za-z0-9._-]` の 1〜64 文字。
  - `.` と `..` は使えない。深さは 4 まで。
  - 規則に合わないパスは拒む (`InvalidPath`)。
- **置き場所の名前 (ゲームの id) はパッケージ名** (`biwa-game.json` の `name`)。
- **std では `std::fs` と `std::bytes::ByteBuf` が使う。** どちらも今は `pub(package)` で、セーブの仕組みが使う。ゲームの作者に直接見せるかは後で決める。

## syscall

どれも止まる (`call`)。パスと中身は、線形メモリ上の `(ptr, len)` で渡す。

| syscall | 引数 | 戻り値 |
|---|---|---|
| `sys_fs_read` | `path_ptr, path_len, out_ptr, out_cap` | 全体のバイト長。`out_cap` に収まるときだけ `out_ptr` に書く (収まらなければ、std が出力先を広げて呼び直す) |
| `sys_fs_write` | `path_ptr, path_len, data_ptr, data_len` | 0 = 成功 |
| `sys_fs_remove` | `path_ptr, path_len` | 0 = 成功。無いものを消すのも成功 |
| `sys_fs_list` | `dir_ptr, dir_len, out_ptr, out_cap` | 直下の名前を名前順に `\n` で区切った UTF-8 のバイト長 (ディレクトリは末尾に `/`)。`dir` が `""` なら置き場所の直下。長さの扱いは read と同じ |

失敗のコードは次のとおり。std の `game::runtime::fs` が `FsError` に直す。

- -1: 無い (read / list)
- -2: 入出力の失敗
- -3: パスが規則に合わない

## ネイティブ

- **wasm のスレッドで `std::fs` を使う** (`crates/vm/src/fs.rs`)。エンジンのスレッドには頼まない。
- **置き場所は、起動時にプレイヤーが決めてログに出す** (`crates/player/src/saves.rs`)。順に試し、最初に使えたところにする。
  1. `--save-dir <DIR>`
  2. 実行ファイルの隣の `saves/`。macOS の `.app` では `<title>.app` の横の `<title>.app.saves/` を使う (bundle の中に書くと署名が壊れるので、中には書かない)。そのディレクトリに書けるときだけ。
  3. プラットフォームの慣習の場所の下の `<ゲームの id>/`。
     - Windows: `%APPDATA%`
     - macOS: `~/Library/Application Support`
     - Linux: `$XDG_DATA_HOME`、無ければ `~/.local/share`
- ディレクトリは、実際に書くときに作る。
- **ゲームの id:** `--game-id`、無ければ `biwa-game.json` の `name`、それも無ければ wasm のファイル名。
- **`biwa dev` (ネイティブ):** CLI が `--game-id <パッケージ名> --save-dir <プロジェクト>/.biwa_build/saves` を渡す。実行ファイルはツールチェインの中の runtime なので、その隣ではゲームが混ざるためである。

## Web

- **IndexedDB を、メインスレッドで使う** (`src/engine/api/fs.ts`)。
  - データベースは `biwa:<ゲームの id>`、ストアは `files`、キーはパス、値は中身。
  - ディレクトリは実体を持たない。パスの `/` で表し、ファイルが 1 つも無いディレクトリは「無い」。
  - 初めて使うときに `navigator.storage.persist()` を頼む。
  - Worker の中の OPFS (同期アクセス) にしなかったのは、WebKit で使えるかを確かめられなかったためである。
- **Worker の側** (`src/engine/vm/wasm/fsBridge.ts`) は、wasm の memory との受け渡しをする。
  - 書き込みは、中身を memory から写し取り、`postMessage` (構造化複製) で送る。
  - 読み込みは、まず全体の長さだけを受け取る。`out_cap` に収まるときだけ、内部の止まる syscall `__biwa_fs_take(offset)` で 48 KiB ずつ (base64 で) 受け取り、`out_ptr` に写す。止まる syscall の返事は、SharedArrayBuffer の 64 KiB の JSON だからである。
- 同じ origin に複数のゲームを置くと、ゲームの id (パッケージ名) が同じものは場所を共有する。

## テスト

- **ネイティブ** (`cargo test`。CI の `runtime-native.yml` で走る):
  - `crates/vm/src/fs.rs`: 読み書きそのもの。パスの規則、置き換えが途中で失敗しても前の版が残ること、置き場所が無いとき。
  - `crates/vm/src/host.rs` の `fs_tests`: `sys_fs_*` を import する小さな wasm を、本物の import の定義を通して動かす。
    - パスと中身が線形メモリの `(ptr, len)` で受け渡されること (200,000 バイトの往復、出力先が小さいときは長さだけを返すこと、一覧、削除)。
    - 失敗のコード。memory の外を出力先にすると trap になること。
  - `crates/player/src/saves.rs`: 置き場所の決め方 (`.app` の横、ゲームの id)。
- **Web** (`npm test` = vitest。CI の `runtime-web.yml` で走る):
  - `src/engine/api/fs.test.ts`: IndexedDB の読み書き・一覧・削除・規則と、ゲームごとにデータベースが分かれること (fake-indexeddb を使う)。
  - Worker の側 (`fsBridge.ts`) が、150,000 バイトを 48 KiB ずつ受け取って memory に写すこと、書き込みで中身を写し取ること。
- std (`std::fs` / `ByteBuf`) から通した確認は、まだ自動では走らない。std の API が `pub(package)` で、ゲームから呼べないためである (セーブの仕組みが入ったら、それを通して確かめる)。

## 既知の制限

- ファイルの syscall はホストから値が来るので、セーブ/ロードの早送り (再実行) の中で使うと、結果が変わりうる。セーブの仕組みでは std が結果を記録する (セーブ/ロードの設計で扱う)。今は記録しない。
- V8 の bench (`engine/desktop-rust/bench/run-v8.mjs`) は、ファイルをメモリの上に置くだけで、パスの規則を検査しない。
