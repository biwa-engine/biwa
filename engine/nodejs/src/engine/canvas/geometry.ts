/**
 * canvas の物体の大きさ・位置・箱・変換を px で求める (ABI 16)。
 *
 * ネイティブの `crates/core/src/canvas.rs` の `Frame`・`collect_resolutions` と同じ規則である (片方を変えたらもう片方も)。
 * 座標はどれも px で、y は下向き。物体の中の座標の原点は軸 (anchor) の点。
 *
 * - x / y / w / h は canvas の単位 (canvas の範囲が -50..50) か、グループの単位 (入っているグループの箱の範囲が -50..50。
 *   原点は箱の中心)。どちらかは作るときにパラメータごとに決める (`units` のビット)。根の箱は canvas。
 * - Sized のグループの箱は自分の矩形、Auto のグループの箱は canvas の単位で置いた子の落ち着いた値の外接矩形。
 */

import { figureSize, type FigureSpec } from "./figure";

/** パラメータの番号 (ネイティブの `canvas::Param` と同じ)。 */
export const Param = {
  X: 0,
  Y: 1,
  W: 2,
  H: 3,
  Alpha: 4,
  Theta: 5,
  AnchorX: 6,
  AnchorY: 7,
  ScaleX: 8,
  ScaleY: 9,
  /** マスクの rule / wipe の進み具合 (0〜1)。マスクだけが持つ。 */
  MaskProgress: 10,
  /** マスクの rule / wipe の境目のぼかし (0〜1)。マスクだけが持つ。 */
  MaskVague: 11,
  /** 横の軸 (x 軸) のまわりの回転 [度]。正で上端が手前へ倒れる (x 右・y 上・z 手前の右手系)。 */
  Phi: 12,
  /** 縦の軸 (y 軸) のまわりの回転 [度]。正で右端が奥へ行く。 */
  Psi: 13,
  /** 横のせん断 [度] (`x' = x + tan(a) y`。正で上が右へ傾く)。 */
  ShearX: 14,
  /** 縦のせん断 [度] (`y' = y + tan(b) x`。正で右が上がる)。 */
  ShearY: 15,
  /** 視点の距離 (canvas の高さの 1/100 が 1)。グループだけが持つ。0 以下なら奥行きを付けない。 */
  Perspective: 16,
} as const;

export const PARAM_COUNT = 17;

/** グループと canvas の根の視点の距離の既定値 (canvas の高さの 2 倍)。 */
export const DEFAULT_PERSPECTIVE = 200;

/** せん断の角度の上限 [度]。 */
const MAX_SHEAR = 89;

/** `units` のビット: x / y / w / h がグループの単位。 */
export const UNIT_X = 1;
export const UNIT_Y = 2;
export const UNIT_W = 4;
export const UNIT_H = 8;

/** `sys_canvas_animation_attach` の flags: 式の値がグループの単位。 */
export const GROUP_UNITS = 4;

/** 大きさの決め方 (0: w / h のとおり、1: 縦横比を保って w × h に収める)。 */
export const Fit = { Exact: 0, Contain: 1 } as const;

/** マスクの種類 (`sys_canvas_mask_create` の `kind`)。 */
export const MaskKind = { Alpha: 0, Luminance: 1, Rule: 2, Wipe: 3 } as const;

export type Kind = "image" | "color" | "group" | "mask" | "nodemask" | "particles" | "text" | "figure";

/** マスク (画像のマスクと物体を元にしたマスク)。描かず、親の物体に掛かる。 */
export function isMaskKind(kind: Kind): boolean {
  return kind === "mask" || kind === "nodemask";
}

/** 求めるのに要る物体の性質。 */
export interface GeoObject {
  readonly id: number;
  readonly kind: Kind;
  readonly canvasId: number;
  readonly parentId: number | null;
  readonly zIndex: number;
  readonly order: number;
  readonly units: number;
  readonly fit: number;
  /** 大きさを指定したグループか。 */
  readonly sized: boolean;
  /** 画像の元の大きさ [px]。画像が無い (色・グループ・画像の無いマスク) か読めていなければ null。 */
  readonly natural: { w: number; h: number } | null;
  /** 画像を使うか (画像・画像のあるマスク)。 */
  readonly hasImage: boolean;
  /** 負の w / h と Contain を決め終えたか。 */
  readonly resolved: boolean;
  readonly mask: number | null;
  /** 描かない物体 (参照。ABI 18)。中身も描かれない。 */
  readonly reference: boolean;
  /** 図形の中身 (`kind` が "figure" のときだけ)。 */
  readonly figure: FigureSpec | null;
}

export interface GeoValues {
  value(id: number, param: number): number;
  /** 落ち着いた値 (アニメーションを除く)。 */
  base(id: number, param: number): number;
}

/** 2x3 のアフィン変換 (`x' = a x + b y + tx`, `y' = c x + d y + ty`)。 */
export interface Affine {
  a: number;
  b: number;
  c: number;
  d: number;
  tx: number;
  ty: number;
}

export const IDENTITY: Affine = { a: 1, b: 0, c: 0, d: 1, tx: 0, ty: 0 };

/** `m · n` (先に n、次に m)。`then` という名前にしないこと (モジュールが thenable になり、動的 import が終わらない)。 */
export function multiply(m: Affine, n: Affine): Affine {
  return {
    a: m.a * n.a + m.b * n.c,
    b: m.a * n.b + m.b * n.d,
    c: m.c * n.a + m.d * n.c,
    d: m.c * n.b + m.d * n.d,
    tx: m.a * n.tx + m.b * n.ty + m.tx,
    ty: m.c * n.tx + m.d * n.ty + m.ty,
  };
}

export function apply(m: Affine, x: number, y: number): [number, number] {
  return [m.a * x + m.b * y + m.tx, m.c * x + m.d * y + m.ty];
}

/** 画面の上の拡大率 (縦横の大きい方)。 */
export function magnitude(m: Affine): number {
  return Math.max(Math.hypot(m.a, m.c), Math.hypot(m.b, m.d));
}

/** 位置 (px, py)・回転 (biwa の度。正は反時計回り)・拡大率。 */
export function place(px: number, py: number, theta: number, sx: number, sy: number): Affine {
  // 描画は y が下向きなので、反時計回りは負の角度になる。
  const r = (-theta * Math.PI) / 180;
  const s = Math.sin(r);
  const c = Math.cos(r);
  return { a: c * sx, b: -s * sy, c: s * sx, d: c * sy, tx: px, ty: py };
}

/**
 * 3x3 の射影変換 (行の順の 9 個。同次座標 `(X, Y, W) = m · (x, y, 1)`、写った点は `(X / W, Y / W)`)。
 * 回転の残り 2 軸と親の perspective が無ければアフィン (最後の行が 0, 0, 1)。ネイティブの `Projective`。
 */
export type Projective = readonly number[];

/** 写った点の W がこれ以下なら見る人の後ろとみなす。 */
export const MIN_W = 1e-6;
/** 外接矩形を求めるときの座標の上限 [px]。 */
const MAX_EXTENT = 100_000;

export const PROJECTIVE_IDENTITY: Projective = [1, 0, 0, 0, 1, 0, 0, 0, 1];

/** `m · n` (先に n、次に m)。 */
export function projMultiply(m: Projective, n: Projective): Projective {
  const out = new Array<number>(9).fill(0);
  for (let r = 0; r < 3; r++) {
    for (let c = 0; c < 3; c++) {
      let v = 0;
      for (let k = 0; k < 3; k++) v += m[r * 3 + k] * n[k * 3 + c];
      out[r * 3 + c] = v;
    }
  }
  return out;
}

/** 逆の変換 (特異なら null)。 */
export function projInverse(m: Projective): Projective | null {
  const [a, b, c, d, e, f, g, h, i] = m;
  const A = e * i - f * h;
  const B = -(d * i - f * g);
  const C = d * h - e * g;
  const det = a * A + b * B + c * C;
  if (Math.abs(det) < 1e-12) return null;
  const adj = [A, -(b * i - c * h), b * f - c * e, B, a * i - c * g, -(a * f - c * d), C, -(a * h - b * g), a * e - b * d];
  return adj.map((v) => v / det);
}

export function fromAffine(a: Affine): Projective {
  return [a.a, a.b, a.tx, a.c, a.d, a.ty, 0, 0, 1];
}

/** アフィンならその形 (W を 1 に揃える)。射影なら null。 */
export function toAffine(m: Projective): Affine | null {
  if (m[6] !== 0 || m[7] !== 0 || !(m[8] > MIN_W)) return null;
  const k = m[8];
  return { a: m[0] / k, b: m[1] / k, tx: m[2] / k, c: m[3] / k, d: m[4] / k, ty: m[5] / k };
}

/** 同次座標 (X, Y, W)。 */
export function projApplyH(m: Projective, x: number, y: number): [number, number, number] {
  return [m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5], m[6] * x + m[7] * y + m[8]];
}

/** 写った点。見る人の後ろの点は遠くへ飛ばす。 */
export function projApply(m: Projective, x: number, y: number): [number, number] {
  const [hx, hy, w] = projApplyH(m, x, y);
  if (w <= MIN_W) return [Math.sign(hx) * MAX_EXTENT, Math.sign(hy) * MAX_EXTENT];
  const clamp = (v: number): number => Math.min(Math.max(v, -MAX_EXTENT), MAX_EXTENT);
  return [clamp(hx / w), clamp(hy / w)];
}

/** 点 (x, y) での拡大率 (写像の微分の大きい方の特異値)。 */
export function scaleAt(m: Projective, x: number, y: number): number {
  const [hx, hy, w] = projApplyH(m, x, y);
  if (w <= MIN_W) return 0;
  const px = hx / w;
  const py = hy / w;
  const j0 = (m[0] - m[6] * px) / w;
  const j1 = (m[1] - m[7] * px) / w;
  const j2 = (m[3] - m[6] * py) / w;
  const j3 = (m[4] - m[7] * py) / w;
  const a = j0 * j0 + j2 * j2;
  const b = j0 * j1 + j2 * j3;
  const d = j1 * j1 + j3 * j3;
  const mean = (a + d) / 2;
  return Math.sqrt(mean + Math.sqrt(((a - d) / 2) ** 2 + b * b));
}

/** 原点での線形近似 (原点の行き先と、そこでの微分)。原点が見る人の後ろなら大きさ 0 にする。 */
export function linearize(m: Projective): Affine {
  const [hx, hy, w] = projApplyH(m, 0, 0);
  if (w <= MIN_W) return { a: 0, b: 0, c: 0, d: 0, tx: 0, ty: 0 };
  const ox = hx / w;
  const oy = hy / w;
  return {
    a: (m[0] - m[6] * ox) / w,
    b: (m[1] - m[7] * ox) / w,
    c: (m[3] - m[6] * oy) / w,
    d: (m[4] - m[7] * oy) / w,
    tx: ox,
    ty: oy,
  };
}

/** 矩形 `b` の角と中心での最大の拡大率。 */
export function magnitudeOver(m: Projective, b: Bounds): number {
  const pts: Array<[number, number]> = [
    [b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1], [(b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2],
  ];
  return Math.max(0, ...pts.map(([x, y]) => scaleAt(m, x, y)));
}

type M3 = number[][];

function mul3(a: M3, b: M3): M3 {
  return [0, 1, 2].map((r) => [0, 1, 2].map((c) => a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]));
}

const rad = (deg: number): number => (deg * Math.PI) / 180;

/**
 * 物体の変換 (ネイティブの `Projective::place`)。位置 (px, py)・回転 (度。theta は反時計回り、phi は上端が手前、psi は右端が奥)・
 * せん断 (度)・拡大率を、軸の点が原点の物体の中の座標 (px、y は下向き) に掛けて、親の平面に写す。
 * `distance` は親の視点の距離 [px] (0 以下なら奥行きを付けない)、`origin` は視点の正面の点 (親の中の座標)。
 */
export function placeProjective(
  px: number,
  py: number,
  rotation: [number, number, number],
  shear: [number, number],
  sx: number,
  sy: number,
  distance: number,
  origin: [number, number],
): Projective {
  const [theta, phi, psi] = rotation.map(rad);
  const rz: M3 = [[Math.cos(theta), -Math.sin(theta), 0], [Math.sin(theta), Math.cos(theta), 0], [0, 0, 1]];
  const rx: M3 = [[1, 0, 0], [0, Math.cos(phi), -Math.sin(phi)], [0, Math.sin(phi), Math.cos(phi)]];
  const ry: M3 = [[Math.cos(psi), 0, Math.sin(psi)], [0, 1, 0], [-Math.sin(psi), 0, Math.cos(psi)]];
  const clampShear = (v: number): number => Math.tan(rad(Math.min(Math.max(v, -MAX_SHEAR), MAX_SHEAR)));
  const sh: M3 = [[1, clampShear(shear[0]), 0], [clampShear(shear[1]), 1, 0], [0, 0, 1]];
  const sc: M3 = [[sx, 0, 0], [0, sy, 0], [0, 0, 1]];
  const l = mul3(rz, mul3(rx, mul3(ry, mul3(sh, sc))));
  // y が上向き・z が手前の右手系で組んだものを、y が下向きの座標に直す。
  const a = l[0][0];
  const b = -l[0][1];
  const c = -l[1][0];
  const d = l[1][1];
  const zx = l[2][0];
  const zy = -l[2][1];
  if (distance <= 0 || (zx === 0 && zy === 0)) return [a, b, px, c, d, py, 0, 0, 1];
  const gx = zx / distance;
  const gy = zy / distance;
  const [ox, oy] = origin;
  return [a - ox * gx, b - ox * gy, px, c - oy * gx, d - oy * gy, py, -gx, -gy, 1];
}

/** 箱 (グループの単位の基準)。物体の中の座標で、中心と大きさ。 */
export interface BoxPx {
  cx: number;
  cy: number;
  w: number;
  h: number;
}

/** 矩形 (x0, y0) から (x1, y1)。 */
export interface Bounds {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

export function boxBounds(b: BoxPx): Bounds {
  return { x0: b.cx - b.w / 2, y0: b.cy - b.h / 2, x1: b.cx + b.w / 2, y1: b.cy + b.h / 2 };
}

export function union(a: Bounds, b: Bounds): Bounds {
  return { x0: Math.min(a.x0, b.x0), y0: Math.min(a.y0, b.y0), x1: Math.max(a.x1, b.x1), y1: Math.max(a.y1, b.y1) };
}

/** 中心 `center`、半分の大きさ `half` の矩形を `m` で写した外接矩形。 */
export function quadBounds(m: Affine | Projective, cx: number, cy: number, hw: number, hh: number): Bounds {
  let b: Bounds = { x0: Infinity, y0: Infinity, x1: -Infinity, y1: -Infinity };
  for (const [sx, sy] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
    const px = cx + sx * hw;
    const py = cy + sy * hh;
    const [x, y] = "a" in m ? apply(m, px, py) : projApply(m, px, py);
    b = { x0: Math.min(b.x0, x), y0: Math.min(b.y0, y), x1: Math.max(b.x1, x), y1: Math.max(b.y1, y) };
  }
  return b;
}

/** 画像の大きさ [px]。負の w / h (指定しない) は元の大きさから決める。 */
export function autoSize(w: number, h: number, natural: { w: number; h: number }): [number, number] {
  const { w: nw, h: nh } = natural;
  if (nw <= 0 || nh <= 0) return [0, 0];
  if (w < 0 && h < 0) return [nw, nh];
  if (w < 0) return [nw * (h / nh), h];
  if (h < 0) return [w, nh * (w / nw)];
  return [w, h];
}

/** px の大きさを、その物体の単位の値に直す。 */
export function toUnits(units: number, pw: number, ph: number, pb: BoxPx, unit: [number, number]): [number, number] {
  const w = units & UNIT_W ? (pb.w > 0 ? (pw / pb.w) * 100 : 0) : pw / unit[0];
  const h = units & UNIT_H ? (pb.h > 0 ? (ph / pb.h) * 100 : 0) : ph / unit[1];
  return [w, h];
}

/** オブジェクトの木と値の読み方。 */
export class Frame {
  private readonly objects: ReadonlyMap<number, GeoObject>;
  private readonly values: GeoValues;
  /** canvas の単位 1 つが何 px か (横, 縦)。 */
  readonly unit: [number, number];

  constructor(objects: ReadonlyMap<number, GeoObject>, values: GeoValues, unit: [number, number]) {
    this.objects = objects;
    this.values = values;
    this.unit = unit;
  }

  object(id: number): GeoObject {
    const o = this.objects.get(id);
    if (o === undefined) throw new Error(`no canvas object ${id}`);
    return o;
  }

  v(id: number, p: number, base: boolean): number {
    return base ? this.values.base(id, p) : this.values.value(id, p);
  }

  /** 親 `parent` の描く子 (マスクと参照を除く) を、描く順 (z_index, 作った順) に並べる。 */
  children(canvasId: number, parent: number | null): GeoObject[] {
    return this.childrenAll(canvasId, parent).filter((o) => !o.reference);
  }

  /** 親 `parent` の子 (マスクを除く。参照も含む) を、描く順に並べる。 */
  childrenAll(canvasId: number, parent: number | null): GeoObject[] {
    const out: GeoObject[] = [];
    for (const o of this.objects.values()) {
      if (o.canvasId === canvasId && o.parentId === parent && !isMaskKind(o.kind)) out.push(o);
    }
    return out.sort((a, b) => a.zIndex - b.zIndex || a.order - b.order);
  }

  /** 位置 [px] (親の中の座標)。`pb` は親の箱。 */
  position(id: number, pb: BoxPx, base: boolean): [number, number] {
    const units = this.object(id).units;
    const x = this.v(id, Param.X, base);
    const y = this.v(id, Param.Y, base);
    const px = units & UNIT_X ? pb.cx + (x / 100) * pb.w : x * this.unit[0];
    const py = units & UNIT_Y ? pb.cy - (y / 100) * pb.h : -y * this.unit[1];
    return [px, py];
  }

  /** w / h の値 [px] (負なら指定しない)。 */
  rawSize(id: number, pb: BoxPx, base: boolean): [number, number] {
    const units = this.object(id).units;
    const toPx = (v: number, group: boolean, boxLen: number, unit: number): number =>
      v < 0 ? -1 : group ? (v / 100) * boxLen : v * unit;
    return [
      toPx(this.v(id, Param.W, base), (units & UNIT_W) !== 0, pb.w, this.unit[0]),
      toPx(this.v(id, Param.H, base), (units & UNIT_H) !== 0, pb.h, this.unit[1]),
    ];
  }

  /** 自分の矩形の大きさ [px]。画像がまだ読めていない・Auto のグループなら null。 */
  size(id: number, pb: BoxPx, base: boolean): [number, number] | null {
    const o = this.object(id);
    const [w, h] = this.rawSize(id, pb, base);
    if (o.kind === "image" || (o.kind === "mask" && o.hasImage)) {
      return o.natural === null ? null : autoSize(w, h, o.natural);
    }
    if (o.kind === "mask") return [w < 0 ? pb.w : w, h < 0 ? pb.h : h];
    if (o.kind === "group" && !o.sized) return null;
    // 文字の箱は整形した大きさ (w / h は使わない)。
    if (o.kind === "text") return o.natural === null ? null : [o.natural.w, o.natural.h];
    // 図形の箱は std が決めた外接矩形 (線とぼかしは外へはみ出す)。物体を元にしたマスクは自分では置かれない。
    if (o.kind === "figure") return o.figure === null ? null : figureSize(o.figure, this.unit, [pb.w, pb.h]);
    if (o.kind === "nodemask") return null;
    return [Math.max(w, 0), Math.max(h, 0)];
  }

  /** 自分の中の座標 (原点は軸の点) での箱。 */
  ownBox(canvasId: number, id: number, pb: BoxPx, base: boolean): BoxPx | null {
    const o = this.object(id);
    if (o.kind === "group" && !o.sized) return this.autoBox(canvasId, id, base);
    const size = this.size(id, pb, base);
    if (size === null) return null;
    const [w, h] = size;
    // 軸 (anchor) が原点に来るよう、矩形の中心を軸の反対へずらす。
    return { cx: (-this.v(id, Param.AnchorX, base) / 100) * w, cy: (this.v(id, Param.AnchorY, base) / 100) * h, w, h };
  }

  /** 子から決まる箱 (canvas の単位で置いた子の落ち着いた値の外接矩形)。子が無ければ原点の大きさ 0 の箱。 */
  autoBox(canvasId: number, id: number, base: boolean): BoxPx {
    const dummy: BoxPx = { cx: 0, cy: 0, w: 0, h: 0 };
    let all: Bounds | null = null;
    for (const child of this.children(canvasId, id)) {
      if (child.units !== 0) continue;
      const cb = this.ownBox(canvasId, child.id, dummy, base);
      if (cb === null) continue;
      // 奥行きは付けない (平行投影)。視点は箱の中心の正面なので、箱を決めるのに使うと循環する。
      const m = this.transform(child.id, dummy, base, 0, [0, 0]);
      const b = quadBounds(m, cb.cx, cb.cy, cb.w / 2, cb.h / 2);
      all = all === null ? b : union(all, b);
    }
    if (all === null) return dummy;
    return { cx: (all.x0 + all.x1) / 2, cy: (all.y0 + all.y1) / 2, w: all.x1 - all.x0, h: all.y1 - all.y0 };
  }

  /** 親の中での変換 (位置・回転・せん断・拡大率と、親の perspective)。`pb` は親の箱。 */
  local(id: number, pb: BoxPx): Projective {
    const parent = this.object(id).parentId;
    const distance = parent === null ? DEFAULT_PERSPECTIVE : this.v(parent, Param.Perspective, false);
    return this.transform(id, pb, false, distance * this.unit[1], [pb.cx, pb.cy]);
  }

  /** 物体の変換 (`placeProjective`)。 */
  transform(id: number, pb: BoxPx, base: boolean, distance: number, origin: [number, number]): Projective {
    const [px, py] = this.position(id, pb, base);
    return placeProjective(
      px,
      py,
      [this.v(id, Param.Theta, base), this.v(id, Param.Phi, base), this.v(id, Param.Psi, base)],
      [this.v(id, Param.ShearX, base), this.v(id, Param.ShearY, base)],
      this.v(id, Param.ScaleX, base),
      this.v(id, Param.ScaleY, base),
      distance,
      origin,
    );
  }

  /** 根 (canvas) から `id` の親までたどって、親の箱を求める。 */
  parentBox(canvasId: number, id: number, root: BoxPx): BoxPx {
    const chain: number[] = [];
    let at = this.objects.get(id)?.parentId ?? null;
    while (at !== null) {
      chain.push(at);
      at = this.objects.get(at)?.parentId ?? null;
    }
    let pb = root;
    for (const g of chain.reverse()) pb = this.ownBox(canvasId, g, pb, false) ?? pb;
    return pb;
  }

  /**
   * 大きさを決める物体を集める (負の w / h と Contain。ネイティブの `collect_resolutions`)。
   * `settled` は、親の箱が確かなもの (Auto の箱なら canvas の単位の子が全部決まった) か。
   */
  collectResolutions(canvasId: number, parent: number | null, pb: BoxPx, settled: boolean, out: Array<[number, number, number]>): void {
    const list = this.childrenAll(canvasId, parent);
    if (parent !== null) {
      const m = this.object(parent).mask;
      if (m !== null && this.objects.has(m)) list.push(this.object(m));
    }
    for (const o of list) {
      const groupSized = (o.units & (UNIT_W | UNIT_H)) !== 0;
      const ready = settled || !groupSized;
      if (ready && !o.resolved && (o.kind === "image" || o.kind === "mask")) {
        if (o.hasImage && o.natural !== null && o.natural.w > 0 && o.natural.h > 0) {
          const [w, h] = this.rawSize(o.id, pb, true);
          const n = o.natural;
          let size: [number, number];
          if (o.fit === Fit.Contain && w >= 0 && h >= 0) {
            const k = Math.min(w / n.w, h / n.h);
            size = [n.w * k, n.h * k];
          } else {
            size = autoSize(w, h, n);
          }
          out.push([o.id, ...toUnits(o.units, size[0], size[1], pb, this.unit)]);
        } else if (o.kind === "mask" && !o.hasImage) {
          const [w, h] = this.rawSize(o.id, pb, true);
          out.push([o.id, ...toUnits(o.units, w < 0 ? pb.w : w, h < 0 ? pb.h : h, pb, this.unit)]);
        }
      }
      if (o.kind === "group" || o.mask !== null) {
        const own = this.ownBox(canvasId, o.id, pb, true);
        if (own === null) continue;
        let childSettled = true;
        if (o.kind === "group" && !o.sized) {
          // Auto の箱は、canvas の単位の子 (画像) が全部決まってから確かになる。
          childSettled = !this.children(canvasId, o.id).some((c) => c.units === 0 && c.kind === "image" && !c.resolved);
        }
        this.collectResolutions(canvasId, o.id, own, childSettled && (settled || !groupSized), out);
      }
    }
  }
}
