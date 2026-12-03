// 同じ game.wasm を V8 (node) で動かし、ネイティブのプレイヤー (wasmtime) と比べるためのもの。
//
//   node bench/run-v8.mjs <game.wasm> [--print-text]
//
// エンジン (描画・クリック待ち) は持たない。止まる syscall はすぐ返し、
// 止まらない syscall は捨てる。文字列を取る syscall は `engine/nodejs/src/engine/vm/wasm/worker.ts` と同じく
// 線形メモリの `(ptr, byte_len)` をその場で読む (`--print-text` なら `sys_content_push_text` の文字列を 1 行ずつ出す)。
// 測るのは `biwa-runtime --headless` の統計と同じもの (wasm の実行時間・ホスト呼び出しの間隔)。

import { readFileSync } from "node:fs";

const path = process.argv[2];
if (!path) {
  console.error("usage: node run-v8.mjs <game.wasm> [--print-text]");
  process.exit(2);
}
const printText = process.argv.includes("--print-text");

const stats = { hostCalls: 0, stringsRead: 0, running: 0, maxGap: 0, gapsOver1ms: 0 };
let lastReturn = performance.now();
const traced = (f) => (...args) => {
  const gap = performance.now() - lastReturn;
  stats.hostCalls += 1;
  stats.running += gap;
  if (gap > stats.maxGap) stats.maxGap = gap;
  if (gap > 1) stats.gapsOver1ms += 1;
  const r = f(...args);
  lastReturn = performance.now();
  return r;
};

let memory = null;
let nextId = 1;
let nextHandle = 1;
const handlers = new Map();
const nextSound = { bus: 1, effect: 1, object: 1 };
const ui = { onClick: null, mainScene: null, windowHandle: null, rootScene: null };
const decoder = new TextDecoder();
// 文字列の引数 (線形メモリ上の UTF-8)。
const str = (ptr, len) => {
  stats.stringsRead += 1;
  return decoder.decode(new Uint8Array(memory.buffer, ptr, len));
};

let pendingKeyUp = false;
const engine = {
  sys_content_push_text: (ui, ptr, len) => {
    const text = str(ptr, len);
    if (printText) console.log(JSON.stringify(text));
  },
  sys_content_flush: () => {},
  sys_content_clear: () => {},
  // 入力待ちは、プレイヤーの操作を待つなら Enter を押したことにし、それ以外 (sleep など) はすぐ時間切れにする。
  // (kind, a, b, x, y) の 5 つを返す。Enter は押して離すので、次の待ちには KeyUp を返す。
  sys_timeline_wait_event: (_timeout, mask) => {
    if (mask & (1 << 2) && pendingKeyUp) { pendingKeyUp = false; return [2, 0x28, 0, 0, 0]; }
    if (mask & (1 << 1)) { pendingKeyUp = true; return [1, 0x28, 0, 0, 0]; }
    return [0, 0, 0, 0, 0];
  },
  sys_timeline_complete_synced: () => 0,
  sys_timeline_has_synced: () => 0,
  sys_content_reveal_all: () => 0,
  sys_content_is_revealing: () => 0,
  sys_timeline_set_skip: () => {},
  sys_canvas_object_create: (canvas, ptr, len) => (str(ptr, len), nextId++),
  sys_canvas_object_delete: () => {},
  sys_canvas_clear: () => {},
  sys_canvas_object_add_transition: () => {},
  sys_timeline_fire: () => {},
  sys_ui_create: () => nextId++,
  sys_ui_set_property: () => {},
  sys_ui_set_property_with_string: (id, kind, u, i, f, ptr, len) => { str(ptr, len); },
  sys_ui_push_child: () => {},
  sys_ui_set_handler: (id, kind, f) => {
    const handle = nextHandle++;
    handlers.set(handle, f);
    if (kind === 0) ui.mainScene ??= f;
    if (kind === 1) ui.onClick ??= f;
  },
  sys_ui_set_value: (id, kind, v) => {
    if (kind === 0) ui.windowHandle ??= v;
    if (kind === 1) ui.rootScene ??= v;
  },
  // 音は鳴らさない。id を空間ごとに振るだけ。
  sys_sound_bus_create: () => nextSound.bus++,
  sys_sound_effect_create: () => nextSound.effect++,
  sys_sound_bus_add_effect: () => {},
  sys_sound_bus_attach: () => {},
  sys_sound_output_attach: () => {},
  sys_sound_bus_add_stop_all: () => {},
  sys_sound_bus_delete: () => {},
  sys_sound_bus_add_transition: () => {},
  sys_sound_bus_set_param: () => {},
  sys_sound_effect_add_param: () => {},
  sys_sound_effect_add_transition: () => {},
  sys_sound_effect_set_param: () => {},
  sys_sound_object_create: (ptr, len) => (str(ptr, len), nextSound.object++),
  sys_sound_object_add_start: () => {},
  sys_sound_object_add_stop: () => {},
  sys_sound_object_add_transition: () => {},
  sys_sound_preload: (ptr, len) => { str(ptr, len); },
  // ファイルはメモリの上の Map に置く (プロセスが終われば消える)。戻り値は std の取り決めどおり。
  sys_fs_read: (pathPtr, pathLen, outPtr, outCap) => {
    const data = files.get(str(pathPtr, pathLen));
    if (data === undefined) return -1;
    if (data.length <= outCap) new Uint8Array(memory.buffer).set(data, outPtr);
    return data.length;
  },
  sys_fs_write: (pathPtr, pathLen, dataPtr, dataLen) => {
    files.set(str(pathPtr, pathLen), new Uint8Array(memory.buffer).slice(dataPtr, dataPtr + dataLen));
    return 0;
  },
  sys_fs_remove: (pathPtr, pathLen) => { files.delete(str(pathPtr, pathLen)); return 0; },
  sys_fs_list: (dirPtr, dirLen, outPtr, outCap) => {
    const dir = str(dirPtr, dirLen);
    const prefix = dir === "" ? "" : `${dir}/`;
    const names = new Set();
    for (const key of files.keys()) {
      if (!key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      const slash = rest.indexOf("/");
      names.add(slash < 0 ? rest : `${rest.slice(0, slash)}/`);
    }
    if (dir !== "" && names.size === 0) return -1;
    const data = new TextEncoder().encode([...names].sort().join("\n"));
    if (data.length <= outCap) new Uint8Array(memory.buffer).set(data, outPtr);
    return data.length;
  },
};
const files = new Map();

const tracedEngine = Object.fromEntries(Object.entries(engine).map(([k, f]) => [k, traced(f)]));

const compileStart = performance.now();
const module = await WebAssembly.compile(readFileSync(path));
const compile = performance.now() - compileStart;
const { exports } = await WebAssembly.instantiate(module, {
  "biwa:engine": tracedEngine,
});
memory = exports.memory;

const run = (f, ...args) => {
  lastReturn = performance.now();
  const r = f(...args);
  stats.running += performance.now() - lastReturn;
  return r;
};

const started = performance.now();
run(exports.__biwa_entrypoint);
const game = run(ui.onClick, ui.windowHandle);
run(ui.mainScene, game, ui.rootScene);
const total = performance.now() - started;

if (printText) process.exit(0);
console.log("[v8] the scene finished");
console.log(`  compile          ${compile.toFixed(1)} ms`);
console.log(`  wasm running     ${stats.running.toFixed(1)} ms`);
console.log(`  host calls       ${stats.hostCalls}`);
console.log(`  strings read     ${stats.stringsRead}`);
console.log(`  max gap          ${stats.maxGap.toFixed(3)} ms`);
console.log(`  gaps over 1 ms   ${stats.gapsOver1ms}`);
console.log(`  total            ${total.toFixed(1)} ms`);
