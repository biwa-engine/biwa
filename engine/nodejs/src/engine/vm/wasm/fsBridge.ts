/**
 * Worker の側のファイルの syscall (`contract.ts` の `FS_SYSCALLS`)。
 *
 * wasm の memory とメインスレッド (`api/fs.ts`) の間で中身を受け渡す。`worker.ts` から使う。
 * 副作用の無いモジュールに分けてあるのは、node で検査できるようにするためである。
 */

import type { SyscallChannel } from "./bridge";
import { FS_TAKE } from "./contract";

/**
 * ファイルの syscall (`contract.ts` の `FS_SYSCALLS`)。wasm の memory と中身を受け渡す。
 *
 * 読みはメインスレッドから全体の長さだけを受け取り、`out_cap` に収まるときだけ `FS_TAKE` で中身を分けて受け取る。
 * 収まらなければ長さだけを返す (std が出力先を広げて呼び直す)。
 */
export function fsSyscall(
  name: string,
  channel: Pick<SyscallChannel, "call">,
  memory: () => Uint8Array,
): WebAssembly.ImportValue {
  const decoder = new TextDecoder();
  const text = (ptr: number, len: number): string =>
    decoder.decode(memory().subarray(ptr, ptr + len));
  const read = (
    pathPtr: number,
    pathLen: number,
    outPtr: number,
    outCap: number,
  ): number => {
    const path = text(pathPtr, pathLen);
    const reply = channel.call(name, [path]) as { len: number };
    const len = reply.len;
    if (len < 0 || len > outCap) return len;
    let offset = 0;
    while (offset < len) {
      const binary = atob(channel.call(FS_TAKE, [offset]) as string);
      // `memory()` は呼ぶたびに作り直す (call の間に memory が伸びることは無いが、念のため)。
      const out = memory();
      for (let i = 0; i < binary.length; i++)
        out[outPtr + offset + i] = binary.charCodeAt(i);
      if (binary.length === 0) break;
      offset += binary.length;
    }
    return len;
  };
  switch (name) {
    case "sys_fs_read":
    case "sys_fs_list":
      return read as WebAssembly.ImportValue;
    case "sys_fs_write":
      return ((
        pathPtr: number,
        pathLen: number,
        dataPtr: number,
        dataLen: number,
      ): number =>
        channel.call(name, [
          text(pathPtr, pathLen),
          // 写し取る (memory の view をそのまま送ると、送った後に中身が変わりうる)。
          memory().slice(dataPtr, dataPtr + dataLen),
        ]) as number) as WebAssembly.ImportValue;
    case "sys_fs_remove":
      return ((pathPtr: number, pathLen: number): number =>
        channel.call(name, [
          text(pathPtr, pathLen),
        ]) as number) as WebAssembly.ImportValue;
    default:
      throw new Error(`[biwa] unknown file syscall \`${name}\``);
  }
}
