import { engine } from "./context";
import { fastForward, isSkipping } from "./skip";
import { isIntegerParam } from "./transition";

/**
 * canvas オブジェクトの syscall の実装。
 *
 * `vm/wasm/host.ts` がこれを呼ぶ。id は Worker が採番して渡す
 * (メインスレッドと往復せずに id を返すため)。
 * パスはパッケージの `assets/` を基準とした相対パスである (`api/assets.ts`)。
 *
 * 中断しない syscall は失敗してもゲームを止めず、ログを出すに留める。
 * 積んで直ちに返る API なので、投げても呼び出し元には届かないからである。
 *
 * 規約と設計は `docs/media-object-model.md` にある。
 */

/**
 * オブジェクトを作る。
 *
 * `canvasId` は出力先の UI Element `Canvas` の ui_id (Canvas API の syscall は
 * 出力先を第一引数で指定する。`docs/ui-api-impl-status.md` §14)。
 * 以降の遷移・削除はオブジェクトの `id` で指すので出力先を取らない。
 *
 * `w` / `h` が負なら「指定しない」で、テクスチャの元のサイズから決まる。
 * 片方だけ正ならアスペクトを保つ。
 */
export function createObject(
  id: number,
  canvasId: number,
  path: string,
  layer: number,
  x: number,
  y: number,
  w: number,
  h: number,
  alpha: number,
  theta: number,
): void {
  engine().objects.create(id, canvasId, path, layer, x, y, w, h, alpha, theta);
}

/** `after` ミリ秒後にオブジェクトを消す。 */
export function deleteObject(id: number, after: number): void {
  engine().objects.remove(id, after);
}

/** 出力先の Canvas のオブジェクトをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。 */
export function clearCanvas(canvasId: number): void {
  engine().objects.clear(canvasId);
}

/** 次の `startTransitions` に備えて遷移を積む。積むだけで何も起きない。 */
export function addTransition(
  id: number,
  param: number,
  kind: number,
  valI: number,
  valF: number,
  after: number,
  duration: number,
): void {
  // 値は 2 枠のうちパラメータで決まる方を使う (使わない方は 0 で埋めてある)。
  const value = isIntegerParam(param) ? valI : valF;
  engine().objects.addTransition(id, param, kind, value, after, duration);
}

/**
 * 積まれた遷移を発火する。オブジェクトを跨いで一斉に始まる。
 *
 * `sync` が 0 でなければ、この演出はテキストの進行と結びつく。
 * クリックはまずこれを完了させ、`awaitTransitions` が待つ対象にもなる。
 */
export function startTransitions(sync: number): void {
  const { objects, sound } = engine();
  objects.start(sync !== 0);
  // 音の開始・停止・遷移も同じ発火で始まる (`docs/sound.md`)。
  sound.mixer.start(sync !== 0, objects.clock);
  sound.flush();
  // 早送りの間は、発火したものをすぐ終端にする。
  if (isSkipping()) fastForward();
}

/** sync 印の演出 (と sync 印で始めた有限の音) がすべて終わるまでシーンを止める。 */
export function awaitTransitions(): Promise<void> {
  if (isSkipping()) {
    fastForward();
    return Promise.resolve();
  }
  return engine().objects.awaitSync();
}

/** エンジン時計の上で `ms` ミリ秒シーンを止める (ポーズ中は進まない)。 */
export function sleep(ms: number): Promise<void> {
  if (isSkipping()) {
    fastForward();
    return Promise.resolve();
  }
  return engine().objects.sleep(ms);
}
