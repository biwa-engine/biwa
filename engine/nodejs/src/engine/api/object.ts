import { engine } from "./context";
import { markSyncStarted } from "./event";
import { fastForward, isSkipping } from "./skip";

/**
 * canvas の syscall の実装 (ABI 12)。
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
): void {
  engine().objects.createImage(id, canvasId, parent, path, zIndex, [x, y, w, h, alpha, theta]);
}

/** 単色の面を置く。`rgb` は 0xRRGGBB。 */
export function createColor(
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
  rgb: number,
): void {
  engine().objects.createColor(id, canvasId, parent, zIndex, [x, y, w, h, alpha, theta], rgb);
}

/** グループ (オブジェクトの入れ物) を置く。 */
export function createGroup(
  id: number,
  canvasId: number,
  parent: number,
  zIndex: number,
  x: number,
  y: number,
  alpha: number,
  theta: number,
): void {
  engine().objects.createGroup(id, canvasId, parent, zIndex, [x, y, 0, 0, alpha, theta]);
}

/** 合成方法 (0 normal・1 add・2 multiply・3 screen)。 */
export function setBlend(id: number, blend: number): void {
  engine().objects.setBlend(id, blend);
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
