/**
 * canvas の物体の大きさ・位置・箱を px で求める (ABI 13)。
 *
 * ネイティブの `crates/core/src/canvas.rs` の `Frame`・`collect_resolutions` と同じ規則である (片方を変えたらもう片方も)。
 * 座標はどれも px で、y は下向き。物体の中の座標の原点は軸 (anchor) の点。
 *
 * - x / y / w / h は canvas の単位 (canvas の範囲が -50..50) か、グループの単位 (入っているグループの箱の範囲が -50..50。
 *   原点は箱の中心)。どちらかは作るときにパラメータごとに決める (`units` のビット)。根の箱は canvas。
 * - Sized のグループの箱は自分の矩形、Auto のグループの箱は canvas の単位で置いた子の落ち着いた値の外接矩形。
 */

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
} as const;

export const PARAM_COUNT = 12;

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

export type Kind = "image" | "color" | "group" | "mask" | "particles";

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
export function quadBounds(m: Affine, cx: number, cy: number, hw: number, hh: number): Bounds {
  let b: Bounds = { x0: Infinity, y0: Infinity, x1: -Infinity, y1: -Infinity };
  for (const [sx, sy] of [[-1, -1], [1, -1], [1, 1], [-1, 1]]) {
    const [x, y] = apply(m, cx + sx * hw, cy + sy * hh);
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

  /** 親 `parent` の子 (マスクを除く) を、描く順 (z_index, 作った順) に並べる。 */
  children(canvasId: number, parent: number | null): GeoObject[] {
    const out: GeoObject[] = [];
    for (const o of this.objects.values()) {
      if (o.canvasId === canvasId && o.parentId === parent && o.kind !== "mask") out.push(o);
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
      const [px, py] = this.position(child.id, dummy, base);
      const m = place(
        px,
        py,
        this.v(child.id, Param.Theta, base),
        this.v(child.id, Param.ScaleX, base),
        this.v(child.id, Param.ScaleY, base),
      );
      const b = quadBounds(m, cb.cx, cb.cy, cb.w / 2, cb.h / 2);
      all = all === null ? b : union(all, b);
    }
    if (all === null) return dummy;
    return { cx: (all.x0 + all.x1) / 2, cy: (all.y0 + all.y1) / 2, w: all.x1 - all.x0, h: all.y1 - all.y0 };
  }

  /** 親の中での変換 (位置・回転・拡大率)。 */
  local(id: number, pb: BoxPx): Affine {
    const [px, py] = this.position(id, pb, false);
    return place(px, py, this.v(id, Param.Theta, false), this.v(id, Param.ScaleX, false), this.v(id, Param.ScaleY, false));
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
    const list = this.children(canvasId, parent);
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
