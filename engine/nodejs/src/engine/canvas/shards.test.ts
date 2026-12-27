import { describe, expect, it } from "vitest";
import { VERTEX_FLOATS, addShardPoint, shardPatternFromRaw, signedArea, triangulate, type ShardPattern } from "./shards";

function areaOf(v: Float32Array): number {
  let sum = 0;
  for (let t = 0; t < v.length; t += VERTEX_FLOATS * 3) {
    const p = (k: number): [number, number] => [v[t + k * VERTEX_FLOATS], v[t + k * VERTEX_FLOATS + 1]];
    sum += Math.abs(signedArea([p(0), p(1), p(2)]));
  }
  return sum;
}

describe("shards", () => {
  it("covers the whole object", () => {
    const patterns: ShardPattern[] = [
      { kind: "grid", cols: 3, rows: 2 },
      { kind: "triangles", cols: 2, rows: 2 },
      { kind: "voronoi", count: 20, seed: 7 },
    ];
    for (const p of patterns) expect(Math.abs(areaOf(triangulate(p)) - 10000)).toBeLessThan(1e-1);
  });

  it("numbers shards with their centers", () => {
    const v = triangulate({ kind: "grid", cols: 2, rows: 1 });
    expect(v.length).toBe(4 * 3 * VERTEX_FLOATS);
    expect([...v.slice(v.length - 3)].map((x) => x + 0)).toEqual([25, 0, 1]);
  });

  it("ear-clips concave polygons", () => {
    const p = shardPatternFromRaw(3, 0, 0, 0)!;
    for (const [x, y] of [[0, 0], [2, 0], [2, 1], [1, 1], [1, 2], [0, 2]]) addShardPoint(p, 0, x, y);
    expect(Math.abs(areaOf(triangulate(p)) - 3)).toBeLessThan(1e-6);
  });
});
