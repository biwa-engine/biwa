# UI とイベントループ (ABI 7)

UI の意味はすべて std が持つ。ランタイムが知るのは要素の木・property (`visibility` を含む)・押された要素とその中の座標だけで、
Page も、ボタンを押したら何が起こるかも知らない。設計の経緯は開発メモ (`biwa-event-handling.md`) にある。

## 流れ

ゲームは `fn main()` の中で動き続ける。`main` が返るとゲームが終わる (ウィンドウが閉じる)。

```biwa
fn main() {
    let scene_page = ScenePage::new(
        canvas.canvas_id(), message_area.message_area_id(), selector_area.selector_area_id(), body).
        on_load(start_game);
    Window::new(
        scene_page,
        Page::new("title", title_menu),
        Page::new("menu", menu).on_load(refresh_slots)
    ).show();   // イベントを待ち続ける。閉じる要求で返る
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
- ハンドラ (`on_click`・`on_change`・`on_load`・要素の `on_load`) はこのループ (かゲームの中の待ち) から wasm の中で呼ばれる。
  ランタイムに関数を預けることは無い。
- 閉じる要求 (`Close`) でループを抜ける。ゲームの実行中なら、ゲームを抜けて (`exec` から返り)、`on_load` の続きの遷移は行わずにループを抜ける。

## ハンドラと要素

- `Box::on_click(fn(WindowHandle, UiEvent[NoValue]))`。左ボタンを要素の上で押し、同じ要素の上で離したときに呼ぶ。
- 押された要素から親へ辿り、押したときの動きを持ついちばん近い要素が受け取る (ボタンの中の文字や画像を押しても、ボタンが受け取る)。
- `UiEvent[U]`: `ev.element().id() -> Option[String]` (要素に付けた id)、`ev.element().value() -> U` (要素の値。値の無い要素は `NoValue`)。
  クロージャが無いので、1 つの関数を複数の要素で使うときは id で見分ける。
- `Link::new(page)`: 押すとその Page を見せる std の部品 (ランタイムから見れば Box)。
- `window.get_element_by_id(id) -> Option[UiHandle]`: id で画面上の要素を引く (同じ id が 2 つあれば後から作った方。
  id は Window の中で一意にすること)。`UiHandle` は `set_text(text)` (文字を持てない要素では何もしない)・
  `set_visible(Bool)`・`set_visibility(Visibility)`・`set_disabled(Bool)`・`set_children(Vec[UiElement])` を持つ。
  ```biwa
  window.get_element_by_id("check label").inspect(fn (e: UiHandle) { e.set_text("ON"); });
  ```
  クロージャが無いので、変数の文字を入れるときは `match` で取り出す (`Some(e) => { e.set_text(text); }`)。
  無名関数の引数の型は今は書く必要がある。
- `window.sound()`: 音量の設定 (設定画面から `set_volumes`)。
- **要素の `on_load`** (`Box`・`Horizontal`・`Vertical`・`HorizontalGrid` の `.on_load(fn(WindowHandle, UiHandle))`):
  その要素が**見えるようになったとき**に呼ぶ。見えているとは、入っている Page・ScenePage が見せられていて、
  自分と祖先のどれも隠れていない (`visibility` が `Visible`) こと。
  - 入っている画面を見せたとき (隠れていれば呼ばない) と、隠れていた自分か祖先を `set_visible(TRUE)` などで見せたときに呼ぶ。
    見えたままなら呼び直さない。隠れてからまた見えれば、また呼ぶ。
  - 同じ画面の中では作った順 (親が先) で、Page の `on_load` より前に呼ぶ (ScenePage の `on_load` はゲームを走らせて返らないため)。
    ハンドラの中で見せたものは、ハンドラが返ってから呼ぶ。
  - 受け取る `UiHandle` は自分自身。数が変わる中身 (バックログの一覧など) は `set_children` で組む。
- **`UiHandle::set_children(Vec[UiElement])`**: 子をすべて置き換える (前の子は子孫ごと消える)。子を持てる要素
  (Box・Horizontal・Vertical・HorizontalGrid・Layers) だけで、それ以外では何もしない。Box も子をいくつでも持ち、文字の後に縦に並べる。
  足した子に `on_load` があり、見えていれば続けて呼ぶ。
  ```biwa
  Vertical::new().on_load(fn (window: WindowHandle, list: UiHandle) {
      let rows: Vec[UiElement] = Vec::new();
      for entry in window.backlog().entries() { rows.push(backlog_row(entry)); }
      list.set_children(rows);
  })
  ```
- hover・押している間・キーボードで選んだとき (focus) などの状態ごとの見た目 (`.style(..)`)、その変わり方 (`.transition(..)`)、
  ポインタが乗った・離れたときのハンドラ (`.on_hover(..)`)、押せなくする (`.disabled(..)`) は `ui-state.md`。
  キーボードでの要素の選択 (focus) も同じところにある。

## 遷移

`window.load_page(name)` / `window.load_scene_page(Option[SaveData])` は予約で、ハンドラが返ってから行う (スタックは積み増さない)。

| | ゲームの外 | ゲームの実行中 |
|---|---|---|
| `load_page(name)` | その Page だけを見せ、`on_load` を呼ぶ | その Page を ScenePage の手前に重ねる (ゲームは待ちのまま) |
| `load_scene_page(None)` | ScenePage を見せ、`on_load(window, None)` を呼ぶ | 重ねていた Page を隠す (ゲームに戻る) |
| `load_scene_page(Some(save))` | ScenePage を見せ、`on_load(window, Some(save))` を呼ぶ | そのセーブをロードする |
| `quit_game()` | 何もしない | ゲームを抜ける (`exec` から返る) |

- ゲームの中の待ち (`>>`・選択・演出の終わり) も UI のイベントを配る。Page を重ねている間は、ゲームの入力 (進むなど) と
  オートの時間切れを使わない。押したときの動きを持つ要素へのクリックは「進む」に使わない。
- セーブは `window.save_slots()`、バックログは `window.backlog()` (`save-data.md`)。
- `window.previous_page() -> Option[PageRef]`: 今見せている画面の 1 つ前の画面。`PageRef::Page(name)` か
  `PageRef::Scene` (ゲームの画面)。起動して最初の画面なら `None`。`on_load` の中で、どこから来たかで動きを変えるのに使う
  (例はタイトル側の Page を行き来する間 BGM を流し続ける)。ゲームの手前に Page を重ねると前は `Scene` になり、
  重ねていた Page が隠れる (ゲームに戻る・ゲームが終わる) と、ゲームの画面に移ったと数える。

## 入力 UI

std が Box とイベントで組む。値が変わると `on_change(window, UiEvent[V])` を呼ぶ。

| 部品 | `V` | |
|---|---|---|
| `Checkbox::new(checked)` | `Bool` | 押すと切り替わる |
| `RadioGroup::new(options, selected)` | `Uint` | 項目を縦に並べる。選んだ番号 (0 から) |
| `Slider::new(min, max, value)` | `Float` | `steps` (既定 20) 個の目盛り。押したところ・押したまま動かしたところの値。`knob(見た目, 幅)` でつまみ |
| `NumberInput::new(value, min, max)` | `Int` | `-` / `+` で `step` (既定 1) ずつ。`minus_look` / `plus_look` でボタンの見た目 |

チェックボックスとラジオボタンは、オンとオフの見た目 (`on_look` / `off_look`。Box・Image など任意の `UiElement`) を渡せる。
選ばれているもの (チェックボックスの外側の要素・ラジオボタンの行) には `UiState::Checked` が付く (`ui-state.md`)。
入れ物の Box に両方を入れておき、見せない方を畳む (`Visibility::Collapsed`)。ラジオボタンは項目ごとに見た目を作るので、
見た目に Canvas・MessageArea は置けない。省くと vw / vh で大きさを決めた四角になる。

スライダーは、押した目盛りとその中の座標 (押している間はその目盛りをつかみ、外の座標も来る) から全体の中の位置を求める。
テキスト入力は別の段 (IME のイベントが要る)。

## 見た目の property (ABI 8)

CSS と同じ名前と意味で、Web とネイティブで揃えてある。表の「既定」は、設定しないときに std が送る値である
(ランタイムは既定の値を持たない。下の「既定の値は std が持つ」)。

| ビルダー | 付けられる要素 | |
|---|---|---|
| `text_align(TextAlign::Left / Center / Right)` | Box・Link・Horizontal・Vertical・HorizontalGrid・MessageArea | 子に受け継ぐ。MessageArea では本文の行の揃え |
| `line_height(倍率)` | 同上 (MessageArea を含む) | 文字の大きさに対する倍率。子に受け継ぐ。根 (Window) の既定は 1.2 (どのフォントでも同じ高さにするため、CSS の normal ではない) |
| `align(Align::Start / Center / End / Stretch)` | Box・Link・Horizontal・Vertical・MessageArea | 中身の交差軸の揃え。既定は Stretch。MessageArea では本文の塊の横の置き方 (Stretch 以外では塊をいちばん長い行の幅に縮める) |
| `justify(Justify::Start / Center / End / SpaceBetween / SpaceAround / SpaceEvenly)` | Box・Link・Horizontal・Vertical・MessageArea | 中身の主軸の並べ方。既定は Start (Box は縦に並べるので、`Center` で縦の中央)。MessageArea では本文の塊の縦の置き方で、本文が箱より高ければ上から置く (CSS の auto margin と同じ) |
| `border_width(大きさ)` / `border_color(色)` | Box・Link・Horizontal・Vertical・HorizontalGrid・Image・MessageArea | 実線。太さは箱の外側に足す。色の既定は文字の色。percent は使えない (0) |
| `corner_radius(大きさ)` | 同上 | すべての角。percent は使えない (0)。背景画像も角丸で切る |
| `corner_radius_top_left` / `_top_right` / `_bottom_right` / `_bottom_left` | 同上 | 角ごと (`corner_radius` より勝つ) |
| `text_overflow(TextOverflow::Hidden / Visible)` | Box・Link・Horizontal・Vertical・HorizontalGrid | はみ出した文字を切るか (根の既定は Hidden)。その要素の文字だけで、子要素は切らない (CSS の `text-overflow` と同じ役割分担。子要素は `overflow`)。子に受け継ぐ |
| `opacity(0〜1)` / `scale(倍率)` (ABI 10) | Box・Link・Horizontal・Vertical・HorizontalGrid・Image・MessageArea | 子も含めて薄くする・拡大する (CSS の `opacity` / `scale`)。拡大は中央を中心にし、レイアウトは変えない |
| `overflow(Overflow::Visible / Hidden / Scroll)` (ABI 11) | Box・Horizontal・Vertical・HorizontalGrid・MessageArea | はみ出した子の扱い (既定は Visible。MessageArea では本文)。Hidden は padding box の外を切る。Scroll は縦にスクロールする (横は切る)。高さを決めておく |
| `scroll_anchor(ScrollAnchor::Start / End)` (ABI 11) | 同上 | スクロールするときに見せるところ (既定は Start)。End は、見えるようになったときと、いちばん下にいる間に中身が変わったときに、いちばん下を見せる (新しいものを下に足す一覧向け) |

- **percent の大きさは CSS と同じ**である。width と、margin / padding の**左右も上下も**親の**幅**に対する割合、
  height は親の高さに対する割合。文字の大きさの percent は親の文字の大きさに対する割合。
  (余白を自分の大きさの割合にしたいときは vw / vh で書く。部品の中で percent の余白を使うと、親の幅で大きさが変わる)
- **はみ出した文字は既定で切る** (`text_overflow`)。子要素ははみ出しても切らない。
- **幅・高さ**は大きさ (`UiSize`) か `auto()` (`UiExtent::Auto`。既定)。auto は CSS の `auto` と同じで、縦に並べる親 (Box) の
  中では幅が親いっぱいに伸び (`align` が `Stretch` のとき)、高さは中身に合わせる。`UiSize` はそのまま渡せる (`width(vw(10.0))`)。
- **Box は flex の箱**である (CSS の `display: flex` の div)。中身 (文字と子) を縦に並べ、Horizontal は横に並べる同じ箱である。
  block ではないので、子の margin の相殺は起こらない (子の margin はいつも親の中に取られる)。
- `Visibility`: `Visible` / `Hidden` (描かず押せないが場所は占める) / `Collapsed` (場所も取らない)。
- 当たり判定は、いちばん手前に描かれた要素 (描く順で最後。親の後に子、先に積んだ子の後に後から積んだ子)。
  `overflow` が Visible でない要素の子は、その padding box の外では当たらない。
- **既定の値は std が持つ** (ABI 18)。ランタイムは property の既定の値を持たず、std は要素を作るとき (`runtime::ui::ui_create_*`)
  にその種類で要る property をすべて既定の値で送り、ビルダーで設定した値はその後に送って上書きする (`game/ui.biwa` の `apply_defaults`)。
  - 箱: 幅・高さは auto、余白・枠・角丸は 0、背景は透明、枠の色は文字の色、不透明度・拡大は 1、見える。
    子の並べ方は `Stretch` と `Start`、はみ出しは `Visible`、スクロールは `Start`。
  - 文字の書式 (大きさ・太さ・色・フォント・揃え・行の高さ・はみ出し) は、どの要素も親から受け継ぐ。根の Window の既定は
    `vh(2.0)`・400・黒・sans-serif・左・1.2・`Hidden` で、`Window` のビルダー (`text_size`・`text_weight`・`text_color`・`text_font`・
    `text_align`・`line_height`・`text_overflow`) で変えられる。
- **MessageArea** は Box と同じく大きさ・余白・背景・枠線・角丸・不透明度・拡大・状態ごとの見た目・`on_hover`・`on_load` を持てる。
  文字の大きさ・色・太さ (`Config` と Content API が決める)・`text`・子・押したときの関数 (`on_click`・`disabled`。本文の上を押すと
  scene が進む) は持たない。
- **scene の中で MessageArea を変える** (`g.message_area()` → `MessageAreaHandle`): `set_width`・`set_padding_*`・`set_background_color`・
  `set_border_*`・`set_corner_radius*`・`set_opacity`・`set_scale`・`set_text_font`・`set_text_align`・`set_line_height`・`set_align`・
  `set_justify`・`set_overflow`・`set_scroll_anchor`・`set_visible`・`set_visibility` が、すぐに property を送る (宣言した `transition`
  で補間される)。変えた見た目は scene の出力で、葉の scene の終わり・ロード・ゲームをやめたときに宣言した見た目に戻る
  (`scene-chain.md` の「出力は scene をまたがない」)。隠しても文字送りは続き、クリックで scene は進む。
- **スクロール** (`Overflow::Scroll`):
  - ポインタを乗せてホイールを回すと、その下のスクロールできるいちばん内側の箱 (中身がはみ出しているもの) がスクロールする。
    1 ノッチで 48 px (論理ピクセル)。そのホイールはゲームには渡さない (イベントにならない)。スクロールできる箱が無ければ、今までどおり
    `Event::Wheel` になる。
  - ネイティブは、マウスのノッチでは行き先だけを動かし、描く位置は数フレームかけて近づける (時定数 40 ms。ブラウザのなめらかな
    スクロールに近い)。トラックパッドのようにピクセルで来るものは、来た量だけそのまま動かす (中身が指に付いてくる)。
  - スクロールするのはランタイムで、std は位置を知らない (中身の大きさを知っているのはレイアウトしたランタイムだけのため)。
  - スクロールする箱の子は縮めない (flex の `flex-shrink: 0`)。はみ出した分はスクロールで見せる。
  - ネイティブは右端に細いスクロールバーを重ねて描く。Web はブラウザの細いスクロールバー (`scrollbar-width: thin`)。
  - まだ無いもの: スクロールバーをつまんで動かす、キーで focus を移したときに見える位置までスクロールする、横のスクロール。

## ランタイム

- 要素の種類: Window・Page・Box・HorizontalGrid・Image・Canvas・MessageArea・Layers。
  Box は flex の箱で、子をいくつでも持ち、`direction` (26: 0 = column、1 = row) で並べる向きを決める
  (ABI 8 で Horizontal (4)・Vertical (5) を Box にまとめた。std の Horizontal / Vertical は向きを決めた Box を作る)。
- property `visibility` (18): `u1` が 0 なら visible、1 なら hidden (描かず当たらないが場所は占める)、2 なら collapsed (場所も取らない)。
- property `overflow` (31。ABI 11): `u1` が 0 なら visible、1 なら hidden、2 なら scroll。Box・HorizontalGrid・MessageArea だけ
  (MessageArea は本文を切る・スクロールする。範囲は本文の高さから padding の内側の高さを引いたもの)。
- property `scroll_anchor` (32。ABI 11): `u1` が 0 なら start、1 なら end。Box・HorizontalGrid・MessageArea だけ。
- MessageArea の本文の塊は `align` (20) で横に、`justify` (21) で縦に置き、`text_align` (19) で行を揃える。
- スクロールの位置はランタイムが持つ (ホイールで動かし、`scroll_anchor` で寄せる)。ホイールでスクロールしたら `Wheel` イベントは出さない。
- **ランタイムは property の既定の値を持たない** (ABI 18)。要素を置く (`sys_ui_push_child`) とき、親と子に、種類ごとに要る property の
  ふつうの状態の値が揃っていなければ誤りにする (ネイティブはエラー、Web は `UiContractError`)。要る property は次のとおり。
  - 箱: width・height・margin 4 つ・padding 4 つ・background・border_width・border_color・角丸 (4 つの角すべて)・opacity・scale・visibility
  - 文字: text_size・text_weight・text_color・text_font・text_align・line_height・text_overflow
  - Window・Layers は文字だけ、Page は background・visibility・文字。Box は箱・文字・align・justify・overflow・scroll_anchor・direction、
    HorizontalGrid は箱・文字・overflow・scroll_anchor・column、MessageArea は箱・文字・align・justify・overflow・scroll_anchor、
    Image は箱 (background を除く)、Canvas は箱。
- **キーワードの値** (ABI 18): `sys_ui_set_property` の `val_i1` が 1 なら、数ではなくキーワードの値である。width・height は auto、
  受け継ぐ property (文字の 7 つ) は親の値、border_color は文字の色 (currentColor)。ほかの property では誤り。Window は受け継げない
  (根の文字の書式は数で送る)。状態ごとの値にも使える。キーワードの値と数の間は補間しない。
- イベントは `events.md`。
