/**
 * 高度な合成 (overlay など。W3C Compositing and Blending Level 1)。
 *
 * ネイティブの `crates/render/src/blend.wgsl` と同じ式である (片方を変えたらもう片方も)。
 * PixiJS の合成方法の拡張 (`BlendModeFilter`。背景を写して読む) として `biwa-*` の名前で登録する。
 * PixiJS 同梱の advanced-blend-modes は hue が無く、乗算済みアルファを外さずに混ぜるので使わない。
 * 値はどれも sRGB の値の上で計算する。
 */

import { BlendModeFilter, ExtensionType, extensions } from "pixi.js";

/** 番号 (`sys_canvas_object_set_blend`) → 名前。4 以上が高度な合成。 */
export const ADVANCED_BLENDS: Readonly<Record<number, string>> = {
  4: "biwa-overlay",
  5: "biwa-soft-light",
  6: "biwa-hard-light",
  7: "biwa-color-dodge",
  8: "biwa-color-burn",
  9: "biwa-darken",
  10: "biwa-lighten",
  11: "biwa-difference",
  12: "biwa-exclusion",
  13: "biwa-subtract",
  14: "biwa-hue",
  15: "biwa-saturation",
  16: "biwa-color",
  17: "biwa-luminosity",
};

const glFunctions = (mode: number): string => `
const int BIWA_MODE = ${mode};

float biwaLum(vec3 c) { return dot(c, vec3(0.3, 0.59, 0.11)); }

vec3 biwaClipColor(vec3 c)
{
    float l = biwaLum(c);
    float n = min(c.r, min(c.g, c.b));
    float x = max(c.r, max(c.g, c.b));
    if (n < 0.0) c = l + (c - l) * l / max(l - n, 1e-6);
    if (x > 1.0) c = l + (c - l) * (1.0 - l) / max(x - l, 1e-6);
    return c;
}

vec3 biwaSetLum(vec3 c, float l) { return biwaClipColor(c + (l - biwaLum(c))); }

float biwaSat(vec3 c) { return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b)); }

vec3 biwaSetSat(vec3 c, float s)
{
    float mx = max(c.r, max(c.g, c.b));
    float mn = min(c.r, min(c.g, c.b));
    if (mx <= mn) return vec3(0.0);
    return (c - mn) * s / (mx - mn);
}

float biwaHardLight(float cb, float cs)
{
    if (cs <= 0.5) return cb * 2.0 * cs;
    float s = 2.0 * cs - 1.0;
    return cb + s - cb * s;
}

float biwaSoftLight(float cb, float cs)
{
    if (cs <= 0.5) return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    float d = cb <= 0.25 ? ((16.0 * cb - 12.0) * cb + 4.0) * cb : sqrt(cb);
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

float biwaColorDodge(float cb, float cs)
{
    if (cb <= 0.0) return 0.0;
    if (cs >= 1.0) return 1.0;
    return min(1.0, cb / (1.0 - cs));
}

float biwaColorBurn(float cb, float cs)
{
    if (cb >= 1.0) return 1.0;
    if (cs <= 0.0) return 0.0;
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

float biwaChannel(float b, float s)
{
    if (BIWA_MODE == 4) return biwaHardLight(s, b);
    if (BIWA_MODE == 5) return biwaSoftLight(b, s);
    if (BIWA_MODE == 6) return biwaHardLight(b, s);
    if (BIWA_MODE == 7) return biwaColorDodge(b, s);
    if (BIWA_MODE == 8) return biwaColorBurn(b, s);
    if (BIWA_MODE == 9) return min(b, s);
    if (BIWA_MODE == 10) return max(b, s);
    if (BIWA_MODE == 11) return abs(b - s);
    if (BIWA_MODE == 12) return b + s - 2.0 * b * s;
    if (BIWA_MODE == 13) return max(0.0, b - s);
    return s;
}

vec3 biwaBlend(vec3 cb, vec3 cs)
{
    if (BIWA_MODE == 14) return biwaSetLum(biwaSetSat(cs, biwaSat(cb)), biwaLum(cb));
    if (BIWA_MODE == 15) return biwaSetLum(biwaSetSat(cb, biwaSat(cs)), biwaLum(cb));
    if (BIWA_MODE == 16) return biwaSetLum(cs, biwaLum(cb));
    if (BIWA_MODE == 17) return biwaSetLum(cb, biwaLum(cs));
    return vec3(biwaChannel(cb.r, cs.r), biwaChannel(cb.g, cs.g), biwaChannel(cb.b, cs.b));
}
`;

const glMain = `
    vec3 cs = front.a > 0.0 ? front.rgb / front.a : vec3(0.0);
    vec3 cb = back.a > 0.0 ? back.rgb / back.a : vec3(0.0);
    vec3 mixed = (1.0 - back.a) * cs + back.a * clamp(biwaBlend(cb, cs), 0.0, 1.0);
    finalColor = vec4(front.a * mixed + (1.0 - front.a) * back.rgb, blendedAlpha) * uBlend;
`;

const gpuFunctions = (mode: number): string => `
const BIWA_MODE: i32 = ${mode};

fn biwaLum(c: vec3<f32>) -> f32 { return dot(c, vec3<f32>(0.3, 0.59, 0.11)); }

fn biwaClipColor(c0: vec3<f32>) -> vec3<f32> {
    var c = c0;
    let l = biwaLum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    if (n < 0.0) { c = l + (c - l) * l / max(l - n, 1e-6); }
    if (x > 1.0) { c = l + (c - l) * (1.0 - l) / max(x - l, 1e-6); }
    return c;
}

fn biwaSetLum(c: vec3<f32>, l: f32) -> vec3<f32> { return biwaClipColor(c + (l - biwaLum(c))); }

fn biwaSat(c: vec3<f32>) -> f32 { return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b)); }

fn biwaSetSat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    if (mx <= mn) { return vec3<f32>(0.0); }
    return (c - mn) * s / (mx - mn);
}

fn biwaHardLight(cb: f32, cs: f32) -> f32 {
    if (cs <= 0.5) { return cb * 2.0 * cs; }
    let s = 2.0 * cs - 1.0;
    return cb + s - cb * s;
}

fn biwaSoftLight(cb: f32, cs: f32) -> f32 {
    if (cs <= 0.5) { return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb); }
    let d = select(sqrt(cb), ((16.0 * cb - 12.0) * cb + 4.0) * cb, cb <= 0.25);
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

fn biwaColorDodge(cb: f32, cs: f32) -> f32 {
    if (cb <= 0.0) { return 0.0; }
    if (cs >= 1.0) { return 1.0; }
    return min(1.0, cb / (1.0 - cs));
}

fn biwaColorBurn(cb: f32, cs: f32) -> f32 {
    if (cb >= 1.0) { return 1.0; }
    if (cs <= 0.0) { return 0.0; }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

fn biwaChannel(b: f32, s: f32) -> f32 {
    switch BIWA_MODE {
        case 4: { return biwaHardLight(s, b); }
        case 5: { return biwaSoftLight(b, s); }
        case 6: { return biwaHardLight(b, s); }
        case 7: { return biwaColorDodge(b, s); }
        case 8: { return biwaColorBurn(b, s); }
        case 9: { return min(b, s); }
        case 10: { return max(b, s); }
        case 11: { return abs(b - s); }
        case 12: { return b + s - 2.0 * b * s; }
        case 13: { return max(0.0, b - s); }
        default: { return s; }
    }
}

fn biwaBlend(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    switch BIWA_MODE {
        case 14: { return biwaSetLum(biwaSetSat(cs, biwaSat(cb)), biwaLum(cb)); }
        case 15: { return biwaSetLum(biwaSetSat(cb, biwaSat(cs)), biwaLum(cb)); }
        case 16: { return biwaSetLum(cs, biwaLum(cb)); }
        case 17: { return biwaSetLum(cb, biwaLum(cs)); }
        default: { return vec3<f32>(biwaChannel(cb.r, cs.r), biwaChannel(cb.g, cs.g), biwaChannel(cb.b, cs.b)); }
    }
}
`;

const gpuMain = `
    let cs = select(vec3<f32>(0.0), front.rgb / front.a, front.a > 0.0);
    let cb = select(vec3<f32>(0.0), back.rgb / back.a, back.a > 0.0);
    let mixed = (1.0 - back.a) * cs + back.a * clamp(biwaBlend(cb, cs), vec3<f32>(0.0), vec3<f32>(1.0));
    out = vec4<f32>(front.a * mixed + (1.0 - front.a) * back.rgb, blendedAlpha) * blendUniforms.uBlend;
`;

let registered = false;

/** 高度な合成を PixiJS に登録する (1 度だけ。`CanvasSurface` を作る前に呼ぶ)。 */
export function registerAdvancedBlends(): void {
  if (registered) return;
  registered = true;
  for (const [raw, name] of Object.entries(ADVANCED_BLENDS)) {
    const mode = Number(raw);
    class Blend extends BlendModeFilter {
      static extension = { name, type: ExtensionType.BlendMode };

      constructor() {
        super({
          gl: { functions: glFunctions(mode), main: glMain },
          gpu: { functions: gpuFunctions(mode), main: gpuMain },
        });
      }
    }
    extensions.add(Blend);
  }
}
