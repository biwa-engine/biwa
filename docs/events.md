# イベント (入力とエンジンの知らせ)

ランタイムは入力に意味を付けない。キー・ホイール・クリックをそのまま返し、何をするか (進む・ボタンを押す・文字送りを畳む…) は
std が決める。UI の要素を押したときの動き (ハンドラ・Page の遷移・入力 UI) は `ui-event-loop.md`、ゲームの入力の意味は
意味との対応 (`std::game::input::KeyBindings`) は、std の既定 → 開発者の設定 → プレイヤーの設定の順に上書きできる。

## ゲームの側

```biwa
// 開発者の既定を変える (Enter だけで進む)。
let bindings = KeyBindings::standard().
    with_advance(Vec::vec(Trigger::Key(InputKey::Enter)));
Window::new(..).config(Config::new(DeveloperConfig::default().with_key_bindings(bindings)))

// プレイヤーの設定 (scene の中や設定画面から)。プレイをまたいで (Window の寿命で) 続く。
#g.set_key_bindings(..)
```

| 意味 | 既定 |
|---|---|
| 進む (途中の文字送り・sync の演出は先に畳む) | 左クリック・Enter・Space・テンキーの Enter |
| UI の focus を次の要素へ・前の要素へ | Tab・↓・→ / Shift+Tab・↑・← |
| focus のある要素を押す (focus が無ければ「進む」などに使う) | Enter・Space・テンキーの Enter |
| focus を外す | Escape |
| 既読を飛ばす | K |
| オート | A (進むで止まる。待ち時間は `DeveloperConfig::with_auto_wait`・`Game::set_auto_wait`) |

UI の focus (キーボードでの要素の選択。`#select` の選択肢も) は `ui-state.md`。
修飾キーとの組み合わせは `Trigger::KeyWith(InputKey::Tab, Modifiers::none().shift())` のように書く。
`Trigger::Key(k)` は修飾キーを押していないときだけ当たる。

セーブ・ロード・バックログ・メニューはキーに割り当てない。ゲームが UI の Page で作る (`ui-event-loop.md`。バックログは `save-data.md`)。
ゲームの画面の手前に Page を重ねている間は、ここの割り当て (とオートの時間切れ) を使わない。
UI の要素 (押したときの動きを持つもの) を押したクリックも「進む」には使わない。

`std::game::event::Event` は `KeyDown { key, repeat }`・`KeyUp { key }`・`Wheel { dy, dx }`・`ClickDown / ClickUp / PointerMove { button, target, x, y }`・`Hover { target }`・
`RevealFinished`・`SyncFinished`・`Close`・`Timeout`。`InputKey` は配列によらない物理的なキー (USB HID の Keyboard/Keypad Usage ID)。

## syscall (ABI 7)

| syscall | 中身 |
|---|---|
| `sys_timeline_wait_event(timeout_ms, mask) -> (kind, a, b, x, y)` | 入力イベントを待つ。`mask` (`1 << kind` の和) に入るものだけを返し、入らないものは溜めたまま。`timeout_ms` が負なら時間切れ無し、0 ならすぐ返る |
| `sys_timeline_complete_synced() -> i32` | sync 印の演出 (canvas と音) を終端にする。途中だったら 1 |
| `sys_timeline_has_synced() -> i32` | sync 印の演出が途中なら 1 |
| `sys_message_reveal_all(ui) -> i32` | 文字送りを完了させる。途中だったら 1 |
| `sys_message_is_revealing(ui) -> i32` | 文字送りの途中なら 1 |
| `sys_timeline_set_skip(on)` | 早送り (`save-data.md`) |

`sys_timeline_wait_click`・`sys_timeline_sleep`・`sys_timeline_await_synced` は無くなった (止まる syscall は `wait_event` だけ)。
std は `sleep` を Timeout だけを待つ `wait_event` で、`await_synced` を `has_synced` と Notify と「進む」で書く。

| kind | イベント | a | b | x, y |
|---|---|---|---|---|
| 0 | Timeout | | | |
| 1 / 2 | KeyDown / KeyUp | キー (HID Usage ID) | リピートなら 1 | |
| 3 | Wheel | 縦のノッチ数 (下が正) | 横 (右が正) | ポインタの下のスクロールする箱 (`overflow: scroll`) を縦にスクロールしたときは出さない (ABI 11) |
| 4 / 5 | ClickDown / ClickUp | 下位 8 bit ボタン (0 左・1 中・2 右・3 戻る・4 進む)、次の 8 bit 当たったもの (0 無し・1 UI・2 CanvasObject) | 当たったものの id | 当たったものの中の座標 (中央が原点、-50〜50、y は上が正) |
| 6 | Notify | 1 文字送りが終わった・2 sync の演出が終わった | MessageArea の ui_id | |
| 7 | Close | | | |
| 8 | PointerMove | ClickDown と同じ | つかんだ要素の id | つかんだ要素の中の座標 (外にも出る) |
| 9 | Hover (ABI 10) | 次の 8 bit が当たったもの (0 無し・1 UI) | ポインタの下の一番手前の要素の id (無ければ 0) | |

- イベントは Window を出した後ずっと、ランタイムが溜める (上限 64、溢れたら古いものを捨てる)。Close だけは Window の前でも溜める。
- クリックの当たり判定は、ポインタの下の、一番手前に描かれた (描く順で最後の。親の後に子、先に積んだ子の後に後から積んだ子)、見えている (`visibility: visible`) UI Element。
  エンジンはクリックに何もしない。Canvas に当たれば、座標はそのまま Canvas の座標 (Cx, Cy) になる。
- ボタンを押したときに当たった要素を**つかむ**。離すまで、PointerMove と ClickUp はその要素に対して (その要素の中の座標で) 出す。
  PointerMove はボタンを押している間だけ出す (スライダーのため)。
- ポインタの下の一番手前の要素が変わったら Hover を出す (ポインタが動いたときと、木や配置が変わったとき)。
  溜まっている Hover は新しいもので置き換える。タッチでは出さない。hover の見た目はランタイムが当てる (`ui-state.md`)。
- Close はウィンドウの × (ネイティブ・デスクトップ版)。ランタイムは閉じず、std が `main` から返ると閉じる。
  × を押してから 5 秒、ゲームが答えなければ (ネイティブ: syscall が来ない。Tauri: Close を受け取らない)、次の × で強制的に閉じる。
  ブラウザのタブには無い (閉じるのを止められない)。
- ウィンドウがフォーカスを失うと、押されたままのキーとボタンの Up を出す。
- ホイールは 1 ノッチ (1 行) に正規化する。ピクセルで来るもの (トラックパッド) は 100 px を 1 ノッチとし、端数は溜める。
  ネイティブで、スクロールする箱を動かすときはノッチにまとめず、ピクセルのまま使う (`ui-event-loop.md`)。
- キーの番号は W3C の `KeyboardEvent.code` (ネイティブは winit の `KeyCode`。名前が同じ) から写す (`crates/core/src/event.rs`・`api/event.ts`)。
  表に無いキーは返さない。文字の入力 (配列・IME に依る) は後で別のイベントとして足す。
- ネイティブでも全画面の切り替えと、開発モードの読み直し (F5) はプレイヤーが扱い、ゲームには渡さない。
- 返す値の 5 つは wasm の multi-value。std は `game::runtime::timeline` で kind 以外を global に置き、`Event` に写す。

## ヘッドレス

ネイティブのヘッドレス (`--headless`) は、人の入力を待っているときに `--inputs` の操作を順に入れる。
`key:Enter`・`key:KeyS`・`key:ArrowUp` (押して離す)、`click:left|middle|right` (当たるものは無い)、
`click:#<id>` (`id` property がその名前の要素を、その中央で左ボタンで押して離す)、`hover:#<id>` (その要素に乗せる)、
`wheel:<ノッチ数>`、`close` (閉じる要求)。`key:Shift+Tab` のように修飾キー (`Shift`・`Ctrl`・`Alt`・`Meta`) を前に付けられる。尽きたら `key:Enter`。
待ちが 10000 回を超えたら止める (タイトル画面で入力を待ち続けるのを防ぐ)。
時間切れのある待ちはエンジン時計をその分進め、文字送りと演出は時計を大きく進めて終わらせる。
