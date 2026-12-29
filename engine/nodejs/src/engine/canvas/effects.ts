/**
 * canvas の物体に掛ける効果 (ABI 15。`docs/media-object-model.md`)。
 *
 * ネイティブの `crates/core/src/effect.rs` と同じ番号・同じ行列である (片方を変えたらもう片方も)。
 * 色の効果は CSS の filter 関数 (Filter Effects Module Level 1) と同じ行列で、sRGB の値の上で掛ける。
 * 掛ける shader は `EffectFilters.ts` (ネイティブの `crates/render/src/effects.wgsl`)。
 */

/** 効果の種類 (`sys_canvas_effect_create` の `kind`)。 */
export const EffectKind = {
  /** 4×5 の色の行列 (パラメータ 0..19。行の順で、5 列目は 0〜1 の足す値)。 */
  ColorMatrix: 0,
  Grayscale: 1,
  Sepia: 2,
  Saturate: 3,
  /** 色相を回す [度]。 */
  HueRotate: 4,
  Invert: 5,
  Brightness: 6,
  Contrast: 7,
  /** ぼかし。パラメータ 0 は横の標準偏差 (canvas の幅の 1/100 が 1)、1 は縦。 */
  Blur: 10,
  /** モザイク。パラメータ 0 はブロックの幅 (canvas の幅の 1/100 が 1)、1 は高さ。 */
  Mosaic: 11,
  /** ピクセルの式 (`shadergen.ts`)。パラメータ 0..15 は式の `Param` が読む。 */
  Shader: 12,
  /** メッシュ (頂点の式で形を変える。`shadergen.ts` の "mesh")。パラメータ 0..15 は式の `Param` が読む。 */
  Mesh: 13,
  /** 破片 (`shards.ts` の三角形を頂点の式で動かす。`shadergen.ts` の "shard")。パラメータは `Shader` と同じ。 */
  Shatter: 14,
} as const;

const KINDS = new Set<number>(Object.values(EffectKind));

export function isEffectKind(kind: number): boolean {
  return KINDS.has(kind);
}

/** パラメータの数。 */
export function paramCount(kind: number): number {
  if (kind === EffectKind.ColorMatrix) return 20;
  if (kind === EffectKind.Blur || kind === EffectKind.Mosaic) return 2;
  if (kind === EffectKind.Shader || kind === EffectKind.Mesh || kind === EffectKind.Shatter) return 16;
  return 1;
}

/** 4×5 の色の行列 (行の順)。`R' = m0 R + m1 G + m2 B + m3 A + m4` (値は 0〜1)。 */
export type ColorMatrix = number[];

export const IDENTITY: readonly number[] = [
  1, 0, 0, 0, 0,
  0, 1, 0, 0, 0,
  0, 0, 1, 0, 0,
  0, 0, 0, 1, 0,
];

/** 作るときの初期値。`given` (p0..p3) を前から使う。色の行列は単位行列の先頭 4 つを上書きする。 */
export function initialParams(kind: number, given: readonly number[]): number[] {
  if (kind === EffectKind.ColorMatrix) {
    const m = [...IDENTITY];
    for (let i = 0; i < 4; i++) m[i] = given[i] ?? 0;
    return m;
  }
  if (paramCount(kind) === 16) return new Array<number>(16).fill(0);
  return given.slice(0, paramCount(kind));
}

export function isColorEffect(kind: number): boolean {
  return colorMatrix(kind, []) !== null;
}

const clamp01 = (v: number): number => Math.min(Math.max(v, 0), 1);

function rgb(m: readonly number[]): ColorMatrix {
  return [
    m[0], m[1], m[2], 0, 0,
    m[3], m[4], m[5], 0, 0,
    m[6], m[7], m[8], 0, 0,
    0, 0, 0, 1, 0,
  ];
}

function linear(slope: number, intercept: number): ColorMatrix {
  return [
    slope, 0, 0, 0, intercept,
    0, slope, 0, 0, intercept,
    0, 0, slope, 0, intercept,
    0, 0, 0, 1, 0,
  ];
}

/** 色の効果の行列。色の効果でなければ null。 */
export function colorMatrix(kind: number, params: readonly number[]): ColorMatrix | null {
  const p = (i: number): number => params[i] ?? 0;
  switch (kind) {
    case EffectKind.ColorMatrix:
      return Array.from({ length: 20 }, (_, i) => p(i));
    case EffectKind.Grayscale: {
      const s = 1 - clamp01(p(0));
      return rgb([
        0.2126 + 0.7874 * s, 0.7152 - 0.7152 * s, 0.0722 - 0.0722 * s,
        0.2126 - 0.2126 * s, 0.7152 + 0.2848 * s, 0.0722 - 0.0722 * s,
        0.2126 - 0.2126 * s, 0.7152 - 0.7152 * s, 0.0722 + 0.9278 * s,
      ]);
    }
    case EffectKind.Sepia: {
      const s = 1 - clamp01(p(0));
      return rgb([
        0.393 + 0.607 * s, 0.769 - 0.769 * s, 0.189 - 0.189 * s,
        0.349 - 0.349 * s, 0.686 + 0.314 * s, 0.168 - 0.168 * s,
        0.272 - 0.272 * s, 0.534 - 0.534 * s, 0.131 + 0.869 * s,
      ]);
    }
    case EffectKind.Saturate: {
      const s = Math.max(p(0), 0);
      return rgb([
        0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s,
        0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s,
        0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s,
      ]);
    }
    case EffectKind.HueRotate: {
      const a = (p(0) * Math.PI) / 180;
      const cos = Math.cos(a);
      const sin = Math.sin(a);
      return rgb([
        0.213 + cos * 0.787 - sin * 0.213,
        0.715 - cos * 0.715 - sin * 0.715,
        0.072 - cos * 0.072 + sin * 0.928,
        0.213 - cos * 0.213 + sin * 0.143,
        0.715 + cos * 0.285 + sin * 0.14,
        0.072 - cos * 0.072 - sin * 0.283,
        0.213 - cos * 0.213 - sin * 0.787,
        0.715 - cos * 0.715 + sin * 0.715,
        0.072 + cos * 0.928 + sin * 0.072,
      ]);
    }
    case EffectKind.Invert: {
      const a = clamp01(p(0));
      return linear(1 - 2 * a, a);
    }
    case EffectKind.Brightness:
      return linear(Math.max(p(0), 0), 0);
    case EffectKind.Contrast: {
      const a = Math.max(p(0), 0);
      return linear(a, 0.5 - 0.5 * a);
    }
    default:
      return null;
  }
}

/** `first` を掛けてから `then` を掛けるのと同じ行列。 */
export function compose(then: readonly number[], first: readonly number[]): ColorMatrix {
  const out = new Array<number>(20).fill(0);
  for (let r = 0; r < 4; r++) {
    for (let c = 0; c < 5; c++) {
      let v = 0;
      for (let k = 0; k < 4; k++) v += then[r * 5 + k] * first[k * 5 + c];
      if (c === 4) v += then[r * 5 + 4];
      out[r * 5 + c] = v;
    }
  }
  return out;
}

export function isIdentity(m: readonly number[]): boolean {
  return m.every((v, i) => Math.abs(v - IDENTITY[i]) < 1e-9);
}

/** ガウスぼかしが外へ広がる幅 (標準偏差の何倍まで読むか)。 */
export const BLUR_EXTENT = 3;
