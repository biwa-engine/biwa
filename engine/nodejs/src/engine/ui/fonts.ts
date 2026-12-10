/**
 * フォントの候補の列 (`text_font` property と `sys_content_push_text` の `font`) と、同梱したフォントの読み込み。
 *
 * 値は std (`library/std/src/game/runtime/font.biwa`) が作る文字列で、CSS の font-family の文字列ではない。
 *
 * - 候補を `\n` で区切る。前の候補ほど優先。
 * - 候補は種類と値を `\t` で区切る:
 *   - `files\t<path>\t<path>...`: 同梱したフォントファイルの組 (`assets/` 基準の相対パス。1 つ以上)
 *   - `generic\t<name>`: 汎用ファミリー。`serif` / `sans-serif` / `monospace`
 *
 * 同梱したフォントは、ファイルの組ごとに衝突しない名前 (`biwa-asset-N`) で `FontFace` として登録する
 * (端末のフォントと同名でも混ざらない)。`FontFace` は太さ・斜体を記述子で渡さないと 400・normal と扱うので、
 * ファイルを取ってきて OS/2 と fvar の表から読む (`readFontDescriptors`)。ネイティブは fontique が同じものを読む。
 *
 * 読み込みが終わるまで、そのフォントを使う文字は描かない (CSS の `font-display: block` と同じ。
 * 3 秒経っても終わらなければ代わりのフォントで出す)。UI は `UIObjects`、Message Window は `TextBox` がこれに従う。
 */

import { resolveAssetUrl } from "../api/assets";

export type GenericFamily = "serif" | "sans-serif" | "monospace";

export type FontCandidate =
  | { readonly kind: "files"; readonly paths: readonly string[] }
  | { readonly kind: "generic"; readonly generic: GenericFamily };

/** 候補の列。空ではない。 */
export type FontStack = readonly FontCandidate[];

/** 読み込みを待つ長さ。過ぎたら代わりのフォントで出す (届けば差し替わる)。 */
export const FONT_BLOCK_MS = 3000;

/** std の形式を解析する。空文字列は `null` (指定なし)。正しくなければ叱って `null`。 */
export function parseFontStack(value: string): FontStack | null {
  if (value === "") return null;
  const stack: FontCandidate[] = [];
  for (const line of value.split("\n")) {
    const [kind, ...rest] = line.split("\t");
    if (kind === "files" && rest.length > 0) {
      stack.push({ kind: "files", paths: rest });
    } else if (
      kind === "generic" &&
      rest.length === 1 &&
      (rest[0] === "serif" || rest[0] === "sans-serif" || rest[0] === "monospace")
    ) {
      stack.push({ kind: "generic", generic: rest[0] });
    } else {
      console.error(`[biwa] malformed font: ${JSON.stringify(value)}`);
      return null;
    }
  }
  return stack;
}

/**
 * 汎用ファミリーの実体。ネイティブ (`crates/text`) と同じく、OS の汎用ファミリーの前に和文の書体を挙げる
 * (無い書体は飛ばされるので、OS を見分けずに macOS と Windows の分を並べる)。
 */
const GENERIC_CSS: Record<GenericFamily, string> = {
  "sans-serif": `"Hiragino Sans", "Hiragino Kaku Gothic ProN", "Yu Gothic", Meiryo, sans-serif`,
  serif: `"Hiragino Mincho ProN", "Yu Mincho", "MS Mincho", serif`,
  // 和文は列の最後の既定 (ゴシック体) が受け持つ。
  monospace: "monospace",
};

/** 既定のフォント (どの候補にも無い字はこれで描く)。`sans-serif` と同じ。 */
export const DEFAULT_FONT_CSS = GENERIC_CSS["sans-serif"];

/** `FontFace` の記述子のうち、ファイルから読むもの。 */
export interface FontDescriptors {
  /** `"400"`、可変フォントなら `"100 900"`。 */
  weight: string;
  style: "normal" | "italic";
}

/**
 * TrueType / OpenType (sfnt) のファイルから、太さと斜体を読む。sfnt でなければ `null`
 * (WOFF / WOFF2 / TrueType Collection は受け付けない。ネイティブも読めないため)。
 */
export function readFontDescriptors(buffer: ArrayBuffer): FontDescriptors | null {
  const view = new DataView(buffer);
  if (view.byteLength < 12) return null;
  const version = view.getUint32(0);
  // 0x00010000 (TrueType)・'OTTO' (CFF)・'true' (古い Mac の TrueType)。
  if (version !== 0x00010000 && version !== 0x4f54544f && version !== 0x74727565) return null;
  const numTables = view.getUint16(4);
  const tables = new Map<string, { offset: number; length: number }>();
  for (let i = 0; i < numTables; i += 1) {
    const at = 12 + i * 16;
    if (at + 16 > view.byteLength) return null;
    const tag = String.fromCharCode(
      view.getUint8(at),
      view.getUint8(at + 1),
      view.getUint8(at + 2),
      view.getUint8(at + 3),
    );
    tables.set(tag, { offset: view.getUint32(at + 8), length: view.getUint32(at + 12) });
  }

  let weight = "400";
  let style: FontDescriptors["style"] = "normal";
  const os2 = tables.get("OS/2");
  if (os2 !== undefined && os2.length >= 64 && os2.offset + 64 <= view.byteLength) {
    const weightClass = view.getUint16(os2.offset + 4);
    if (weightClass >= 1 && weightClass <= 1000) weight = String(weightClass);
    const fsSelection = view.getUint16(os2.offset + 62);
    // bit 0 = italic、bit 9 = oblique。
    if ((fsSelection & 0x0201) !== 0) style = "italic";
  }

  // 可変フォントの太さの軸 (wght) があれば、その範囲を太さにする。
  const fvar = tables.get("fvar");
  if (fvar !== undefined && fvar.offset + 16 <= view.byteLength) {
    const axesOffset = view.getUint16(fvar.offset + 4);
    const axisCount = view.getUint16(fvar.offset + 8);
    const axisSize = view.getUint16(fvar.offset + 10);
    for (let i = 0; i < axisCount; i += 1) {
      const at = fvar.offset + axesOffset + i * axisSize;
      if (at + 16 > view.byteLength) break;
      if (view.getUint32(at) === 0x77676874 /* 'wght' */) {
        const min = view.getInt32(at + 4) / 65536;
        const max = view.getInt32(at + 12) / 65536;
        weight = `${Math.round(min)} ${Math.round(max)}`;
      }
    }
  }
  return { weight, style };
}

/** 同梱したフォントの組 1 つ。 */
interface AssetFamily {
  readonly name: string;
  /** 読み込み中か (`FONT_BLOCK_MS` を過ぎたら、終わっていなくても false にする)。 */
  pending: boolean;
  readonly ready: Promise<void>;
}

/** 文書 (`document.fonts`) に登録する口。テストで差し替える。 */
export interface FontHost {
  fetch(path: string): Promise<ArrayBuffer>;
  addFace(name: string, data: ArrayBuffer, descriptors: FontDescriptors): Promise<void>;
  timeout(ms: number): Promise<void>;
}

const browserHost: FontHost = {
  async fetch(path) {
    const response = await fetch(resolveAssetUrl(path));
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    return response.arrayBuffer();
  },
  async addFace(name, data, descriptors) {
    const face = new FontFace(name, data, descriptors);
    await face.load();
    document.fonts.add(face);
  },
  timeout: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
};

export class FontRegistry {
  private readonly families = new Map<string, AssetFamily>();
  private readonly listeners: (() => void)[] = [];

  private readonly host: FontHost;

  constructor(host: FontHost = browserHost) {
    this.host = host;
  }

  /** 読み込みの状態が変わったら呼ばれる (読み込みが終わったとき・待つのをやめたとき)。 */
  onChange(listener: () => void): void {
    this.listeners.push(listener);
  }

  /** CSS の font-family にする。同梱したフォントは初めて出会ったときに読み込みを始める。 */
  css(stack: FontStack | null): string {
    const parts: string[] = [];
    for (const candidate of stack ?? []) {
      if (candidate.kind === "files") {
        parts.push(`"${this.family(candidate.paths).name}"`);
      } else {
        parts.push(GENERIC_CSS[candidate.generic]);
      }
    }
    parts.push(DEFAULT_FONT_CSS);
    return parts.join(", ");
  }

  /** 読み込み中の同梱したフォントが 1 つでもあるか。 */
  anyPending(): boolean {
    for (const family of this.families.values()) {
      if (family.pending) return true;
    }
    return false;
  }

  /** 読み込み中の同梱したフォントを含むか。 */
  isPending(stack: FontStack | null): boolean {
    return (stack ?? []).some((c) => c.kind === "files" && this.family(c.paths).pending);
  }

  /** 列の中の同梱したフォントが読み込み終わるか、待つのをやめるまで待つ。 */
  async ready(stacks: readonly (FontStack | null)[]): Promise<void> {
    const waits: Promise<void>[] = [];
    for (const stack of stacks) {
      for (const c of stack ?? []) {
        if (c.kind === "files") waits.push(this.family(c.paths).ready);
      }
    }
    await Promise.all(waits);
  }

  private family(paths: readonly string[]): AssetFamily {
    const key = paths.join("\t");
    const existing = this.families.get(key);
    if (existing !== undefined) return existing;

    const name = `biwa-asset-${this.families.size}`;
    const loads = paths.map(async (path) => {
      try {
        const data = await this.host.fetch(path);
        const descriptors = readFontDescriptors(data);
        if (descriptors === null) {
          console.error(`[biwa] not a TrueType / OpenType font: "${path}"`);
          return;
        }
        await this.host.addFace(name, data, descriptors);
      } catch (e) {
        console.error(`[biwa] failed to load the font "${path}":`, e);
      }
    });
    const family: AssetFamily = {
      name,
      pending: true,
      ready: Promise.race([Promise.all(loads).then(() => {}), this.host.timeout(FONT_BLOCK_MS)]).then(
        () => {
          family.pending = false;
          for (const listener of this.listeners) listener();
        },
      ),
    };
    this.families.set(key, family);
    return family;
  }
}

/** エンジン全体で 1 つ。 */
export const fontRegistry = new FontRegistry();
