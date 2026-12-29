# canvas のオブジェクト・効果・マスク・アニメーション・転換 (ABI 18)

canvas (UI Element `Canvas` の中の描画領域) に置くもの、それを時間で動かす仕組み、画面の転換の取り決め。
ネイティブ (`engine/desktop-rust/crates/core/src/canvas.rs`・`effect.rs`・`animation.rs`・`expr.rs`、描画は `crates/render`) と
Web (`engine/nodejs/src/engine/canvas/`。規則は `geometry.ts`・`effects.ts`、描画は `CanvasObjects.ts`・`EffectFilters.ts`・
`AdvancedBlends.ts`) は同じ規則で二重に書いてある。片方を変えたらもう片方も変える。
std の境界は `library/std/src/game/runtime/canvas.biwa`。

ABI 11 までは、1 つのパラメータに活性な遷移の区間が 1 つだけの形だった (同じパラメータに移動と揺れを重ねられず、
アニメーションを名指しで止められなかった)。それより前の経緯は `docs/media-syscall-wasm.md` にある。
ABI 13 でグループの単位・大きさの決め方・効果・マスク・高度な合成・グループの転換を足し、合成を sRGB の値に揃えた。
ABI 14 でピクセルの式 (式から shader を作る効果) と、OS の乱数の種を足した。
ABI 15 でメッシュ・破片の効果とパーティクルを足し、式の根の命令を `Pack(n)` (出す数を `value` で決める) にした。
ABI 16 で回転の残り 2 軸 (phi / psi)・グループの perspective・せん断を足した (「パラメータ」と「奥行き」の節)。
ABI 17 で canvas の文字と動画を足した (「文字」と「動画」の節)。
ABI 18 で図形 (単色の面 `sys_canvas_color_create` はこれに替えて廃止)・描かない物体 (参照)・物体を元にしたマスク・
任意の物体を粒にするパーティクルを足した (「図形」「描かない物体」「物体を元にしたマスク」「パーティクル」の節)。

## 座標

- 原点は中央。x は右が正、**y は上が正**。
- x / y / w / h の単位は 2 通りあり、どちらかを作るときにパラメータごとに決める (`units` のビット: 1 x・2 y・4 w・8 h が
  グループの単位)。
  - canvas の単位: canvas の範囲が -50.0 から 50.0 (x と w は canvas の幅、y と h は高さの 1/100 が 1)。位置の原点は親の原点
    (canvas の中央、グループの中ではグループの位置)。
  - グループの単位: 親の**箱**の範囲が -50.0 から 50.0。位置の原点は箱の中心。根 (canvas の直下) の箱は canvas そのもので、
    canvas の単位と同じになる。
  - runtime は描くたびに今の canvas・箱の大きさで px に直すので、大きさが変われば中身も追従する。
- 箱: Sized のグループ (作るときに w / h が正) は自分の矩形 (軸を引いた位置)。Auto のグループ (w / h が負) は、
  canvas の単位で置いた子の**落ち着いた値** (アニメーションを除く) の外接矩形 (子の回転・拡大を掛けた後)。
  グループの単位で置いた子は Auto の箱を決めるのに使わない (CSS の % と同じ。循環しない)。子が無ければ原点の大きさ 0。
- 大きさ: w / h が負なら「指定しない」。片方だけ負なら画像の縦横比を保ち、両方負なら画像の元の大きさ (px)。
  `fit` が 1 (Contain) なら、縦横比を保って w × h の枠に収める。最初に描くときに 1 度だけその物体の単位の値に決め、
  以後はアニメーションの起点にもなる。グループの単位の大きさは、親の箱が確かになってから (Auto の箱なら、canvas の単位の
  画像の子が全部読めて決まってから) 決める。
- alpha は 0〜255、theta は度 (正は反時計回り)。syscall にはどれも f32 で渡す。

## オブジェクト

| 種類 | syscall | 中身 |
| --- | --- | --- |
| 画像 | `sys_canvas_object_create(canvas, path, parent, z_index, x, y, w, h, alpha, theta, units, fit, reference) -> id` | 非同期に読む。読めるまで描かない |
| 図形 | `sys_canvas_figure_create(canvas, parent, z_index, x, y, units, half_w, half_h, size_units, primitive, reference) -> id` | 塗りと線 (「図形」の節)。暗転・フラッシュも矩形の図形で |
| グループ | `sys_canvas_group_create(canvas, parent, z_index, x, y, w, h, alpha, theta, units, reference) -> id` | 入れ物。w / h が負なら Auto |
| マスク | `sys_canvas_mask_create(object, path, kind, invert, x, y, w, h, theta, units, fit) -> id` | `object` のマスク (下の節) |
| 物体を元にしたマスク | `sys_canvas_mask_node_create(object, source, mode, invert, key_rgb, key_a, color_range, alpha_range, color_softness, alpha_softness) -> id` | `object` のマスク (「物体を元にしたマスク」の節) |

- `reference` が 0 でなければ描かない物体 (参照) にする (「描かない物体」の節)。文字と動画の create も末尾に同じ引数を持つ。

- `parent` はグループの id (0 なら canvas の直下)。グループは自分の位置・回転・拡大率・不透明度を中身に掛ける。
  Auto のグループの軸はグループの位置そのもの。Sized のグループの軸は箱の中の位置 (画像と同じ)。
- `z_index` (i32) は同じ親の中の前後 (小さいほど奥。負でもよい)。同じ z_index の中は作った順。
  比べるのは兄弟の間だけで、グループの中身はグループの番にまとめて描く (CSS の z-index と同じ。全体で固定の段ではない)。
  全体の描く順は、兄弟を (z_index, 作った順) に並べて木を深さ優先でたどった順になる。
- std では id を `CanvasObjectId`、親を `Option[CanvasObjectId]`、前後を `ZIndex` で持ち、生の値は `game::runtime` の中だけで扱う。
  グループは `CanvasGroup[A]` (`AutoCanvasGroup` / `SizedCanvasGroup`) という別の型で、中身を置くメソッドはグループだけが持つ。
  引数は受け口の enum (`PosX` / `PosY` / `SizeW` / `SizeH`、大きさは `CanvasSize`) で、各単位 (`Cx` / `Gx` など) が `Into` で変わる。
- `sys_canvas_object_set_blend(id, blend)`: 0 normal・1 add (光)・2 multiply (影)・3 screen、4 以上は高度な合成
  (4 overlay・5 soft-light・6 hard-light・7 color-dodge・8 color-burn・9 darken・10 lighten・11 difference・12 exclusion・
  13 subtract・14 hue・15 saturation・16 color・17 luminosity。W3C Compositing and Blending Level 1 の式)。
  0〜3 の乗算済みアルファの上での式は `crates/render/src/lib.rs` の `blend_state`。高度な合成は描く先の今の中身を写して読み、
  `crates/render/src/blend.wgsl` (Web は `AdvancedBlends.ts`) で混ぜる。グループに normal 以外を付けると、中身をまとめてから
  合わせる (中身には受け継がない。CSS と同じ)。
- 色はどちらも **sRGB の値の上で**合成する (ネイティブは描く先も画像も sRGB でない形式にし、GPU に線形へ戻させない)。
- `sys_canvas_object_set_overflow(id, clip)`: 0 なら中身が箱からはみ出しても切らない (既定)、1 なら箱で切る。
- `sys_canvas_param_set(id, param, value)`: パラメータ (物体でも効果でもよい) の落ち着いた値をすぐ変える。走っているアニメーションは止めない。
- `sys_canvas_object_delete(id, after)` で `after` ms 後に消す (グループは中身ごと、効果とマスクも一緒に。マスクを消すと親のマスクが外れる。
  その物体を元にしたマスクも外れ、それを粒にしていたパーティクルは何も描かなくなる)。
  `sys_canvas_clear(canvas)` はその canvas のものをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。
- id は UI Element と同じ空間で vm が採番する (Web は Worker の `alloc`)。効果の id も同じ空間。

### テクスチャに描く物体

次のどれかに当たる物体は、テクスチャに描いてから合成する (ネイティブ `canvas.rs` の `Painter::draw_offscreen`、
Web `CanvasObjects.ts` の `offscreen`)。

- 効果がある・マスクがある・高度な合成
- グループで、不透明度 < 255・normal 以外の合成・箱で切る・転換の最中

1. 中身を、物体の中の座標 (軸が原点、自分の回転・拡大の前) で、画面の上の拡大率に合わせた解像度のテクスチャに描く
   (1 辺は 4096 px まで)。範囲は箱で、切らないなら中身の実際の範囲 (アニメーション込み) との和。ぼかしの分 (3σ) を足す。
2. 効果を順に掛ける (続いた色の効果は 1 つの行列にまとめる)。
3. マスクがあれば、マスクの物体を同じ範囲のテクスチャに描いて掛ける。
4. 自分の変換・不透明度・合成方法で親の描く先に合成する。

グループの不透明度は中身をまとめてから掛かる (重なった所が二重に透けない)。ネイティブは高度な合成を使う canvas 全体を
1 枚のテクスチャに描いてから出す (画面そのものからは背景を読めないため)。

## 効果

```
e = sys_canvas_effect_create(object, kind, p0, p1, p2, p3)   // 効果の列の末尾に足す。p0..p3 はパラメータの初期値
sys_canvas_effect_delete(e)
```

| kind | 名前 | パラメータ |
| --- | --- | --- |
| 0 | 色の行列 | 0..19 (4×5 の行の順、各行は R・G・B・A の係数と 0〜1 の足す値)。4..19 は `param_set` で決める |
| 1〜7 | grayscale・sepia・saturate・hue-rotate (度)・invert・brightness・contrast | 0: 強さ |
| 10 | ぼかし (ガウス) | 0: 横の標準偏差、1: 縦の標準偏差 (canvas の単位) |
| 11 | モザイク | 0: ブロックの幅、1: 高さ (canvas の単位)。格子は物体の軸の点に揃う |
| 12 | ピクセルの式 | 0..15: 式の `Param` が読む (初めは 0)。作るのは `sys_canvas_effect_shader_create` (下の節) |
| 13 | メッシュ | 12 と同じ。作るのは `sys_canvas_effect_mesh_create` (「メッシュと破片」の節) |
| 14 | 破片 | 12 と同じ。作るのは `sys_canvas_effect_shatter_create` |

- 色の効果は CSS の filter 関数 (Filter Effects Module Level 1) と同じ行列で、乗算済みアルファを外してから掛ける。
- 長さは物体の中の長さで、物体と一緒に拡大される。
- パラメータは `sys_canvas_animation_attach(e, param, ...)` で動かせる (id に効果を渡す)。
- 行列は `crates/core/src/effect.rs` / `effects.ts`、shader は `crates/render/src/effects.wgsl` / `EffectFilters.ts`。

## ピクセルの式

```
e = sys_canvas_animation_create_expression()           // アニメーションの式と同じ番号と命令
sys_canvas_animation_push_expression(e, op, value)     // r・g・b・a の式を順に積み、最後に Pack(4)
id = sys_canvas_effect_shader_create(object, e)        // 式を使い切って効果にする
```

- 出すピクセルごとの色 (sRGB の値、0〜1、乗算済みアルファではない) を決める式。`U` / `V` は今のピクセルの物体の中の位置
  (`Ox` / `Oy` と同じ: 箱の中心 0・端 ±50・v は上が正)、`Sample(ch)` は位置 (x, y) の元の絵の成分 (逆写像。描いた範囲の外は透明)。
  `Time` は効果を足してからの ms、`Param(i)` は効果のパラメータ。`Progress` / `From` は使えない。
  std はこの番号を見せない。ゲームは式の変数 (`EffectVar`) を名前で作って式に埋め込み、std が効果を足すときに出てきた順に番号を振る
  (`docs/std-api.md` の「式の変数」)。
- runtime は式を DAG にして同じ形の部分式を 1 つにまとめ、今のピクセルに依らない極大の部分式 (定数・時間・パラメータ) を
  **スロット**にする。スロットは毎フレーム CPU が 64 bit で求めて uniform で渡す (時間が長くなっても sin の精度が落ちない)。
  依る部分だけを shader (ネイティブ WGSL・Web GLSL) にし、生成した文を鍵にして使い回す (定数だけが違う式は同じ shader)。
  スロットは 64 個まで。
- 生成は `crates/core/src/shader.rs` / `engine/nodejs/src/engine/canvas/shadergen.ts`。数でない結果は 0 にし、色は 0〜1 に収める。

### 式の命令 (ABI 14 で足したもの)

| 番号 | 命令 | 取り出す数 |
| --- | --- | --- |
| 4 / 5 | u・v (ピクセルの式だけ) | 0 |
| 6 | param (`value` が番号 0〜15。ピクセルの式だけ) | 0 |
| 32 / 33 | hash(x, y, seed)・noise(x, y, seed) (0〜1。格子の点 `floor` と種から決まる。どの文脈でも) | 3 |
| 60 | sample (`value` が成分 0 r・1 g・2 b・3 a。x, y を取り出す。ピクセルの式だけ) | 2 |
| 70 | pack (`value` 個の出す値をまとめる。0 は 4 とみなす。式の根だけ。ABI 14 では pack4 だった) | `value` |

hash は lowbias32 の撹拌で、CPU (`expr.rs` / `expr.ts`) と shader で同じ値になる。

## メッシュと破片

```
id = sys_canvas_effect_mesh_create(object, e, cols, rows, margin_w, margin_h)
id = sys_canvas_effect_shatter_create(object, e, kind, a, b, seed, margin_w, margin_h)
sys_canvas_effect_shatter_point(id, polygon, x, y)    // kind 3 (決めた多角形) の多角形 polygon に頂点を足す
```

どちらも効果の列の 1 段で、前の段までの絵を三角形に貼って動かし、同じ大きさのテクスチャに描く。式は頂点ごとに GPU で求める
(「ピクセルの式」と同じ生成で、頂点の shader になる。スロットも同じ)。`margin_w` / `margin_h` (canvas の単位) は描く範囲を
物体の外へ広げる幅で、外へ動いた頂点も描けるようにする (ぼかしの広がりと同じ扱い)。

- **メッシュ** (`e` の根は `Pack(2)`): 物体を格子に分け、各頂点 (`U`, `V`) を出した位置 (x, y。`Ox` / `Oy` と同じ単位) へ動かす。
  絵は元の位置のものを貼る。`cols` / `rows` が 0 なら格子はテクスチャの 16 px ごと (1〜128)、正ならその数 (128 まで)。
- **破片** (`e` の根は `Pack(5)`): 物体を破片に分け、破片ごとに (ずれ x, ずれ y, 回転 [度・反時計回り], 拡大率, 不透明度 0〜1) を出す。
  回転と拡大は破片の中心のまわりに掛かる。変数は `U` / `V` (頂点の静止した位置)・`Index` (破片の番号)・`CenterX` / `CenterY`
  (破片の中心)。`kind` は 0 格子 (`a` 列 × `b` 行、64 まで)・1 三角形 (格子の各長方形を 2 つに)・2 ボロノイ (`a` 個の点、512 まで。
  点は `hash(i, 1, seed)` / `hash(i, 2, seed)` で置く)・3 決めた多角形 (凸でなくてよい。耳切りで三角形にする)。
  分けるのは作るとき (と頂点を足したとき) の 1 度だけで、規則は `crates/core/src/shards.rs` / `engine/nodejs/src/engine/canvas/shards.ts`。

## パーティクル

```
id = sys_canvas_particles_create(canvas, parent, source, z_index, x, y, units, e, interval, lifetime, emit_for, height)
```

発生源は位置・不透明度・回転・拡大率を持つ物体で (箱は大きさ 0 の点)、ほかの物体と同じく動かせる。粒は物体 `source` (同じ canvas の
物体かグループ。ふつうは描かない物体) の**姿**で、置かれた位置・回転は使わず、元の箱の高さを `height` (canvas の単位) に合わせて
縮める (幅は箱の縦横比)。元の効果・マスク・不透明度・アニメーションは粒にも出る (毎フレーム元を 1 枚のテクスチャに描いて全部の粒で使う)。
`interval` [ms] ごとに 1 つ生まれ、`lifetime` [ms] で消える。`emit_for` [ms] の間だけ生み、負ならずっと生む。

- 粒ごとの状態は持たない。粒の数 `ceil(lifetime / interval)` (4096 まで) のインスタンスを毎フレーム描き、インスタンス `j` は今の
  周期の中の時刻から自分の番号と年齢を求める。同じ時刻なら必ず同じ絵になる (飛ばし・セーブ・ロードでずれない)。
- `e` の根は `Pack(10)`: (x, y [canvas の単位、発生源から], 拡大率, 回転 [度], 不透明度 0〜1, 色に掛ける r, g, b, a [0〜1],
  ぼかし [canvas の高さの単位])。色は元の姿の色 (乗算済みアルファ) に成分ごとに掛かる (白い元なら粒の色になる)。
  ぼかしは元が楕円の図形 (塗りだけ・効果とマスクなし) のときだけ効き、そのときは粒を shader で解析的に描く (テクスチャを使わない)。
  ほかの元ではぼかしは無視する (同じぼかしで足りるなら元の図形の `softness` を使う)。変数は `Index` (生まれた順の通し番号)・
  `Age` (生まれてからの ms)・`Life` (寿命の中の進み具合 0〜1)・`Time` (置いてからの ms)・`Param(i)`。
- 式のパラメータ 0..15 は物体のパラメータ 32..47 で (段 D で足す物体のパラメータと重ならないよう、間を空けてある)、`sys_canvas_param_set` / `sys_canvas_animation_attach` で動かす。
- 元が粒を描いている物体自身・その祖先 (描くと循環する) なら、その粒は描かない。
- 粒は発生源の箱に入らない (広がりは式で決まるため)。発生源やそれを含む Auto のグループに効果を掛けると、描く範囲は箱の大きさに
  なって粒が切れる。効果を掛けるなら大きさを決めたグループ (`sized_group`) に入れる。

### 式の命令 (ABI 15 で足したもの)

| 番号 | 命令 | 使える文脈 |
| --- | --- | --- |
| 80 | index (破片・粒の番号) | 破片・パーティクル |
| 81 / 82 | center_x・center_y (破片の中心) | 破片 |
| 83 / 84 | age (ms)・life (0〜1) | パーティクル |

`U` / `V` はピクセル・メッシュ・破片、`Sample` はピクセルの式だけで使える。

## 文字

```
id = sys_canvas_text_create(canvas, parent, text, z_index, x, y, units, size, weight, rgb, font, max_width, align)
sys_canvas_text_set(id, text)       // 文字列を変える (書式はそのまま)
```

- `size` は文字の大きさ (canvas の高さの単位)、`weight` は 100〜900、`rgb` は 0xRRGGBB、`font` は `sys_message_push_text` と同じ
  形式の候補の列 (空なら既定)、`max_width` は折り返す幅 (canvas の幅の単位。負なら折り返さない)、`align` は 0 左・1 中央・2 右。
  不透明度は物体の alpha (std は色の alpha をそこに入れる)。
- 箱は整形した文字の大きさで (w / h は使わない。大きさを変えるなら `size` か拡大率で)、描く前に今の canvas の単位で測り直す。
  位置は軸 (既定は中央) を指す。揃えは箱 (いちばん長い行の幅) の中の揃え。
- 文字の外は透明な画像と同じで、効果・マスク・合成・アニメーション・回転の残り 2 軸を画像と同じに掛けられる。
  ネイティブは文字の物体をいつもテクスチャに描き (グリフは画面に平行な矩形でしか描けないため)、UI と同じ整形器
  (parley。禁則つき) で、画面の上の拡大率に合わせた大きさで整形する。Web は PixiJS の Text (canvas 2D の文字) で描くので、
  折り返しの位置は少し違うことがある。縁取り・影・ルビは Message Subsystem と一緒に後で入れる。

## 動画

```
id = sys_canvas_video_create(canvas, parent, path, z_index, x, y, w, h, alpha, units, fit)   // まだ流れない
sys_canvas_video_add_start(id, after, offset, repeat)    // 次の発火から after ms 後に、offset ms の位置から repeat 回 (0 ならずっと)
sys_canvas_video_add_stop(id, after)                     // その絵で止まる
```

- 形式は WebM。ネイティブは AV1 だけを読み (rav1d。`crates/video`)、VP9 は誤りにする (libvpx の同梱は後で)。Web は
  `<video>` なので、ブラウザが読める AV1 / VP9 を読む。音は Opus。迷ったら AV1 + Opus にする。
- 大きさの決め方は画像と同じ (w / h が負なら絵の大きさから、`fit` は Contain)。絵の大きさが分かるまで描かない。
  流す前は 1 枚目を、終わったら (止めたら) その絵を見せる。
- 時刻を決めるのはエンジン (ネイティブ `crates/core/src/video.rs`、Web `engine/nodejs/src/engine/canvas/Videos.ts`。同じ規則)。
  開始と停止は音と同じく積んで、`sys_timeline_fire` で一斉に始まる。時計はエンジン時計で、ループは終わりで頭へ戻る。
  有限の再生 (`repeat` ≥ 1) を sync で始めたら、終わるまで sync の待ちに加わり (長さが分かるまでは終わっていない)、
  クリックで終わりへ飛ぶ (終わりの絵になる)。
- ネイティブは動画ごとの裏のスレッドで、エンジンが決めた時刻の絵を復号して RGBA にし、同じテクスチャに書き直す。前へは順に、
  戻るとき (ループ) と 2 秒より先へ飛ぶときはキーフレームまで戻って復号する。Web は音を消した `<video>` を、エンジンの時刻から
  0.2 秒以上ずれたら合わせ直す (エンジン時計が止まっている間は止める)。
- **音は同じファイルを音として鳴らす**。std の `CanvasVideo` は、置くときに同じパスの SoundObject を `video` バスに作り、
  絵と同じ時に開始・停止を積む (同じ発火で始まる)。ネイティブの音のデコードは WebM の Opus も読む (`crates/audio-decode`)。
  セーブ・ロードでシーク位置を戻すのは音と一緒に後で入れる。

## 図形

```
id = sys_canvas_figure_create(canvas, parent, z_index, x, y, units, half_w, half_h, size_units, primitive, reference)
sys_canvas_figure_path(id, op, v0, v1, v2, v3, v4, v5, units)      // primitive 0 (パス) の命令を 1 つ足す
sys_canvas_figure_style(id, fill, stroke_width, stroke_unit, cap, join, miter_limit, corner, corner_unit, softness, softness_unit)
```

- `x` / `y` は図形の位置 (外接矩形の中心。`units` は画像と同じビット)。`half_w` / `half_h` は外接矩形の半分の幅・高さで、
  単位は `size_units` (ビット 0〜1 が幅・2〜3 が高さ。0 cw・1 ch・2 gw・3 gh。gw / gh は親の箱の幅・高さの 1/100)。
  箱は線の太さとぼかしを含まない (線とぼかしは箱の外へはみ出して描く)。
- `primitive`: 1 楕円 (箱に内接する。円は std が `half_w` と `half_h` を同じ長さにして作る)、0 パス。
- パスの命令 `op`: 0 移動 (x, y)・1 直線 (x, y)・2 2 次ベジェ (制御点, 点)・3 3 次ベジェ (制御点 2 つ, 点)・4 円弧 (x, y, rx, ry。
  SVG の `A` で、`units` のビット 12 が大きい方の弧・13 が画面の上で時計回り)・5 閉じる。点は図形の位置からのずれで y は上が正。
  値 i の長さの単位は `units` のビット 2i〜2i+1 (0 cw・1 ch・2 gw・3 gh)。描くたびに今の canvas・親の箱で px に直す。
  円・矩形・扇形・多角形・折れ線は std がパスに組む (`library/std/src/game/canvas.biwa` の `Figure`)。
- 書式: `fill` は 0 塗らない・1 nonzero・2 evenodd。`stroke_unit` が負なら線を引かない (線だけの図形も作れる)。線は輪郭の上を中心に引く。
  `cap` は 0 butt (既定)・1 round・2 square、`join` は 0 miter・1 round・2 bevel、`miter_limit` は SVG と同じ (既定 4)。
  `corner` は角の丸めの半径 (図形全体で 1 つ。直線どうしの角だけを丸める。半径は隣の辺の半分まで)。
  `softness` はふちのぼかし (ガウスの標準偏差。ぼかしの効果と同じ。0 で無し)。
- 色は物体のパラメータ: 20〜23 塗りの RGBA・24〜27 線の RGBA (0〜255)。ほかのパラメータと同じく `param_set` / `animation_attach`
  で動かせる。物体の alpha は塗りと線の両方に掛かる。パスの点は動かせない。
- 描画: CPU でテクスチャに描く (ネイティブは tiny-skia を使う `crates/figure`、Web は canvas 2D)。描く先の拡大率で描き、
  パス・書式・色・px の大きさが同じ間は使い回す (色や大きさが動いている間は毎フレーム描き直す)。効果・マスク・合成・回転の残り 2 軸は画像と同じに掛かる。
  パスの組み立て (単位・角の丸め・円弧を 3 次ベジェに) はネイティブ `crates/core/src/figure.rs`・Web `figure.ts` で同じ規則。

## 描かない物体 (参照)

create の `reference` が 0 でない物体 (画像・図形・文字・動画・グループ) は、木の中に置かれて位置・アニメーション・効果・マスクを
ふつうに持つが、描く順のたどりで飛ばされる (グループなら中身ごと)。パーティクルの粒の元とマスクの元として使う。
Auto のグループの箱にも入らない。std は `image_reference` などの `_reference` の付いたメソッドで作る (`docs/std-api.md`)。

## 物体を元にしたマスク

```
m = sys_canvas_mask_node_create(object, source, mode, invert, key_rgb, key_a, color_range, alpha_range, color_softness, alpha_softness)
```

- 物体 `object` に、物体 `source` (同じ canvas の物体かグループ。描かない物体でもよい) を元にしたマスクを付ける
  (前のマスクは消える)。元は**画面に描かれている位置と姿のまま**使う (元を動かせばマスクも動く)。描かない物体も、描いたとすれば
  そこに出る位置で使う。`object` の中の座標へは `object` の画面の上の変換の逆を掛けて持ってくる。
- 元にできないもの: マスク自身、`object` 自身とその祖先 (描くと `object` を含むので循環する)。描く途中で循環に当たったら
  (粒やマスクを介した循環) その元は描かない。
- `mode`: 0 alpha・1 luminance (透明な所は黒)・2 色キー。`invert` で反転する。
- 色キーは、元のピクセルがキーの色 `key_rgb` (0xRRGGBB)・不透明度 `key_a` (0〜255) にどれだけ近いかで見せる。
  距離は色が sRGB の値の距離を √3 で割ったもの、不透明度が差の絶対値 (どちらも 0〜1)。各軸で、距離が `*_range` までなら 1、
  そこから `*_softness` の幅で 0 へ落ちる (`1 - clamp((d - range) / softness, 0, 1)`。softness が 0 なら段差)。
  マスクの値は 2 軸の積。ピクセルかキーのどちらかが透明なら色の距離は見ず、不透明度だけで決める。
  式はネイティブ `effects.wgsl` の `color_key`・Web `EffectFilters.ts` の `colorKey` で同じ。

## 乱数の種

`sys_random_seed() -> i32` は OS の乱数から 32 bit を返す (ネイティブは getrandom、Web は Worker の中で crypto.getRandomValues。
エンジンの状態は変えない)。std の `random::Random` (ChaCha20) が鍵を作るのに使う。ゲームの乱数 (`Game::random`) の状態は
scene の始まりの値 (`GameBase`) と一緒にセーブに入り、ロードの早送りで同じ列が出直す。

## マスク

- `sys_canvas_mask_create` は物体 `object` の中の座標 (グループの単位は `object` の箱が基準) にマスクの物体を置く。
  マスクの物体はそれ自体は描かず、`object` の 1 つのマスクになる (作り直すと前のものは消える)。動かせる (位置・回転など)。
- `kind`: 0 alpha (マスクの不透明度)・1 luminance (輝度。透明な所は黒)・2 rule・3 wipe。`invert` で反転する。
- rule は輝度をしきい値にして、進み具合 (パラメータ 10 `MaskProgress`、0〜1) で暗い所から先に見せる。境目のぼかしは 11 `MaskVague`。
  wipe は画像を持たず、マスクの物体の左 (黒) から右 (白) へのグラデーションを rule と同じに扱う (回せば向きが変わる)。
- マスクの画像が読めるまでは、その物体を描かない (一瞬だけ全部見えないように)。

## パラメータ

| 番号 | 名前 | 意味 |
| --- | --- | --- |
| 0 / 1 | x / y | 位置。軸 (anchor) の点を指す |
| 2 / 3 | w / h | 大きさ |
| 4 | alpha | 不透明度 |
| 5 | theta | 回転。軸のまわり |
| 6 / 7 | anchor_x / anchor_y | 軸。オブジェクトの中の位置で、中央 0・左端 (下端) -50・右端 (上端) 50 |
| 8 / 9 | scale_x / scale_y | 拡大率 (1 が等倍)。軸のまわり |
| 10 / 11 | mask_progress / mask_vague | マスクだけ。rule / wipe の進み具合とぼかし |
| 12 | phi | 横の軸 (x 軸) のまわりの回転 [度]。正で上端が手前へ倒れる |
| 13 | psi | 縦の軸 (y 軸) のまわりの回転 [度]。正で右端が奥へ行く |
| 14 / 15 | shear_x / shear_y | せん断 [度]。`x' = x + tan(a) y` (正で上が右へ)・`y' = y + tan(b) x` (正で右が上へ)。89 度まで |
| 16 | perspective | グループだけ。視点の距離 (canvas の高さの 1/100 が 1。既定 200)。0 以下なら奥行きを付けない |
| 20..23 / 24..27 | 塗りの r, g, b, a / 線の r, g, b, a | 図形だけ (0〜255。「図形」の節) |
| 32..47 | (パーティクルの式のパラメータ) | パーティクルの発生源だけ (「パーティクル」の節) |

変換は `T(位置) · Rz(theta) · Rx(phi) · Ry(psi) · Sh(shear) · S(拡大率) · T(-軸)` (CSS の transform-origin、After Effects の
anchor point と同じ)。向きは x 右・y 上・z 手前の右手系で、theta (z のまわり、反時計回りが正) と同じ規則。
軸の違う動きを重ねたいときは、グループに入れてグループにも変換を持たせる。

### 奥行き (perspective)

- phi / psi で傾いた物体は、親 (グループ、根なら canvas) の perspective で親の平面に写る (CSS の親の `perspective` と同じ)。
  視点は親の箱の中心の正面、距離 d [px] で、点 (X, Y, Z) は `o + (P - o) d / (d - Z)` に写る。根の距離は既定の 200 で固定
  (変えたいときはグループに入れる)。グループの既定も 200 (立ち絵のグループの中でも遠近が付くように)。
- 平らな物体の点だけを写すので、親の中への変換は 3x3 の射影 (homography) になる。グループの境目では中身を平らに潰す
  (CSS の `transform-style: flat`): 子はグループの平面に写り、グループの平面がまた親に写る (3x3 の掛け算)。
  前後は奥行きで並べ替えず z_index のまま。見る人の後ろへ回った所は描かない (GPU の clip)。
- Auto の箱 (子の外接矩形) は奥行きを入れない平行投影で求める (視点が箱の中心にあるので、入れると循環する)。
- ネイティブは 3x3 をそのまま掛け合わせ、`DrawItem` の `perspective` (射影の行) で頂点 shader に渡す (w を出すので
  テクスチャは透視補正で貼られる)。Web は PixiJS の Container が射影を合成できないので、親の中への変換が射影の物体を
  テクスチャに描いて射影の四角形 (`ProjectiveQuad.ts`) で貼る。見え方は同じ。テクスチャの解像度は箱の角での最大の拡大率に合わせる。
- パーティクルの発生源は箱を持たないので、発生源の点での線形近似で置く。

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

- `id` は物体か効果。`composite`: 0 replace・1 add・2 multiply。`after`: 発火からの遅れ [ms]。`duration`: 時間 [ms]。負ならずっと続く。
- `flags` の 4 は、式の値がグループの単位であること (x / y / w / h のとき)。パラメータの単位と違えば、attach の時点の箱で式を
  一次変換して包む (`v = a · e + b`。replace は始まりの値も逆に直す。add は `a` を掛けるだけ。multiply は直さない)。
  canvas がまだ一度も描かれていなければ誤り。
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

### グループの転換

```
sys_canvas_group_transition_freeze(group)                              // グループの中身を写し取る
sys_canvas_group_transition_add(group, kind, rule_path, param, duration)
```

規則は canvas の転換と同じで、写し取るのはそのグループの子孫と値と効果である。転換の最中のグループはテクスチャに描き、
前と後の中身を同じ範囲・解像度で描いて混ぜたものに、グループの効果とマスクを掛けて合成する。グループの位置などのアニメーションは
転換の間も続く。std の `CanvasGroup::freeze` / `transition` と、`Character::change_visual` (クロスフェード) /
`change_visual_with` が使う。Web はグループの写しを 1 枚のテクスチャに描いて持つ (ネイティブは値の写しを毎フレーム描く。見え方は同じ)。

## 残り

- 動画の VP9 (ネイティブ)、文字の縁取り・影・ルビ、`preload`。
