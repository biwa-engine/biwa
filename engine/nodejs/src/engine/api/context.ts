import type { CanvasObjects } from "../canvas/CanvasObjects";
import type { Renderer } from "../Renderer";
import type { SoundEngine } from "../sound/SoundEngine";
import type { UIObjects } from "../ui/UIObjects";

/**
 * syscall の実装が触るエンジンの実体。
 *
 * 生成されたゲームコードは std 経由でしかエンジンに触れず、
 * std の native 実装も syscall の実装もエンジンを引数で受け取らない。
 * そのため、起動時に一度だけ登録したこのコンテキストを参照する。
 */
export interface EngineContext {
  renderer: Renderer;
  /** canvas に置かれたオブジェクトと、その遷移。 */
  objects: CanvasObjects;
  /** 音のミキサーと出力 (`docs/sound.md`)。時計は `objects` と同じものを使う。 */
  sound: SoundEngine;
  /**
   * UI Element のツリー (`docs/ui-api.md`)。
   *
   * Content API の出力先 (`MessageArea` が持つ Message Window) もここから引く。
   */
  ui: UIObjects;
  /** 入力を受け取る要素 (クリック待ちの対象) */
  host: HTMLElement;
  /** ゲームの id (パッケージ名)。ゲームのファイルの置き場所 (IndexedDB の名前) に使う (`api/fs.ts`)。 */
  gameId: string;
}

let current: EngineContext | null = null;

export function setEngineContext(ctx: EngineContext): void {
  current = ctx;
}

export function engine(): EngineContext {
  if (current === null) {
    throw new Error(
      "[biwa] engine is not initialized: setEngineContext() must be called before the game runs",
    );
  }
  return current;
}
