// フォントの候補の列の解析と、同梱したフォントの読み込み (`engine/ui/fonts.ts`) の検査。
//
// フォントファイルはネイティブのテストと同じもの (Courier Prime。SIL OFL。
// `engine/desktop-rust/crates/text/tests/fonts/OFL.txt`) を使う。

import { describe, expect, it } from "vitest";

import { FontRegistry, parseFontStack, readFontDescriptors, type FontHost } from "./fonts";

const FONTS = new URL("../../../../desktop-rust/crates/text/tests/fonts/", import.meta.url);

// Node.js の型 (@types/node) を入れていないので、必要な分だけ型を書いて読み込む。
const { readFileSync }: { readFileSync(path: URL): Uint8Array } = await import(/* @vite-ignore */ "node:" + "fs");

function fontFile(name: string): ArrayBuffer {
  const bytes = readFileSync(new URL(name, FONTS));
  return new Uint8Array(bytes).buffer;
}

describe("parseFontStack", () => {
  it("reads files and generic families", () => {
    expect(parseFontStack("files\tfonts/A.ttf\tfonts/A-Bold.ttf\ngeneric\tserif")).toEqual([
      { kind: "files", paths: ["fonts/A.ttf", "fonts/A-Bold.ttf"] },
      { kind: "generic", generic: "serif" },
    ]);
    expect(parseFontStack("")).toBeNull();
  });

  it("rejects CSS strings and unknown families", () => {
    expect(parseFontStack(`"Noto Sans JP", serif`)).toBeNull();
    expect(parseFontStack("generic\tcursive")).toBeNull();
    expect(parseFontStack("files")).toBeNull();
  });
});

describe("readFontDescriptors", () => {
  it("reads the weight from OS/2", () => {
    expect(readFontDescriptors(fontFile("CourierPrime-Regular.ttf"))).toEqual({ weight: "400", style: "normal" });
    expect(readFontDescriptors(fontFile("CourierPrime-Bold.ttf"))).toEqual({ weight: "700", style: "normal" });
  });

  it("rejects what is not a TrueType / OpenType font", () => {
    expect(readFontDescriptors(new TextEncoder().encode("wOF2 and more bytes").buffer)).toBeNull();
    expect(readFontDescriptors(new ArrayBuffer(4))).toBeNull();
  });
});

describe("FontRegistry", () => {
  /** 読み込みの終わりを手で決められる口。 */
  function fakeHost() {
    const added: { name: string; weight: string }[] = [];
    let finish = (): void => {};
    const done = new Promise<void>((resolve) => (finish = resolve));
    const host: FontHost = {
      fetch: async (path) => {
        await done;
        return fontFile(path.replace("fonts/", ""));
      },
      addFace: async (name, _data, d) => {
        added.push({ name, weight: d.weight });
      },
      timeout: () => new Promise(() => {}),
    };
    return { host, added, finish };
  }

  it("names each set of files once and waits until they are loaded", async () => {
    const { host, added, finish } = fakeHost();
    const fonts = new FontRegistry(host);
    const stack = parseFontStack("files\tfonts/CourierPrime-Regular.ttf\tfonts/CourierPrime-Bold.ttf\ngeneric\tmonospace");
    expect(fonts.css(stack)).toMatch(/^"biwa-asset-0", monospace, .*sans-serif$/);
    expect(fonts.css(stack)).toMatch(/^"biwa-asset-0"/);
    expect(fonts.isPending(stack)).toBe(true);
    expect(fonts.isPending(parseFontStack("generic\tserif"))).toBe(false);

    let changed = 0;
    fonts.onChange(() => (changed += 1));
    finish();
    await fonts.ready([stack]);
    expect(fonts.isPending(stack)).toBe(false);
    expect(fonts.anyPending()).toBe(false);
    expect(changed).toBe(1);
    expect(added).toEqual([
      { name: "biwa-asset-0", weight: "400" },
      { name: "biwa-asset-0", weight: "700" },
    ]);
  });

  it("stops waiting after the timeout", async () => {
    const fonts = new FontRegistry({
      fetch: () => new Promise(() => {}),
      addFace: async () => {},
      timeout: async () => {},
    });
    const stack = parseFontStack("files\tfonts/slow.ttf");
    await fonts.ready([stack]);
    expect(fonts.isPending(stack)).toBe(false);
  });
});
