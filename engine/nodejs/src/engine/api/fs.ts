/**
 * FileSystem SubSystem のメインスレッドの側 (`docs/filesystem.md`)。
 *
 * ゲームのファイルは IndexedDB に置く。データベースは `biwa:<ゲームの id>`、ストアは `files`、
 * キーは論理的なパス、値は中身 (`Uint8Array`)。ディレクトリは実体を持たず、パスの `/` で表す。
 *
 * 読みの syscall (`sys_fs_read` / `sys_fs_list`) は、まず全体の長さだけを返し、中身はここに置いておく。
 * Worker は wasm の出力先に収まるときだけ `__biwa_fs_take` で少しずつ受け取る
 * (止まる syscall の返事は SharedArrayBuffer の 64 KiB の JSON なので、base64 で 48 KiB 弱ずつ運ぶ)。
 * 書き込みの中身は Worker が wasm の memory から写し取って送ってくる (構造化複製なので大きさの制限は無い)。
 */

import { engine } from "./context";

/** 戻り値の取り決め (std の `game::runtime::fs` と同じ)。 */
export const FsCode = {
  NotFound: -1,
  Io: -2,
  InvalidPath: -3,
} as const;

/**
 * `__biwa_fs_take` が 1 回で返す最大のバイト数。base64 (4/3 倍) を JSON の文字列 (前後の `"`) にしても
 * 止まる syscall の返事 (`bridge.ts` の `PAYLOAD_CAPACITY` = 64 KiB) に収まる、3 の倍数のうち最大のもの。
 * ちょうど 48 KiB にすると 65536 + 2 バイトになって収まらず、48 KiB を超えるファイルが読めなかった。
 */
export const FS_CHUNK = 48 * 1024 - 3;

const MAX_SEGMENT = 64;
const MAX_DEPTH = 4;
const STORE = "files";

/** 読みの結果。中身があれば `__biwa_fs_take` のために `pending` に置く。 */
export interface FsReadReply {
  /** 0 以上なら全体のバイト長、負なら失敗のコード。 */
  len: number;
}

/** 開いたデータベース (ゲームの id ごと)。 */
const databases = new Map<string, Promise<IDBDatabase>>();
/** 最後に読んだ中身 (`__biwa_fs_take` で Worker に渡す)。 */
let pending: Uint8Array = new Uint8Array(0);
let persistRequested = false;

/** パスの 1 つの部分として使えるか (`[A-Za-z0-9._-]` の 1〜64 文字で、`.` と `..` ではない)。 */
function validSegment(s: string): boolean {
  return (
    s.length > 0 &&
    s.length <= MAX_SEGMENT &&
    s !== "." &&
    s !== ".." &&
    /^[A-Za-z0-9._-]+$/.test(s)
  );
}

/** パスが規則に合うか。`allowRoot` なら `""` (置き場所の直下) も許す。 */
export function validPath(path: string, allowRoot: boolean): boolean {
  if (path === "") return allowRoot;
  const segments = path.split("/");
  return segments.length <= MAX_DEPTH && segments.every(validSegment);
}

function open(): Promise<IDBDatabase> {
  const name = `biwa:${engine().gameId}`;
  const opened = databases.get(name);
  if (opened !== undefined) return opened;
  if (!persistRequested) {
    persistRequested = true;
    // ブラウザが容量の都合で消さないよう頼む。断られても使える (消されうるだけ)。
    void navigator.storage?.persist?.().catch(() => false);
  }
  const database = new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open(name, 1);
    request.onupgradeneeded = () => {
      request.result.createObjectStore(STORE);
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () =>
      reject(request.error ?? new Error(`failed to open IndexedDB ${name}`));
  });
  databases.set(name, database);
  // 開けなかったら次の呼び出しで開き直す。
  database.catch(() => {
    databases.delete(name);
  });
  return database;
}

function run<T>(
  mode: IDBTransactionMode,
  op: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  return open().then(
    (db) =>
      new Promise<T>((resolve, reject) => {
        const tx = db.transaction(STORE, mode);
        const request = op(tx.objectStore(STORE));
        // 書き込みは transaction が終わってから成功とする (書けたことが確かになってから返す)。
        tx.oncomplete = () => resolve(request.result);
        tx.onerror = () =>
          reject(
            tx.error ??
              request.error ??
              new Error("IndexedDB transaction failed"),
          );
        tx.onabort = () =>
          reject(tx.error ?? new Error("IndexedDB transaction aborted"));
      }),
  );
}

function hold(bytes: Uint8Array): FsReadReply {
  pending = bytes;
  return { len: bytes.length };
}

export async function fsRead(path: string): Promise<FsReadReply> {
  if (!validPath(path, false)) return { len: FsCode.InvalidPath };
  try {
    const value = await run(
      "readonly",
      (store) => store.get(path) as IDBRequest<Uint8Array | undefined>,
    );
    if (value === undefined) return { len: FsCode.NotFound };
    return hold(new Uint8Array(value));
  } catch (e) {
    console.error(`[biwa] failed to read ${path}:`, e);
    return { len: FsCode.Io };
  }
}

export async function fsWrite(path: string, data: Uint8Array): Promise<number> {
  if (!validPath(path, false)) return FsCode.InvalidPath;
  try {
    await run("readwrite", (store) => store.put(data, path));
    return 0;
  } catch (e) {
    console.error(`[biwa] failed to write ${path}:`, e);
    return FsCode.Io;
  }
}

export async function fsRemove(path: string): Promise<number> {
  if (!validPath(path, false)) return FsCode.InvalidPath;
  try {
    await run("readwrite", (store) => store.delete(path));
    return 0;
  } catch (e) {
    console.error(`[biwa] failed to remove ${path}:`, e);
    return FsCode.Io;
  }
}

/** 直下の名前を名前順に `\n` で区切って返す。ディレクトリは末尾に `/`。 */
export async function fsList(dir: string): Promise<FsReadReply> {
  if (!validPath(dir, true)) return { len: FsCode.InvalidPath };
  try {
    const keys = await run("readonly", (store) => store.getAllKeys());
    const prefix = dir === "" ? "" : `${dir}/`;
    const names = new Set<string>();
    for (const key of keys) {
      if (typeof key !== "string" || !key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      const slash = rest.indexOf("/");
      names.add(slash < 0 ? rest : `${rest.slice(0, slash)}/`);
    }
    // ファイルが 1 つも無いディレクトリは存在しない (ディレクトリは実体を持たない)。
    if (dir !== "" && names.size === 0) return { len: FsCode.NotFound };
    const sorted = [...names].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    return hold(new TextEncoder().encode(sorted.join("\n")));
  } catch (e) {
    console.error(`[biwa] failed to list ${dir}:`, e);
    return { len: FsCode.Io };
  }
}

/** 最後に読んだ中身の `offset` から最大 `FS_CHUNK` バイトを base64 で返す。 */
export function fsTake(offset: number): string {
  const chunk = pending.subarray(offset, offset + FS_CHUNK);
  let binary = "";
  for (let i = 0; i < chunk.length; i++)
    binary += String.fromCharCode(chunk[i]);
  return btoa(binary);
}
