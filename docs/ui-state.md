# UI の状態 (hover・focus など) と property の遷移

UI の要素は状態を持つ。見た目 (色・枠・不透明度・拡大など) は状態ごとの値を前もって設定しておき、ランタイムが当てる。
ゲームのスレッドが待っていない間 (重い計算・セーブの直列化など) でも、hover の見た目はすぐに変わる。
見た目以外の動き (効果音・説明を出すなど) は、ランタイムが Hover イベントで std に知らせ、std が `on_hover` を呼ぶ。
キーボードでの UI の選択 (focus) は std が動かし、ランタイムは状態として当てるだけである。

設計の経緯は `~/memo/biwa-ui-state-style.md`。

## 状態

| 状態 | 持ち主 | 付くとき |
|---|---|---|
| `Hover` | ランタイム | ポインタの下の一番手前の要素と、その祖先 (CSS の `:hover` と同じ)。タッチでは付けない |
| `Active` | ランタイム | ボタンを押してから離すまで、つかんだ要素とその祖先 |
| `Focus` | std | キーボードで選んだ要素 (Web の `:focus-visible` の動き)。マウスで押すと外れる |
| `Disabled` | std | `.disabled(TRUE)`・`UiHandle::set_disabled`。hover・active・focus は付かない |
| `Checked` | std | `Checkbox` (外側の要素)・`RadioGroup` (選ばれている行) |

- 要素の状態をすべて含む指定のうち、含む状態が多いものを使う。数が同じなら `Disabled > Active > Focus > Hover > Checked` の順に強い。
  property ごとに選ぶので、ある状態で設定しなかった property は弱い指定 (なければふつうの状態) の値になる。
- 組み合わせも書ける。`.style(s, UiState::Checked, UiState::Hover)` は「選ばれていて、乗っている」。
- ポインタが動かなくても、下の要素が変われば (出た・消えた・動いた) hover を付け直す。

## std の API

```biwa
Box::new()
  .text("はじめから")
  .background_color(Color::new(40, 40, 40, 255))                          // ふつうの値 (今まで通り)
  .style(UiStyle::new().background_color(Color::new(80, 80, 80, 255)), UiState::Hover)
  .style(UiStyle::new().scale(0.96), UiState::Active)
  .style(UiStyle::new().border_color(Color::new(255, 210, 80, 255)), UiState::Focus)
  .transition(UiTransition::new(UiEasing::EaseOut, ms(250)).all())                  // ふつうへ戻るとき
  .transition(UiTransition::new(UiEasing::EaseOut, ms(100)).all(), UiState::Hover)  // hover へ移るとき
  .on_hover(fn (window: WindowHandle, ev: UiEvent[Bool]) { .. })   // 値は乗ったら TRUE、離れたら FALSE
  .disabled(FALSE)
```

`Box`・`Link`・`Horizontal`・`Vertical`・`HorizontalGrid`・`UiImage` が持つ。

| メソッド | 中身 |
|---|---|
| `style(style: UiStyle, states: UiState...)` | 状態 `states` (すべて付いているとき) の値。状態を 1 つも渡さなければ、ふつうの状態の値 |
| `transition(t: UiTransition, states: UiState...)` | 状態 `states` **へ移るとき**の遷移。状態を渡さなければ、ふつうの状態へ戻るとき |
| `on_hover(f: fn(WindowHandle, UiEvent[Bool]))` | ポインタが乗った (TRUE)・離れた (FALSE)。子に乗っていても乗っていると数える。押せない要素では呼ばない |
| `disabled(Bool)` | 押せなくする。押しても何も起こらず (ゲームの「進む」にも使わない)、focus の移動でも飛ばす |
| `opacity(Float)` | 不透明度 (0〜1)。子も含めて薄くする |
| `scale(Float)` | 描く大きさの倍率。中央を中心に、子も含めて拡大する。レイアウト (場所・大きさ) は変えない。当たり判定は拡大した後の範囲 |

- `UiStyle` は状態ごとに変えられる property だけを持つ (要素と同じ名前のメソッド): 幅・高さ・余白・背景 (色・画像)・文字 (中身・フォント・大きさ・太さ・色・揃え)・
  行の高さ・枠 (太さ・色)・角丸・不透明度・拡大・画像 (`UiImage`)。`id`・向き・見え方などは変えられない。
- `UiTransition::new(easing, duration)` に、対象の property をメソッドで足す (`background_color()`・`text_color()`・`margin()`・`scale()` など)。
  `all()` は「その要素のどこかの状態で値を設定した property のうち、補間できるものすべて」。
- `UiEasing` は `Linear`・`EaseIn`・`EaseOut`・`EaseInOut`・`EaseOutIn` (canvas の遷移と同じ曲線)。

## 遷移

- 使う遷移は**移った先の状態のもの** (CSS の `transition` と同じ)。ふつうの状態に 300 ms、hover に 100 ms を書けば、
  乗ったときは 100 ms、離れたときは 300 ms で変わる。逆向きのアニメーションを別に書く必要は無い。
- 値が変わったときに起きる (状態が変わったときだけでなく、後から `UiHandle` などでふつうの値を変えたときも)。
  木に積む前の設定と、最初の表示では起きない。
- 補間するのは色と、大きさ・数 (幅・高さ・余白・文字の大きさと太さ・枠の太さ・角丸・行の高さ・不透明度・拡大)。
  単位の違う大きさどうし (`vw` → `%`) と、他の property (揃え・文字・画像など) はすぐに切り替わる。
  不透明度・拡大・余白・枠の太さ・角丸・背景の色は、設定していない値 (1・0・透明) からも補間する。
- 途中で戻ったとき (前の遷移の始まりの値へ戻る) は、今の値から始め、進んだ分だけ時間を縮める (CSS の reversing shortening)。
- 時計は実時間。早送り (既読スキップ) では進まない。
- Web は CSS の `transition` に任せる (曲線は `linear()` 関数に同じ式の標本を並べる)。ネイティブは同じ規則で自分で補間する。

## focus (キーボードでの選択)

std が動かす (`ui::dispatch`)。キーの割り当ては `KeyBindings` で変えられる。

| 意味 | 既定 | `KeyBindings` |
|---|---|---|
| 次の要素へ | Tab・↓・→ | `with_focus_next` |
| 前の要素へ | Shift+Tab・↑・← | `with_focus_prev` |
| focus のある要素を押す | Enter・Space・テンキーの Enter | `with_activate` |
| focus を外す | Escape | `with_unfocus` |

- focus できるのは、押したときの動きを持つ要素 (`on_click`・`Link`・入力 UI・`#select` の選択肢) のうち、
  押せて (disabled でない)、隠れていないもの。スライダーはキーでは動かせないので入れない。
- 範囲は今見せている画面 (手前に重ねた Page があればその中、無ければ ScenePage か、ゲームの外で見せている Page)。
- 順番は作った順 (おおむね木の順)。端では反対の端へ回る。位置に基づいて上下左右に移る方式はまだ無い。
- 最初の focus: 移すキーを押すまでどこにも無い (Web と同じ)。`#select` の選択肢を出していれば、最初 (前なら最後) の選択肢から。
- 押す・外すのキーは、focus のある要素があるときだけ受け取る。無ければ「進む」などに使われる (Enter・Space は両方の既定)。
- マウスのボタンを押すと外れる。画面が変わる (Page の遷移) と外れる。要素が消えると外れる。
- 修飾キーとの組み合わせは `Trigger::KeyWith(InputKey, Modifiers)` で書く (`Modifiers::none().shift()` など)。
  `Trigger::Key(k)` は修飾キーを押していないときだけ当たる。押されている修飾キーは std が KeyDown / KeyUp から覚える。
- バックログを開く・前へ・次への既定から ↑↓ を外した (後に、バックログの入力の割り当てごと無くした。バックログはゲームが UI で作る。`save-data.md`)。

## syscall とイベント (ABI 10)

```
sys_ui_set_property(ui, state, kind, u1, u2, u3, u4, i1, i2, f)
sys_ui_set_state(ui, state, on)
```

- `state` は状態のビットの和 (`Hover` 1・`Active` 2・`Focus` 4・`Disabled` 8・`Checked` 16)。0 はふつうの状態。
- `sys_ui_set_property` は数値と文字列の両方を運ぶ (`sys_ui_set_property_with_string` は無くした)。
  文字列の property (100 番台) は文字列の `(ptr, byte_len)` を `u1` / `u2` に入れる。どれが文字列かは kind で決まる
  (Web の Worker は `contract.ts` の `KINDED_STRING_ARGS`、ネイティブの host は `ui::is_string_property`)。
- 状態ごとの値を持てない property (`Column`・`Visibility`・`Align`・`Justify`・`Direction`・`TextOverflow`・`Id`) に
  `state ≠ 0` を渡すと、ランタイムが名指しで弾く。
- `sys_ui_set_state` は std が持つ状態 (`Focus`・`Disabled`・`Checked`) だけを付け外しする。focus はウィンドウ全体で 1 つで、
  別の要素に付けると前の要素から外れる。要素が消えると外れる。

| property | 番号 | 値 |
|---|---|---|
| `Transition` | 28 | `u1` = 対象の property kind、`u2` = 曲線 (canvas の `Curve` の一度限りのもの。0 は遷移なし)、`u3` = 時間 [ms]。対象ごとに値を持つ |
| `Opacity` | 29 | `f` (0〜1) |
| `Scale` | 30 | `f` (倍率) |

例: ボタンの背景を、乗ったら 100 ms で明るく、離れたら 300 ms で戻す。

```
//                  ui  state kind  u1  u2  u3   u4  i1 i2 f
sys_ui_set_property(ui, 0,    10,   40, 40, 40,  255, 0, 0, 0.0)  // ふつう: BackgroundColor = (40, 40, 40)
sys_ui_set_property(ui, 1,    10,   80, 80, 80,  255, 0, 0, 0.0)  // hover:  BackgroundColor = (80, 80, 80)
sys_ui_set_property(ui, 1,    28,   10, 3,  100, 0,   0, 0, 0.0)  // hover へ移るとき: BackgroundColor を EaseOut で 100 ms
sys_ui_set_property(ui, 0,    28,   10, 3,  300, 0,   0, 0, 0.0)  // ふつうへ戻るとき: EaseOut で 300 ms
```

- イベント `Hover` (kind 9): ポインタの下の一番手前の要素が変わった。`a` = 当たったものの種類 << 8 (クリックと同じ形)、
  `b` = その id (無ければ 0)。溜まっている Hover は新しいもので置き換える (最新のものだけが意味を持つ)。
  std は要素とその祖先を前のものと比べ、離れた要素 (深い方から)・乗った要素 (浅い方から) の `on_hover` を呼ぶ。
- オートモードの時間切れのある待ちでは Hover を待たない (来るたびに待ち時間が始めからになるため)。次の待ちで配る。
- ヘッドレス (ネイティブ): `--inputs hover:#<id>` でその要素に乗せる。`key:Shift+Tab` のように修飾キーを前に付けられる。
