import { engine } from "./context";
import { markSyncStarted } from "./event";
import { fastForward, isSkipping } from "./skip";

/**
 * canvas の syscall の実装 (ABI 18)。
 *
 * `vm/wasm/host.ts` がこれを呼ぶ。オブジェクトの id・式の番号・アニメーションのハンドルは Worker が採番して渡す
 * (メインスレッドと往復せずに戻り値を返すため。`contract.ts` の `alloc`)。
 * パスはパッケージの `assets/` を基準とした相対パスである (`api/assets.ts`)。
 *
 * 中断しない syscall は失敗してもゲームを止めず、ログを出すに留める。
 * 積んで直ちに返る API なので、投げても呼び出し元には届かないからである。
 *
 * 規約と設計は `docs/media-object-model.md` にある。
 */

/**
 * 画像を置く。`canvasId` は出力先の UI Element `Canvas` の ui_id、`parent` はグループの id (0 なら canvas の直下)。
 * `w` / `h` が負なら「指定しない」で、テクスチャの元のサイズから決まる。片方だけ正ならアスペクトを保つ。
 * `units` は x / y / w / h のどれがグループの単位か (ビット)、`fit` は 1 なら縦横比を保って w × h に収める。
 */
export function createObject(
  id: number,
  canvasId: number,
  path: string,
  parent: number,
  zIndex: number,
  x: number,
  y: number,
  w: number,
  h: number,
  alpha: number,
  theta: number,
  units: number,
  fit: number,
  reference: number,
): void {
  engine().objects.createImage(id, canvasId, parent, path, zIndex, [x, y, w, h, alpha, theta], units, fit);
  engine().objects.setReference(id, reference !== 0);
}

/**
 * 図形を置く (ABI 18)。`x` / `y` は図形の位置 (箱の中心)、`halfW` / `halfH` は箱の半分の幅・高さで、単位は `sizeUnits`
 * (ビット 0〜1 が幅・2〜3 が高さ。0 cw・1 ch・2 gw・3 gh)。`primitive` は 0 パス・1 楕円。
 */
export function createFigure(
  id: number,
  canvasId: number,
  parent: number,
  zIndex: number,
  x: number,
  y: number,
  units: number,
  halfW: number,
  halfH: number,
  sizeUnits: number,
  primitive: number,
  reference: number,
): void {
  const o = engine().objects;
  o.createFigure(
    id,
    canvasId,
    parent,
    zIndex,
    x,
    y,
    units,
    [
      { value: halfW, unit: (sizeUnits & 3) as 0 | 1 | 2 | 3 },
      { value: halfH, unit: ((sizeUnits >> 2) & 3) as 0 | 1 | 2 | 3 },
    ],
    primitive === 1,
  );
  o.setReference(id, reference !== 0);
}

/** 図形のパスに命令を足す。`op`: 0 移動・1 直線・2 2 次・3 3 次・4 円弧・5 閉じる。`units` は値ごとの長さの単位と円弧の向き。 */
export function figurePath(id: number, op: number, a: number, b: number, c: number, d: number, e: number, f: number, units: number): void {
  engine().objects.addFigurePath(id, op, [a, b, c, d, e, f], units);
}

/** 図形の書式。`fill`: 0 塗らない・1 nonzero・2 evenodd。`strokeUnit` が負なら線を引かない。 */
export function figureStyle(
  id: number,
  fill: number,
  strokeWidth: number,
  strokeUnit: number,
  cap: number,
  join: number,
  miterLimit: number,
  corner: number,
  cornerUnit: number,
  softness: number,
  softnessUnit: number,
): void {
  engine().objects.setFigureStyle(id, fill, strokeWidth, strokeUnit, cap, join, miterLimit, [corner, cornerUnit], [softness, softnessUnit]);
}

/** 物体 `object` に、物体 `source` を元にしたマスクを付ける (ABI 18)。`mode`: 0 alpha・1 luminance・2 色キー。 */
export function createNodeMask(
  id: number,
  object: number,
  source: number,
  mode: number,
  invert: number,
  keyRgb: number,
  keyA: number,
  colorRange: number,
  alphaRange: number,
  colorSoftness: number,
  alphaSoftness: number,
): void {
  const color = [((keyRgb >> 16) & 255) / 255, ((keyRgb >> 8) & 255) / 255, (keyRgb & 255) / 255, clamp01(keyA / 255)];
  const ranges = [colorRange, alphaRange, colorSoftness, alphaSoftness].map((v) => Math.max(v, 0));
  engine().objects.createNodeMask(id, object, source, mode, invert, { color, ranges });
}

function clamp01(v: number): number {
  return Math.min(Math.max(v, 0), 1);
}

/** グループ (オブジェクトの入れ物) を置く。`w` / `h` が負なら箱は子から決まる。 */
export function createGroup(
  id: number,
  canvasId: number,
  parent: number,
  zIndex: number,
  x: number,
  y: number,
  w: number,
  h: number,
  alpha: number,
  theta: number,
  units: number,
  reference: number,
): void {
  engine().objects.createGroup(id, canvasId, parent, zIndex, [x, y, w, h, alpha, theta], units);
  engine().objects.setReference(id, reference !== 0);
}

/** 物体 `object` のマスクを置く。`path` が空なら画像なし (ワイプ)。`kind` は 0 alpha・1 luminance・2 rule・3 wipe。 */
export function createMask(
  id: number,
  object: number,
  path: string,
  kind: number,
  invert: number,
  x: number,
  y: number,
  w: number,
  h: number,
  theta: number,
  units: number,
  fit: number,
): void {
  engine().objects.createMask(id, object, path, kind, invert, [x, y, w, h, 255, theta], units, fit);
}

/** 合成方法 (0 normal・1 add・2 multiply・3 screen・4〜17 高度な合成)。 */
export function setBlend(id: number, blend: number): void {
  engine().objects.setBlend(id, blend);
}

/** 箱の外を切るか (0 切らない・1 切る)。 */
export function setOverflow(id: number, clip: number): void {
  engine().objects.setOverflow(id, clip);
}

/** パラメータの落ち着いた値をすぐ変える (物体でも効果でもよい)。 */
export function setParam(id: number, param: number, value: number): void {
  engine().objects.setParam(id, param, value);
}

/** 効果を物体の列の末尾に足す。 */
export function createEffect(id: number, object: number, kind: number, p0: number, p1: number, p2: number, p3: number): void {
  engine().objects.createEffect(id, object, kind, [p0, p1, p2, p3]);
}

/** ピクセルの式の効果を足す。`expr` は色の式 (根が色にまとめる命令) で、ここで使い切る。 */
export function createShaderEffect(id: number, object: number, expr: number): void {
  engine().objects.createShaderEffect(id, object, expr);
}

/** メッシュの効果を足す。`expr` は頂点の位置 (根が 2 つにまとめる命令)。`cols` / `rows` が 0 なら格子は自動。 */
export function createMeshEffect(
  id: number,
  object: number,
  expr: number,
  cols: number,
  rows: number,
  mw: number,
  mh: number,
): void {
  engine().objects.createMeshEffect(id, object, expr, cols, rows, [mw, mh]);
}

/** 破片の効果を足す。`kind` は 0 格子・1 三角形・2 ボロノイ・3 決めた多角形 (`a` / `b` は列・行か点の数)。 */
export function createShatterEffect(
  id: number,
  object: number,
  expr: number,
  kind: number,
  a: number,
  b: number,
  seed: number,
  mw: number,
  mh: number,
): void {
  engine().objects.createShatterEffect(id, object, expr, kind, a, b, seed, [mw, mh]);
}

/** 決めた多角形の破片 `polygon` に頂点を足す。 */
export function addShatterPoint(effect: number, polygon: number, x: number, y: number): void {
  engine().objects.addShatterPoint(effect, polygon, x, y);
}

/**
 * パーティクルの発生源を置く。粒は物体 `source` の姿 (ABI 18)。`expr` は粒の位置・拡大率・回転・不透明度・色に掛けるもの・
 * ぼかし (根が 10 にまとめる命令)。`emitFor` が負ならずっと生む。
 */
export function createParticles(
  id: number,
  canvasId: number,
  parent: number,
  source: number,
  zIndex: number,
  x: number,
  y: number,
  units: number,
  expr: number,
  interval: number,
  lifetime: number,
  emitFor: number,
  height: number,
): void {
  engine().objects.createParticles(id, canvasId, parent, source, zIndex, x, y, units, expr, [interval, lifetime, emitFor], height);
}

/**
 * 文字を置く。`size` は文字の大きさ (canvas の高さの単位)、`maxWidth` は折り返す幅 (canvas の幅の単位。負なら折り返さない)、
 * `align` は 0 左・1 中央・2 右、`font` は `sys_message_push_text` と同じ形式 (空なら既定)。
 */
export function createText(
  id: number,
  canvasId: number,
  parent: number,
  text: string,
  zIndex: number,
  x: number,
  y: number,
  units: number,
  size: number,
  weight: number,
  rgb: number,
  font: string,
  maxWidth: number,
  align: number,
  reference: number,
): void {
  engine().objects.createText(id, canvasId, parent, text, zIndex, x, y, units, { size, weight, rgb, font, maxWidth, align });
  engine().objects.setReference(id, reference !== 0);
}

/** 動画を置く (まだ流れない)。音は std が同じファイルを `video` バスの音として鳴らす。 */
export function createVideo(
  id: number,
  canvasId: number,
  parent: number,
  path: string,
  zIndex: number,
  x: number,
  y: number,
  w: number,
  h: number,
  alpha: number,
  units: number,
  fit: number,
  reference: number,
): void {
  engine().objects.createVideo(id, canvasId, parent, path, zIndex, [x, y, w, h, alpha, 0], units, fit);
  engine().objects.setReference(id, reference !== 0);
}

/** 動画の開始を積む (次の発火で始まる)。`offset` [ms] から `repeat` 回 (0 ならずっと)。 */
export function videoAddStart(id: number, after: number, offset: number, repeat: number): void {
  engine().objects.videoAddStart(id, after, offset, repeat);
}

/** 動画の停止を積む。 */
export function videoAddStop(id: number, after: number): void {
  engine().objects.videoAddStop(id, after);
}

/** 文字の物体の文字列を変える。 */
export function setText(id: number, text: string): void {
  engine().objects.setText(id, text);
}

/** 効果を外す。 */
export function deleteEffect(id: number): void {
  engine().objects.deleteEffect(id);
}

/** グループの中身を写し取る (グループの転換の前)。 */
export function freezeGroup(id: number): void {
  engine().objects.freezeGroup(id);
}

/** 次の発火で始めるグループの転換。 */
export function addGroupTransition(id: number, kind: number, rule: string, param: number, duration: number): void {
  engine().objects.addGroupTransition(id, kind, rule, param, duration);
}

/** `after` ミリ秒後にオブジェクトを消す。 */
export function deleteObject(id: number, after: number): void {
  engine().objects.remove(id, after);
}

/** 出力先の Canvas のオブジェクトをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。 */
export function clearCanvas(canvasId: number): void {
  engine().objects.clear(canvasId);
}

/** アニメーションの式を作り始める。 */
export function createExpression(expr: number): void {
  engine().objects.createExpression(expr);
}

/** 式に命令を 1 つ積む (後置記法)。 */
export function pushExpression(expr: number, op: number, value: number): void {
  engine().objects.pushExpression(expr, op, value);
}

/** 式をアニメーションにしてオブジェクトのパラメータに積む (次の発火で始まる)。 */
export function attachAnimation(
  handle: number,
  id: number,
  param: number,
  composite: number,
  expr: number,
  after: number,
  duration: number,
  flags: number,
): void {
  engine().objects.attach(handle, id, param, composite, expr, after, duration, flags);
}

/** アニメーションをすぐ止める。 */
export function detachAnimation(handle: number): void {
  engine().objects.detach(handle);
}

/** 今の canvas を写し取り、転換が終わるまで写しを描く。 */
export function freezeCanvas(canvasId: number): void {
  engine().objects.freeze(canvasId);
}

/** 次の発火で始める転換。 */
export function addCanvasTransition(canvasId: number, kind: number, rule: string, param: number, duration: number): void {
  engine().objects.addTransition(canvasId, kind, rule, param, duration);
}

/**
 * 積まれたアニメーション・転換・音を発火する。オブジェクトを跨いで一斉に始まる。
 *
 * `sync` が 0 でなければ、この演出は物語の進行と結びつく (presentations)。
 * 「進む」はまずこれを畳み、`pause_story_until_presentations_end` が待つ対象にもなる。
 */
export function startTransitions(sync: number): void {
  const { objects, sound } = engine();
  objects.start(sync !== 0);
  // 音の開始・停止・遷移も同じ発火で始まる (`docs/sound.md`)。
  sound.mixer.start(sync !== 0, objects.clock);
  sound.flush();
  // 始まったことを覚えておく (次のフレームを待たずに終わっても、終わりの Notify を出すため)。
  markSyncStarted();
  // 早送りの間は、発火したものをすぐ終端にする。
  if (isSkipping()) fastForward();
}
