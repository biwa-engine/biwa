import { engine } from "./context";
import { fastForward, isSkipping } from "./skip";

/**
 * イベント (`docs/events.md`)。入力 (キー・ホイール・クリック) とエンジンの知らせ (文字送り・演出の終わり)。
 *
 * ランタイムは入力に意味を付けない。キー・ホイール・クリックをそのまま `sys_timeline_wait_event` で返し、
 * 何をするか (進む・セーブ・文字送りを畳む…) は std が決める。ネイティブの `crates/core/src/event.rs` と同じ取り決め。
 *
 * - 返す値は `[kind, a, b, x, y]` (wasm の multi-value)。
 * - scene の間 (ScenePage を見せた後) に来たイベントは溜め (上限 64)、`wait_event` が `mask` に入るものを古い順に返す。
 */
export const Kind = {
  Timeout: 0,
  KeyDown: 1,
  KeyUp: 2,
  Wheel: 3,
  ClickDown: 4,
  ClickUp: 5,
  Notify: 6,
} as const;

export const Notify = { RevealFinished: 1, SyncFinished: 2 } as const;
export const Target = { None: 0, Ui: 1, CanvasObject: 2 } as const;

type WaitedEvent = [number, number, number, number, number];

const TIMEOUT: WaitedEvent = [Kind.Timeout, 0, 0, 0, 0];
const QUEUE_LIMIT = 64;
/** ピクセルで来るホイール (トラックパッド) の 1 ノッチ。 */
const PIXELS_PER_NOTCH = 100;

const queue: WaitedEvent[] = [];
let waiter: { mask: number; resolve: (e: WaitedEvent) => void } | null = null;
const heldKeys = new Set<number>();
const heldButtons = new Set<number>();
let wheelX = 0;
let wheelY = 0;
const revealing = new Set<number>();
let hadSync = false;

function matches(event: WaitedEvent, mask: number): boolean {
  return (mask & (1 << event[0])) !== 0;
}

function take(mask: number): WaitedEvent | null {
  const index = queue.findIndex((e) => matches(e, mask));
  return index < 0 ? null : queue.splice(index, 1)[0];
}

function push(event: WaitedEvent): void {
  if (!engine().ui.isInScene()) return;
  if (queue.length >= QUEUE_LIMIT) queue.shift();
  queue.push(event);
  if (waiter !== null) {
    const found = take(waiter.mask);
    if (found !== null) {
      const { resolve } = waiter;
      waiter = null;
      resolve(found);
    }
  }
}

/** syscall `sys_timeline_wait_event` の実装。 */
export function waitEvent(timeoutMs: number, mask: number): Promise<WaitedEvent> | WaitedEvent {
  if (isSkipping()) {
    fastForward();
    checkFinished();
    return take(mask) ?? TIMEOUT;
  }
  const found = take(mask);
  if (found !== null) return found;
  if (timeoutMs === 0) return TIMEOUT;
  return new Promise<WaitedEvent>((resolve) => {
    waiter = { mask, resolve };
    if (timeoutMs > 0) {
      // エンジン時計の上で時間切れにする (ポーズ中は進まない)。
      void engine()
        .objects.sleep(timeoutMs)
        .then(() => {
          if (waiter?.resolve === resolve) {
            waiter = null;
            resolve(TIMEOUT);
          }
        });
    }
  });
}

/** syscall `sys_content_reveal_all` の実装。 */
export function revealAll(uiId: number): number {
  const box = engine().ui.messageArea(uiId);
  const was = box?.skip() ?? false;
  checkFinished();
  return was ? 1 : 0;
}

/** syscall `sys_content_is_revealing` の実装。 */
export function isRevealing(uiId: number): number {
  return engine().ui.isRevealing(uiId) ? 1 : 0;
}

/** syscall `sys_timeline_complete_synced` の実装。 */
export function completeSynced(): number {
  const { objects, sound } = engine();
  const canvas = objects.skipSync();
  const audio = sound.mixer.skipSync(objects.clock);
  sound.flush();
  objects.settle();
  checkFinished();
  return canvas || audio ? 1 : 0;
}

/** syscall `sys_timeline_has_synced` の実装。 */
export function hasSynced(): number {
  return engine().objects.anySync() ? 1 : 0;
}

/** MessageArea に出し始めた (`sys_content_flush`)。文字送りが終わったら Notify を出す。 */
export function revealStarted(uiId: number): void {
  revealing.add(uiId);
  checkFinished();
}

/** sync 印の演出を発火した (`sys_timeline_fire`)。 */
export function markSyncStarted(): void {
  if (engine().objects.anySync()) hadSync = true;
}

/** 文字送りと sync の演出が終わったかを見て Notify を出す。Ticker から毎フレーム呼ぶ。 */
export function checkFinished(): void {
  const { ui, objects } = engine();
  for (const id of [...revealing]) {
    if (!ui.isRevealing(id)) {
      revealing.delete(id);
      push([Kind.Notify, Notify.RevealFinished, id, 0, 0]);
    }
  }
  const sync = objects.anySync();
  if (hadSync && !sync) push([Kind.Notify, Notify.SyncFinished, 0, 0, 0]);
  hadSync = sync;
}

// --- ブラウザのイベント ------------------------------------------------------

function onKey(event: KeyboardEvent, down: boolean): void {
  const key = hidOfCode(event.code);
  if (key === null) return;
  // ゲームの間は、ブラウザの既定の動き (スクロール・検索など) を止める。
  if (engine().ui.isInScene()) event.preventDefault();
  if (down) {
    heldKeys.add(key);
    push([Kind.KeyDown, key, event.repeat ? 1 : 0, 0, 0]);
  } else {
    heldKeys.delete(key);
    push([Kind.KeyUp, key, 0, 0, 0]);
  }
}

function onPointer(event: PointerEvent, down: boolean): void {
  const { ui } = engine();
  if (!ui.isInScene()) return;
  if (down) heldButtons.add(event.button);
  else heldButtons.delete(event.button);
  const hit = ui.hitTest(event.clientX, event.clientY);
  let x = 0;
  let y = 0;
  const canvas = ui.sceneCanvasElement();
  if (canvas !== null) {
    const r = canvas.getBoundingClientRect();
    if (r.width > 0 && r.height > 0) {
      x = ((event.clientX - (r.left + r.width / 2)) / r.width) * 100;
      y = (-(event.clientY - (r.top + r.height / 2)) / r.height) * 100;
    }
  }
  const target = hit === null ? Target.None : Target.Ui;
  push([down ? Kind.ClickDown : Kind.ClickUp, event.button | (target << 8), hit ?? 0, x, y]);
}

function onWheel(event: WheelEvent): void {
  // 1 ノッチ (1 行) に正規化する。下・右が正。端数は溜める。
  const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 1 : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? 3 : 1 / PIXELS_PER_NOTCH;
  wheelX += event.deltaX * unit;
  wheelY += event.deltaY * unit;
  const nx = Math.trunc(wheelX);
  const ny = Math.trunc(wheelY);
  wheelX -= nx;
  wheelY -= ny;
  if (nx !== 0 || ny !== 0) push([Kind.Wheel, ny, nx, 0, 0]);
}

function onBlur(): void {
  for (const key of heldKeys) push([Kind.KeyUp, key, 0, 0, 0]);
  heldKeys.clear();
  for (const button of heldButtons) push([Kind.ClickUp, button | (Target.None << 8), 0, 0, 0]);
  heldButtons.clear();
}

/** ブラウザのイベントを受け始める (起動時に 1 度)。 */
export function installInputListeners(host: HTMLElement): void {
  window.addEventListener("keydown", (e) => onKey(e, true));
  window.addEventListener("keyup", (e) => onKey(e, false));
  window.addEventListener("blur", onBlur);
  host.addEventListener("pointerdown", (e) => onPointer(e, true));
  host.addEventListener("pointerup", (e) => onPointer(e, false));
  host.addEventListener("wheel", onWheel, { passive: true });
  host.addEventListener("contextmenu", (e) => {
    if (engine().ui.isInScene()) e.preventDefault();
  });
}

/**
 * W3C `KeyboardEvent.code` から USB HID の Keyboard/Keypad Usage ID。表に無いキーは `null`。
 * ネイティブの `crates/core/src/event.rs` の `hid_of_code` と同じ。
 */
export function hidOfCode(code: string): number | null {
  let m = /^Key([A-Z])$/.exec(code);
  if (m !== null) return 0x04 + (m[1].charCodeAt(0) - 65);
  m = /^Digit([0-9])$/.exec(code);
  if (m !== null) return m[1] === "0" ? 0x27 : 0x1e + Number(m[1]) - 1;
  m = /^F([0-9]{1,2})$/.exec(code);
  if (m !== null && Number(m[1]) >= 1 && Number(m[1]) <= 12) return 0x3a + Number(m[1]) - 1;
  m = /^Numpad([0-9])$/.exec(code);
  if (m !== null) return m[1] === "0" ? 0x62 : 0x59 + Number(m[1]) - 1;
  return NAMED[code] ?? null;
}

const NAMED: Record<string, number> = {
  Enter: 0x28, Escape: 0x29, Backspace: 0x2a, Tab: 0x2b, Space: 0x2c, Minus: 0x2d, Equal: 0x2e,
  BracketLeft: 0x2f, BracketRight: 0x30, Backslash: 0x31, Semicolon: 0x33, Quote: 0x34, Backquote: 0x35,
  Comma: 0x36, Period: 0x37, Slash: 0x38, CapsLock: 0x39, PrintScreen: 0x46, ScrollLock: 0x47, Pause: 0x48,
  Insert: 0x49, Home: 0x4a, PageUp: 0x4b, Delete: 0x4c, End: 0x4d, PageDown: 0x4e, ArrowRight: 0x4f,
  ArrowLeft: 0x50, ArrowDown: 0x51, ArrowUp: 0x52, NumLock: 0x53, NumpadDivide: 0x54, NumpadMultiply: 0x55,
  NumpadSubtract: 0x56, NumpadAdd: 0x57, NumpadEnter: 0x58, NumpadDecimal: 0x63, IntlBackslash: 0x64,
  ContextMenu: 0x65, IntlRo: 0x87, KanaMode: 0x88, IntlYen: 0x89, Convert: 0x8a, NonConvert: 0x8b,
  Lang1: 0x90, Lang2: 0x91, ControlLeft: 0xe0, ShiftLeft: 0xe1, AltLeft: 0xe2, MetaLeft: 0xe3,
  ControlRight: 0xe4, ShiftRight: 0xe5, AltRight: 0xe6, MetaRight: 0xe7,
};
