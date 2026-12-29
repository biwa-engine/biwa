import { engine } from "./context";

/**
 * 早送り (skip) モード (`docs/save-data.md`)。
 *
 * std がロードのときに、その scene の先頭から目的のチェックポイントまでを早送りで再実行するのに使う。
 * 早送りの間、エンジンは状態だけを進め、何も待たない・見せない・鳴らさない。
 * 画面は読み込み中の画面 (`Renderer.setLoading`) で覆い、途中の状態を見せない。
 *
 * - イベント待ち (`wait_event`) はすぐ返る (溜まっている知らせか、時間切れ)。
 * - 時間で動くもの (文字送り・遷移・有限の音・消す予定) は、エンジン時計を大きく進めて終端にする。周期の遷移と無限の音は続く。
 * - 音は鳴らさない。終えるときに、鳴り続けている (無限の) 音を頭から鳴らし始める。
 *
 * ネイティブ (`crates/core/src/engine.rs` の `fast_forward`) と同じ規則である。
 */
let skipping = false;

/** 早送りで 1 度に進める時間 [ms] (約 2.8 時間)。 */
const FAST_FORWARD_MS = 10_000_000;

/** syscall `sys_timeline_set_skip` の実装。 */
export function setSkip(on: boolean): void {
  const { objects, sound, renderer } = engine();
  // 終えるときは、早送りの間に始まった有限のもの (遷移・音・消す予定) を終端まで進めてから戻る
  // (ネイティブの `SetSkip` と同じ)。
  if (skipping && !on) fastForward();
  skipping = on;
  sound.mixer.setSkip(on, objects.clock);
  sound.flush();
  if (on) fastForward();
  renderer.setLoading(on);
}

export function isSkipping(): boolean {
  return skipping;
}

/** 時間で動くものを終端まで進める。 */
export function fastForward(): void {
  const { objects, sound, ui } = engine();
  ui.skipMessageAreas();
  objects.skipSync();
  sound.mixer.skipSync(objects.clock);
  objects.update(FAST_FORWARD_MS / objects.timeScale);
  sound.update(objects.clock);
  objects.settle();
  ui.update(FAST_FORWARD_MS);
  sound.flush();
}
