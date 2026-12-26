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
import { Expr, Op, arity, type Instr } from "./expr";

/** スロットの数の上限 (uniform の vec4 が 16 個)。 */
export const MAX_SLOTS = 64;

interface Node {
  op: number;
  value: number;
  args: number[];
}

/** 組み終えたピクセルの式。 */
export class PixelProgram {
  /** shader の鍵 (生成した GLSL)。 */
  readonly glsl: string;
  private readonly slots: Expr[];

  private constructor(glsl: string, slots: Expr[]) {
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

  /** 命令の列からピクセルの式を組む。誤りなら理由の文字列を返す。 */
  static build(instrs: readonly Instr[]): PixelProgram | string {
    if (instrs.length === 0 || instrs[instrs.length - 1].op !== Op.Pack4) {
      return "a pixel expression must end with the color op (Pack4)";
    }
    const bad = instrs.find((i) => i.op === Op.Progress || i.op === Op.From);
    if (bad !== undefined) return `expression op ${bad.op} cannot be used in pixel expressions`;
    if (instrs.slice(0, -1).some((i) => i.op === Op.Pack4)) {
      return "the color op (Pack4) can only be the root of a pixel expression";
    }
    // 1. DAG にする。
    const nodes: Node[] = [];
    const index = new Map<string, number>();
    const stack: number[] = [];
    for (const [i, { op, value }] of instrs.entries()) {
      if (op === Op.Param && !(value >= 0 && value < 16)) return `bad effect parameter: ${value}`;
      if (op === Op.Sample && !(value >= 0 && value < 4)) return `bad color channel: ${value}`;
      const n = arity(op);
      if (stack.length < n) return `expression op #${i} (${op}) needs ${n} values but the stack has ${stack.length}`;
      const args = stack.splice(stack.length - n, n);
      const usesValue = op === Op.Const || op === Op.Param || op === Op.Sample;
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
    // 2. 今のピクセルに依るか。
    const varying = nodes.map(() => false);
    nodes.forEach((node, i) => {
      varying[i] =
        node.op === Op.U || node.op === Op.V || node.op === Op.Sample || node.op === Op.Pack4 ||
        node.args.some((a) => varying[a]);
    });
    const slotOf = new Map<number, number>();
    const slots: Expr[] = [];
    for (let i = 0; i < nodes.length; i++) {
      if (!varying[i]) continue;
      for (const a of nodes[i].args) {
        if (varying[a] || slotOf.has(a)) continue;
        if (slots.length >= MAX_SLOTS) {
          return `a pixel expression can have at most ${MAX_SLOTS} parts that do not depend on the pixel`;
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
      if (node.op === Op.U) expr = "u";
      else if (node.op === Op.V) expr = "v";
      else if (node.op === Op.Sample) {
        const key = `${node.args[0]},${node.args[1]}`;
        let name = samples.get(key);
        if (name === undefined) {
          name = `p${i}`;
          body += `    vec4 ${name} = sampleAt(${a[0]}, ${a[1]});\n`;
          samples.set(key, name);
        }
        expr = `${name}[${node.value}]`;
      } else if (node.op === Op.Pack4) {
        body += `    return finish(${a[0]}, ${a[1]}, ${a[2]}, ${a[3]});\n`;
        continue;
      } else {
        expr = glslOp(node.op, a);
      }
      body += `    float n${i} = ${expr};\n`;
    }
    const glsl = `${PRELUDE}\nvec4 color(float u, float v)\n{\n${body}}\n${MAIN}`;
    return new PixelProgram(glsl, slots);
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
// GLSL ES 3.00 (PixiJS は fragment に `#version 300 es` があるときだけそう扱う。無いと `%`・`uint` などが通らない)。
const PRELUDE = `#version 300 es
precision highp float;
in vec2 vTextureCoord;
out vec4 finalColor;

uniform sampler2D uTexture;
uniform vec4 uInputSize;
uniform vec4 uOutputFrame;
uniform vec4 uBox;
uniform vec4 uSlots[16];

float slot(int i) { return uSlots[i / 4][i % 4]; }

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

// 物体の中の位置 (u, v。中央 0・端 ±50・v は上が正) の色 (乗算済みアルファを外した値)。描いた範囲の外は透明。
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
