/**
 * アニメーションの式 (`sys_canvas_animation_*_expression`)。
 *
 * std が後置記法 (スタック機械の命令の列) で 1 つずつ積み、`sys_canvas_animation_attach` で使う。
 * ネイティブの `crates/core/src/expr.rs` と同じ番号・同じ意味である (片方を変えたらもう片方も)。
 */

/** 命令の番号。値を取るのは `Const` だけ。 */
export const Op = {
  Const: 0,
  /** アニメーションが始まってからの時間 [ms]。 */
  Time: 1,
  /** 進み具合 (0〜1)。時間を決めないもの (ずっと続く) では 0。 */
  Progress: 2,
  /** 始まった瞬間のそのパラメータの値。 */
  From: 3,
  Add: 10,
  Sub: 11,
  Mul: 12,
  Div: 13,
  Pow: 14,
  /** 床除算の余り (負にならない)。 */
  Mod: 15,
  Min: 16,
  Max: 17,
  Neg: 20,
  Abs: 21,
  Sin: 22,
  Cos: 23,
  Exp: 24,
  Ln: 25,
  Sqrt: 26,
  Floor: 27,
  Clamp: 30,
  Mix: 31,
  EaseIn: 40,
  EaseOut: 41,
  EaseInOut: 42,
  EaseOutIn: 43,
  WaveTriangle: 50,
  WaveSquare: 51,
  WaveSaw: 52,
  /** ピクセルの式: 今のピクセルの物体の中の x (中央 0・端 ±50)。 */
  U: 4,
  /** ピクセルの式: 今のピクセルの物体の中の y (上が正)。 */
  V: 5,
  /** ピクセルの式: 効果のパラメータ (`value` が番号 0〜15)。 */
  Param: 6,
  /** `hash(x, y, seed)`: 格子の点と種から決まる 0 以上 1 未満の値。 */
  Hash: 32,
  /** `noise(x, y, seed)`: 格子の点の hash をなめらかに補間した値。 */
  Noise: 33,
  /** ピクセルの式: 物体の絵の位置 (x, y) の成分 (`value` が 0 r・1 g・2 b・3 a)。 */
  Sample: 60,
  /** 式の根: 出すもの (`value` 個。0 なら 4) をまとめる (ピクセルの式なら色)。 */
  Pack: 70,
  /** 破片・パーティクルの式: 番号。 */
  Index: 80,
  /** 破片の式: 破片の中心の x / y。 */
  CenterX: 81,
  CenterY: 82,
  /** パーティクルの式: 生まれてからの時間 [ms] と、寿命の中の進み具合。 */
  Age: 83,
  Life: 84,
} as const;

/** ピクセルの式だけで使える命令。 */
export function isPixelOnly(op: number): boolean {
  return (
    op === Op.U || op === Op.V || op === Op.Param || op === Op.Sample || op === Op.Pack ||
    op === Op.Index || op === Op.CenterX || op === Op.CenterY || op === Op.Age || op === Op.Life
  );
}

const KNOWN = new Set<number>(Object.values(Op));

/** 命令 1 つ。 */
export interface Instr {
  op: number;
  value: number;
}

export interface Vars {
  time: number;
  progress: number;
  from: number;
  /** 効果のパラメータ (ピクセルの式の、CPU で先に求める部分だけが使う)。 */
  params?: readonly number[];
}

/** 根 (`Pack`) が出す数。 */
export function packCount(value: number): number {
  return value === 0 ? 4 : value;
}

/** 取り出す数 (積むのはどれも 1 つ)。`value` は `Pack` だけが使う。 */
export function arity(op: number, value = 0): number {
  if (op === Op.Const || op === Op.Time || op === Op.Progress || op === Op.From) return 0;
  if (op === Op.U || op === Op.V || op === Op.Param) return 0;
  if (op === Op.Index || op === Op.CenterX || op === Op.CenterY || op === Op.Age || op === Op.Life) return 0;
  if (op === Op.Pack) return packCount(value);
  if (op >= Op.Add && op <= Op.Max) return 2;
  if (op === Op.Sample) return 2;
  if (op === Op.Clamp || op === Op.Mix || op === Op.Hash || op === Op.Noise) return 3;
  return 1;
}

/** 32 bit の撹拌 (lowbias32)。ネイティブの `expr.rs` と std の `random` と同じ。 */
function mix32(x: number): number {
  let z = x >>> 0;
  z = Math.imul(z ^ (z >>> 16), 0x21f0aaad) >>> 0;
  z = Math.imul(z ^ (z >>> 15), 0x735a2d97) >>> 0;
  return (z ^ (z >>> 15)) >>> 0;
}

/** 格子の点 (`floor(x)`, `floor(y)`) と種から決まる 0 以上 1 未満の値 (ネイティブ・shader と同じ式)。 */
export function hash(x: number, y: number, seed: number): number {
  const xi = Math.floor(x) | 0;
  const yi = Math.floor(y) | 0;
  const si = Math.floor(seed) | 0;
  const h = mix32(Math.imul(xi, 0x8da6b343) ^ Math.imul(yi, 0xd8163841) ^ Math.imul(si, 0xcb1ab31f));
  return (h >>> 8) / 16777216;
}

/** 格子の点の `hash` を、なめらかに (smoothstep で) 双線形に補間したノイズ。 */
export function noise(x: number, y: number, seed: number): number {
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const fx = x - x0;
  const fy = y - y0;
  const sx = fx * fx * (3 - 2 * fx);
  const sy = fy * fy * (3 - 2 * fy);
  const a = hash(x0, y0, seed);
  const b = hash(x0 + 1, y0, seed);
  const c = hash(x0, y0 + 1, seed);
  const d = hash(x0 + 1, y0 + 1, seed);
  const top = a + (b - a) * sx;
  const bottom = c + (d - c) * sx;
  return top + (bottom - top) * sy;
}

export function isKnownOp(op: number): boolean {
  return KNOWN.has(op);
}

const unit = (p: number): number => Math.min(Math.max(p, 0), 1);
const easeIn = (p: number): number => unit(p) ** 3;
const easeOut = (p: number): number => 1 - (1 - unit(p)) ** 3;
function easeInOut(x: number): number {
  const p = unit(x);
  return p < 0.5 ? 4 * p * p * p : 1 - (-2 * p + 2) ** 3 / 2;
}
function easeOutIn(x: number): number {
  const p = unit(x);
  return p < 0.5 ? (1 - (1 - 2 * p) ** 3) / 2 : ((2 * p - 1) ** 3 + 1) / 2;
}
const remEuclid = (a: number, b: number): number => {
  const r = a % b;
  return r < 0 ? r + Math.abs(b) : r;
};
function triangle(x: number): number {
  const phase = remEuclid(x, 1);
  if (phase < 0.25) return 4 * phase;
  if (phase < 0.75) return 2 - 4 * phase;
  return 4 * phase - 4;
}

/** 組み終えた式。積み方が正しいことを確かめてある。 */
export class Expr {
  private readonly instrs: readonly Instr[];

  private constructor(instrs: readonly Instr[]) {
    this.instrs = instrs;
  }

  /** 命令の列を確かめてアニメーションの式にする (ピクセルの式の命令は使えない)。誤りなら理由の文字列を返す。 */
  static from(instrs: readonly Instr[]): Expr | string {
    const pixel = instrs.find((i) => isPixelOnly(i.op));
    if (pixel !== undefined) return `expression op ${pixel.op} can only be used in pixel expressions`;
    return Expr.checked(instrs);
  }

  /** 積み方だけを確かめる (ピクセルの式の部分式にも使う)。 */
  static checked(instrs: readonly Instr[]): Expr | string {
    let depth = 0;
    for (const [i, { op, value }] of instrs.entries()) {
      if (!KNOWN.has(op)) return `unknown expression op: ${op}`;
      const n = arity(op, value);
      if (depth < n) return `expression op #${i} (${op}) needs ${n} values but the stack has ${depth}`;
      depth = depth - n + 1;
    }
    if (depth !== 1) return `an expression must leave exactly 1 value (it leaves ${depth})`;
    return new Expr(instrs);
  }

  /** 命令の列。 */
  get instructions(): readonly Instr[] {
    return this.instrs;
  }

  static constant(value: number): Expr {
    return new Expr([{ op: Op.Const, value }]);
  }

  /**
   * 値の単位を一次変換した式 (`a · v + b`)。単位の違うアニメーションをパラメータの単位に揃えるのに使う
   * (ネイティブの `Expr::affine` と同じ)。`offset` が真 (replace) なら、始まった瞬間の値 (`From`) も
   * 式の単位へ戻してから使い、結果に `b` を足す。偽 (add の差分) なら `a` を掛けるだけにする。
   */
  affine(a: number, b: number, offset: boolean): Expr {
    const k = (value: number): Instr => ({ op: Op.Const, value });
    const instrs: Instr[] = [];
    for (const instr of this.instrs) {
      if (offset && instr.op === Op.From) {
        instrs.push(instr, k(b), { op: Op.Sub, value: 0 }, k(a), { op: Op.Div, value: 0 });
      } else {
        instrs.push(instr);
      }
    }
    instrs.push(k(a), { op: Op.Mul, value: 0 });
    if (offset) instrs.push(k(b), { op: Op.Add, value: 0 });
    return new Expr(instrs);
  }

  /** 評価する。数でない結果 (0 での割り算など) は 0 にする。 */
  eval(vars: Vars): number {
    const stack: number[] = [];
    const pop = (): number => stack.pop() ?? 0;
    for (const { op, value } of this.instrs) {
      let v: number;
      switch (op) {
        case Op.Const: v = value; break;
        case Op.Time: v = vars.time; break;
        case Op.Progress: v = vars.progress; break;
        case Op.From: v = vars.from; break;
        case Op.Param: v = vars.params?.[Math.min(Math.max(value | 0, 0), 15)] ?? 0; break;
        // CPU では評価しない (ピクセルの式は GPU で評価する)。
        case Op.U: case Op.V: case Op.Sample: case Op.Pack: case Op.Index: case Op.CenterX: case Op.CenterY: case Op.Age: case Op.Life:
          v = 0;
          stack.length = Math.max(stack.length - arity(op, value), 0);
          break;
        case Op.Hash: { const seed = pop(); const y = pop(); const x = pop(); v = hash(x, y, seed); break; }
        case Op.Noise: { const seed = pop(); const y = pop(); const x = pop(); v = noise(x, y, seed); break; }
        case Op.Clamp: { const hi = pop(); const lo = pop(); const x = pop(); v = Math.min(Math.max(x, lo), hi); break; }
        case Op.Mix: { const t = pop(); const b = pop(); const a = pop(); v = a + (b - a) * t; break; }
        default: {
          if (arity(op) === 2) {
            const b = pop();
            const a = pop();
            switch (op) {
              case Op.Add: v = a + b; break;
              case Op.Sub: v = a - b; break;
              case Op.Mul: v = a * b; break;
              case Op.Div: v = a / b; break;
              case Op.Pow: v = a ** b; break;
              case Op.Mod: v = remEuclid(a, b); break;
              case Op.Min: v = Math.min(a, b); break;
              default: v = Math.max(a, b);
            }
          } else {
            const x = pop();
            switch (op) {
              case Op.Neg: v = -x; break;
              case Op.Abs: v = Math.abs(x); break;
              case Op.Sin: v = Math.sin(x); break;
              case Op.Cos: v = Math.cos(x); break;
              case Op.Exp: v = Math.exp(x); break;
              case Op.Ln: v = Math.log(x); break;
              case Op.Sqrt: v = Math.sqrt(x); break;
              case Op.Floor: v = Math.floor(x); break;
              case Op.EaseIn: v = easeIn(x); break;
              case Op.EaseOut: v = easeOut(x); break;
              case Op.EaseInOut: v = easeInOut(x); break;
              case Op.EaseOutIn: v = easeOutIn(x); break;
              case Op.WaveTriangle: v = triangle(x); break;
              case Op.WaveSquare: v = remEuclid(x, 1) < 0.5 ? 1 : -1; break;
              default: v = remEuclid(x, 1);
            }
          }
        }
      }
      stack.push(v);
    }
    const v = stack.pop() ?? 0;
    return Number.isFinite(v) ? v : 0;
  }
}
