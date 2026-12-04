# UI とイベントループ (ABI 7)

UI の意味はすべて std が持つ。ランタイムが知るのは要素の木・property (`visibility` を含む)・押された要素とその中の座標だけで、
Page も、ボタンを押したら何が起こるかも知らない。設計の経緯は開発メモ (`biwa-event-handling.md`) にある。

## 流れ

ゲームは `fn main()` の中で動き続ける。`main` が返るとゲームが終わる (ウィンドウが閉じる)。

```biwa
fn main() {
    let scene_page = ScenePage::new(canvas.canvas_id(), message_area.message_area_id(), Vec::of(body)).
        on_load(start_game);
    Window::new(scene_page, Vec::new()).
        push(Page::new("title", Vec::of(title_menu))).
        push(Page::new("menu", Vec::of(menu)).on_load(refresh_slots)).
        show();   // イベントを待ち続ける。閉じる要求で返る
}

// ゲームの画面を見せたときに呼ばれる。
fn start_game(window: WindowHandle, save: Option[SaveData]) {
    match save {
        Some(s) => { match Game::load(window, s) { Some(g) => { g.exec(story); }, None => {} } },
        None => { let g: MyGame = Game::new(window, "my game", MyState {}); g.exec(story); },
    }
    window.load_page("title");   // ゲームが終わったら (やめたら) タイトルへ
}
```

- `Window::show()` は木を作り (Window → Layers → [ScenePage, Page...]。ScenePage がいちばん奥)、`wait_event` のループを回す。
  最初は先頭の Page を見せる。Page が 1 つも無ければ、ScenePage を見せてその `on_load` を `None` で呼ぶ (ヘッドレス向け)。
  その `on_load` が返ると `show()` も返る (行けるところが無いため)。
- ハンドラ (`on_click`・`on_change`・`on_load`) はこのループ (かゲームの中の待ち) から wasm の中で呼ばれる。
  ランタイムに関数を預けることは無い。
- 閉じる要求 (`Close`) でループを抜ける。ゲームの実行中なら、ゲームを抜けて (`exec` から返り)、`on_load` の続きの遷移は行わずにループを抜ける。

## ハンドラと要素

- `Box::on_click(fn(WindowHandle, UiEvent[NoValue]))`。左ボタンを要素の上で押し、同じ要素の上で離したときに呼ぶ。
- 押された要素から親へ辿り、押したときの動きを持ついちばん近い要素が受け取る (ボタンの中の文字や画像を押しても、ボタンが受け取る)。
- `UiEvent[U]`: `ev.element().id() -> Option[String]` (要素に付けた id)、`ev.element().value() -> U` (要素の値。値の無い要素は `NoValue`)。
  クロージャが無いので、1 つの関数を複数の要素で使うときは id で見分ける。
- `Link::new(page)`: 押すとその Page を見せる std の部品 (ランタイムから見れば Box)。
- `window.set_text(id, text)` / `window.set_visible(id, Bool)`: id で要素を引いて書き換える (スロットの見出しなど)。
  id は Window の中で一意にすること。
- `window.sound()`: 音量の設定 (設定画面から `set_volumes`)。

## 遷移

`window.load_page(name)` / `window.load_scene_page(Option[SaveData])` は予約で、ハンドラが返ってから行う (スタックは積み増さない)。

| | ゲームの外 | ゲームの実行中 |
|---|---|---|
| `load_page(name)` | その Page だけを見せ、`on_load` を呼ぶ | その Page を ScenePage の手前に重ねる (ゲームは待ちのまま) |
| `load_scene_page(None)` | ScenePage を見せ、`on_load(window, None)` を呼ぶ | 重ねていた Page を隠す (ゲームに戻る) |
| `load_scene_page(Some(save))` | ScenePage を見せ、`on_load(window, Some(save))` を呼ぶ | そのセーブをロードする |
| `quit_game()` | 何もしない | ゲームを抜ける (`exec` から返る) |

- ゲームの中の待ち (`>>`・選択・演出の終わり) も UI のイベントを配る。Page を重ねている間は、ゲームの入力 (進む・バックログなど) と
  オートの時間切れを使わない。押したときの動きを持つ要素へのクリックは「進む」に使わない。
- セーブは `window.save_slots()` (`save-data.md`)。

## 入力 UI

std が Box・Horizontal・Vertical とイベントで組む。値が変わると `on_change(window, UiEvent[V])` を呼ぶ。

| 部品 | `V` | |
|---|---|---|
| `Checkbox::new(checked)` | `Bool` | 押すと切り替わる |
| `RadioGroup::new(options, selected)` | `Uint` | 項目を縦に並べる。選んだ番号 (0 から) |
| `Slider::new(min, max, value)` | `Float` | `steps` (既定 20) 個の目盛り。押したところ・押したまま動かしたところの値。`knob(見た目, 幅)` でつまみ |
| `NumberInput::new(value, min, max)` | `Int` | `-` / `+` で `step` (既定 1) ずつ。`minus_look` / `plus_look` でボタンの見た目 |

チェックボックスとラジオボタンは、オンとオフの見た目 (`on_look` / `off_look`。Box・Image など任意の `UiElement`) を渡せる。
入れ物の Box の子を差し替えて切り替えるので、見た目に Canvas・MessageArea は置けない。省くと vw / vh で大きさを決めた四角になる。

スライダーは、押した目盛りとその中の座標 (押している間はその目盛りをつかみ、外の座標も来る) から全体の中の位置を求める。
テキスト入力は別の段 (IME のイベントが要る)。

## 見た目の property (ABI 8)

CSS と同じ名前と意味で、Web とネイティブで揃えてある。

| ビルダー | 付けられる要素 | |
|---|---|---|
| `text_align(TextAlign::Left / Center / Right)` | Box・Link・Horizontal・Vertical・HorizontalGrid | 子に受け継ぐ |
| `line_height(倍率)` | 同上 | 文字の大きさに対する倍率。子に受け継ぐ。既定はフォント自身の値 (CSS の normal) |
| `align(Align::Start / Center / End / Stretch)` | Horizontal・Vertical | 子の交差軸の揃え。既定は Stretch |
| `justify(Justify::Start / Center / End / SpaceBetween / SpaceAround / SpaceEvenly)` | Horizontal・Vertical | 子の主軸の並べ方。既定は Start |
| `border_width(大きさ)` / `border_color(色)` | Box・Link・Horizontal・Vertical・HorizontalGrid・Image | 実線。太さは箱の外側に足す。色の既定は文字の色。percent は使えない (0) |
| `corner_radius(大きさ)` | 同上 | percent は使えない (0)。ネイティブでは背景画像を角丸で切らない (今は矩形で切る) |

- percent の大きさは CSS と同じく、width と margin / padding (上下も) は親の**幅**、height は親の高さに対する割合である。
- 当たり判定は、いちばん手前に描かれた要素 (描く順で最後。親の後に子、先に積んだ子の後に後から積んだ子)。

## ランタイム

- 要素の種類: Window・Page・Box・Horizontal・Vertical・HorizontalGrid・Image・Canvas・MessageArea・Layers。
- property `visibility` (18): `u1` が 0 なら visible、1 なら hidden。hidden の部分木は描かず、当たらない (場所は占める)。
- イベントは `events.md`。
