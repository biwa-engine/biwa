import { afterEach, describe, expect, it, vi } from "vitest";
import { SyscallChannel, completeCall, createChannelBuffer, failCall } from "./bridge";

describe("SyscallChannel.call", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  // ブラウザ (Chrome・Firefox) の TextDecoder は、SharedArrayBuffer の上の view を渡すと例外を投げる。
  // Node.js は受け付けるので、ブラウザと同じに振る舞わせて確かめる。
  function rejectSharedViews(): void {
    const original = TextDecoder.prototype.decode;
    vi.spyOn(TextDecoder.prototype, "decode").mockImplementation(function (
      this: TextDecoder,
      input?: AllowSharedBufferSource,
      options?: TextDecodeOptions,
    ) {
      if (input !== undefined && ArrayBuffer.isView(input) && input.buffer instanceof SharedArrayBuffer) {
        throw new TypeError("The provided ArrayBufferView value must not be shared.");
      }
      return original.call(this, input, options);
    });
  }

  it("reads the reply without decoding a view on the shared buffer", () => {
    rejectSharedViews();
    const buffer = createChannelBuffer();
    // メインスレッドの代わりに、送った直後に返事を書く。
    const channel = new SyscallChannel(buffer, () => completeCall(buffer, { kind: 1, data: "セーブ" }));
    expect(channel.call("sys_fs_read", [])).toEqual({ kind: 1, data: "セーブ" });
  });

  it("reads a failure message the same way", () => {
    rejectSharedViews();
    const buffer = createChannelBuffer();
    const channel = new SyscallChannel(buffer, () => failCall(buffer, "no such file"));
    expect(() => channel.call("sys_fs_read", [])).toThrow("no such file");
  });
});
