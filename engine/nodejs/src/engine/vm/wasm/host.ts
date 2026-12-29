/**
 * メインスレッド側の kernel。wasm から届いた syscall をエンジンの API (`api/*`) に流す。
 *
 * scene の中断は Worker のブロック (`Atomics.wait`) で起きる。
 */

import { setSkip } from "../../api/skip";
import { completeSynced, hasSynced, isRevealing, revealAll, waitEvent } from "../../api/event";
import {
  clearMessage,
  flushMessage,
  pushMessageText,
} from "../../api/message";
import {
  addCanvasTransition,
  addGroupTransition,
  attachAnimation,
  clearCanvas,
  createFigure,
  figurePath,
  figureStyle,
  createNodeMask,
  createEffect,
  createExpression,
  createShaderEffect,
  createMeshEffect,
  createShatterEffect,
  addShatterPoint,
  createParticles,
  createText,
  setText,
  createVideo,
  videoAddStart,
  videoAddStop,
  createGroup,
  createMask,
  createObject,
  deleteEffect,
  deleteObject,
  detachAnimation,
  freezeCanvas,
  freezeGroup,
  pushExpression,
  setBlend,
  setOverflow,
  setParam,
  startTransitions,
} from "../../api/object";
import {
  createUiElement,
  pushUiChild,
  deleteUi,
  setUiProperty,
  setUiState,
} from "../../api/ui";
import {
  soundAddStart,
  soundAddStop,
  soundAddTransition,
  soundBusAddEffect,
  soundEffectCreate,
  soundBusAddStopAll,
  soundBusAddTransition,
  soundBusAttach,
  soundBusCreate,
  soundBusDelete,
  soundBusSetParam,
  soundCreate,
  soundEffectAddParam,
  soundEffectAddTransition,
  soundEffectSetParam,
  soundOutputAttach,
  soundPreload,
} from "../../api/sound";
import { fsList, fsRead, fsRemove, fsTake, fsWrite } from "../../api/fs";
import {
  completeCall,
  createChannelBuffer,
  failCall,
  type WorkerMessage,
} from "./bridge";
import { UiContractError } from "../../ui/UIObjects";
import { FS_TAKE } from "./contract";
import type { StartMessage } from "./worker";

/**
 * syscall の実装。
 *
 * ブロッキング syscall は Promise を返してよい。解決するまで wasm は止まったままで、
 * その間もこのスレッドは描画とイベント処理を続ける。
 */
type SyscallHandler = (...args: never[]) => unknown;

/**
 * syscall 名から実装への対応表。
 *
 * どれをブロッキングにするかは `contract.ts` が決めている。
 * ここにあるのは中身だけである。
 *
 * `sys_canvas_object_create` の先頭の `id` は Worker が採ったものである
 * (`alloc`。メインスレッドと往復せずに戻り値を返すため)。
 */
function createHandlers(): Record<string, SyscallHandler> {
  return {
    sys_message_push_text: (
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
    ) =>
      pushMessageText(
        uiId,
        text,
        speed,
        sizeUnit,
        sizeValue,
        weight,
        r,
        g,
        b,
        a,
        font,
      ),

    sys_message_flush: (uiId: number) => flushMessage(uiId),

    sys_message_clear: (uiId: number) => clearMessage(uiId),

    sys_timeline_wait_event: (timeoutMs: number, mask: number) => waitEvent(timeoutMs, mask),
    sys_timeline_complete_synced: () => completeSynced(),
    sys_timeline_has_synced: () => hasSynced(),
    sys_message_reveal_all: (uiId: number) => revealAll(uiId),
    sys_message_is_revealing: (uiId: number) => isRevealing(uiId),
    sys_timeline_set_skip: (on: number) => setSkip(on !== 0),

    sys_canvas_object_create: (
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
    ) => createObject(id, canvasId, path, parent, zIndex, x, y, w, h, alpha, theta, units, fit, reference),
    sys_canvas_figure_create: (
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
    ) => createFigure(id, canvasId, parent, zIndex, x, y, units, halfW, halfH, sizeUnits, primitive, reference),
    sys_canvas_figure_path: (id: number, op: number, a: number, b: number, c: number, d: number, e: number, f: number, units: number) =>
      figurePath(id, op, a, b, c, d, e, f, units),
    sys_canvas_figure_style: (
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
    ) => figureStyle(id, fill, strokeWidth, strokeUnit, cap, join, miterLimit, corner, cornerUnit, softness, softnessUnit),
    sys_canvas_mask_node_create: (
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
    ) => createNodeMask(id, object, source, mode, invert, keyRgb, keyA, colorRange, alphaRange, colorSoftness, alphaSoftness),
    sys_canvas_group_create: (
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
    ) => createGroup(id, canvasId, parent, zIndex, x, y, w, h, alpha, theta, units, reference),
    sys_canvas_mask_create: (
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
    ) => createMask(id, object, path, kind, invert, x, y, w, h, theta, units, fit),
    sys_canvas_object_set_blend: (id: number, blend: number) => setBlend(id, blend),
    sys_canvas_object_set_overflow: (id: number, clip: number) => setOverflow(id, clip),
    sys_canvas_param_set: (id: number, param: number, value: number) => setParam(id, param, value),
    sys_canvas_effect_create: (id: number, object: number, kind: number, p0: number, p1: number, p2: number, p3: number) =>
      createEffect(id, object, kind, p0, p1, p2, p3),
    sys_canvas_effect_shader_create: (id: number, object: number, expr: number) => createShaderEffect(id, object, expr),
    sys_canvas_effect_mesh_create: (id: number, object: number, expr: number, cols: number, rows: number, mw: number, mh: number) =>
      createMeshEffect(id, object, expr, cols, rows, mw, mh),
    sys_canvas_effect_shatter_create: (
      id: number,
      object: number,
      expr: number,
      kind: number,
      a: number,
      b: number,
      seed: number,
      mw: number,
      mh: number,
    ) => createShatterEffect(id, object, expr, kind, a, b, seed, mw, mh),
    sys_canvas_text_create: (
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
    ) => createText(id, canvasId, parent, text, zIndex, x, y, units, size, weight, rgb, font, maxWidth, align, reference),
    sys_canvas_text_set: (id: number, text: string) => setText(id, text),
    sys_canvas_video_create: (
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
    ) => createVideo(id, canvasId, parent, path, zIndex, x, y, w, h, alpha, units, fit, reference),
    sys_canvas_video_add_start: (id: number, after: number, offset: number, repeat: number) =>
      videoAddStart(id, after, offset, repeat),
    sys_canvas_video_add_stop: (id: number, after: number) => videoAddStop(id, after),
    sys_canvas_effect_shatter_point: (effect: number, polygon: number, x: number, y: number) =>
      addShatterPoint(effect, polygon, x, y),
    sys_canvas_particles_create: (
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
    ) => createParticles(id, canvasId, parent, source, zIndex, x, y, units, expr, interval, lifetime, emitFor, height),
    sys_canvas_effect_delete: (id: number) => deleteEffect(id),
    sys_canvas_group_transition_freeze: (id: number) => freezeGroup(id),
    sys_canvas_group_transition_add: (id: number, kind: number, rule: string, param: number, duration: number) =>
      addGroupTransition(id, kind, rule, param, duration),
    sys_canvas_object_delete: (id: number, after: number) => deleteObject(id, after),
    sys_canvas_clear: (canvasId: number) => clearCanvas(canvasId),
    sys_canvas_animation_create_expression: (expr: number) => createExpression(expr),
    sys_canvas_animation_push_expression: (expr: number, op: number, value: number) =>
      pushExpression(expr, op, value),
    sys_canvas_animation_attach: (
      handle: number,
      id: number,
      param: number,
      composite: number,
      expr: number,
      after: number,
      duration: number,
      flags: number,
    ) => attachAnimation(handle, id, param, composite, expr, after, duration, flags),
    sys_canvas_animation_detach: (handle: number) => detachAnimation(handle),
    sys_canvas_transition_freeze: (canvasId: number) => freezeCanvas(canvasId),
    sys_canvas_transition_add: (canvasId: number, kind: number, rule: string, param: number, duration: number) =>
      addCanvasTransition(canvasId, kind, rule, param, duration),
    sys_timeline_fire: (sync: number) => startTransitions(sync),



    // ファイル (`api/fs.ts`)。Worker が wasm の memory との受け渡しをする (`worker.ts` の `fsSyscall`)。
    // 読みは全体の長さだけを返し、中身は `__biwa_fs_take` で分けて渡す。
    sys_fs_read: (path: string) => fsRead(path),
    sys_fs_list: (dir: string) => fsList(dir),
    sys_fs_write: (path: string, data: Uint8Array) => fsWrite(path, data),
    sys_fs_remove: (path: string) => fsRemove(path),
    [FS_TAKE]: (offset: number) => fsTake(offset),

    // 音。`alloc` のものは先頭が Worker の採った id (`ALLOC_SPACE` の空間ごと)。
    sys_sound_bus_create: (bus: number) => soundBusCreate(bus),
    sys_sound_effect_create: (effect: number, kind: number, cfg1: number, cfg2: number) =>
      soundEffectCreate(effect, kind, cfg1, cfg2),
    sys_sound_bus_add_effect: (bus: number, effect: number) => soundBusAddEffect(bus, effect),
    sys_sound_bus_attach: (bus: number, parent: number) => soundBusAttach(bus, parent),
    sys_sound_output_attach: (bus: number) => soundOutputAttach(bus),
    sys_sound_bus_add_stop_all: (bus: number, after: number) => soundBusAddStopAll(bus, after),
    sys_sound_bus_delete: (bus: number, after: number) => soundBusDelete(bus, after),
    sys_sound_bus_add_transition: (
      bus: number,
      param: number,
      kind: number,
      value: number,
      after: number,
      duration: number,
    ) => soundBusAddTransition(bus, param, kind, value, after, duration),
    sys_sound_bus_set_param: (bus: number, param: number, value: number) => soundBusSetParam(bus, param, value),
    sys_sound_effect_add_param: (
      effect: number,
      param: number,
      i1: number,
      i2: number,
      f1: number,
      f2: number,
      f3: number,
    ) => soundEffectAddParam(effect, param, i1, i2, f1, f2, f3),
    sys_sound_effect_add_transition: (
      effect: number,
      param: number,
      index: number,
      kind: number,
      value: number,
      after: number,
      duration: number,
    ) => soundEffectAddTransition(effect, param, index, kind, value, after, duration),
    sys_sound_effect_set_param: (effect: number, param: number, index: number, value: number) =>
      soundEffectSetParam(effect, param, index, value),
    sys_sound_object_create: (
      id: number,
      path: string,
      bus: number,
      volumeDb: number,
      x: number,
      y: number,
      loopStartMs: number,
      loopEndMs: number,
      normalize: number,
    ) => soundCreate(id, path, bus, volumeDb, x, y, loopStartMs, loopEndMs, normalize),
    sys_sound_object_add_start: (id: number, after: number, offsetMs: number, repeat: number) =>
      soundAddStart(id, after, offsetMs, repeat),
    sys_sound_object_add_stop: (id: number, after: number) => soundAddStop(id, after),
    sys_sound_object_add_transition: (
      id: number,
      param: number,
      kind: number,
      value: number,
      after: number,
      duration: number,
    ) => soundAddTransition(id, param, kind, value, after, duration),
    sys_sound_preload: (path: string) => soundPreload(path),

    sys_ui_create: (id: number, kind: number) => createUiElement(id, kind),

    sys_ui_set_property: (
      id: number,
      state: number,
      kind: number,
      valU1: number | string,
      valU2: number,
      valU3: number,
      valU4: number,
      valI1: number,
      valI2: number,
      valF: number,
    ) => setUiProperty(id, state, kind, valU1, valU2, valU3, valU4, valI1, valI2, valF),

    sys_ui_set_state: (id: number, state: number, on: number) => setUiState(id, state, on),

    sys_ui_push_child: (parent: number, child: number) =>
      pushUiChild(parent, child),

    sys_ui_delete: (id: number) => deleteUi(id),

  };
}

/**
 * wasm の生成物を Worker で走らせ、終わるまで待つ。
 *
 * Worker は `fn main()` (`__biwa_entrypoint`) を呼ぶ。std の `Window::show()` がイベントを待ち続け、
 * UI のハンドラも scene もその中で走る。返る Promise は `main` が返ったときに解決する。
 */
export function runWasm(url: string): Promise<void> {
  // 要るのは `SharedArrayBuffer` そのものなので、`crossOriginIsolated` ではなくこちらを見る。
  // ブラウザは cross-origin isolated でないページから `SharedArrayBuffer` を隠すので、
  // ふつうは同じ判定になる。違うのはデスクトップ版の WebView で、
  // Linux (WebKitGTK) ではプレイヤーの独自スキーム (`biwa://`) が isolated と見なされないまま、
  // プレイヤーが有効にした `SharedArrayBuffer` は使える (`engine/desktop-tauri`)。
  if (typeof SharedArrayBuffer === "undefined") {
    return Promise.reject(
      new Error(
        "[biwa] SharedArrayBuffer is unavailable (the page is not cross-origin isolated), " +
        "so the wasm runtime cannot block on syscalls. " +
        "The server must send `Cross-Origin-Opener-Policy: same-origin` and " +
        "`Cross-Origin-Embedder-Policy: require-corp`.",
      ),
    );
  }

  const handlers = createHandlers();
  const buffer = createChannelBuffer();
  const worker = new Worker(new URL("./worker.ts", import.meta.url), {
    type: "module",
    name: "biwa-vm",
  });

  return new Promise<void>((resolve, reject) => {
    const finish = (done: () => void): void => {
      worker.terminate();
      done();
    };

    worker.addEventListener("message", (event: MessageEvent<WorkerMessage>) => {
      const message = event.data;

      switch (message.kind) {
        case "syscalls":
          // 止まらない syscall のまとまり。1 通で来るので、
          // この間にフレームが挟まることはない。
          for (const call of message.calls) {
            const fatal = dispatch(handlers, call.name, call.args);
            if (fatal !== null) {
              finish(() => reject(fatal));
              return;
            }
          }
          return;
        case "syscall":
          void serve(buffer, handlers, message.name, message.args);
          return;
        case "ready":
          return;
        case "exit":
          finish(resolve);
          return;
        case "error":
          finish(() => reject(new Error(message.message)));
          return;
      }
    });

    // Worker 自体が壊れた場合 (読み込み失敗など)。
    worker.addEventListener("error", (event: ErrorEvent) => {
      finish(() =>
        reject(new Error(`[biwa] the wasm worker failed: ${event.message}`)),
      );
    });

    const start: StartMessage = { kind: "start", url, buffer };
    worker.postMessage(start);
  });
}

/**
 * 止まらない syscall を 1 つ処理する。
 *
 * 呼び出し元は既に返っているので、失敗しても伝える先が無い。ログに出す。
 * ただし続けてもゲームとして成り立たない誤り (`UiContractError`) は返し、
 * 呼んだ側が実行を失敗させる。
 */
function dispatch(
  handlers: Record<string, SyscallHandler>,
  name: string,
  args: unknown[],
): Error | null {
  const handler = handlers[name];
  if (handler === undefined) {
    console.error(`[biwa] unknown syscall: ${name}`);
    return null;
  }

  try {
    (handler as (...a: unknown[]) => unknown)(...args);
  } catch (e) {
    if (e instanceof UiContractError) {
      return e;
    }
    console.error(`[biwa] syscall \`${name}\` failed:`, e);
  }
  return null;
}

/**
 * ブロッキング syscall を 1 つ処理する。
 *
 * 結果を共有バッファに書いて Worker を起こすところまでが仕事である。
 * 起こし忘れると wasm は永久に止まるので、失敗も必ず書き戻す。
 */
async function serve(
  buffer: SharedArrayBuffer,
  handlers: Record<string, SyscallHandler>,
  name: string,
  args: unknown[],
): Promise<void> {
  const handler = handlers[name];

  if (handler === undefined) {
    failCall(buffer, `[biwa] unknown syscall: ${name}`);
    return;
  }

  try {
    const result = await (handler as (...a: unknown[]) => unknown)(...args);
    completeCall(buffer, result);
  } catch (e) {
    failCall(buffer, e instanceof Error ? e.message : String(e));
  }
}
