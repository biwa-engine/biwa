# イベント (入力とエンジンの知らせ)

ランタイムは入力に意味を付けない。キー・ホイール・クリックをそのまま返し、何をするか (進む・セーブ・文字送りを畳む…) は
std が決める。意味との対応 (`std::game::input::KeyBindings`) は、std の既定 → 開発者の設定 → プレイヤーの設定の順に上書きできる。

## ゲームの側

```biwa
// 開発者の既定を変える (Enter だけで進む、セーブは F5)。
let bindings = KeyBindings::standard().
    with_advance(Vec::of(Trigger::Key(InputKey::Enter))).
    with_quick_save(Vec::of(Trigger::Key(InputKey::F5)));
Window::new(..).config(Config::new(DeveloperConfig::default().with_key_bindings(bindings)))

// プレイヤーの設定 (scene の中や設定画面から)。プレイをまたいで (Window の寿命で) 続く。
#g.set_key_bindings(..)
```

| 意味 | 既定 |
|---|---|
| 進む (途中の文字送り・sync の演出は先に畳む) | 左クリック・Enter・Space・テンキーの Enter |
| 前へ (バックログを開く・選択肢・スロット) | ホイール上・↑・PageUp |
| 次へ | ホイール下・↓・PageDown |
| メニュー (セーブ / ロードのスロット) | 右クリック・Escape |
| クイックセーブ / クイックロード | S / L |
| 既読を飛ばす | K |
| オート | A (進むで止まる。待ち時間は `DeveloperConfig::with_auto_wait`・`Game::set_auto_wait`) |
| バックログのページから再開 | J |

スロットと選択肢は数字のキー (1〜9) でも選べる。

`std::game::event::Event` は `KeyDown { key, repeat }`・`KeyUp { key }`・`Wheel { dy, dx }`・`ClickDown / ClickUp { button, target, x, y }`・
`RevealFinished`・`SyncFinished`・`Timeout`。`InputKey` は配列によらない物理的なキー (USB HID の Keyboard/Keypad Usage ID)。

## syscall (ABI 6)

| syscall | 中身 |
|---|---|
| `sys_timeline_wait_event(timeout_ms, mask) -> (kind, a, b, x, y)` | 入力イベントを待つ。`mask` (`1 << kind` の和) に入るものだけを返し、入らないものは溜めたまま。`timeout_ms` が負なら時間切れ無し、0 ならすぐ返る |
| `sys_timeline_complete_synced() -> i32` | sync 印の演出 (canvas と音) を終端にする。途中だったら 1 |
| `sys_timeline_has_synced() -> i32` | sync 印の演出が途中なら 1 |
| `sys_content_reveal_all(ui) -> i32` | 文字送りを完了させる。途中だったら 1 |
| `sys_content_is_revealing(ui) -> i32` | 文字送りの途中なら 1 |
| `sys_timeline_set_skip(on)` | 早送り (`save-data.md`) |

`sys_timeline_wait_click`・`sys_timeline_sleep`・`sys_timeline_await_synced` は無くなった (止まる syscall は `wait_event` だけ)。
std は `sleep` を Timeout だけを待つ `wait_event` で、`await_synced` を `has_synced` と Notify と「進む」で書く。

| kind | イベント | a | b | x, y |
|---|---|---|---|---|
| 0 | Timeout | | | |
| 1 / 2 | KeyDown / KeyUp | キー (HID Usage ID) | リピートなら 1 | |
| 3 | Wheel | 縦のノッチ数 (下が正) | 横 (右が正) | |
| 4 / 5 | ClickDown / ClickUp | 下位 8 bit ボタン (0 左・1 中・2 右・3 戻る・4 進む)、次の 8 bit 当たったもの (0 無し・1 UI・2 CanvasObject) | 当たったものの id | ScenePage の Canvas の座標 (Cx, Cy) |
| 6 | Notify | 1 文字送りが終わった・2 sync の演出が終わった | MessageArea の ui_id | |

- イベントは scene の間 (ScenePage を見せた後) だけ、ランタイムが溜める (上限 64、溢れたら古いものを捨てる)。
- クリックの当たり判定は、ポインタの下の一番深い (そのうち一番手前の) UI Element。scene の間、エンジンはクリックに何もしない。
  scene の外 (タイトル画面) の Link・SceneStartButton は、今はエンジンが扱う。
- ウィンドウがフォーカスを失うと、押されたままのキーとボタンの Up を出す。
- ホイールは 1 ノッチ (1 行) に正規化する。ピクセルで来るもの (トラックパッド) は 100 px を 1 ノッチとし、端数は溜める。
- キーの番号は W3C の `KeyboardEvent.code` (ネイティブは winit の `KeyCode`。名前が同じ) から写す (`crates/core/src/event.rs`・`api/event.ts`)。
  表に無いキーは返さない。文字の入力 (配列・IME に依る) は後で別のイベントとして足す。
- ネイティブでも全画面の切り替えと、開発モードの読み直し (F5) はプレイヤーが扱い、ゲームには渡さない。
- 返す値の 5 つは wasm の multi-value。std は `game::runtime::timeline` で kind 以外を global に置き、`Event` に写す。

## ヘッドレス

ネイティブのヘッドレス (`--headless`) は、人の入力を待っているときに `--inputs` の操作を順に入れる。
`key:Enter`・`key:KeyS`・`key:ArrowUp` (押して離す)、`click:left|middle|right`、`wheel:<ノッチ数>`。尽きたら `key:Enter`。
時間切れのある待ちはエンジン時計をその分進め、文字送りと演出は時計を大きく進めて終わらせる。
