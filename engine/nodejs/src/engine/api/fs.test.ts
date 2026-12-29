// FileSystem SubSystem の Web の経路 (`docs/filesystem.md`) の検査。
//
// - `api/fs.ts`: メインスレッドの IndexedDB への読み書き (ここでは fake-indexeddb を使う)
// - `vm/wasm/fsBridge.ts`: Worker の側。wasm の memory との受け渡しと、48 KiB ずつの受け取り
//
// 実物では Worker が `Atomics.wait` でメインスレッドの返事を待つ。ここでは、先に await しておいた
// メインスレッドの返事を、同期の `call` として Worker の側に渡す。

import "fake-indexeddb/auto";
import { beforeEach, describe, expect, it } from "vitest";

import { setEngineContext, type EngineContext } from "./context";
import {
  FS_CHUNK,
  FsCode,
  fsList,
  fsRead,
  fsRemove,
  fsTake,
  fsWrite,
  validPath,
} from "./fs";
import { fsSyscall } from "../vm/wasm/fsBridge";
import { FS_TAKE } from "../vm/wasm/contract";
import { PAYLOAD_CAPACITY } from "../vm/wasm/bridge";

let gameCounter = 0;

beforeEach(() => {
  // テストごとに別のゲーム (= 別の IndexedDB のデータベース) にする。
  gameCounter += 1;
  setEngineContext({
    gameId: `fstest-${gameCounter}`,
  } as unknown as EngineContext);
});

const decode = (bytes: Uint8Array): string => new TextDecoder().decode(bytes);

/** `fsTake` で受け取った中身を全部つなげる (Worker がすることと同じ)。 */
function takeAll(len: number): Uint8Array {
  const out = new Uint8Array(len);
  let offset = 0;
  while (offset < len) {
    const binary = atob(fsTake(offset));
    if (binary.length === 0) break;
    for (let i = 0; i < binary.length; i++)
      out[offset + i] = binary.charCodeAt(i);
    offset += binary.length;
  }
  return out;
}

describe("api/fs (main thread, IndexedDB)", () => {
  it("writes, reads, replaces and removes files", async () => {
    expect(await fsRead("save/slot1.dat")).toEqual({ len: FsCode.NotFound });
    expect(
      await fsWrite("save/slot1.dat", new TextEncoder().encode("hello")),
    ).toBe(0);
    const first = await fsRead("save/slot1.dat");
    expect(first.len).toBe(5);
    expect(decode(takeAll(first.len))).toBe("hello");

    expect(
      await fsWrite("save/slot1.dat", new TextEncoder().encode("こんにちは")),
    ).toBe(0);
    const second = await fsRead("save/slot1.dat");
    expect(decode(takeAll(second.len))).toBe("こんにちは");

    expect(await fsRemove("save/slot1.dat")).toBe(0);
    // 無いものを消すのも成功。
    expect(await fsRemove("save/slot1.dat")).toBe(0);
    expect(await fsRead("save/slot1.dat")).toEqual({ len: FsCode.NotFound });
  });

  it("lists the names directly under a directory, directories with a trailing slash", async () => {
    await fsWrite("save/slot2.dat", new Uint8Array([1]));
    await fsWrite("save/slot1.dat", new Uint8Array([1]));
    await fsWrite("config.dat", new Uint8Array([1]));
    await fsWrite("save/old/slot0.dat", new Uint8Array([1]));

    const root = await fsList("");
    expect(decode(takeAll(root.len))).toBe("config.dat\nsave/");
    const save = await fsList("save");
    expect(decode(takeAll(save.len))).toBe("old/\nslot1.dat\nslot2.dat");
    // ファイルが 1 つも無いディレクトリは無い。
    expect(await fsList("missing")).toEqual({ len: FsCode.NotFound });
  });

  it("rejects paths outside the rules", async () => {
    for (const bad of [
      "",
      "..",
      "a/../b",
      "/abs",
      "a//b",
      "a/",
      "with space",
      "a\\b",
      "é",
      "a/b/c/d/e",
      "x".repeat(65),
    ]) {
      expect(validPath(bad, false), bad).toBe(false);
      expect(await fsWrite(bad, new Uint8Array()), bad).toBe(
        FsCode.InvalidPath,
      );
    }
    expect(validPath("", true)).toBe(true);
    expect(validPath("a/b/c/d", false)).toBe(true);
    expect(validPath("x".repeat(64), false)).toBe(true);
    expect(await fsRead("../escape.dat")).toEqual({ len: FsCode.InvalidPath });
    expect(await fsList("a b")).toEqual({ len: FsCode.InvalidPath });
  });

  it("keeps games apart (one database per game id)", async () => {
    await fsWrite("shared.dat", new Uint8Array([1, 2, 3]));
    setEngineContext({ gameId: "another-game" } as unknown as EngineContext);
    expect(await fsRead("shared.dat")).toEqual({ len: FsCode.NotFound });
  });
});

describe("vm/wasm/fsBridge (Worker, wasm memory)", () => {
  const memory = new Uint8Array(1 << 20);
  const putString = (ptr: number, s: string): number => {
    const bytes = new TextEncoder().encode(s);
    memory.set(bytes, ptr);
    return bytes.length;
  };

  /** 先に await したメインスレッドの返事を、同期の `call` として返す。`FS_TAKE` は本物を呼ぶ。 */
  function channelReplying(reply: unknown): {
    call: (name: string, args: unknown[]) => unknown;
  } {
    return {
      call: (name, args) =>
        name === FS_TAKE ? fsTake(args[0] as number) : reply,
    };
  }

  type Read = (
    pathPtr: number,
    pathLen: number,
    outPtr: number,
    outCap: number,
  ) => number;

  it("copies a file larger than the reply buffer into memory in chunks", async () => {
    const big = new Uint8Array(150_000).map((_, i) => i % 251);
    expect(await fsWrite("save/big.dat", big)).toBe(0);
    const pathLen = putString(0, "save/big.dat");

    // 出力先が小さければ、長さだけを返して何も書かない。
    memory.fill(0, 4096, 4096 + 200_000);
    const small = fsSyscall(
      "sys_fs_read",
      channelReplying(await fsRead("save/big.dat")),
      () => memory,
    ) as Read;
    expect(small(0, pathLen, 4096, 1000)).toBe(150_000);
    expect(memory[4096 + 1]).toBe(0);

    const read = fsSyscall(
      "sys_fs_read",
      channelReplying(await fsRead("save/big.dat")),
      () => memory,
    ) as Read;
    expect(read(0, pathLen, 4096, 200_000)).toBe(150_000);
    // 1 回で運ぶ量の境と 64 KiB の境をまたいでも合っている。
    expect(FS_CHUNK).toBeLessThan(65_536);
    for (const i of [0, FS_CHUNK - 1, FS_CHUNK, 65_536, 149_999]) {
      expect(memory[4096 + i], `byte ${i}`).toBe(i % 251);
    }
    expect(memory.subarray(4096, 4096 + 150_000)).toEqual(big);
  });

  it("fits one take into the reply of a blocking syscall", async () => {
    // 返事は JSON の文字列として SharedArrayBuffer に書かれる (`bridge.ts` の `completeCall`)。
    await fsWrite("save/full.dat", new Uint8Array(FS_CHUNK * 2).fill(255));
    await fsRead("save/full.dat");
    const reply = new TextEncoder().encode(JSON.stringify(fsTake(0)));
    expect(reply.length).toBeLessThanOrEqual(PAYLOAD_CAPACITY);
    expect(atob(fsTake(0)).length).toBe(FS_CHUNK);
  });

  it("returns error codes without touching memory", async () => {
    const pathLen = putString(0, "missing.dat");
    const read = fsSyscall(
      "sys_fs_read",
      channelReplying(await fsRead("missing.dat")),
      () => memory,
    ) as Read;
    expect(read(0, pathLen, 4096, 1000)).toBe(FsCode.NotFound);
  });

  it("lists through memory like a read", async () => {
    await fsWrite("save/a.dat", new Uint8Array([1]));
    await fsWrite("save/b.dat", new Uint8Array([1]));
    const dirLen = putString(0, "save");
    const list = fsSyscall(
      "sys_fs_list",
      channelReplying(await fsList("save")),
      () => memory,
    ) as Read;
    const len = list(0, dirLen, 8192, 1000);
    expect(decode(memory.slice(8192, 8192 + len))).toBe("a.dat\nb.dat");
  });

  it("copies the bytes to write out of memory and sends the decoded path", () => {
    const sent: unknown[][] = [];
    const channel = {
      call: (name: string, args: unknown[]) => {
        sent.push([name, ...args]);
        return 0;
      },
    };
    const pathLen = putString(0, "save/slot1.dat");
    memory.set([9, 8, 7], 300_000);
    const write = fsSyscall("sys_fs_write", channel, () => memory) as Read;
    expect(write(0, pathLen, 300_000, 3)).toBe(0);
    // 送った後で memory が変わっても、送った中身は変わらない (写し取っている)。
    memory[300_000] = 0;
    expect(sent).toEqual([
      ["sys_fs_write", "save/slot1.dat", new Uint8Array([9, 8, 7])],
    ]);

    const remove = fsSyscall("sys_fs_remove", channel, () => memory) as (
      p: number,
      l: number,
    ) => number;
    expect(remove(0, pathLen)).toBe(0);
    expect(sent[1]).toEqual(["sys_fs_remove", "save/slot1.dat"]);
  });
});
