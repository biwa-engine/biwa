/**
 * canvas の図形 (ABI 18。`docs/media-object-model.md` の「図形」)。
 *
 * ネイティブの `crates/core/src/figure.rs` と同じ規則で、std が組んだパス (図形の位置からのずれ。値ごとに長さの単位) を px に直し、
 * 角を丸め、円弧を 3 次ベジェにする (片方を変えたらもう片方も)。描くのは Canvas 2D (`rasterize`)。
 */

/** 長さの単位の番号 (0 cw・1 ch・2 gw・3 gh)。 */
export type LengthUnit = 0 | 1 | 2 | 3;

export interface Length {
  value: number;
  unit: LengthUnit;
}

export function lengthUnit(raw: number): LengthUnit {
  return (raw & 3) as LengthUnit;
}

/** px に直す。`unit` は canvas の単位 1 つの px、`pb` は親の箱の大きさ [px]。 */
export function lengthPx(l: Length, unit: readonly [number, number], pb: readonly [number, number]): number {
  switch (l.unit) {
    case 0:
      return l.value * unit[0];
    case 1:
      return l.value * unit[1];
    case 2:
      return (l.value / 100) * pb[0];
    default:
      return (l.value / 100) * pb[1];
  }
}

/** パスの点 (図形の位置からのずれ。y は上が正)。 */
export type Point = [Length, Length];

/** パスの命令。 */
export type PathCmd =
  | { op: "move" | "line"; p: Point }
  | { op: "quad"; c: Point; p: Point }
  | { op: "cubic"; c1: Point; c2: Point; p: Point }
  | { op: "arc"; p: Point; rx: Length; ry: Length; large: boolean; clockwise: boolean }
  | { op: "close" };

/**
 * `sys_canvas_figure_path` の引数から作る。`units` は値ごとの長さの単位 (値 i がビット 2i〜2i+1) と、ビット 12 が大きい方の弧、
 * 13 が時計回り。知らない命令なら null。
 */
export function pathCmdFromRaw(op: number, v: readonly number[], units: number): PathCmd | null {
  const l = (i: number): Length => ({ value: v[i], unit: lengthUnit(units >> (2 * i)) });
  const p = (i: number): Point => [l(i), l(i + 1)];
  switch (op) {
    case 0:
      return { op: "move", p: p(0) };
    case 1:
      return { op: "line", p: p(0) };
    case 2:
      return { op: "quad", c: p(0), p: p(2) };
    case 3:
      return { op: "cubic", c1: p(0), c2: p(2), p: p(4) };
    case 4:
      return { op: "arc", p: p(0), rx: l(2), ry: l(3), large: (units & (1 << 12)) !== 0, clockwise: (units & (1 << 13)) !== 0 };
    case 5:
      return { op: "close" };
    default:
      return null;
  }
}

export type FillRule = "nonzero" | "evenodd";
export type LineCap = "butt" | "round" | "square";
export type LineJoin = "miter" | "round" | "bevel";

/** 図形の書式 (`sys_canvas_figure_style`)。色は物体のパラメータ (`FILL_COLOR`・`STROKE_COLOR`)。 */
export interface FigureStyle {
  fill: FillRule | null;
  stroke: Length | null;
  cap: LineCap;
  join: LineJoin;
  miterLimit: number;
  corner: Length;
  softness: Length;
}

export const DEFAULT_STYLE: FigureStyle = {
  fill: "nonzero",
  stroke: null,
  cap: "butt",
  join: "miter",
  miterLimit: 4,
  corner: { value: 0, unit: 1 },
  softness: { value: 0, unit: 1 },
};

/** `sys_canvas_figure_style` の引数から作る。誤りなら null。 */
export function styleFromRaw(
  fill: number,
  strokeWidth: number,
  strokeUnit: number,
  cap: number,
  join: number,
  miterLimit: number,
  corner: [number, number],
  softness: [number, number],
): FigureStyle | null {
  const fills: Array<FillRule | null> = [null, "nonzero", "evenodd"];
  const caps: LineCap[] = ["butt", "round", "square"];
  const joins: LineJoin[] = ["miter", "round", "bevel"];
  if (!(fill in fills) || !(cap in caps) || !(join in joins)) return null;
  return {
    fill: fills[fill],
    stroke: strokeUnit < 0 ? null : { value: strokeWidth, unit: lengthUnit(strokeUnit) },
    cap: caps[cap],
    join: joins[join],
    miterLimit: Number.isFinite(miterLimit) && miterLimit >= 1 ? miterLimit : 4,
    corner: { value: Math.max(corner[0], 0), unit: lengthUnit(corner[1]) },
    softness: { value: Math.max(softness[0], 0), unit: lengthUnit(softness[1]) },
  };
}

/** 塗りの色の物体のパラメータ (r・g・b・a の 4 つ。0〜255)。 */
export const FILL_COLOR = 20;
/** 線の色の物体のパラメータ。 */
export const STROKE_COLOR = 24;

/** 図形の物体の中身。 */
export interface FigureSpec {
  /** 楕円 1 つか (粒の元にしたとき、粒ごとのぼかしを計算できる)。 */
  ellipse: boolean;
  /** 箱の半分の幅・高さ。 */
  half: [Length, Length];
  path: PathCmd[];
  style: FigureStyle;
}

/** 箱の大きさ [px]。 */
export function figureSize(spec: FigureSpec, unit: readonly [number, number], pb: readonly [number, number]): [number, number] {
  return [Math.max(lengthPx(spec.half[0], unit, pb) * 2, 0), Math.max(lengthPx(spec.half[1], unit, pb) * 2, 0)];
}

/** px のパスの区間 (図形の位置が原点、y は下が正)。 */
export type Seg =
  | { op: "move" | "line"; x: number; y: number }
  | { op: "quad"; a: number; b: number; x: number; y: number }
  | { op: "cubic"; a: number; b: number; c: number; d: number; x: number; y: number }
  | { op: "close" };

/** パスを px に直し、角を丸め、円弧をベジェにする。 */
export function pxPath(spec: FigureSpec, unit: readonly [number, number], pb: readonly [number, number]): Seg[] {
  const pt = (p: Point): [number, number] => [lengthPx(p[0], unit, pb), -lengthPx(p[1], unit, pb)];
  const out: Seg[] = [];
  let start: [number, number] = [0, 0];
  let at: [number, number] = [0, 0];
  for (const cmd of spec.path) {
    switch (cmd.op) {
      case "move":
        at = pt(cmd.p);
        start = at;
        out.push({ op: "move", x: at[0], y: at[1] });
        break;
      case "line":
        at = pt(cmd.p);
        out.push({ op: "line", x: at[0], y: at[1] });
        break;
      case "quad": {
        at = pt(cmd.p);
        const c = pt(cmd.c);
        out.push({ op: "quad", a: c[0], b: c[1], x: at[0], y: at[1] });
        break;
      }
      case "cubic": {
        at = pt(cmd.p);
        const [c1, c2] = [pt(cmd.c1), pt(cmd.c2)];
        out.push({ op: "cubic", a: c1[0], b: c1[1], c: c2[0], d: c2[1], x: at[0], y: at[1] });
        break;
      }
      case "arc": {
        const to = pt(cmd.p);
        arcToCubics(at, to, Math.abs(lengthPx(cmd.rx, unit, pb)), Math.abs(lengthPx(cmd.ry, unit, pb)), cmd.large, cmd.clockwise, out);
        at = to;
        break;
      }
      case "close":
        out.push({ op: "close" });
        at = start;
        break;
    }
  }
  const r = lengthPx(spec.style.corner, unit, pb);
  return r > 0 ? roundCorners(out, r) : out;
}

/** 線と角が外へはみ出す幅 [px] (塗りだけなら 0)。 */
export function strokePad(spec: FigureSpec, unit: readonly [number, number], pb: readonly [number, number]): number {
  if (spec.style.stroke === null) return 0;
  const half = Math.max(lengthPx(spec.style.stroke, unit, pb), 0) / 2;
  const join = spec.style.join === "miter" ? Math.max(spec.style.miterLimit, 1) : 1;
  const cap = spec.style.cap === "square" ? Math.SQRT2 : 1;
  return half * Math.max(join, cap);
}

/** 点と制御点の外接矩形 [x0, y0, x1, y1]。空なら null。 */
export function segBounds(segs: readonly Seg[]): [number, number, number, number] | null {
  let b: [number, number, number, number] | null = null;
  const add = (x: number, y: number): void => {
    b = b === null ? [x, y, x, y] : [Math.min(b[0], x), Math.min(b[1], y), Math.max(b[2], x), Math.max(b[3], y)];
  };
  for (const s of segs) {
    if (s.op === "move" || s.op === "line") add(s.x, s.y);
    else if (s.op === "quad") {
      add(s.a, s.b);
      add(s.x, s.y);
    } else if (s.op === "cubic") {
      add(s.a, s.b);
      add(s.c, s.d);
      add(s.x, s.y);
    }
  }
  return b;
}

/** SVG の円弧 (端点で決める形) を 3 次ベジェにする。半径が 0 なら直線。 */
function arcToCubics(
  from: [number, number],
  to: [number, number],
  rx0: number,
  ry0: number,
  large: boolean,
  sweep: boolean,
  out: Seg[],
): void {
  const [x1, y1] = from;
  const [x2, y2] = to;
  if (Math.abs(x1 - x2) < 1e-9 && Math.abs(y1 - y2) < 1e-9) return;
  if (rx0 < 1e-9 || ry0 < 1e-9) {
    out.push({ op: "line", x: x2, y: y2 });
    return;
  }
  let rx = rx0;
  let ry = ry0;
  const dx = (x1 - x2) / 2;
  const dy = (y1 - y2) / 2;
  const lambda = (dx * dx) / (rx * rx) + (dy * dy) / (ry * ry);
  if (lambda > 1) {
    const k = Math.sqrt(lambda);
    rx *= k;
    ry *= k;
  }
  const num = rx * rx * ry * ry - rx * rx * dy * dy - ry * ry * dx * dx;
  const den = rx * rx * dy * dy + ry * ry * dx * dx;
  let coef = den > 0 ? Math.sqrt(Math.max(num / den, 0)) : 0;
  if (large === sweep) coef = -coef;
  const cxp = (coef * rx * dy) / ry;
  const cyp = (-coef * ry * dx) / rx;
  const cx = cxp + (x1 + x2) / 2;
  const cy = cyp + (y1 + y2) / 2;
  const angle = (ux: number, uy: number, vx: number, vy: number): number => {
    const dot = ux * vx + uy * vy;
    const len = Math.hypot(ux, uy) * Math.hypot(vx, vy);
    const a = Math.acos(Math.min(Math.max(dot / len, -1), 1));
    return ux * vy - uy * vx < 0 ? -a : a;
  };
  const ux = (dx - cxp) / rx;
  const uy = (dy - cyp) / ry;
  const vx = (-dx - cxp) / rx;
  const vy = (-dy - cyp) / ry;
  const theta1 = angle(1, 0, ux, uy);
  let delta = angle(ux, uy, vx, vy);
  if (!sweep && delta > 0) delta -= 2 * Math.PI;
  else if (sweep && delta < 0) delta += 2 * Math.PI;
  ellipseArc(cx, cy, rx, ry, theta1, delta, out);
}

/** 中心 (cx, cy)・半径 (rx, ry) の楕円の、角度 `start` から `delta` だけの弧を 3 次ベジェで足す。 */
function ellipseArc(cx: number, cy: number, rx: number, ry: number, start: number, delta: number, out: Seg[]): void {
  const n = Math.max(Math.ceil(Math.abs(delta) / (Math.PI / 2) - 1e-9), 1);
  const step = delta / n;
  const k = (4 / 3) * Math.tan(step / 4);
  for (let i = 0; i < n; i++) {
    const a0 = start + step * i;
    const a1 = a0 + step;
    const [c0, s0, c1, s1] = [Math.cos(a0), Math.sin(a0), Math.cos(a1), Math.sin(a1)];
    out.push({
      op: "cubic",
      a: cx + rx * (c0 - k * s0),
      b: cy + ry * (s0 + k * c0),
      c: cx + rx * (c1 + k * s1),
      d: cy + ry * (s1 - k * c1),
      x: cx + rx * c1,
      y: cy + ry * s1,
    });
  }
}

function dist(a: readonly [number, number], b: readonly [number, number]): number {
  return Math.hypot(a[0] - b[0], a[1] - b[1]);
}

/** 直線と直線の継ぎ目の角を、半径 `r` の円弧で丸める。曲線に接する角と、閉じていない線の端は丸めない。 */
export function roundCorners(segs: readonly Seg[], r: number): Seg[] {
  const out: Seg[] = [];
  let i = 0;
  while (i < segs.length) {
    const first = segs[i];
    if (first.op !== "move") {
      out.push(first);
      i++;
      continue;
    }
    let j = i + 1;
    while (j < segs.length && segs[j].op !== "move") j++;
    const contour = segs.slice(i + 1, j);
    const closed = contour.length > 0 && contour[contour.length - 1].op === "close";
    const body = closed ? contour.slice(0, -1) : contour;
    if (body.length > 0 && body.every((s) => s.op === "line")) {
      const pts: Array<[number, number]> = [[first.x, first.y]];
      for (const s of body) if (s.op === "line") pts.push([s.x, s.y]);
      if (closed && pts.length > 1 && dist(pts[0], pts[pts.length - 1]) < 1e-9) pts.pop();
      roundPolyline(pts, closed, r, out);
    } else {
      out.push(first, ...contour);
    }
    i = j;
  }
  return out;
}

interface Rounded {
  t1: [number, number];
  t2: [number, number];
  center: [number, number];
  radius: number;
}

function roundCorner(a: [number, number], p: [number, number], b: [number, number], r: number): Rounded | null {
  const la = dist(p, a);
  const lb = dist(p, b);
  if (la < 1e-9 || lb < 1e-9) return null;
  const ua: [number, number] = [(a[0] - p[0]) / la, (a[1] - p[1]) / la];
  const ub: [number, number] = [(b[0] - p[0]) / lb, (b[1] - p[1]) / lb];
  const cos = Math.min(Math.max(ua[0] * ub[0] + ua[1] * ub[1], -1), 1);
  const half = Math.acos(cos) / 2;
  if (half < 1e-6 || Math.PI / 2 - half < 1e-6) return null;
  let d = r / Math.tan(half);
  const limit = Math.min(la, lb) / 2;
  let radius = r;
  if (d > limit) {
    d = limit;
    radius = d * Math.tan(half);
  }
  const t1: [number, number] = [p[0] + ua[0] * d, p[1] + ua[1] * d];
  const t2: [number, number] = [p[0] + ub[0] * d, p[1] + ub[1] * d];
  const bis: [number, number] = [ua[0] + ub[0], ua[1] + ub[1]];
  const bl = Math.hypot(bis[0], bis[1]);
  if (bl < 1e-12) return null;
  const k = radius / Math.sin(half) / bl;
  return { t1, t2, center: [p[0] + bis[0] * k, p[1] + bis[1] * k], radius };
}

function shortArc(c: [number, number], r: number, from: [number, number], to: [number, number], out: Seg[]): void {
  const start = Math.atan2(from[1] - c[1], from[0] - c[0]);
  let delta = Math.atan2(to[1] - c[1], to[0] - c[0]) - start;
  while (delta > Math.PI) delta -= 2 * Math.PI;
  while (delta < -Math.PI) delta += 2 * Math.PI;
  ellipseArc(c[0], c[1], r, r, start, delta, out);
}

function roundPolyline(pts: Array<[number, number]>, closed: boolean, r: number, out: Seg[]): void {
  const n = pts.length;
  if (n < 2 || (closed && n < 3)) {
    if (n > 0) {
      out.push({ op: "move", x: pts[0][0], y: pts[0][1] });
      for (const p of pts.slice(1)) out.push({ op: "line", x: p[0], y: p[1] });
      if (closed) out.push({ op: "close" });
    }
    return;
  }
  const corners = pts.map((_, i) =>
    !closed && (i === 0 || i === n - 1) ? null : roundCorner(pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n], r),
  );
  const first = corners[0]?.t2 ?? pts[0];
  out.push({ op: "move", x: first[0], y: first[1] });
  const last = closed ? n : n - 1;
  for (let k = 1; k <= last; k++) {
    const i = k % n;
    const c = corners[i];
    if (c !== null) {
      out.push({ op: "line", x: c.t1[0], y: c.t1[1] });
      shortArc(c.center, c.radius, c.t1, c.t2, out);
    } else {
      out.push({ op: "line", x: pts[i][0], y: pts[i][1] });
    }
  }
  if (closed) out.push({ op: "close" });
}

/** 図形をテクスチャに描く指示 (ネイティブの `FigureRaster`)。 */
export interface FigureRaster {
  width: number;
  height: number;
  /** テクスチャの px のパス (左上が原点)。 */
  segs: Seg[];
  fill: { color: readonly number[]; rule: FillRule } | null;
  stroke: { color: readonly number[]; width: number; cap: LineCap; join: LineJoin; miterLimit: number } | null;
}

/** 中身の鍵 (同じなら描き直さない)。 */
export function rasterKey(r: FigureRaster): string {
  return JSON.stringify(r);
}

/** 平行移動と拡大 (`(p + offset) * scale`) した区間。 */
export function transformSegs(segs: readonly Seg[], offset: [number, number], scale: number): Seg[] {
  const tx = (x: number): number => (x + offset[0]) * scale;
  const ty = (y: number): number => (y + offset[1]) * scale;
  return segs.map((s) => {
    switch (s.op) {
      case "move":
      case "line":
        return { op: s.op, x: tx(s.x), y: ty(s.y) };
      case "quad":
        return { op: "quad", a: tx(s.a), b: ty(s.b), x: tx(s.x), y: ty(s.y) };
      case "cubic":
        return { op: "cubic", a: tx(s.a), b: ty(s.b), c: tx(s.c), d: ty(s.d), x: tx(s.x), y: ty(s.y) };
      case "close":
        return s;
    }
  });
}

/** 図形を Canvas 2D に描く (`canvas` の大きさは `raster` に合わせる)。 */
export function rasterize(raster: FigureRaster, canvas: HTMLCanvasElement | OffscreenCanvas): void {
  canvas.width = Math.max(raster.width, 1);
  canvas.height = Math.max(raster.height, 1);
  const ctx = canvas.getContext("2d") as CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D | null;
  if (ctx === null) return;
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.beginPath();
  for (const s of raster.segs) {
    if (s.op === "move") ctx.moveTo(s.x, s.y);
    else if (s.op === "line") ctx.lineTo(s.x, s.y);
    else if (s.op === "quad") ctx.quadraticCurveTo(s.a, s.b, s.x, s.y);
    else if (s.op === "cubic") ctx.bezierCurveTo(s.a, s.b, s.c, s.d, s.x, s.y);
    else ctx.closePath();
  }
  const css = (c: readonly number[]): string => `rgba(${c[0]}, ${c[1]}, ${c[2]}, ${c[3] / 255})`;
  if (raster.fill !== null) {
    ctx.fillStyle = css(raster.fill.color);
    ctx.fill(raster.fill.rule);
  }
  if (raster.stroke !== null && raster.stroke.width > 0) {
    ctx.strokeStyle = css(raster.stroke.color);
    ctx.lineWidth = raster.stroke.width;
    ctx.lineCap = raster.stroke.cap;
    ctx.lineJoin = raster.stroke.join;
    ctx.miterLimit = raster.stroke.miterLimit;
    ctx.stroke();
  }
}
