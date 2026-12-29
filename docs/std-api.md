# std のゲーム API

`library/std` がゲーム開発者に見せる層。
エンジンとの境界 (syscall) は `docs/media-object-model.md` にある。
ここはその上に被せる型の付いた API と、書くときに踏む制限をまとめる。

## 層の分かれ方

```
ゲーム (test/test1)
  ↓  Character / Image / canvas の物体 (CanvasImage など) とそのチェーン
std::game::character, std::game::canvas, std::game::sound, std::game::timeline, ...
  ↓  std の型 (Cx・Volume・Transition・TimelineSync ...) のまま呼ぶ
std::game::runtime::<subsystem>   canvas_object_create / sound_bus_create / timeline_fire ...
  ↓  syscall (番号・センチネル・生の id に直すのはここだけ)
エンジン (engine/nodejs, engine/desktop-rust)
```

`runtime` はエンジンとの境界で、ABI (番号、0 = 無限のようなセンチネル、0/1 のフラグ、素の `Uint` の id) を
この中に閉じ込める。std の他のモジュールは std の型 (struct / enum) を渡し、
syscall を呼ぶところで初めて生の値に直す。命名と配置の規則は `library/std/src/game/runtime.biwa` にある。

`std::game::timeline` は subsystem をまたぐ「時間に沿って起こる演出と scene の進行との同期」で、
遷移の型 (`Transition[V, D]`) と、演出を scene の進行に結びつけるか (`TimelineSync`) を持つ。
発火・待ち・sleep・クリック待ちは `runtime::timeline` にある。

## canvas オブジェクト

```biwa
let bg = g.canvas().image(Image::new("background.jpg"), z_index(0), cx(0.0), cy(0.0), CanvasSize::height(ch(100.0)), Alpha::opaque());
```

`CanvasHandle::image(image, z_index, x, y, size, alpha)`。`z_index` は同じ親の中での前後 (大きいほど手前)。
`canvas` は出力先 (UI Element `Canvas`) で、scene では `g.canvas()` (`Game::canvas`) で取れる。
画像を直接描く API はいずれ std の抽象の内側に隠れる想定なので、この形は暫定である
(`docs/ui-api-impl-status.md` §14 S6)。
座標は出力先の Canvas の中央が原点で、x は右が正、**y は上が正**。
Canvas の矩形からはみ出した部分は描かれない。

### canvas の木: 物体とグループ

canvas の中身は木で、枝がグループ (`CanvasGroup[A]`)、葉が物体である。どちらも trait `CanvasNode` を実装し、
物体だけが trait `CanvasObject` も実装する (biwa にはスーパートレイトが無いので、2 つは別々に実装してある)。
2 つの trait は中身の見えない `CanvasNodeRef` を返すだけで、物体でもグループでもよい所 (マスクやパーティクルの元など) が受け取る。

物体の型は `CanvasLeaf[K]` 1 つで、`K` は種類の印 (`ImageObject`・`FigureObject`・`TextObject`・`VideoObject`・`ParticlesObject`)。
ふつうは別名で使う。

| 置く | 型 | 種類だけの操作 |
| --- | --- | --- |
| `image(Image, z, x, y, CanvasSize, Alpha)` | `CanvasImage` | |
| `figure(Figure, z, FigureStyle, Alpha)` | `CanvasFigure` | `set_fill_color` / `set_stroke_color` / `fill_color_to` / `stroke_color_to` / `animate_figure_with` |
| `text(String, z, x, y, CanvasTextStyle)` | `CanvasText` | `set_text` |
| `video(Video, z, x, y, CanvasSize)` | `CanvasVideo` | `play` / `play_free` / `stop` / `stop_after` |
| `particles(元: CanvasNode, z, x, y, ParticleEmitter)` | `CanvasParticles` | `set_var` / `animate_vars_with` |

パーティクル以外はどれも `_reference` の付いた版 (`image_reference`・`figure_reference`・`text_reference`・`video_reference`・
`group_reference`・`sized_group_reference`) を持つ。引数は同じで、**描かない物体** (参照) を作る。描かない物体も位置・アニメーション・
効果・マスクをふつうに持ち、パーティクルの粒の元やマスクの元 (`mask_by`) に使う。Auto のグループの箱には入らない。

持てる操作は印で分かれる (持たない操作は型で弾かれる)。

| impl | 操作 |
| --- | --- |
| `impl[K] CanvasLeaf[K]` (どの物体も) | `set_blend`・`animate_with` / `animate_free_with`・`and`・`x_then` / `y_then` / `alpha_then` / `theta_then` |
| `impl[K: CanvasSurfaceKind]` (画像・図形・文字・動画) | `add_effect`・`mask_with` / `mask_fill` / `mask_by`・`set_anchor`・`set_phi` / `set_psi` / `set_shear` |
| `impl[K: CanvasSizedKind]` (画像・動画) | `w_then` / `h_then` |
| 別名ごとの impl | 上の表の「種類だけの操作」と `delete` (動画は音も止める) |

同じ名前の関連関数を別名ごとの impl に置くと曖昧になるので、作る関数は `create_image`・`create_text` のように分けてある
(メソッドなら同じ名前でよい)。チェーン (`ObjectParamChain[H, V, D]`・`ObjectBatchChain[H]`) は持ち主の型 `H` を持ち、
`animate()` / `animate_for()` は始めた物体やグループをそのまま返す。

### 単位と受け口 (`std::game::canvas`)

単位は 2 通りあり、どちらも中身は Float の struct である。初期化関数は関連関数で、
`import std::game::canvas::Cx::cx;` のように import して `cx(10.0)` と書く。

- canvas の単位 `Cx` / `Cy` / `Cw` / `Ch`: **canvas の範囲が -50.0 から 50.0**
  (x と幅は canvas の幅の 1/100、y と高さは canvas の高さの 1/100 が 1)。グループの中では位置の原点はグループの位置。
- グループの単位 `Gx` / `Gy` / `Gw` / `Gh`: 入っているグループの**箱**の範囲が -50.0 から 50.0 (原点は箱の中心)。
  Canvas の直下では箱は Canvas で、canvas の単位と同じ。

引数はどちらの単位も受け取る。引数ごとに受け取れる単位の集まりを enum (受け口) にし、各単位にその enum への `Into` を
実装してある (`PosX { Canvas(Cx), Group(Gx) }`・`PosY`・`SizeW`・`SizeH`)。関数は `[X: Into[PosX]]` のように受け取る。

大きさは `CanvasSize` で決める。

| | |
| --- | --- |
| `CanvasSize::auto()` | 画像の元の大きさ (px) |
| `CanvasSize::width(w)` / `height(h)` | 片方を決め、もう片方は画像の縦横比を保つ |
| `CanvasSize::exact(w, h)` | 両方決める |
| `CanvasSize::contain(w, h)` | 縦横比を保って w × h の枠に収める (`object-fit: contain`) |

決めるのはエンジンで、画像が読めて箱が分かったときに 1 度だけ値になる。alpha は `Alpha` (0-255)。
角度は `Angle` (`angle(15.0)`、度) で、回転 (θ・φ・ψ)・せん断・色相の回転のどれも同じ型を取る
(canvas の幅や高さに依らない絶対的な値なので、単位は 1 つ)。

物体は id と出力先だけを持つ。今の位置などの値は持たない (動いている途中の値は runtime にしか無い)。
遷移そのものはエンジン側に積まれるので、std は列も持たない。

### グループ

| | |
| --- | --- |
| `CanvasHandle::group(z, x, y)` → `AutoCanvasGroup` | 箱は、canvas の単位で置いた中身の外接矩形 (アニメーションを除く)。軸はグループの位置 |
| `CanvasHandle::sized_group(z, x, y, w, h)` → `SizedCanvasGroup` | 箱は決めた大きさの矩形。中身をグループの単位で置くと箱に合わせて並ぶ。`w_then` / `h_then` / `set_anchor` を持つ |
| `CanvasGroup[A]::image` / `figure` / `text` / `video` / `particles` / `group` / `sized_group` (と `_reference` の版) | 中身を置く (グループの単位はこのグループの箱が基準) |
| `CanvasGroup::set_overflow(CanvasOverflow)` | `Visible` (既定。揺れて箱から出ても見切れない) か `Clip` (箱で切る) |
| `CanvasGroup::freeze()` / `transition(t)` / `transition_free(t)` | 中身を写し取り、置き換えた後の中身へ `CanvasTransition` で替える |

型引数 `A` は印の struct (`AutoArea` / `SizedArea`) で、共通の操作は `impl[A] CanvasGroup[A]`、大きさの操作は
`impl SizedCanvasGroup` にある。Auto の箱の中でグループの単位で置いた中身は、箱を決めるのに使われない (循環しない)。
グループの不透明度は中身をまとめてから掛かる (重なりが二重に透けない)。

### 効果・マスク・合成

```biwa
#let sepia = world.add_effect(ColorFilter::sepia(0.0))
#sepia.animate_with(EffectAnimation::new(ColorFilterParam::Amount, Composite::Replace,
    Expr::mix(Expr::start_value(), Expr::num(1.0), Expr::progress()), Lasting::For(ms(800))))
#let card = g.canvas().sized_group(z_index(6), cx(0.0), cy(25.0), cw(70.0), ch(24.0))
#card.mask_fill(RevealMask::wipe(0.3)).reveal(ms(900))
```

効果は trait `Effect` を実装した型で、関連型 `Param` (その効果の動かせるパラメータの型) を持つ。
`add_effect[E: Effect](effect: E)` は `CanvasEffect[E::Param]` を返し、その `set` / `animate_with` はその型のパラメータしか受け取らない。

| 効果 | パラメータの型 |
| --- | --- |
| `ColorFilter::grayscale(a)` / `sepia` / `saturate` / `invert` / `brightness` / `contrast` (CSS の filter と同じ) | `ColorFilterParam::Amount` |
| `HueRotate::new(Angle)` | `HueRotateParam::Angle` |
| `Blur::new(Cw, Ch)` / `Mosaic::new(Cw, Ch)` | `BlurParam` / `MosaicParam` (`Width` / `Height`) |
| `ColorMatrix::new(MatrixRow..)` | `MatrixEntry::new(MatrixOutput, MatrixInput)` (行列の要素) |
| `PixelShader::new(PixelColor)`・`MeshWarp`・`Shatter` | `EffectVar` (式の中の変数。下の「式の変数」) |

| | |
| --- | --- |
| `CanvasEffect[P]::set(P, v)` / `animate_with(EffectAnimation[P]...)` / `remove()` | パラメータを変える・動かす・外す |
| `mask_with(M, x, y, size)` / `mask_fill(M)` → `M::Handle` | 物体の中にマスクを置く (`M: CanvasMaskKind`)。`Mask::alpha` / `luminance` (白が見える) なら `CanvasMask`、`RevealMask::rule(画像, ぼかし)` / `wipe(ぼかし)` なら `CanvasRevealMask`。どれも `.inverted()` |
| `mask_by(元: CanvasNode, MaskValue)` → `CanvasMask` | 別の物体 (描かない物体でもよい) を、画面に描かれている位置と姿のままマスクにする (物体にもグループにも付く)。`MaskValue::alpha()`・`luminance()`・`color_key(ColorKey)`、`.inverted()`。元を動かせばマスクも動き、元を消すとマスクが外れる。自分自身・自分を含むグループは元にできない |
| `CanvasRevealMask::reveal(d)` / `conceal(d)` / `set_progress(p)` / `animate_reveal_with(RevealAnimation...)` | rule / wipe の進み具合を動かす (`RevealParam::Progress` / `Vague`)。`CanvasMask` は進み具合を持たない |
| `set_blend(Blend)` | `Normal`・`Add`・`Multiply`・`Screen` と高度な合成 (`Overlay`・`SoftLight`・`HardLight`・`ColorDodge`・`ColorBurn`・`Darken`・`Lighten`・`Difference`・`Exclusion`・`Subtract`・`Hue`・`Saturation`・`Color`・`Luminosity`) |

`CanvasAnimation` / `RevealAnimation` / `GroupAnimation` / `EffectAnimation[P]` は `Animation[P]` の別名で、パラメータの種類だけが違う。
パラメータの番号 (runtime のパラメータの枠) は `runtime::canvas` の中だけにあり、std の外には出ない。

### 回転の残り 2 軸・せん断・奥行き

| | |
| --- | --- |
| `set_phi(Angle)` / `set_psi(Angle)` | 横の軸 (正で上端が手前)・縦の軸 (正で右端が奥) のまわりの回転 |
| `set_shear(x: Angle, y: Angle)` | せん断。`x` は正で上が右へ、`y` は正で右が上へ |
| `CanvasParam::Phi` / `Psi` / `ShearX` / `ShearY` | `animate_with(CanvasAnimation::new(..))` で動かす |
| `CanvasGroup::set_perspective(Perspective)` | 中身の奥行き。`Perspective::Distance(ch(200.0))` (既定)・`Perspective::Flat` |
| `CanvasGroup::animate_group_with(GroupAnimation...)` | グループだけのパラメータ (`GroupParam::Perspective`) を動かす |

奥行きは入っているグループ (無ければ canvas) の perspective で付き、グループの境目で平らに潰れる (CSS と同じ)。

```biwa
// カードを縦の軸のまわりに 1 回転させる。
#card.animate_with(CanvasAnimation::new(CanvasParam::Psi, Composite::Replace,
    Expr::mix(Expr::start_value(), Expr::num(360.0), Expr::ease_in_out(Expr::progress())), Lasting::For(ms(1600))))
```

### 図形

```biwa
#let sun = g.canvas().figure(Figure::circle(cx(-30.0), cy(20.0), ch(10.0)), z_index(5), FigureStyle::fill(Color::orange()), Alpha::alpha(255))
#sun.fill_color_to(Color::red(), ms(1200))
#g.canvas().figure(Figure::rect(cx(0.0), cy(0.0), cw(40.0), ch(20.0)), z_index(5),
    FigureStyle::fill(Color::white()).with_stroke(ch(0.6), Color::black()).corner_radius(ch(3.0)), Alpha::alpha(200))
```

| | |
| --- | --- |
| `Figure::circle(x, y, r)` / `ellipse(x, y, w, h)` / `rect(x, y, w, h)` | 中心と大きさで決める形 |
| `Figure::sector(x, y, r, inner, start: Angle, sweep: Angle)` | 扇形 (右が 0、反時計回りが正)。`inner` が正なら内側をくり抜く (輪の一部)。箱は円全体 |
| `Figure::polygon(点...)` / `polyline(点...)` | 閉じた多角形・開いた折れ線 (点は 2 つ以上) |
| `Figure::path(FigurePath::start(点).line_to(..).quad_to(..).cubic_to(..).arc_to(..).close())` | 自由なパス。`arc_to(点, rx, ry, ArcSize, ArcDirection)` は SVG の `A` と同じ |
| `FigureStyle::fill(Color)` / `stroke(太さ, Color)` / `.with_stroke(..)` | 塗り・線 (線だけでもよい)。線は輪郭の上を中心に引く |
| `.fill_rule(FillRule::NonZero / EvenOdd)`・`.cap(LineCap::Butt / Round / Square)`・`.join(LineJoin::Miter / Round / Bevel)`・`.miter_limit(v)` | 既定は NonZero・Butt・Miter・4 |
| `.corner_radius(r)` / `.softness(幅)` | 角の丸め (図形全体で 1 つ) とふちのぼかし |
| `CanvasFigure::fill_color_to(Color, d)` / `stroke_color_to` / `animate_figure_with(FigureAnimation::new(FigureParam::FillRed, ..))` | 色を動かす (点は動かせない) |

- 長さは `CanvasLength` (`cw`・`ch`・`gw`・`gh` のどれでもよい。円の半径は 1 つの長さなので、縦横どちらの単位でも真円になる)。
  点は `CanvasPoint::new(cx(..), cy(..))` か `GroupPoint::new(gx(..), gy(..))` で、親の座標で書く (1 つの図形の点は同じ型)。
- 図形の位置は外接矩形の中心で、`x_then` などで動かすと形ごと動く。箱 (軸・グループの単位の基準) は線の太さとぼかしを含まない。
- 単色の面 (`fill` / `CanvasFill`) は ABI 18 で廃止した。`figure(Figure::rect(..), z, FigureStyle::fill(c), alpha)` で置く。

### 文字と動画

| | |
| --- | --- |
| `canvas.text(text, z, x, y, CanvasTextStyle)` → `CanvasText` | 文字を置く (グループの中にも)。`CanvasTextStyle::new(ch(..))`・`.color`・`.weight`・`.font`・`.max_width(cw(..))`・`.align(TextAlign)`。`set_text` で書き換え、効果・マスク・アニメーションは画像と同じ |
| `canvas.video(Video, z, x, y, CanvasSize)` → `CanvasVideo` | 動画を置く (まだ流れない)。`Video::new(path, g.sound().buses().video())` (音を video バスで鳴らす)・`Video::silent(path)`・`.volume(v)` |
| `CanvasVideo::play(VideoPlayback)` / `play_free` / `stop` / `stop_after` / `delete` | 絵と音を一緒に始める・止める。`VideoPlayback::once()` (終わると最後の絵)・`forever()`・`new(repetition, offset)`。`play` の有限の再生は `pause_story_until_presentations_end` に待たれ、クリックで終わりへ飛ぶ |

```biwa
#let movie = g.canvas().video(Video::new("movies/op.webm", g.sound().buses().video()), z_index(10), cx(0.0), cy(0.0), CanvasSize::exact(cw(100.0), ch(100.0)))
#movie.play(VideoPlayback::once())
#g.pause_story_until_presentations_end()
```

### ピクセルの式 (`std::game::animation`)

式は文脈で型が分かれる。`Scalar[C]` の `C` は印の型 (`Anim` / `Pixel` / `Mesh` / `Shard` / `Particle`) で、別名で使う。
文脈の変数は trait (`PositionContext`・`VarContext`・`IndexContext`・`ShardContext`・`ParticleContext`) を実装した印にだけ生える。

| | |
| --- | --- |
| `Expr` (`Scalar[Anim]`) | アニメーションの値。変数 `time`・`progress`・`start_value` |
| `PixelExpr` (`Scalar[Pixel]`) | ピクセルの効果の中の数。変数 `time`・`u`・`v` (`Ox` / `Oy` と同じ単位)・`var(v)` |
| `PixelVec2` / `PixelColor` | 位置 (`new`・`uv()`・`add`・`rotate` など) と色 (`new`・`mix`・`luminance`・`sample(at)`) |
| `PixelShader::new(PixelColor)` | 出すピクセルごとの色を式で決める効果。`sample` は元の絵のどこを読むかを書く (逆写像) |
| `Scalar::hash(x, y, seed)` / `noise(..)` | 格子の点と種から決まる 0〜1 の乱数・ノイズ (どの文脈でも。セーブ・ロードで同じに見える) |
| `MeshExpr` / `MeshVec2` | メッシュの頂点の式。変数 `time`・`u`・`v`・`var(v)` |
| `MeshWarp::new(position)` | 頂点を動かす効果。`.grid(cols, rows)` (既定は 16 px ごと)・`.margin(w, h)` |
| `ShardExpr` / `ShardVec2` | 破片の式。変数 `time`・`u`・`v`・`var(v)`・`index`・`rand(k, seed)`・`center_x`・`center_y` |
| `Shatter::new(ShardPattern)` | 破片に分けて動かす効果。`ShardPattern::Grid`・`Triangles`・`Voronoi(数, 種)`・`Custom(Vec[ShardPolygon])`、`.offset`・`.angle`・`.scale`・`.alpha`・`.margin` |
| `ParticleExpr` / `ParticleVec2` | パーティクルの式。変数 `time`・`var(v)`・`index`・`rand(k, seed)`・`age`・`life` |
| `canvas.particles(元: CanvasNode, z, x, y, ParticleEmitter)` → `CanvasParticles` | パーティクルの発生源 (グループの中にも置ける)。粒は元の物体・グループの姿 (位置と回転は使わない。ふつうは描かない物体を元にする)。`ParticleEmitter::new(interval, lifetime)`・`.height` (粒の高さ)・`.emit_for`・`.position`・`.scale`・`.angle`・`.alpha`・`.tint(ParticleColor)` (元の色に掛ける)・`.softness(式)` (ぼかし。元が塗りだけの楕円・円の図形のときだけ効く)。発生源は `x_then` などで動かせ、`set_var` / `animate_vars_with` で式の変数を動かす |

```biwa
#let amp = EffectVar::new("amp", 1.0)
#let shimmer = PixelExpr::var(amp).mul(PixelExpr::sin(PixelExpr::v().div(PixelExpr::num(3.0)).add(PixelExpr::time().div(PixelExpr::num(180.0)))))
#world.add_effect(PixelShader::new(PixelColor::sample(PixelVec2::new(PixelExpr::u().add(shimmer), PixelExpr::v()))))
```

```biwa
// 紙吹雪: 番号ごとの乱数で横の位置と回転を変える。
#let x = ParticleExpr::rand(1.0, 3.0).sub(ParticleExpr::num(0.5)).mul(ParticleExpr::num(100.0))
#let y = ParticleExpr::num(55.0).sub(ParticleExpr::life().mul(ParticleExpr::num(110.0)))
#let emitter = ParticleEmitter::new(ms(60), ms(4000)).position(ParticleVec2::new(x, y)).angle(ParticleExpr::age().div(ParticleExpr::num(5.0)))
#let paper = g.canvas().figure_reference(Figure::rect(cx(0.0), cy(0.0), cw(1.0), ch(1.6)), z_index(0), FigureStyle::fill(Color::white()), Alpha::alpha(255))
#let tint = ParticleColor::new(ParticleExpr::rand(2.0, 3.0), ParticleExpr::rand(3.0, 3.0), ParticleExpr::rand(4.0, 3.0), ParticleExpr::num(1.0))
#g.canvas().particles(paper, z_index(8), cx(0.0), cy(0.0), emitter.tint(tint))
```

### 式の変数 (`EffectVar`)

式の効果 (`PixelShader`・`MeshWarp`・`Shatter`) とパーティクルの式は、外から動かす値を変数として持つ。
変数は `EffectVar::new(名前, 初期値)` で作る値で、式には `PixelExpr::var(v)` などで埋め込み、外からは同じ値を
`CanvasEffect::set(v, ..)` / `animate_with(EffectAnimation::new(v, ..))` (パーティクルは `set_var` / `animate_vars_with`) で指す。

- 番号は std が振る。`add_effect` (パーティクルなら置くとき) に式の木を帰りがけ順にたどって出てきた順に集め、名前で見分ける
  (同じ名前は同じ変数で、初期値は最初に出てきたもの)。初期値が 0 でなければ、作った直後に値を入れる。
- 番号は効果のパラメータ 0..15 (パーティクルは物体のパラメータ 32..47) で、ABI は変わらない。17 個目の変数が出てきたら止まる
  (std から理由を出す手段がまだ無いので `abort`)。
- 式で使っていない変数を `set` / `animate_with` で指しても何も起きない (アニメーションはハンドルに入らない)。
- 無名関数が外の変数を捕まえられるようになったら、`add_effect_with(EffectVars::one(0.0), fn(t) { .. })` のように
  std が変数を作って渡す形も足す (位置で見分けるので名前が要らない)。

```biwa
// 割れて散る: 変数 t を 0 から 1 へ動かす。
#let t = EffectVar::new("t", 0.0)
#let away = ShardVec2::new(ShardExpr::center_x(), ShardExpr::center_y()).scale(ShardExpr::var(t).mul(ShardExpr::num(1.5)))
#let glass = world.add_effect(Shatter::new(ShardPattern::Voronoi(40, 7.0)).offset(away).alpha(ShardExpr::num(1.0).sub(ShardExpr::var(t))))
#glass.animate_with(EffectAnimation::new(t, Composite::Replace, Expr::mix(Expr::start_value(), Expr::num(1.0), Expr::progress()), Lasting::For(ms(1500))))
```

### 乱数 (`std::random`)

`Random` は ChaCha20 の乱数で、`from_seed` (決まった列)・`from_os`、`next_uint`・`next_float`・`range(lo, hi)`・`chance(p)`・
`next_seed` (式の hash / noise の種) を持つ。ゲームの流れに関わる乱数は `g.random()` から取る。その状態は scene の始まりの値と
一緒にセーブに入り、ロードの早送りで同じ列が出直すので、乱数で分かれた流れも同じに戻る。

## 2 種類のチェーン

### 1 つのパラメータを続けて動かす — `*_then()`

「それから」というニュアンスで `then` が付く。

```biwa
bg.x_then()
  .sin_forever(cw(1.875), ms(9000))  // 止めずに揺らし続ける
  .animate_free();               // テキストとは無関係に走らせる

bg.alpha_then()
  .nothing_then(ms(300))         // 300ms 何もしない
  .linear_then(0, ms(1200))      // 1.2 秒かけて透明に
  .animate();                    // テキストと同期する演出として発火
```

|                                                                   |                                              |
| ----------------------------------------------------------------- | -------------------------------------------- |
| `linear_then` / `easein_then` / `easeout_then` / `easeinout_then` | 一度限りの遷移                               |

チェーンはパラメータごとに受け口が決まっている: `x_then()` は値に `PosX` (`Cx` / `Gx`)、揺れ幅に `SizeW` (`Cw` / `Gw`) を取る
(`y_then()` は `PosY` / `SizeH`、`w_then()` は `SizeW`、`h_then()` は `SizeH`、`alpha_then()` は `Alpha`、
`theta_then()` は `Angle`)。値の単位がオブジェクトの単位と違えば、エンジンが発火のときの箱で直す。

チェーンは遷移を貯めておくだけで、`animate()` / `animate_free()` (`and()` 系は
`animate_for()` / `animate_free_for()`) を呼んだときに初めてまとめて syscall を発行して発火する。
`animate()` しないで捨てたチェーンの遷移は発火しない。

| `sin_then(振幅, 周期, 続ける時間)`                                | 揺らして、時間が来たら止める                 |
| `sin_forever(振幅, 周期)`                                         | 次に同じパラメータを駆動するまで揺らし続ける |
| `stop_then()`                                                     | その時点で止める                             |
| `nothing_then(時間)`                                              | 何もしない時間を置く (揺れは止まらない)       |
| `animate()` / `animate_free()`                                    | 発火 (同期 / 独立)                           |

### 複数のパラメータを一斉に動かす — `and()`

「かつ」というニュアンスで `and` が付く。
時間は最後の `animate_for()` でまとめて決まる。

```biwa
biwa.appear(z_index(1), cx(54.7), cy(-2.8), CanvasSize::height(ch(97.2)), Alpha::transparent())  // 画面の外に透明で置いて
    .and()
    .easeout_x_and(cx(23.4))            // 滑り込ませつつ
    .be_visible_and()                   // 現れる
    .animate_for(ms(900));

biwa.and()
    .move_x_and(cx(-20.3))              // 左へ歩きながら
    .sin_y_and(ch(3.3), ms(500))        // 上下に揺れる
    .animate_for(ms(2000));             // 歩き終わると揺れも止まる
```

周期系を `and()` に混ぜると、`animate_for()` の時間で止まる
(内部で `none` を置いている)。
`sin_forever` に当たるものは `and()` にはない。止め時が決まらないためである。

## 発火は「積んだパラメータ」だけを置き換える

`animate()` / `animate_for()` はエンジンの `start_transitions` を呼ぶ。
置き換わるのは**積んだ遷移が触れた (オブジェクト, パラメータ) だけ**なので、
背景のパンの最中にキャラクターが跳ねてもパンは死なない。

`animate()` は sync 印を付けるので、
その演出が走っている間のクリックはまず演出を完了させる。
`animate_free()` は付けないので、クリックの影響を受けない。

## Character

```biwa
let biwa = Character::new(g, "言葉 琵琶", "琵琶", BiwaProps {}, normal, normal);
biwa.appear(z_index(1), cx(54.7), cy(-2.8), CanvasSize::height(ch(97.2)), Alpha::transparent());
biwa.change_visual(smile);                                                   // 300 ms のクロスフェード
biwa.change_visual_with(smile, CanvasTransition::Wipe(WipeDirection::LeftToRight, ms(500)));
biwa.disappear(ms(1200));
```

`Character::new` は `Game` を受け取る。**暫定**で、今は Window の寿命のものの束
(`WindowHandle`) だけを保持する (`appear` はその Canvas に出す)。
`Game` の状態を共有・更新する形は std の API を安定させるときに決める。

立ち絵は、キャラクターごとのグループ (`AutoCanvasGroup`) の中の画像である (`Option[CharacterSprite]` で持つ)。
位置・不透明度・回転・揺れはグループに、幅・高さは画像に掛かる。まだ出ていないときのチェーンは何もしないので、
登場前に遷移を書いても落ちずに無視されるだけである。

`change_visual` は、グループの中身を写し取り (`freeze`)、画像を置き換えてからグループの転換で替える。
動きはグループに掛かっているので、動いている途中でも、呼吸を付けていても、そのまま続く。
既定は 300 ms のクロスフェードで、`change_visual_with` でワイプ・ルール画像なども使える。

## 音 (`std::game::sound`)

仕様と API の一覧は `sound.md`。

```biwa
g = g.change_bgm(Sound::new("sounds/bgm/morning.mp3", Volume::db(-4.0), SoundPosition::center(), SoundLoopRange::whole()), ms(1000));
g.play_se(Sound::new("sounds/se/steps.wav", Volume::db(0.0), SoundPosition::at(0.6, 0.0), SoundLoopRange::whole()));
biwa.voice("sounds/voice/biwa_001.ogg");   // Character ごとのボイスのバスで鳴る
g = g.stop_bgm(ms(3000));
```

既定のバスの木 (`SoundBuses::standard()`) とプレイヤーの音量 (`Volumes`) は Window の寿命のもので、
`WindowHandle` が `Game` に運ぶ。キャラのボイスのバスと今の BGM は `Game` の寿命のもの。

## Option

enum である。native の実装は無い。

```biwa
enum Option[T] {
  None,
  Some(T),
}
```

```biwa
let found = images.get(1);

// match で取り出すのが基本の形
let n = match found {
  Option::Some(image) => 1,
  Option::None => 0,
};

// 近道も用意してある
if found.is_some() { ... }
found.unwrap()          // none なら実行を打ち切る
```

`some` / `none` / `is_some` / `is_none` / `unwrap`。

payload は生の型のまま入るので、**`Option[Int]` も `Option[String]` も書ける**。
以前は wasm で `anyref` に詰めていたため、参照型しか入れられなかった。

`unwrap` の none 側は `std::panic::abort()` を呼ぶ。
wasm の `unreachable` (trap) になる。

## Vec

```biwa
import std::collections::Vec::vec;

let images = vec(a, b);      // 可変長引数 (`docs/varargs.md`)
images.push(c);
let found = images.get(1);   // Option[T]。範囲外なら none
images.len()
```

`Vec[T]` は std の struct で、固定長の配列 `Array[T]` (lang item `array`) を倍々で伸ばして使う。
中身は wasm 側 (WasmGC の配列) にあり、ホストは関わらない。要素の型に制限は無い (`Vec[Int]`、`Vec[String]`、関数型も入る)。
`Array[T]` は `pub(package)` で、std の中だけで使う部品である (利用者には `Vec` だけを見せ、同じ種類の列の API を 2 つ並べない)。

`Vec[T]` は `std::iter::Iterable` で、`for x in images { .. }` で先頭から回せる (`docs/iteration.md`)。

可変長引数を受け取る側の型 `std::varargs::VarArgs[T]` も `Iterable` で、`len` / `is_empty` / `get` を持つ (`docs/varargs.md`)。

`Map[K, V]` も std の struct で、キーは `std::ops::Eq` で**中身で**比べる (今は線形に探す)。
`Eq` は `Int` (`Uint`)、`Float`、`Bool`、`String` に実装してある。
`Map[K, V]` も `Iterable` で、`for e in map { .. }` はキーと値の組 `MapIteratorItem { key, value }` を入れた順に回す。

`Vec::new()` は要素の型が戻り値にしか現れないので、
関数の中でどこからも決まらないと単相化できない (下記)。
要素を渡す `vec(..)` ならそこから決まる (`vec()` の 0 個は `Vec::new()` と同じ)。
既にある列は展開して渡せる (`vec(xs...)`)。

native の本体では、単相化ごとに変わる型を **`%ret%`** で書ける
(`%param0%`, `%param1%`, … も同様に引数の型になる。
番号は `local.get` と同じで、self があれば 0 が self)。
**`%heap:ret%` / `%heap:param0%`** … は、その型が参照型 `(ref null $X)` のときのヒープ型の名前 `$X` になる。
`Array` の `array.get %heap:param0%` などの即値に使う。

---

## String

`String` は std の struct で、中身 (UTF-8) はすべて wasm の側にある (ABI 4)。

- 文字列リテラルは線形メモリの静的プールを指す (コピーしない)。同じ内容のリテラルはコンパイラが 1 つにまとめるので、
  静的プール上の位置がその内容の ID になる。コンパイラはリテラルを lang item `string_static` の呼び出しに落とす。
- `concat` や数値からの変換で作ったものは、WasmGC のバイト列 `(array (mut i8))` に持つ。
- `len()` は**コードポイント数** (`Vec` の要素数と同じ意味論)。O(1)。
- `Eq` は中身で比べる (静的同士なら位置だけで決まる)。
- syscall には線形メモリ上の `(ptr, byte_len)` で渡す。std の wrapper が `host_ptr` / `host_len` で取り出し、
  動的な文字列はスクラッチ領域に写す。syscall から戻ったら `host_release()` でスクラッチを捨てる。
- 数値からの変換 (`Int` / `Float` を `Content` にするとき) も std にある。`Float` は f32 として往復できる最短の表記
  (`0.3` は `"0.3"`、`1e+21`、`1.5e-7`。切り替えの範囲と `NaN` / `Infinity` は JavaScript と同じ)。

### 文字列への変換 (`std::string::ToString`)

```biwa
import std::string::ToString;

42.to_string();     // "42"
TRUE.to_string();   // "TRUE" (biwa のリテラルと同じ)
1.5.to_string();    // "1.5"
```

`Int` / `Uint` / `Float` / `Bool` / `String` に実装してある。
`impl[T: Display] T: ToString` のような impl はまだ書けないので、`Display` を実装した型ごとに手で書く。
自分の型なら `format("{}", self)` で書ける (下の `std::fmt`)。

## 書式化 (`std::fmt`)

```biwa
import std::fmt::format;

format("x = {}, y = {}", 1, 2.5);   // "x = 1, y = 2.5"
format("{{}} {{{}}}", 3);           // "{} {3}"
```

`fn format(fmt: String, args: dyn Display...) -> String`。
引数は trait object (`docs/trait-object.md`) なので、`Display` を実装した型の値を混ぜて渡せる。

- `{}` に `args` を前から順に入れる。字下げや桁数の指定はまだ無い。
- `{` / `}` そのものは `{{` / `}}` と書く。
- 書式は実行時の `String` なので、コンパイル時には検査しない。誤りは寛容に扱う。
  - `{}` が引数より多ければ、余りは空にする。引数が余れば捨てる。
  - 対になっていない `{` / `}` (`{x}` など) はそのまま書く。

自分の型は `Display` を実装すると `format` に渡せる。

```biwa
import std::fmt::Display;
import std::fmt::Formatter;
import std::fmt::format;
import std::string::ToString;

impl Point: Display {
  fn fmt(self, f: Formatter) {
    f.write_fmt("({}, {})", self.x, self.y);   // `format` と同じ規則
  }
}

impl Point: ToString {
  fn to_string(self) -> String { format("{}", self) }
}
```

- `Formatter` は伸びる UTF-8 のバッファで、`write_str(s)` と `write_fmt(fmt, args...)` を持つ。
  利用者は作れない (`format` の中で作られ、`fmt` に渡される)。
- `Display` は `Int` / `Uint` / `Float` / `Bool` / `String` に実装してある (表記は `ToString` と同じ)。
- ログへの出力 (`println`) はまだ無い (出力先が無いため)。

## コンパイラ側の制限

std を書く / std を使うときに踏むもの。回避方法つき。

| 制限                                                                                            | 回避                                                                                 |
| ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| 関数の中で一度も型が決まらないジェネリック引数は決まらない (`let v = Vec::new();` で終わり)     | 使うか、戻り値の型かエイリアスで決める                                               |
| `if cond { 式 }` は if **式**なので `else` が要る                                               | 文にするなら最後に `;` を付ける                                                      |
| `if` を式として `let` の右辺に置けない (`match` は置ける)                                       | 文の形に崩すか、`match` を使う                                                       |
| パターンを入れ子にできない (`Some(Rgb(r, g, b))`)                                               | いったん束縛して、もう一度 `match` する                                              |
| `match` はノベルの `#` コード行では書けない                                                     | 関数に切り出して呼ぶ                                                                 |

`scene` の `{{ }}` の中はノベルテキストなので、`//` から始まる行、
または `//` 以降がコメントになる。

### enum と match

`Option` は enum になった。`docs/enum-and-match.md` を参照。

```biwa
enum Color {
  Red,
  Rgb(Int, Int, Int),
  Named { name: String, alpha: Int },
}

let n = match c {
  Color::Red => 0,
  Color::Rgb(r, g, b) => r + g + b,
  Color::Named { name = s, alpha } => alpha,
};
```

- バリアントは単体で `import` できる (`import package::palette::Light::Red;`)
- 網羅していないと弾かれる。`_` か束縛のアームで残りをまとめられる
- 構造体形式のパターンは `=` を使い、`{ alpha }` は同名への束縛の省略形
- `match` の対象には、`if` / `while` の条件と同じく構造体リテラルを置けない
- タプル形式のフィールドは `_0`, `_1` という名前を持ち、生成コードにもその名前で出る

`library/std` の `character.biwa` には
「ジェネリックな型の関連関数・メソッドを呼び出し側のジェネリック引数で呼べない」
ことを避けるための書き方が残っている
(`CharacterBatchChain { chara = self, .. }` の構造体リテラル、
`self.visual().x_then()` の具体型経由)。
この制限はもう無いので、素直な書き方に戻してよい。

### 型エイリアス越しの関連関数

`type CharacterBiwa = Character[BiwaCharacterProps];` に対して
`CharacterBiwa::new(..)` と書ける。エイリアスの連鎖も辿る。

エイリアスに書いた**型引数も呼び出しに伝わる**。

```biwa
type ImageVec = Vec[Image];

let v = ImageVec::new();   // 引数が無くても T = Image に決まる
```

食い違いは呼び出しの場所でぶつかる。

```biwa
type AliasOther = Character[OtherProps];

AliasOther::new("a", "b", BiwaCharacterProps {}, img, img)
//                        ^^^^^^^^^^^^^^^^^^^^^ OtherProps と衝突する
```

エイリアス自身がまだ型引数を取る場合 (`type PairIntT[T] = Pair[Int, T];`) は、
書かれた型が型引数を埋めきっていないので使えない。
この場合は今までどおり引数から推論する。

仕組みは HIR の `Callee::AssocFn { def_id, self_ty }` である。
`self_ty` は**呼び出し位置に書かれた型**で、エイリアスなら
`alias_expansion` が右辺に置き換える。推論はこれをレシーバのように
第 1 引数として `FnSignature::impl_self_ty` と単一化する。

呼び出し位置に型引数を書く構文 (`Vec[Image]::new()`) はまだ無いので、
エイリアスを経由しない `Vec::new()` の `self_ty` は型引数が空のままである。
その場合は単一化に混ぜず、従来どおり引数と文脈から推論する。

### 式の書き方の制限 (音の std を書いていて気付いたもの)

- `if` は文の末尾 (ブロックの値) には書けるが、関数の引数の位置には書けない。小さな関数に分ける
  (`fn flag(b: Bool) -> Uint { if b { 1 } else { 0 } }`)。
- `return` は無い。
- (`for` / `break` / `continue` は書けるようになった。`docs/iteration.md`)
- `else` のブロックの中で、ブロックを腕に持つ `match` の後に文を続けると構文エラーになることがある。
  `match` を別の関数に分ければ通る。
- ラムダの引数の型は、型引数 (`self` の `V` など) を通しては推論されない
  (`transition.as_fval_with(fn(v) { v.as_db() }, ..)` は `_` に `as_db` が無いと言われる)。
  `fn(v: Volume) { v.as_db() }` のように注釈を書く。
- 文として書いた (値を使わない) `match` の腕を `{ 文; }` にすると、続きによっては構文エラーになる。値を返す小さな関数に分ける。
- `package::panic::abort()` は型を注釈しないと型が決まらない (`let _never: Uint = package::panic::abort();`)。
- (`!` と `&&` は書けるようになった。演算子は `docs/operators.md`)

### `if` / `while` の条件式に構造体リテラルは置けない

条件式の直後にはブロックの `{` が来るので、
`if flag {` の `{` を構造体リテラルの開始と読むと必ず誤る。
そこで条件式のあいだは構造体リテラルを式の候補から外している。
通常コードと scene の中の `#` コード行の両方で同じ規則である。

括弧の内側では意味が閉じるので、そこでは書ける。

```biwa
if flag { .. }                          // flag は変数として読まれる
if (Flagged { on = TRUE }).on { .. }    // 括弧で囲めば書ける
if takes(Flagged { on = TRUE }) { .. }  // 引数の内側でも書ける
let f = Flagged { on = TRUE };          // 条件式を抜ければ元どおり
```

条件に構造体リテラルをそのまま書くと、`{` 以降がブロックとして読まれた結果
`Expected \`;\`, but found \`,\`` のような位置ずれしたエラーになる。
専用の診断は用意していない。

## 式のアニメーション・グループ・転換 (ABI 12〜13)

設計と runtime の取り決めは `media-object-model.md`。

```biwa
// グループ: 中身の位置はグループからの相対。グループを動かせば中身が全部動く (画面の揺れ)。
// z_index は同じ親の中での前後 (大きいほど手前)。グループの中身はグループの前後の位置にまとめて描かれる。
#let world = g.canvas().group(z_index(0), cx(0.0), cy(0.0))
#let pic = world.image(Image::new("chara.png"), z_index(1), cx(0.0), cy(-50.0), CanvasSize::height(ch(85.0)), Alpha::opaque()).
    set_anchor(ox(0.0), oy(-50.0))     // 足元を軸にする (位置はこの点を指す)

// 式のアニメーション: 縦と横の拡大率に 1 + 0.005 sin(2π t / 4000) を掛け続ける (呼吸)。
#let breathing = Expr::num(1.0).add(Expr::num(0.005).mul(Expr::sin(Expr::tau().mul(Expr::time()).div(Expr::num(4000.0)))))
#let breath = pic.animate_free_with(
    CanvasAnimation::new(CanvasParam::ScaleY, Composite::Multiply, breathing, Lasting::Forever),
    CanvasAnimation::new(CanvasParam::ScaleX, Composite::Multiply, breathing, Lasting::Forever))
#breath.stop()   // まとめて始めたもの (縦と横) をまとめて止める

// 画面いっぱいの矩形の図形と合成方法
#g.canvas().figure(Figure::rect(cx(0.0), cy(0.0), cw(100.0), ch(100.0)), z_index(4), FigureStyle::fill(Color::orange()), Alpha::alpha(150)).set_blend(Blend::Multiply)

// 転換: 今の画面を写し取り、次に画面を見せる点 (次の本文・#select・間と待ち) の前に、それまでに置いたものへ替わる。
#g.transition_canvas(CanvasTransition::Crossfade(ms(800)))
```

| | |
| --- | --- |
| `Expr` (`std::game::animation`) | 式 (中身は木)。値と変数 `num`・`tau`・`time` (ms)・`progress` (0〜1)・`start_value`。演算子にあたるメソッド `a.add(b)`・`sub`・`mul`・`div`・`rem`・`neg` (いずれ `+` などにする)。関数 `Expr::sin(x)`・`cos`・`abs`・`exp`・`ln`・`sqrt`・`floor`・`pow`・`min`・`max`・`clamp`・`mix`・`ease_*`・`*_wave` |
| `CanvasAnimation::new(param, composite, expr, lasting)` / `.delayed(d)` | 1 つのパラメータを式で動かす。`Composite` は `Replace` / `Add` / `Multiply`、`Lasting` は `For(d)` / `Forever` |
| `CanvasImage::animate_with(..)` / `animate_free_with(..)` | 一斉に始める (presentations か、物語の進行と無関係か)。始めたもの全部を指すハンドルを 1 つ返す |
| `CanvasAnimationHandle::stop()` / `split()` / `join(other)` | 全部すぐ止める・1 つずつのハンドルに分ける・別々に始めたものを合わせる |
| `ZIndex::z_index(n)` | 同じ親の中での前後 (CSS の z-index と同じく兄弟の間だけで比べる。負でもよい) |
| `CanvasHandle::image` / `figure` / `group` / `sized_group` (と `_reference` の版)、`CanvasGroup` の同名のもの | 画像・図形・グループ (`AutoCanvasGroup` / `SizedCanvasGroup`)。`CanvasGroup` の版はグループの中に置く |
| `CanvasGroup::animate_with` / `set_blend` / `x_then` など | グループそのものを動かす (中身ごと)。大きさは `SizedCanvasGroup` だけが持つ |
| `CanvasImage::set_blend(Blend)` / `set_anchor(Ox, Oy)` | 合成方法・軸 (`ox` / `oy` はオブジェクトの中の位置で、中央 0・端 ±50) |
| `Game::transition_canvas(CanvasTransition)` | `Crossfade(d)`・`Wipe(WipeDirection, d)`・`Rule(Image, ぼかし, d)` |

## 間と待ち

どちらも止めるのは**物語の進行** (scene の文の実行) だけで、presentations と UI は動き続ける。checkpoint ではないので
バックログやセーブには出ず、ロードの早送りと既読を飛ばす間は止まらない。

| | |
| --- | --- |
| `Game::pause_story_for(d)` | `d` (エンジン時計) 止める。「進む」で切り上げられる |
| `Game::pause_story_until_presentations_end()` | presentations (`animate()`・転換・`se_play_and_pause_story` の SE) が終わるまで止める。「進む」で畳む |
| `Game::se_play_and_pause_story(sound)` | SE を鳴らし、鳴り終わるまで止める (旧 `se_play_and_wait`) |
