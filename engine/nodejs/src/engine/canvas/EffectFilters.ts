/**
 * canvas の物体を描いたテクスチャ (乗算済みアルファ) に掛ける効果とマスクの shader (PixiJS の Filter)。
 *
 * ネイティブの `crates/render/src/effects.wgsl` と同じ式である (片方を変えたらもう片方も)。
 * どれも「テクスチャをそのまま 1 枚の Sprite にして、同じ大きさのテクスチャへ描く」ときに掛ける
 * (`CanvasObjects` の `runFilter`)。フィルタの入力はプールのテクスチャで、描く範囲より大きいことがあるので、
 * 座標はピクセル (`vTextureCoord * uInputSize.xy`) で考え、範囲 (`uOutputFrame.zw`) の外は透明として読む。
 * マスクは 2 枚目のテクスチャで、Sprite の座標 (`vFilterUv`) で読む (`TransitionFilter` と同じ)。
 */

import { Filter, GlProgram, Matrix, Texture, UniformGroup, type FilterSystem, type RenderSurface, type Sprite, type CLEAR_OR_BOOL } from "pixi.js";

const vertex = `in vec2 aPosition;
out vec2 vTextureCoord;
out vec2 vFilterUv;

uniform vec4 uInputSize;
uniform vec4 uOutputFrame;
uniform vec4 uOutputTexture;
uniform mat3 uFilterMatrix;

void main(void)
{
    vec2 position = aPosition * uOutputFrame.zw + uOutputFrame.xy;
    position.x = position.x * (2.0 / uOutputTexture.x) - 1.0;
    position.y = position.y * (2.0 * uOutputTexture.z / uOutputTexture.y) - uOutputTexture.z;
    gl_Position = vec4(position, 0.0, 1.0);
    vTextureCoord = aPosition * (uOutputFrame.zw * uInputSize.zw);
    vFilterUv = (uFilterMatrix * vec3(vTextureCoord, 1.0)).xy;
}
`;

// GLSL ES 3.00 (PixiJS は fragment に `#version 300 es` があるときだけそう扱う。無いと可変の回数の for などが通らない)。
// 精度は vertex に揃える (両方にある uniform の精度が違うと link できない)。
const common = `#version 300 es
precision highp float;
in vec2 vTextureCoord;
in vec2 vFilterUv;
out vec4 finalColor;

uniform sampler2D uTexture;
uniform vec4 uInputSize;
uniform vec4 uOutputFrame;

// ピクセルの位置 p (範囲の左上が原点) の色。範囲の外は透明。
vec4 at(vec2 p)
{
    vec2 size = uOutputFrame.zw;
    if (p.x < 0.0 || p.y < 0.0 || p.x > size.x || p.y > size.y) return vec4(0.0);
    return texture(uTexture, p * uInputSize.zw);
}
`;

const matrixFragment = `${common}
uniform vec4 uM0;
uniform vec4 uM1;
uniform vec4 uM2;
uniform vec4 uM3;
uniform vec4 uM4;

void main()
{
    vec4 c = texture(uTexture, vTextureCoord);
    // 乗算済みアルファを外してから掛け、掛け直す。
    vec4 rgba = vec4(c.a > 0.0 ? c.rgb / c.a : vec3(0.0), c.a);
    vec4 o = clamp(uM0 * rgba.r + uM1 * rgba.g + uM2 * rgba.b + uM3 * rgba.a + uM4, 0.0, 1.0);
    finalColor = vec4(o.rgb * o.a, o.a);
}
`;

const blurFragment = `${common}
uniform vec4 uBlur;

void main()
{
    vec2 p = vTextureCoord * uInputSize.xy;
    vec2 dir = uBlur.xy;
    float sigma = max(uBlur.z, 0.001);
    // 3σ まで読む。片側 32 回を超えるときは間を空けて読む (線形補間で間を埋める)。
    float reach = ceil(sigma * 3.0);
    float stepLen = max(1.0, ceil(reach / 32.0));
    int n = int(ceil(reach / stepLen));
    vec4 sum = vec4(0.0);
    float total = 0.0;
    for (int i = -64; i <= 64; i++) {
        if (i < -n || i > n) continue;
        float x = float(i) * stepLen;
        float w = exp(-(x * x) / (2.0 * sigma * sigma));
        sum += at(p + dir * x) * w;
        total += w;
    }
    finalColor = sum / total;
}
`;

const mosaicFragment = `${common}
uniform vec4 uMosaic;

void main()
{
    vec2 size = uOutputFrame.zw;
    vec2 block = max(uMosaic.xy, vec2(1.0));
    vec2 origin = uMosaic.zw;
    vec2 p = vTextureCoord * uInputSize.xy;
    vec2 center = origin + (floor((p - origin) / block) + 0.5) * block;
    finalColor = texture(uTexture, clamp(center, vec2(0.5), size - vec2(0.5)) * uInputSize.zw);
}
`;

const maskFragment = `${common}
uniform sampler2D uMaskTexture;
uniform vec4 uMask;

// しきい値 threshold (0〜1) より先に切り替わった割合。soft は境目の幅 (転換の shader と同じ)。
float sweep(float threshold, float p, float soft)
{
    float s = max(soft, 0.001);
    return clamp((p * (1.0 + s) - threshold) / s, 0.0, 1.0);
}

void main()
{
    vec4 c = texture(uTexture, vTextureCoord);
    vec4 k = texture(uMaskTexture, vFilterUv);
    // 乗算済みアルファのままの輝度 (透明な所は黒)。
    float level = dot(k.rgb, vec3(0.2126, 0.7152, 0.0722));
    float m = k.a;
    if (uMask.x > 0.5 && uMask.x < 1.5) m = level;
    else if (uMask.x > 1.5) m = sweep(level, uMask.z, uMask.w);
    if (uMask.y > 0.5) m = 1.0 - m;
    finalColor = c * m;
}
`;

function program(fragment: string, name: string): GlProgram {
  return GlProgram.from({ vertex, fragment, name });
}

/** 色の行列 (4×5、行の順) を掛ける。 */
export class ColorMatrixPass extends Filter {
  constructor() {
    super({
      glProgram: program(matrixFragment, "biwa-color-matrix"),
      resources: {
        matrixUniforms: new UniformGroup({
          uM0: { value: new Float32Array([1, 0, 0, 0]), type: "vec4<f32>" },
          uM1: { value: new Float32Array([0, 1, 0, 0]), type: "vec4<f32>" },
          uM2: { value: new Float32Array([0, 0, 1, 0]), type: "vec4<f32>" },
          uM3: { value: new Float32Array([0, 0, 0, 1]), type: "vec4<f32>" },
          uM4: { value: new Float32Array([0, 0, 0, 0]), type: "vec4<f32>" },
        }),
      },
    });
  }

  set(m: readonly number[]): void {
    const u = this.resources.matrixUniforms.uniforms;
    // 行の順を、入力の成分ごとの列にする (ネイティブの `filter_params` と同じ)。
    const col = (c: number): Float32Array => new Float32Array([m[c], m[5 + c], m[10 + c], m[15 + c]]);
    u.uM0 = col(0);
    u.uM1 = col(1);
    u.uM2 = col(2);
    u.uM3 = col(3);
    u.uM4 = col(4);
  }
}

/** 1 方向のガウスぼかし。`dx` / `dy` は向き、`sigma` は標準偏差 [テクスチャの px]。 */
export class BlurPass extends Filter {
  constructor() {
    super({
      glProgram: program(blurFragment, "biwa-blur"),
      resources: { blurUniforms: new UniformGroup({ uBlur: { value: new Float32Array(4), type: "vec4<f32>" } }) },
    });
  }

  set(dx: number, dy: number, sigma: number): void {
    this.resources.blurUniforms.uniforms.uBlur = new Float32Array([dx, dy, sigma, 0]);
  }
}

/** モザイク。ブロックの大きさと格子の原点 [テクスチャの px]。 */
export class MosaicPass extends Filter {
  constructor() {
    super({
      glProgram: program(mosaicFragment, "biwa-mosaic"),
      resources: { mosaicUniforms: new UniformGroup({ uMosaic: { value: new Float32Array(4), type: "vec4<f32>" } }) },
    });
  }

  set(blockW: number, blockH: number, originX: number, originY: number): void {
    this.resources.mosaicUniforms.uniforms.uMosaic = new Float32Array([blockW, blockH, originX, originY]);
  }
}

/** マスクを掛ける。`mode` は 0 alpha・1 luminance・2 rule。 */
export class MaskPass extends Filter {
  private sprite: Sprite | null = null;

  constructor() {
    super({
      glProgram: program(maskFragment, "biwa-mask"),
      resources: {
        maskUniforms: new UniformGroup({
          uFilterMatrix: { value: new Matrix(), type: "mat3x3<f32>" },
          uMask: { value: new Float32Array(4), type: "vec4<f32>" },
        }),
        uMaskTexture: Texture.WHITE.source,
      },
    });
  }

  /** `sprite` はフィルタを掛ける Sprite (マスクと同じ大きさのテクスチャ)。 */
  set(mask: Texture, mode: number, invert: boolean, progress: number, vague: number, sprite: Sprite): void {
    this.sprite = sprite;
    this.resources.uMaskTexture = mask.source;
    this.resources.maskUniforms.uniforms.uMask = new Float32Array([mode, invert ? 1 : 0, progress, vague]);
  }

  override apply(filterManager: FilterSystem, input: Texture, output: RenderSurface, clearMode: CLEAR_OR_BOOL): void {
    if (this.sprite !== null) {
      filterManager.calculateSpriteMatrix(this.resources.maskUniforms.uniforms.uFilterMatrix, this.sprite);
    }
    filterManager.applyFilter(this, input, output, clearMode !== false && clearMode !== 0);
  }
}
