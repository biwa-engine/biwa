/**
 * 破片の効果 (`Effect::Shatter`) の形を三角形に分ける (ABI 15。`docs/media-object-model.md`)。
 *
 * ネイティブの `crates/core/src/shards.rs` と同じ規則で同じ頂点を作る (片方を変えたらもう片方も)。
 * 頂点は (静止した位置 u, v、破片の中心 cx, cy、破片の番号) で、どれも物体の中の座標 (中央 0・端 ±50・v は上が正)。
 */

import { hash } from "./expr";

/** 1 頂点の数の数 (u, v, cx, cy, 番号)。 */
export const VERTEX_FLOATS = 5;

type Point = [number, number];

/** 破片の形 (`sys_canvas_effect_shatter_create` の kind)。 */
export type ShardPattern =
  | { kind: "grid"; cols: number; rows: number }
  | { kind: "triangles"; cols: number; rows: number }
  | { kind: "voronoi"; count: number; seed: number }
  | { kind: "custom"; polygons: Point[][] };

const MAX_CELLS = 64;
const MAX_SITES = 512;

const clampInt = (v: number, lo: number, hi: number): number => Math.min(Math.max(Math.trunc(v), lo), hi);

/** 番号から作る。決めた多角形は空で作り、`addShardPoint` で頂点を足す。 */
export function shardPatternFromRaw(kind: number, a: number, b: number, seed: number): ShardPattern | null {
  switch (kind) {
    case 0:
      return { kind: "grid", cols: clampInt(a, 1, MAX_CELLS), rows: clampInt(b, 1, MAX_CELLS) };
    case 1:
      return { kind: "triangles", cols: clampInt(a, 1, MAX_CELLS), rows: clampInt(b, 1, MAX_CELLS) };
    case 2:
      return { kind: "voronoi", count: clampInt(a, 1, MAX_SITES), seed };
    case 3:
      return { kind: "custom", polygons: [] };
    default:
      return null;
  }
}

/** 決めた多角形 `polygon` に頂点を足す (それ以外の形では何もしない)。 */
export function addShardPoint(pattern: ShardPattern, polygon: number, x: number, y: number): void {
  if (pattern.kind !== "custom" || !(polygon >= 0)) return;
  while (pattern.polygons.length <= polygon) pattern.polygons.push([]);
  pattern.polygons[polygon].push([x, y]);
}

/** 三角形の頂点の列にする。 */
export function triangulate(pattern: ShardPattern): Float32Array {
  const out: number[] = [];
  let index = 0;
  const pushPolygon = (polygon: Point[]): void => {
    const triangles = triangulatePolygon(polygon);
    if (triangles.length === 0) return;
    const [cx, cy] = centroid(polygon);
    for (const [x, y] of triangles) out.push(x, y, cx, cy, index);
    index += 1;
  };
  switch (pattern.kind) {
    case "grid":
    case "triangles": {
      const { cols, rows } = pattern;
      for (let r = 0; r < rows; r++) {
        for (let c = 0; c < cols; c++) {
          const x0 = -50 + (100 * c) / cols;
          const x1 = -50 + (100 * (c + 1)) / cols;
          const y0 = 50 - (100 * r) / rows;
          const y1 = 50 - (100 * (r + 1)) / rows;
          if (pattern.kind === "grid") {
            pushPolygon([[x0, y0], [x1, y0], [x1, y1], [x0, y1]]);
          } else if ((r + c) % 2 === 0) {
            pushPolygon([[x0, y0], [x1, y0], [x0, y1]]);
            pushPolygon([[x1, y0], [x1, y1], [x0, y1]]);
          } else {
            pushPolygon([[x0, y0], [x1, y0], [x1, y1]]);
            pushPolygon([[x0, y0], [x1, y1], [x0, y1]]);
          }
        }
      }
      break;
    }
    case "voronoi": {
      const sites: Point[] = [];
      for (let i = 0; i < pattern.count; i++) {
        sites.push([hash(i, 1, pattern.seed) * 100 - 50, hash(i, 2, pattern.seed) * 100 - 50]);
      }
      sites.forEach((p, i) => {
        let cell: Point[] = [[-50, -50], [50, -50], [50, 50], [-50, 50]];
        for (let j = 0; j < sites.length; j++) {
          const q = sites[j];
          if (i === j || Math.abs(p[0] - q[0]) + Math.abs(p[1] - q[1]) < 1e-9) continue;
          cell = clipHalfPlane(cell, p, q);
          if (cell.length === 0) break;
        }
        pushPolygon(cell);
      });
      break;
    }
    case "custom":
      for (const polygon of pattern.polygons) pushPolygon(polygon);
      break;
  }
  return new Float32Array(out);
}

/** 点 `p` の側に残す (p と q の垂直二等分線で切る。Sutherland–Hodgman)。 */
function clipHalfPlane(polygon: Point[], p: Point, q: Point): Point[] {
  const nx = q[0] - p[0];
  const ny = q[1] - p[1];
  const mx = (p[0] + q[0]) / 2;
  const my = (p[1] + q[1]) / 2;
  const side = (a: Point): number => (a[0] - mx) * nx + (a[1] - my) * ny;
  const out: Point[] = [];
  for (let i = 0; i < polygon.length; i++) {
    const a = polygon[i];
    const b = polygon[(i + 1) % polygon.length];
    const sa = side(a);
    const sb = side(b);
    if (sa <= 0) out.push(a);
    if ((sa < 0 && sb > 0) || (sa > 0 && sb < 0)) {
      const t = sa / (sa - sb);
      out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
    }
  }
  return out;
}

/** 符号付きの面積 (反時計回りが正)。 */
export function signedArea(polygon: readonly Point[]): number {
  let area = 0;
  for (let i = 0; i < polygon.length; i++) {
    const a = polygon[i];
    const b = polygon[(i + 1) % polygon.length];
    area += a[0] * b[1] - b[0] * a[1];
  }
  return area / 2;
}

/** 面積の重心 (面積が 0 なら頂点の平均)。 */
function centroid(polygon: Point[]): Point {
  const area = signedArea(polygon);
  if (Math.abs(area) < 1e-12) {
    const n = Math.max(polygon.length, 1);
    const [sx, sy] = polygon.reduce<Point>(([x, y], p) => [x + p[0], y + p[1]], [0, 0]);
    return [sx / n, sy / n];
  }
  let cx = 0;
  let cy = 0;
  for (let i = 0; i < polygon.length; i++) {
    const a = polygon[i];
    const b = polygon[(i + 1) % polygon.length];
    const cross = a[0] * b[1] - b[0] * a[1];
    cx += (a[0] + b[0]) * cross;
    cy += (a[1] + b[1]) * cross;
  }
  return [cx / (6 * area), cy / (6 * area)];
}

/** 多角形を三角形の頂点の列 (3 つずつ) にする (耳切り)。向きはどちらでもよい。 */
function triangulatePolygon(polygon: Point[]): Point[] {
  if (polygon.length < 3) return [];
  const ccw = signedArea(polygon) >= 0;
  const rest = [...polygon];
  const out: Point[] = [];
  const cross = (a: Point, b: Point, c: Point): number => (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
  let guard = 0;
  while (rest.length > 3 && guard < polygon.length * polygon.length) {
    guard += 1;
    const n = rest.length;
    let clipped = false;
    for (let i = 0; i < n; i++) {
      const a = rest[(i + n - 1) % n];
      const b = rest[i];
      const c = rest[(i + 1) % n];
      const turn = cross(a, b, c);
      if (!(ccw ? turn > 0 : turn < 0)) continue;
      const inside = rest.some((p, k) => {
        if (k === i || k === (i + n - 1) % n || k === (i + 1) % n) return false;
        const d1 = cross(a, b, p);
        const d2 = cross(b, c, p);
        const d3 = cross(c, a, p);
        return ccw ? d1 >= 0 && d2 >= 0 && d3 >= 0 : d1 <= 0 && d2 <= 0 && d3 <= 0;
      });
      if (inside) continue;
      out.push(a, b, c);
      rest.splice(i, 1);
      clipped = true;
      break;
    }
    if (!clipped) break;
  }
  if (rest.length === 3) out.push(...rest);
  return out;
}
