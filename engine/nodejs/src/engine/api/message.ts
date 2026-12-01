import { engine } from "./context";
import { fastForward, isSkipping } from "./skip";

/**
 * Message Window へ content を積む。
 *
 * syscall `sys_content_push_text` の実装。積むだけで描画は始まらない。
 * 引数はすべて std が設定を解決した**絶対値**である
 * (`docs/content-api.md` の決めたこと 3)。エンジンは設定を持たない。
 *
 * Content API の syscall はすべて第一引数 `uiId` で出力先の
 * UI Element `MessageArea` を指定する (`docs/ui-api-impl-status.md` §14)。
 * MessageArea でない ui_id が来たら叱って捨てる (中断しない syscall なので投げても届かない)。
 */
export function pushContentText(
  uiId: number,
  text: string,
  speed: number,
  sizeUnit: number,
  sizeValue: number,
  weight: number,
  r: number,
  g: number,
  b: number,
  a: number,
): void {
  engine()
    .ui.messageArea(uiId)
    ?.push({ text, speed, sizeUnit, sizeValue, weight, r, g, b, a });
}

/**
 * 積まれた content を出し始める。
 *
 * syscall `sys_content_flush` の実装。
 */
export function flushContent(uiId: number): void {
  engine().ui.messageArea(uiId)?.flush();
  // 早送りの間は文字送りをしない。
  if (isSkipping()) engine().ui.skipMessageAreas();
}

/**
 * 枠を空にする。
 *
 * syscall `sys_content_clear` の実装。
 *
 * **エンジンは自分の判断でクリアしない。** 呼ぶ時機を決めるのは std で、
 * いまは `content_flush_and_wait()` がクリック待ちから戻った直後に呼ぶ。
 * 「待つが消さない」API を将来足すときに、
 * 変更がコンパイラと std に閉じるようにするための切り分けである。
 */
export function clearContent(uiId: number): void {
  engine().ui.messageArea(uiId)?.clear();
}

/**
 * クリックが来るまで待つ。
 *
 * syscall `sys_timeline_wait_click` の実装。Promise を返すので `vm/wasm/host.ts` はこれを await し、
 * 解決するまで Worker を起こさない (= scene は止まったまま)。
 *
 * **進行中のものがあれば、クリックはまずそれを完了させる。**
 * 文字送りの途中なら残りを全部出し、sync 印の演出が走っていれば終端へ飛ばす。
 * テキストを進めるにはもう一度クリックが要る。
 * 独立に走らせている演出 (背景のパン、常時のゆらぎ) はこれに巻き込まれない。
 *
 * 2 つを 1 回のクリックで畳むのは、両方が走っているときに
 * 3 回クリックさせないためである。利用者から見た規則は
 * 「進行中のものがあれば 1 回目で畳み、次で進む」で一貫する。
 */
export function waitForClick(): Promise<void> {
  if (isSkipping()) {
    fastForward();
    return Promise.resolve();
  }
  const { host, ui, objects, sound } = engine();

  return new Promise((resolve) => {
    const onClick = (): void => {
      // 短絡させない。どちらも必ず試す。
      // クリックはどの出力先にも属さないので、文字送りはすべての MessageArea で畳む。
      const skippedText = ui.skipMessageAreas();
      const skippedSync = objects.skipSync();
      // sync 印で始めた音も畳む (未開始の有限の音は捨て、鳴っている有限の音は止め、無限の音はすぐ始める)。
      const skippedSound = sound.mixer.skipSync(objects.clock);
      sound.flush();
      if (skippedText || skippedSync || skippedSound) return;

      host.removeEventListener("click", onClick);
      resolve();
    };
    host.addEventListener("click", onClick);
  });
}

/**
 * 入力の種類 (`sys_timeline_wait_input` が返す番号)。std の `game::runtime::timeline` と、
 * ネイティブの `crates/core/src/syscall.rs` の `input` と同じ。
 */
export const Input = {
  /** 進む (クリック・Enter・Space)。 */
  Advance: 1,
  /** 戻る (ホイールを上・↑・PageUp)。 */
  Back: 2,
  /** 先へ (ホイールを下・↓・PageDown)。 */
  Forward: 3,
  /** メニュー (右クリック・Escape)。 */
  Menu: 4,
  /** 文字のキー。`Key + Unicode のコードポイント` (小文字にしたもの)。 */
  Key: 0x10000,
} as const;

/** キーボードの入力を入力の種類にする。対象外なら `null`。 */
export function inputOfKey(event: KeyboardEvent): number | null {
  switch (event.key) {
    case "Enter":
    case " ":
      return Input.Advance;
    case "ArrowUp":
    case "PageUp":
      return Input.Back;
    case "ArrowDown":
    case "PageDown":
      return Input.Forward;
    case "Escape":
      return Input.Menu;
  }
  if (event.ctrlKey || event.metaKey || event.altKey) return null;
  const chars = [...event.key];
  if (chars.length !== 1) return null;
  return Input.Key + chars[0].toLowerCase().codePointAt(0)!;
}

/**
 * 入力が来るまで待ち、その種類を返す。
 *
 * syscall `sys_timeline_wait_input` の実装。「進む」は `waitForClick` と同じく、
 * 進行中のもの (文字送り・sync 印の演出) があれば、まずそれを畳む (そのときは返らない)。
 * それ以外の入力 (戻る・先へ・メニュー・文字のキー) はすぐ返る。何をするかは std が決める。
 */
export function waitForInput(): Promise<number> {
  if (isSkipping()) {
    fastForward();
    return Promise.resolve(Input.Advance);
  }
  const { host, ui, objects, sound } = engine();

  return new Promise((resolve) => {
    const finish = (code: number): void => {
      host.removeEventListener("click", onClick);
      host.removeEventListener("wheel", onWheel);
      host.removeEventListener("contextmenu", onContextMenu);
      window.removeEventListener("keydown", onKey);
      resolve(code);
    };
    const advance = (): void => {
      const skippedText = ui.skipMessageAreas();
      const skippedSync = objects.skipSync();
      const skippedSound = sound.mixer.skipSync(objects.clock);
      sound.flush();
      if (skippedText || skippedSync || skippedSound) return;
      finish(Input.Advance);
    };
    const onClick = (): void => advance();
    const onWheel = (event: WheelEvent): void => {
      if (event.deltaY < 0) finish(Input.Back);
      else if (event.deltaY > 0) finish(Input.Forward);
    };
    const onContextMenu = (event: Event): void => {
      event.preventDefault();
      finish(Input.Menu);
    };
    const onKey = (event: KeyboardEvent): void => {
      if (event.repeat) return;
      const code = inputOfKey(event);
      if (code === null) return;
      event.preventDefault();
      if (code === Input.Advance) advance();
      else finish(code);
    };
    host.addEventListener("click", onClick);
    host.addEventListener("wheel", onWheel);
    host.addEventListener("contextmenu", onContextMenu);
    window.addEventListener("keydown", onKey);
  });
}
