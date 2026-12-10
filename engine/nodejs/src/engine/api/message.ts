import { engine } from "./context";
import { parseFontStack } from "../ui/fonts";
import { revealStarted } from "./event";
import { isSkipping } from "./skip";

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
  font: string,
): void {
  engine()
    .ui.messageArea(uiId)
    ?.push({ text, speed, sizeUnit, sizeValue, weight, r, g, b, a, font: parseFontStack(font) });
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
  // 文字送りが終わったら (何も無くてすぐ終わっても) Notify を出す。
  revealStarted(uiId);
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
