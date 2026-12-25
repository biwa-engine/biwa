# canvas のオブジェクト・アニメーション・転換 (ABI 12)

canvas (UI Element `Canvas` の中の描画領域) に置くもの、それを時間で動かす仕組み、画面の転換の取り決め。
ネイティブ (`engine/desktop-rust/crates/core/src/canvas.rs`・`animation.rs`・`expr.rs`、描画は `crates/render`) と
Web (`engine/nodejs/src/engine/canvas/`) は同じ規則で二重に書いてある。片方を変えたらもう片方も変える。
std の境界は `library/std/src/game/runtime/canvas.biwa`。

ABI 11 までは、1 つのパラメータに活性な遷移の区間が 1 つだけの形だった (同じパラメータに移動と揺れを重ねられず、
アニメーションを名指しで止められなかった)。それより前の経緯は `docs/media-syscall-wasm.md` にある。

## 座標

- 原点は canvas の中央 (グループの中ではグループの位置)。x は右が正、**y は上が正**。
- x / y / w / h は canvas の範囲が -50.0 から 50.0 になる単位 (x と w は canvas の幅、y と h は高さの 1/100 が 1)。
  runtime は描くたびに今の canvas の大きさで px に直すので、canvas の大きさが変われば中身も追従する。
- w / h が負なら「指定しない」。片方だけ負なら画像の縦横比を保ち、両方負なら画像の元の大きさ (px)。
  最初に描くときに 1 度だけ canvas の単位の値に決め、以後はアニメーションの起点にもなる。
- alpha は 0〜255、theta は度 (正は反時計回り)。syscall にはどれも f32 で渡す。

## オブジェクト

| 種類 | syscall | 中身 |
| --- | --- | --- |
| 画像 | `sys_canvas_object_create(canvas, path, parent, z_index, x, y, w, h, alpha, theta) -> id` | 非同期に読む。読めるまで描かない |
| 単色の面 | `sys_canvas_color_create(canvas, parent, z_index, x, y, w, h, alpha, theta, rgb) -> id` | 暗転・フラッシュ・色を重ねる |
| グループ | `sys_canvas_group_create(canvas, parent, z_index, x, y, alpha, theta) -> id` | 入れ物。w / h は使わない |

- `parent` はグループの id (0 なら canvas の直下)。グループは自分の位置・回転・拡大率・不透明度を中身に掛ける
  (中身の位置はグループの位置からの相対)。グループの軸はグループの位置そのもの。
  グループの不透明度は中身の 1 つずつに掛ける (重なった所はそれぞれ透ける。テクスチャに描いてから掛けるのは後の課題)。
- `z_index` (i32) は同じ親の中の前後 (小さいほど奥。負でもよい)。同じ z_index の中は作った順。
  比べるのは兄弟の間だけで、グループの中身はグループの番にまとめて描く (CSS の z-index と同じ。全体で固定の段ではない)。
  全体の描く順は、兄弟を (z_index, 作った順) に並べて木を深さ優先でたどった順になる。
  グループの中のものをグループの外のものの間に挟むことはできない (グループ単位の効果を後で足せるように、中身を連続させる)。
- std では id を `CanvasObjectId`、親を `Option[CanvasObjectId]`、前後を `ZIndex` で持ち、生の値は `game::runtime` の中だけで扱う。
  グループは `CanvasGroup` という別の型で、中身を置くメソッドはグループだけが持つ。
- `sys_canvas_object_set_blend(id, blend)`: 0 normal・1 add (光)・2 multiply (影)・3 screen。normal の中身は親の合成方法を受け継ぐ。
  乗算済みアルファの上での式は `crates/render/src/lib.rs` の `blend_state`。ネイティブは線形の色で合成し、
  Web (Pixi) は sRGB の値のまま合成するので、半透明の multiply などは色の出方が少し違う。
- `sys_canvas_object_delete(id, after)` で `after` ms 後に消す (グループは中身ごと)。`sys_canvas_clear(canvas)` は
  その canvas のものをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。
- id は UI Element と同じ空間で vm が採番する (Web は Worker の `alloc`)。

## パラメータ

| 番号 | 名前 | 意味 |
| --- | --- | --- |
| 0 / 1 | x / y | 位置。軸 (anchor) の点を指す |
| 2 / 3 | w / h | 大きさ |
| 4 | alpha | 不透明度 |
| 5 | theta | 回転。軸のまわり |
| 6 / 7 | anchor_x / anchor_y | 軸。オブジェクトの中の位置で、中央 0・左端 (下端) -50・右端 (上端) 50 |
| 8 / 9 | scale_x / scale_y | 拡大率 (1 が等倍)。軸のまわり |

変換は `T(位置) · R(theta) · S(拡大率) · T(-軸)` (CSS の transform-origin、After Effects の anchor point と同じ)。
軸の違う動きを重ねたいときは、グループに入れてグループにも変換を持たせる。

## アニメーション

パラメータの値は「落ち着いた値 (`base`)」と、その上に重なるアニメーションの層で決まる。

- **replace**: 下の値を置き換える。時刻の順に並び、次の replace が始まると前はそこで終わる (その時点の値が `base` になる)。
  時間を決めたものは、終わると最後の値が `base` に残る。
- **add / multiply**: replace の結果に掛け、足す。値は `replace の結果 × Π multiply + Σ add`。互いに独立で、
  時間を決めたものは終わると消える (寄与も消える)。呼吸・揺れのように、移動を差し替えても残したいもの。

アニメーションの中身は**式**である。std の `Expr` (`std::game::animation`) は組んでいる間は木で、
runtime に渡すとき (`std::game::runtime::animation`) に初めて後置記法 (スタック機械の命令の列) にほどき、1 つずつ渡す。

```
e = sys_canvas_animation_create_expression()            // 式の番号 (vm が採番)
sys_canvas_animation_push_expression(e, op, value)      // 命令を 1 つ積む。value は定数の命令だけが使う
h = sys_canvas_animation_attach(id, param, composite, e, after, duration, flags)  // 式を使い切ってハンドルを返す
sys_canvas_animation_detach(h)                          // すぐ止める
```

- `composite`: 0 replace・1 add・2 multiply。`after`: 発火からの遅れ [ms]。`duration`: 時間 [ms]。負ならずっと続く。
- `flags`: 1 は発火したときに、2 はそのアニメーションが始まったときに、そのパラメータで走っているものを止める
  (replace の今の値は `base` に残り、add / multiply の寄与は消える)。チェーン (`x_then()` など) は最初の遷移に 1 を付け、
  `stop_then()` を 2 の付いた時間 0 の replace にする。
- `attach` は積むだけで、`sys_timeline_fire(sync)` で音と一緒に一斉に始まる。sync 印の発火は presentations で、
  時間を決めたものが全部終わるまで待たれ、「進む」で終わりまで飛ばされる (ずっと続くものは待たれない)。
- 式を 1 本のバイト列で渡さないのは、ABI の番号で照合されない 2 つ目の取り決め (形式) を作らないためと、`--trace` に出すため。
  式は発火のときに 1 度組むだけなので、syscall の数は問題にならない (Web は発火で 1 通にまとめて送る)。
- 組みかけの式は std の 1 つの関数の中に閉じる (`runtime::animation::submit_expression`)。積み方の誤りは attach で名指しのエラー。

### 式の命令

| 番号 | 命令 | 取り出す数 |
| --- | --- | --- |
| 0 | 定数 (`value`) | 0 |
| 1 / 2 / 3 | time (始まってからの ms)・progress (0〜1。ずっと続くものでは 0)・start_value (始まった瞬間の値) | 0 |
| 10〜17 | add・sub・mul・div・pow・mod (床除算の余り)・min・max | 2 |
| 20〜27 | neg・abs・sin・cos・exp・ln・sqrt・floor | 1 |
| 30 / 31 | clamp(x, lo, hi)・mix(a, b, t) | 3 |
| 40〜43 | ease_in・ease_out・ease_in_out・ease_out_in (0〜1 を曲げる。CSS と同じ意味) | 1 |
| 50〜52 | 三角波・矩形波・のこぎり波 (周期 1。どれも 0 で 0) | 1 |

数でない結果 (0 での割り算など) は 0 にする。start_value は replace では下の値、add / multiply では replace の結果。

## 転換

```
sys_canvas_transition_freeze(canvas)                                  // 今の canvas を写し取る
sys_canvas_transition_add(canvas, kind, rule_path, param, duration)   // 次の発火で始める転換
```

- `freeze` は今のオブジェクトと値を写し取り、以後は転換が終わるまで写しを描く。その間に置いたもの (`clear` で消して
  置き直したものも) が転換の後の画面になる。すでに写し取っていれば何もしない (最初に写したものが前の画面)。
- 発火すると、前の画面 (写し) と後の画面 (今の canvas) をそれぞれテクスチャに描いて混ぜる
  (ネイティブ `crates/render/src/transition.wgsl`、Web `canvas/TransitionFilter.ts`。どちらも乗算済みアルファで混ぜる)。
  - kind 0 クロスフェード。1 ワイプ (`param` は向き: 0 左から右・1 右から左・2 上から下・3 下から上)。
  - 2 ルール画像 (`rule_path` の白黒の画像の暗いところから先に替わる。`param` は境目のぼかし 0〜1)。
    読めていなければクロスフェードにする。
- 転換は presentations (sync で発火すれば「進む」で畳め、待たれる)。終わると今の canvas に戻る。

### std での使い方 (`Game::transition_canvas`)

転換は checkpoint の区間の中に収める。プレイヤーには scene をまたぐかが見えず、checkpoint の平らな列に見えるので、
scene の間でも中でも同じ API・同じ出力にする。

- `g.transition_canvas(t)` は今の canvas を写し取り、転換を予約するだけ。
- 次に画面を見せる点 (checkpoint の本文の flush・`#select`・間と待ち `pause_story_*` / `se_play_and_pause_story`) の頭で
  std が転換を描き、終わるまで待つ (`journal::commit_transition`)。本文はその後に出る。
- scene の切れ目の `canvas_clear` は写しを消さないので、scene の末尾で予約すれば、次の scene の頭で置いたものへ替わる。
- ロードとゲームの終わりでは、描かなかった予約を捨てる (時間 0 のクロスフェードを始めて写しを消す。`driver::cancel_canvas_transition`)。

## 残り

- グループ・層の不透明度をテクスチャに描いてから掛ける (重なりが二重に透けないように)、高度な合成方法 (overlay など)、マスク。
- 色の行列 (セピアなど)・ぼかし・ピクセルの変形・メッシュ・破片・パーティクル・式からシェーダを作る。
- 残りの回転 2 軸と perspective、canvas 上の文字・動画・連番、`preload`、今の値を std から取る。
