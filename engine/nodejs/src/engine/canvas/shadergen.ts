/**
 * ピクセルの式 (`Effect::Shader`) から shader (GLSL) を作る (ABI 14)。
 *
 * ネイティブの `crates/core/src/shader.rs` と同じ規則である (片方を変えたらもう片方も)。
 *
 * 1. 命令の列を節の DAG にする。同じ形の部分式は 1 つにまとめる。
 * 2. 今のピクセルに依る節 (`U`・`V`・`Sample` とそれを使うもの) だけを GPU で計算する。依らない極大の部分式は
 *    スロットにし、毎フレーム CPU が求めて uniform で渡す。
 * 3. GPU で計算する部分を GLSL の文にする。shader の鍵は生成した文そのもの。
 *
 * 生成した shader は「テクスチャをそのまま 1 枚の Sprite にして、同じ大きさのテクスチャへ描く」ときの Filter で使う
 * (`ProgramPass`)。座標は `EffectFilters.ts` と同じくピクセル (`vTextureCoord * uInputSize.xy`) で考える。
 */

import { Filter, GlProgram, UniformGroup } from "pixi.js";
import { Expr, Op, arity, packCount, type Instr } from "./expr";

/** スロットの数の上限 (uniform の vec4 が 16 個)。 */
export const MAX_SLOTS = 64;

interface Node {
  op: number;
  value: number;
  args: number[];
}

/** 式から作る shader の種類 (ネイティブの `ProgramKind`)。出す数と、使える変数が違う。 */
export type ProgramKind = "pixel" | "mesh" | "shard" | "particle";

const OUTPUTS: Record<ProgramKind, number> = { pixel: 4, mesh: 2, shard: 5, particle: 10 };

function allows(kind: ProgramKind, op: number): boolean {
  if (op === Op.Progress || op === Op.From) return false;
  if (op === Op.Sample) return kind === "pixel";
  if (op === Op.U || op === Op.V) return kind !== "particle";
  if (op === Op.Index) return kind === "shard" || kind === "particle";
  if (op === Op.CenterX || op === Op.CenterY) return kind === "shard";
  if (op === Op.Age || op === Op.Life) return kind === "particle";
  return true;
}

const VARYING = new Set<number>([Op.U, Op.V, Op.Sample, Op.Pack, Op.Index, Op.CenterX, Op.CenterY, Op.Age, Op.Life]);

const VAR_NAMES: Record<number, string> = {
  [Op.U]: "u",
  [Op.V]: "v",
  [Op.Index]: "index",
  [Op.CenterX]: "cx",
  [Op.CenterY]: "cy",
  [Op.Age]: "age",
  [Op.Life]: "life",
};

/** 組み終えた式 (ピクセル・メッシュ・破片・パーティクル)。 */
export class PixelProgram {
  readonly kind: ProgramKind;
  /** 生成した GLSL (ピクセルの式ならフラグメント、それ以外は頂点の shader)。shader の鍵でもある。 */
  readonly glsl: string;
  private readonly slots: Expr[];

  private constructor(kind: ProgramKind, glsl: string, slots: Expr[]) {
    this.kind = kind;
    this.glsl = glsl;
    this.slots = slots;
  }

  get slotCount(): number {
    return this.slots.length;
  }

  /** 時刻 `time` [ms] とパラメータでスロットを求める (uniform に入れる値)。 */
  slotValues(time: number, params: readonly number[]): number[] {
    return this.slots.map((e) => e.eval({ time, progress: 0, from: 0, params }));
  }

  /** 命令の列から `kind` の式を組む。誤りなら理由の文字列を返す。 */
  static build(instrs: readonly Instr[], kind: ProgramKind = "pixel"): PixelProgram | string {
    const nOut = OUTPUTS[kind];
    const last = instrs[instrs.length - 1];
    if (last === undefined || last.op !== Op.Pack || packCount(last.value) !== nOut) {
      return `a ${kind} expression must end with the op that packs ${nOut} outputs`;
    }
    const bad = instrs.find((i) => !allows(kind, i.op));
    if (bad !== undefined) return `expression op ${bad.op} cannot be used in ${kind} expressions`;
    if (instrs.slice(0, -1).some((i) => i.op === Op.Pack)) {
      return "the packing op can only be the root of an expression";
    }
    // 1. DAG にする。
    const nodes: Node[] = [];
    const index = new Map<string, number>();
    const stack: number[] = [];
    for (const [i, { op, value }] of instrs.entries()) {
      if (op === Op.Param && !(value >= 0 && value < 16)) return `bad effect parameter: ${value}`;
      if (op === Op.Sample && !(value >= 0 && value < 4)) return `bad color channel: ${value}`;
      const n = arity(op, value);
      if (stack.length < n) return `expression op #${i} (${op}) needs ${n} values but the stack has ${stack.length}`;
      const args = stack.splice(stack.length - n, n);
      const usesValue = op === Op.Const || op === Op.Param || op === Op.Sample || op === Op.Pack;
      const key = `${op}:${usesValue ? value : 0}:${args.join(",")}`;
      let id = index.get(key);
      if (id === undefined) {
        nodes.push({ op, value: usesValue ? value : 0, args });
        id = nodes.length - 1;
        index.set(key, id);
      }
      stack.push(id);
    }
    if (stack.length !== 1) return `an expression must leave exactly 1 value (it leaves ${stack.length})`;
    // 2. 今のピクセル (頂点・粒) に依るか。
    const varying = nodes.map(() => false);
    nodes.forEach((node, i) => {
      varying[i] = VARYING.has(node.op) || node.args.some((a) => varying[a]);
    });
    const slotOf = new Map<number, number>();
    const slots: Expr[] = [];
    for (let i = 0; i < nodes.length; i++) {
      if (!varying[i]) continue;
      for (const a of nodes[i].args) {
        if (varying[a] || slotOf.has(a)) continue;
        if (slots.length >= MAX_SLOTS) {
          return `an expression can have at most ${MAX_SLOTS} parts that do not depend on the pixel, vertex or particle`;
        }
        const sub: Instr[] = [];
        postfix(nodes, a, sub);
        const e = Expr.checked(sub);
        if (typeof e === "string") return e;
        slots.push(e);
        slotOf.set(a, slots.length - 1);
      }
    }
    // 3. GLSL の文にする。
    const arg = (a: number): string => {
      const s = slotOf.get(a);
      return s === undefined ? `n${a}` : `slot(${s})`;
    };
    let body = "";
    const samples = new Map<string, string>();
    for (let i = 0; i < nodes.length; i++) {
      if (!varying[i]) continue;
      const node = nodes[i];
      const a = node.args.map(arg);
      let expr: string;
      const name = VAR_NAMES[node.op];
      if (name !== undefined) expr = name;
      else if (node.op === Op.Sample) {
        const key = `${node.args[0]},${node.args[1]}`;
        let sample = samples.get(key);
        if (sample === undefined) {
          sample = `p${i}`;
          body += `    vec4 ${sample} = sampleAt(${a[0]}, ${a[1]});\n`;
          samples.set(key, sample);
        }
        expr = `${sample}[${node.value}]`;
      } else if (node.op === Op.Pack) {
        if (kind === "pixel") {
          body += `    return finish(${a[0]}, ${a[1]}, ${a[2]}, ${a[3]});\n`;
        } else {
          const outs = [...a];
          while (outs.length < 16) outs.push("0.0");
          body += `    return float[16](${outs.map((o) => `finite(${o})`).join(", ")});\n`;
        }
        continue;
      } else {
        expr = glslOp(node.op, a);
      }
      body += `    float n${i} = ${expr};\n`;
    }
    let glsl: string;
    if (kind === "pixel") {
      glsl = `${PIXEL_HEADER}\n${HELPERS}\n${PIXEL_TAIL}\nvec4 color(float u, float v)\n{\n${body}}\n${MAIN}`;
    } else {
      const [header, main] =
        kind === "mesh" ? [GEOMETRY_HEADER + GEOMETRY_COMMON, MESH_MAIN]
        : kind === "shard" ? [GEOMETRY_HEADER + GEOMETRY_COMMON, SHARD_MAIN]
        : [PARTICLE_HEADER, PARTICLE_MAIN];
      glsl =
        `${header}\n${HELPERS}\nfloat finite(float x) { return (x == x) ? x : 0.0; }\n\n` +
        `float[16] outputs(float u, float v, float index, float cx, float cy, float age, float life)\n{\n${body}}\n${main}`;
    }
    return new PixelProgram(kind, glsl, slots);
  }
}

function postfix(nodes: Node[], i: number, out: Instr[]): void {
  for (const a of nodes[i].args) postfix(nodes, a, out);
  out.push({ op: nodes[i].op, value: nodes[i].value });
}

function glslOp(op: number, a: string[]): string {
  switch (op) {
    case Op.Add: return `(${a[0]} + ${a[1]})`;
    case Op.Sub: return `(${a[0]} - ${a[1]})`;
    case Op.Mul: return `(${a[0]} * ${a[1]})`;
    case Op.Div: return `safeDiv(${a[0]}, ${a[1]})`;
    case Op.Pow: return `safePow(${a[0]}, ${a[1]})`;
    case Op.Mod: return `floorMod(${a[0]}, ${a[1]})`;
    case Op.Min: return `min(${a[0]}, ${a[1]})`;
    case Op.Max: return `max(${a[0]}, ${a[1]})`;
    case Op.Neg: return `(-${a[0]})`;
    case Op.Abs: return `abs(${a[0]})`;
    case Op.Sin: return `sin(${a[0]})`;
    case Op.Cos: return `cos(${a[0]})`;
    case Op.Exp: return `exp(${a[0]})`;
    case Op.Ln: return `safeLn(${a[0]})`;
    case Op.Sqrt: return `sqrt(max(${a[0]}, 0.0))`;
    case Op.Floor: return `floor(${a[0]})`;
    case Op.Clamp: return `min(max(${a[0]}, ${a[1]}), ${a[2]})`;
    case Op.Mix: return `(${a[0]} + (${a[1]} - ${a[0]}) * ${a[2]})`;
    case Op.EaseIn: return `easeIn(${a[0]})`;
    case Op.EaseOut: return `easeOut(${a[0]})`;
    case Op.EaseInOut: return `easeInOut(${a[0]})`;
    case Op.EaseOutIn: return `easeOutIn(${a[0]})`;
    case Op.WaveTriangle: return `waveTriangle(${a[0]})`;
    case Op.WaveSquare: return `waveSquare(${a[0]})`;
    case Op.WaveSaw: return `floorMod(${a[0]}, 1.0)`;
    case Op.Hash: return `hash2(${a[0]}, ${a[1]}, ${a[2]})`;
    case Op.Noise: return `noise2(${a[0]}, ${a[1]}, ${a[2]})`;
    // 定数・時間・パラメータはスロットになり、ここには来ない。
    default: return "0.0";
  }
}

/** 生成する shader の共通の部分 (ネイティブの `shader.rs` の `PRELUDE` と同じ関数)。 */
const PIXEL_HEADER = `#version 300 es
precision highp float;
in vec2 vTextureCoord;
out vec4 finalColor;

uniform sampler2D uTexture;
uniform vec4 uInputSize;
uniform vec4 uOutputFrame;
uniform vec4 uBox;
uniform vec4 uSlots[16];

`;

/** どの種類の shader にも入れる関数 (スロット・数の関数・hash / noise)。 */
const HELPERS = `float slot(int i) { return uSlots[i / 4][i % 4]; }

float safeDiv(float a, float b) { return b != 0.0 ? a / b : 0.0; }

float floorMod(float a, float b) { return b != 0.0 ? a - b * floor(a / b) : 0.0; }

float safePow(float a, float b)
{
    if (a < 0.0 && b != floor(b)) return 0.0;
    float r = pow(abs(a), b);
    return (a < 0.0 && floorMod(b, 2.0) == 1.0) ? -r : r;
}

float safeLn(float x) { return x > 0.0 ? log(x) : 0.0; }

float easeIn(float p0) { float p = clamp(p0, 0.0, 1.0); return p * p * p; }

float easeOut(float p0) { float q = 1.0 - clamp(p0, 0.0, 1.0); return 1.0 - q * q * q; }

float easeInOut(float p0)
{
    float p = clamp(p0, 0.0, 1.0);
    float q = -2.0 * p + 2.0;
    return p < 0.5 ? 4.0 * p * p * p : 1.0 - q * q * q / 2.0;
}

float easeOutIn(float p0)
{
    float p = clamp(p0, 0.0, 1.0);
    float a = 1.0 - 2.0 * p;
    float b = 2.0 * p - 1.0;
    return p < 0.5 ? (1.0 - a * a * a) / 2.0 : (b * b * b + 1.0) / 2.0;
}

float waveTriangle(float x)
{
    float phase = floorMod(x, 1.0);
    if (phase < 0.25) return 4.0 * phase;
    if (phase < 0.75) return 2.0 - 4.0 * phase;
    return 4.0 * phase - 4.0;
}

float waveSquare(float x) { return floorMod(x, 1.0) < 0.5 ? 1.0 : -1.0; }

uint mix32(uint x)
{
    uint z = x;
    z = (z ^ (z >> 16u)) * 0x21f0aaadu;
    z = (z ^ (z >> 15u)) * 0x735a2d97u;
    return z ^ (z >> 15u);
}

float hash2(float x, float y, float s)
{
    uint xi = uint(int(floor(x)));
    uint yi = uint(int(floor(y)));
    uint si = uint(int(floor(s)));
    uint h = mix32((xi * 0x8da6b343u) ^ (yi * 0xd8163841u) ^ (si * 0xcb1ab31fu));
    return float(h >> 8u) / 16777216.0;
}

float noise2(float x, float y, float s)
{
    float x0 = floor(x);
    float y0 = floor(y);
    float fx = x - x0;
    float fy = y - y0;
    float sx = fx * fx * (3.0 - 2.0 * fx);
    float sy = fy * fy * (3.0 - 2.0 * fy);
    float a = hash2(x0, y0, s);
    float b = hash2(x0 + 1.0, y0, s);
    float c = hash2(x0, y0 + 1.0, s);
    float d = hash2(x0 + 1.0, y0 + 1.0, s);
    float top = a + (b - a) * sx;
    float bottom = c + (d - c) * sx;
    return top + (bottom - top) * sy;
}

`;

const PIXEL_TAIL = `// 物体の中の位置 (u, v。中央 0・端 ±50・v は上が正) の色 (乗算済みアルファを外した値)。描いた範囲の外は透明。
vec4 sampleAt(float u, float v)
{
    vec2 size = uOutputFrame.zw;
    vec2 p = vec2(uBox.x + u / 100.0 * uBox.z, uBox.y - v / 100.0 * uBox.w);
    if (p.x < 0.0 || p.y < 0.0 || p.x > size.x || p.y > size.y) return vec4(0.0);
    vec4 c = texture(uTexture, clamp(p, vec2(0.5), size - vec2(0.5)) * uInputSize.zw);
    return vec4(c.a > 0.0 ? c.rgb / c.a : vec3(0.0), c.a);
}

float finite01(float x) { return (x == x) ? clamp(x, 0.0, 1.0) : 0.0; }

vec4 finish(float r, float g, float b, float a)
{
    float alpha = finite01(a);
    return vec4(vec3(finite01(r), finite01(g), finite01(b)) * alpha, alpha);
}
`;

/** メッシュ・破片の頂点 shader の頭 (PixiJS の Mesh。位置は描く先のピクセルで、投影は PixiJS の行列)。 */
const GEOMETRY_HEADER = `#version 300 es
precision highp float;
uniform mat3 uProjectionMatrix;
uniform mat3 uWorldTransformMatrix;
uniform mat3 uTransformMatrix;
uniform vec4 uBox;
uniform vec4 uDst;
uniform vec4 uSlots[16];

out vec2 vUV;
out float vAlpha;
`;

const GEOMETRY_COMMON = `
vec2 toPx(float u, float v) { return vec2(uBox.x + u / 100.0 * uBox.z, uBox.y - v / 100.0 * uBox.w); }

vec4 toClip(vec2 px)
{
    mat3 mvp = uProjectionMatrix * uWorldTransformMatrix * uTransformMatrix;
    return vec4((mvp * vec3(px, 1.0)).xy, 0.0, 1.0);
}
`;

const MESH_MAIN = `
in vec2 aGrid;

void main(void)
{
    float u = -50.0 + 100.0 * aGrid.x;
    float v = 50.0 - 100.0 * aGrid.y;
    float o[16] = outputs(u, v, 0.0, 0.0, 0.0, 0.0, 0.0);
    gl_Position = toClip(toPx(o[0], o[1]));
    vUV = toPx(u, v) / uDst.xy;
    vAlpha = 1.0;
}
`;

const SHARD_MAIN = `
in vec2 aRest;
in vec2 aCenter;
in float aIndex;

void main(void)
{
    float o[16] = outputs(aRest.x, aRest.y, aIndex, aCenter.x, aCenter.y, 0.0, 0.0);
    float a = radians(o[2]);
    vec2 rel = (aRest - aCenter) * o[3];
    vec2 turned = vec2(rel.x * cos(a) - rel.y * sin(a), rel.x * sin(a) + rel.y * cos(a));
    vec2 p = aCenter + turned + vec2(o[0], o[1]);
    gl_Position = toClip(toPx(p.x, p.y));
    vUV = toPx(aRest.x, aRest.y) / uDst.xy;
    vAlpha = clamp(o[4], 0.0, 1.0);
}
`;

/** メッシュ・破片の色 (描いたテクスチャの乗算済みアルファの色に不透明度を掛ける)。 */
export const GEOMETRY_FRAGMENT = `#version 300 es
precision highp float;
in vec2 vUV;
in float vAlpha;
out vec4 finalColor;
uniform sampler2D uTexture;

void main()
{
    finalColor = texture(uTexture, vUV) * vAlpha;
}
`;

/** パーティクルの頂点 shader。粒 1 つが 1 つのインスタンス。位置は発生源の中のピクセル (発生源の変換は PixiJS の行列)。 */
const PARTICLE_HEADER = `#version 300 es
precision highp float;
uniform mat3 uProjectionMatrix;
uniform mat3 uWorldTransformMatrix;
uniform mat3 uTransformMatrix;
uniform vec4 uM1;
uniform vec4 uE0;
uniform vec4 uE1;
uniform vec4 uE2;
uniform vec4 uE3;
uniform vec4 uSlots[16];

in vec2 aCorner;
in float aSlot;
out vec2 vUV;
out float vAlpha;
out vec4 vTint;
// 楕円: 粒の中心からの位置 (回す前の px)・半径 px・ぼかしの幅 px。
out vec2 vPos;
out vec2 vRadii;
out float vSoft;
`;

const PARTICLE_MAIN = `
void main(void)
{
    float interval = uE0.x;
    float lifetime = uE0.y;
    float count = uE0.z;
    float emitFor = uE0.w;
    float cycle = interval * count;
    float local = uE1.x - aSlot * interval;
    float generation = uE1.y;
    if (local < 0.0) {
        local += cycle;
        generation -= 1.0;
    }
    float birth = generation * cycle + aSlot * interval;
    bool alive = generation >= 0.0 && local < lifetime && (emitFor < 0.0 || birth <= emitFor);
    float index = aSlot + generation * count;
    float o[16] = outputs(0.0, 0.0, index, 0.0, 0.0, local, local / max(lifetime, 1.0));
    float a = radians(-o[3]);
    // 楕円なら、ぼかしの分だけ四角形を広げる (ネイティブの shader.rs と同じ)。
    vec2 radii = abs(uE1.zw * o[2]) * 0.5;
    float soft = 0.0;
    vec2 grow = vec2(0.0);
    if (uE2.y > 0.5) {
        soft = max(o[9], 0.0) * uM1.w;
        grow = vec2(2.0 * soft + 1.0);
    }
    vec2 corner = (aCorner - vec2(0.5)) * 2.0 * (radii + grow);
    vec2 turned = vec2(corner.x * cos(a) - corner.y * sin(a), corner.x * sin(a) + corner.y * cos(a));
    vec2 px = vec2(o[0] * uM1.z, -o[1] * uM1.w) + turned;
    mat3 mvp = uProjectionMatrix * uWorldTransformMatrix * uTransformMatrix;
    gl_Position = alive ? vec4((mvp * vec3(px, 1.0)).xy, 0.0, 1.0) : vec4(2.0, 2.0, 0.0, 1.0);
    vUV = aCorner;
    vAlpha = clamp(o[4], 0.0, 1.0) * uE2.x;
    vTint = clamp(vec4(o[5], o[6], o[7], o[8]), vec4(0.0), vec4(1.0)) * uE3;
    vPos = corner;
    vRadii = radii;
    vSoft = soft;
}
`;

/**
 * パーティクルの色。楕円 (`uE2.y` が 1) は縁までの距離をぼかしの幅でなめらかに落とし、それ以外は元の姿を描いた
 * テクスチャ (乗算済みアルファ) を読む。どちらも `vTint` を掛ける (ネイティブの shader.rs と同じ)。
 */
export const PARTICLE_FRAGMENT = `#version 300 es
precision highp float;
in vec2 vUV;
in float vAlpha;
in vec4 vTint;
in vec2 vPos;
in vec2 vRadii;
in float vSoft;
out vec4 finalColor;
uniform sampler2D uTexture;
uniform vec4 uE2;

void main()
{
    if (uE2.y > 0.5) {
        vec2 r = max(vRadii, vec2(1e-3));
        float d = length(vPos / r);
        float edge = (d - 1.0) * min(r.x, r.y);
        float w = max(2.0 * vSoft, 0.75);
        float a = (1.0 - smoothstep(-w, w, edge)) * vTint.a * vAlpha;
        finalColor = vec4(vTint.rgb * a, a);
        return;
    }
    vec4 c = texture(uTexture, vUV);
    float k = vTint.a * vAlpha;
    finalColor = vec4(c.rgb * vTint.rgb * k, c.a * k);
}
`;


const MAIN = `
void main()
{
    vec2 p = vTextureCoord * uInputSize.xy;
    float u = (p.x - uBox.x) / uBox.z * 100.0;
    float v = -(p.y - uBox.y) / uBox.w * 100.0;
    finalColor = color(u, v);
}
`;

const vertex = `in vec2 aPosition;
out vec2 vTextureCoord;

uniform vec4 uInputSize;
uniform vec4 uOutputFrame;
uniform vec4 uOutputTexture;

void main(void)
{
    vec2 position = aPosition * uOutputFrame.zw + uOutputFrame.xy;
    position.x = position.x * (2.0 / uOutputTexture.x) - 1.0;
    position.y = position.y * (2.0 * uOutputTexture.z / uOutputTexture.y) - uOutputTexture.z;
    gl_Position = vec4(position, 0.0, 1.0);
    vTextureCoord = aPosition * (uOutputFrame.zw * uInputSize.zw);
}
`;

/** 生成した shader の Filter。同じ GLSL のものは使い回す (`CanvasObjects` が持つ)。 */
export class ProgramPass extends Filter {
  constructor(glsl: string) {
    super({
      glProgram: GlProgram.from({ vertex, fragment: glsl, name: "biwa-pixel-expression" }),
      resources: {
        programUniforms: new UniformGroup({
          uBox: { value: new Float32Array(4), type: "vec4<f32>" },
          uSlots: { value: new Float32Array(MAX_SLOTS), type: "vec4<f32>", size: 16 },
        }),
      },
    });
  }

  /** 箱 (テクスチャのピクセルでの中心と大きさ) とスロットの値。 */
  set(box: readonly number[], slots: readonly number[]): void {
    const u = this.resources.programUniforms.uniforms;
    u.uBox = new Float32Array(box);
    const values = new Float32Array(MAX_SLOTS);
    values.set(slots.slice(0, MAX_SLOTS));
    u.uSlots = values;
  }
}
