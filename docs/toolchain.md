# ツールチェインのインストールと更新

issue #24。ゲームを作る人が Windows / macOS / Linux のどれか 1 つの上で、`biwa` を入れ、更新し、
どの OS 向けの配布物も作れるようにする仕組み。実装は `cli/src/manage/`、配布は `.github/workflows/release.yml`、
インストーラは `install/`。

## ツールチェイン

**ツールチェイン = CLI (コンパイラ・std を含む) + 全ターゲットの runtime** で、版の単位である。
コンパイラが出す wasm と runtime の間には約束 (syscall の import、UI の property の番号など。下の ABI) があるので、
runtime を CLI と別に選ぶことはしない。

名前は 2 通りある。

| 種類    | 名前                          | release のタグ        | チャンネル |
| ------- | ----------------------------- | --------------------- | ---------- |
| 版      | `0.1.0`                       | `v0.1.0`              | stable     |
| nightly | `nightly-<commit>`            | `nightly-<commit>`    | nightly    |

`<commit>` はコミットの先頭 12 文字。2026-11 の時点では版はまだ無く (unversioned)、nightly だけで運用する。
版が出ても nightly は残す。`biwa --version` は `0.1.0 (<commit>)` か `nightly-<commit>` を出す。
手元でビルドした CLI は `nightly-<commit>-dirty` (未コミットの変更があるとき) を名乗る。

## 置き場所

```
<home>/                                    ← 環境変数 BIWA_HOME、無ければ ~/.biwa (Windows は %USERPROFILE%\.biwa)
  bin/biwa[.exe]                           ← ランチャー
  toolchains/<name>/
    bin/biwa[.exe]                         ← そのツールチェインの CLI (実体)
    runtime/native-{windows-x86_64,macos-universal,linux-x86_64}/biwa-runtime[.exe]
    runtime/webview-{windows-x86_64,macos-universal,linux-x86_64}/biwa-runtime[.exe]
    runtime/web/                           ← ビルド済みの Web runtime (静的ファイル)
  settings.json                            ← { "default": "<name>" }
  env                                      ← sh 用の PATH の設定 (install.sh が書く)
```

全ターゲットの runtime を 1 度に入れる (1 つ 40〜50 MB)。どの OS の上でも全 OS 向けの配布物を作れるようにするためである。

## ランチャー

実行ファイルは 1 つで、置き場所で役割が変わる。

- `<home>/bin/biwa` に置かれているとき (ランチャー): 管理のコマンド (`toolchain` / `update` / `self`) は自分でこなし、
  それ以外 (`dev` / `build` / `publish` …) は選んだツールチェインの `toolchains/<name>/bin/biwa` に**引数を解釈せずに**渡す
  (ランチャーとツールチェインの版が違っても、ツールチェインの側の引数がそのまま通るように)。
- それ以外 (ツールチェインの中の `biwa`、cargo でビルドしたもの): 実体として動く。管理のコマンドも使える。

ツールチェインを選ぶ順:

1. `--toolchain <NAME>` (引数)、無ければ環境変数 `BIWA_TOOLCHAIN`
2. パッケージの `biwa-package.json` の `toolchain`
3. 既定 (`biwa toolchain default`)

1 で選んでも 2 の要件は外せない (満たさなければエラー)。
`biwa --version` もランチャーから振り分ける (実際に使われるツールチェインの版が出る)。何も選べないときだけランチャー自身の版を出す。

## `biwa-package.json` の `toolchain`

パッケージが要るツールチェイン。**最小要件**を書く。

```json
"toolchain": "0.1.0"                 // 0.1.0 以上 (= { "min": "0.1.0" })
"toolchain": { "min": "0.1.0" }
"toolchain": "nightly-3f2a9c1b7d4e"  // nightly: そのものが要る
```

- 版: 既定のツールチェインが満たせば既定、でなければインストール済みで満たす最新の版を使う。
- nightly: 新旧を比べられないので、同じ名前のものが無ければすぐにエラー。nightly は版を満たさない。
- 満たすものがインストールされていなければエラー (自動では入れない)。
- ツールチェインの CLI を直接起動したときも照合する。手元でビルドした CLI (`-dirty`・`-unknown`) は警告に留める。

まだ無いもの: 上限 (`max`)、満たすものの自動インストール、`edition` への改称 (検討中)。

## コマンド

```sh
biwa toolchain list                   # インストール済み (既定・この CLI・runtime だけのものに印)
biwa toolchain install [SPEC]         # SPEC: stable / nightly / 0.1.0 / nightly-<commit>。省略で最新の版 (版が無ければエラー)
biwa toolchain install --archive FILE # 手元の biwa-<name>-<host>.{tar.gz,zip} から
biwa toolchain default [NAME]         # 既定を見る・決める
biwa toolchain remove NAME            # 既定は消せない
biwa update                           # 既定のチャンネル (版なら stable、nightly なら nightly) の最新を入れて既定にし、ランチャーも替える
biwa self update                      # ランチャーだけを最新にする
```

- インストールは `<home>/tmp/` に落として展開し、`toolchains/<name>` を rename で置く (途中で止まっても半端なものが並ばない)。
- release の資産は `SHA256SUMS` で確かめる。
- Windows では実行中の exe を上書きできないので、ランチャーを替えるときは古いものを `biwa.exe.old` に改名して退かし、
  次に起動したときに消す。
- 一覧の取得先は `BIWA_RELEASES_URL` (既定 `https://api.github.com/repos/biwa-engine/biwa/releases`) で差し替えられる
  (試験用)。`GITHUB_TOKEN` があれば API に使う (認証なしは 1 時間に 60 回まで)。

## インストーラ

```sh
# macOS / Linux (省略すると最新の版。版がまだ無いあいだは --toolchain nightly が要る)
curl -sSf https://raw.githubusercontent.com/biwa-engine/biwa/main/install/install.sh | sh
curl -sSf https://raw.githubusercontent.com/biwa-engine/biwa/main/install/install.sh | sh -s -- --toolchain nightly
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/biwa-engine/biwa/main/install/install.ps1 | iex
$env:BIWA_TOOLCHAIN_SPEC = "nightly"; irm https://raw.githubusercontent.com/biwa-engine/biwa/main/install/install.ps1 | iex
```

どちらも、このホスト向けの CLI (`biwa-cli-<name>-<host>`) を落として `SHA256SUMS` で確かめ、その CLI に
`biwa toolchain install <name> --default` をさせる (ツールチェインの取得・確認・展開・ランチャーの配置は CLI の仕事)。
そのあと `~/.biwa/bin` に PATH を通す (sh は `~/.biwa/env` を書いて `~/.profile` などから読む。`--no-modify-path` で止める。
Windows は利用者の環境変数 `Path`。`BIWA_NO_MODIFY_PATH=1` で止める)。
curl / irm で取ったファイルには macOS の quarantine が付かないので、Gatekeeper には止められない。

## 配布 (`.github/workflows/release.yml`)

- 手で実行 (workflow_dispatch) → nightly。タグ `nightly-<commit>` の prerelease を作る (ツールチェインの名前もこれ)。
  ビルドする OS (Linux・Windows・macOS) をチェックボックスで選べる (既定はすべて。macOS の runner が空かないときなどに外す)。
  外した OS は、その資産も、ツールチェインの中のその OS 向けの runtime も無い (その OS 向けの `biwa build` はできない)。
  版の release はいつもすべての OS。
- タグ `v<major>.<minor>.<patch>` の push → 版の release。CLI は環境変数 `BIWA_RELEASE_VERSION` で版を名乗る (`cli/build.rs`)。
- 資産 (`<host>` は `windows-x86_64` / `macos-universal` / `linux-x86_64`):
  - `biwa-<name>-<host>.{tar.gz,zip}`: `<home>` にそのまま展開できる形 (`bin/biwa` と `toolchains/<name>/…`)
  - `biwa-cli-<name>-<host>[.exe]`: CLI だけ (`biwa self update` とインストーラが使う)
  - `SHA256SUMS`
- 同じ内容は Actions の成果物 `biwa-release` にも残る。

## ABI

生成物と runtime の約束の版。コンパイラが wasm の custom section `biwa.abi` に u32 (little endian) で書き
(`compiler/src/biwac_generator/src/arch/wasm.rs` の `ABI_VERSION`)、runtime が compile の前に照合する
(ネイティブ `engine/desktop-rust/crates/vm/src/abi.rs`、Web `engine/nodejs/src/engine/vm/wasm/abi.ts`)。
無い・合わないときは「同じツールチェインで作り直す」ように言って止まる。

**約束を変えたら 3 か所の `ABI_VERSION` を一緒に上げる** (std の `[[native(arch="wasm")]]` の import 宣言を変えたときも)。
いまは 1 つの版だけを受け付ける。runtime だけを独立に直して出したくなったら、受け付ける範囲を持たせる。

| 版 | 変えたこと |
| -- | ---------- |
| 1  | 最初の版 |
| 2  | `sys_ui_set_value` (値を預ける) を足した。scene を始めるとき、Window に預けた `WindowHandle` をそのまま `on_click` に渡し、std の host export `__biwa_std_game_window_new` は使わなくなった (`host-function-values.md`) |
| 3  | 音の syscall 18 個 (`sys_sound_*` と `sys_sound_output_attach`) と、文字列の比較 `sys_string_eq` を足した。syscall の名前を `sys_<subsystem>_<対象>_<操作>` に揃えた (`sys_create_object` → `sys_canvas_object_create`、`sys_start_transitions` → `sys_timeline_fire`、`sys_await_transitions` → `sys_timeline_await_synced`、`sys_sleep` → `sys_timeline_sleep`、`sys_wait` → `sys_timeline_wait_click` など)。`sys_timeline_fire` / `sys_timeline_await_synced` が音も扱う (`sound.md`) |
| 4  | 値の中身をすべて wasm の側に移した。`String` は std の struct (静的な文字列は線形メモリの静的プール、動的な文字列は WasmGC のバイト列) で、文字列を取る 5 つの syscall (`sys_content_push_text`・`sys_canvas_object_create`・`sys_ui_set_property_with_string`・`sys_sound_object_create`・`sys_sound_preload`) は externref の代わりに線形メモリ上の `(i32 ptr, i32 byte_len)` を取る。`Vec` / `Map` は std の struct (lang item `array`)。`biwa:runtime` の `string_const` と、`local` 区分の syscall (`sys_string_concat`・`sys_string_eq`・`sys_int_to_string`・`sys_float_to_string`・`sys_vec_*`・`sys_map_*`) を削除した。生成物は memory と global `__biwa_static_end` をいつも export する |
| 5  | ファイルの syscall 4 個 (`sys_fs_read`・`sys_fs_write`・`sys_fs_remove`・`sys_fs_list`。どれも止まる。パスと中身は線形メモリ上の `(ptr, len)`) を足した (`filesystem.md`)。std の import にあるので、ゲームが使わなくてもランタイムは実装していなければならない |
| 6  | scene の連結とセーブ・ロード (`scene-chain.md`・`save-data.md`)。`main_scene` のハンドラは std の scene のドライバになり、`(Game[S], Scene[S])` で呼ぶ。値の種類 `WindowRootScene` (1) を足した。`sys_canvas_clear` と `sys_timeline_set_skip` (早送り) を足した。入力は意味を付けずに返す `sys_timeline_wait_event` (5 つの値) と、`sys_timeline_complete_synced`・`sys_timeline_has_synced`・`sys_content_reveal_all`・`sys_content_is_revealing` に改め、`sys_timeline_wait_click`・`sys_timeline_sleep`・`sys_timeline_await_synced` を消した (`events.md`)。wasm の例外処理と multi-value を使う |
| 7  | UI の意味をランタイムから std に移した (`ui-event-loop.md`)。Element の Link (3)・ScenePage (11)・SceneStartButton (12) と、property の 15〜17 (Window の ScenePage・ScenePage の出力先)・100 (Page の id)・101 (Link の行き先) を消し、`visibility` (18) を足した。`sys_ui_set_handler`・`sys_ui_set_value` と、ランタイムが `main` の後に scene を始める経路を消した (ゲームは `main` の中で動き、`main` が返ると終わる)。イベントは Window を出した後ずっと溜め、クリックの座標は当たった要素の中の座標にした。イベント `Close` (7)・`PointerMove` (8) を足した (`events.md`)。wasm の例外の tag `$biwa.game_exit` (std の中だけ) を足した |
| 8  | UI の property を足した: `text_align` (19)・`align` (20)・`justify` (21)・`border_width` (22)・`border_color` (23)・`corner_radius` (24)・`line_height` (25)・`direction` (26)。Horizontal (4)・Vertical (5) を消して Box (子をいくつでも持つ flex の箱) にまとめた。`visibility` に collapsed (2) を足し、ネイティブの hidden も場所を占めるようにした。行の高さの既定を 1.2 に、はみ出した文字を既定で切るようにした (`text_overflow` (27))。`corner_radius` は `val_u2` で角を選べる (1 左上・2 右上・4 右下・8 左下。0 はすべて) (`ui-event-loop.md`)。`text_font` (103) の値を CSS の font-family の文字列から std が作る「フォントの候補の列」にし、`sys_content_push_text` の末尾に `font` (文字列の `ptr, len`) を足した (`ui-api.md` のフォント) |
| 9  | `sys_ui_delete(ui)` (要素を子孫ごと捨てる) を足した (`select.md`) |
| 10 | UI の状態と遷移 (`ui-state.md`)。`sys_ui_set_property` に 2 つめの引数 `state` を足し、文字列の property も運ぶ (文字列は `u1` / `u2` の `(ptr, len)`)。`sys_ui_set_property_with_string` を無くし、`sys_ui_set_state` を足した。property `transition` (28)・`opacity` (29)・`scale` (30) と、イベント `Hover` (9) を足した |

## まだやらないこと

コード署名 (Windows の Authenticode、macOS の Developer ID と公証)、パッケージマネージャ (Homebrew・winget・scoop)、
`toolchain` の上限と自動インストール、runtime の遅延ダウンロード、biwac の CLI からの切り離し、アンインストール
(`biwa self uninstall`)。
