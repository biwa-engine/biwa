import { describe, expect, it } from "vitest";
import { lengthPx, pxPath, roundCorners, strokePad, DEFAULT_STYLE, type FigureSpec, type Seg } from "./figure";

// ネイティブの `crates/core/src/figure.rs` のテストと同じ場面を確かめる (規則を二重に書いているため)。

function spec(path: FigureSpec["path"]): FigureSpec {
  return { ellipse: false, half: [{ value: 1, unit: 0 }, { value: 1, unit: 0 }], path, style: { ...DEFAULT_STYLE } };
}

const cw = (value: number) => ({ value, unit: 0 as const });
const ch = (value: number) => ({ value, unit: 1 as const });
const gw = (value: number) => ({ value, unit: 2 as const });
const gh = (value: number) => ({ value, unit: 3 as const });

function onCircle(segs: readonly Seg[], c: [number, number], r: number): boolean {
  return segs.every((s) => s.op !== "cubic" || Math.abs(Math.hypot(s.x - c[0], s.y - c[1]) - r) < 1e-6);
}

describe("figure", () => {
  it("converts lengths by their units", () => {
    const unit: [number, number] = [10, 5];
    const pb: [number, number] = [200, 100];
    expect(lengthPx({ value: 2, unit: 0 }, unit, pb)).toBe(20);
    expect(lengthPx({ value: 2, unit: 1 }, unit, pb)).toBe(10);
    expect(lengthPx({ value: 50, unit: 2 }, unit, pb)).toBe(100);
    expect(lengthPx({ value: 50, unit: 3 }, unit, pb)).toBe(50);
  });

  it("flips y and uses the point units", () => {
    const path: FigureSpec["path"] = [{ op: "move", p: [cw(1), ch(2)] }, { op: "line", p: [cw(-1), ch(-2)] }];
    expect(pxPath(spec(path), [10, 10], [0, 0])).toEqual([{ op: "move", x: 10, y: -20 }, { op: "line", x: -10, y: 20 }]);
    const group: FigureSpec["path"] = [{ op: "move", p: [gw(1), gh(2)] }, { op: "line", p: [ch(-1), gh(-2)] }];
    expect(pxPath(spec(group), [10, 10], [200, 100])).toEqual([{ op: "move", x: 2, y: -2 }, { op: "line", x: -10, y: 2 }]);
  });

  it("turns arcs into cubics on the circle (clockwise passes below with y down)", () => {
    const path: FigureSpec["path"] = [
      { op: "move", p: [cw(1), ch(0)] },
      { op: "arc", p: [cw(-1), ch(0)], rx: cw(1), ry: cw(1), large: false, clockwise: true },
    ];
    const segs = pxPath(spec(path), [10, 10], [0, 0]);
    expect(segs.length).toBe(3);
    expect(onCircle(segs, [0, 0], 10)).toBe(true);
    const first = segs[1];
    expect(first.op === "cubic" && Math.abs(first.x) < 1e-6 && Math.abs(first.y - 10) < 1e-6).toBe(true);
  });

  it("rounds square corners up to half the sides", () => {
    const square: Seg[] = [
      { op: "move", x: 0, y: 0 },
      { op: "line", x: 10, y: 0 },
      { op: "line", x: 10, y: 10 },
      { op: "line", x: 0, y: 10 },
      { op: "close" },
    ];
    const r = roundCorners(square, 2);
    expect(r.filter((s) => s.op === "cubic").length).toBe(4);
    expect(r[r.length - 1].op).toBe("close");
    expect(onCircle(roundCorners(square, 100).filter((s) => s.op === "cubic"), [5, 5], 5)).toBe(true);
  });

  it("keeps open ends and curves", () => {
    const line: Seg[] = [{ op: "move", x: 0, y: 0 }, { op: "line", x: 10, y: 0 }, { op: "line", x: 10, y: 10 }];
    const r = roundCorners(line, 2);
    expect(r[0]).toEqual({ op: "move", x: 0, y: 0 });
    expect(r[r.length - 1]).toEqual({ op: "line", x: 10, y: 10 });
    const curve: Seg[] = [{ op: "move", x: 0, y: 0 }, { op: "quad", a: 5, b: 5, x: 10, y: 0 }, { op: "line", x: 10, y: 10 }];
    expect(roundCorners(curve, 2)).toEqual(curve);
  });

  it("pads for the stroke", () => {
    const f = spec([]);
    expect(strokePad(f, [10, 10], [0, 0])).toBe(0);
    f.style = { ...f.style, stroke: { value: 1, unit: 0 }, join: "round" };
    expect(strokePad(f, [10, 10], [0, 0])).toBe(5);
    f.style = { ...f.style, join: "miter" };
    expect(strokePad(f, [10, 10], [0, 0])).toBe(20);
  });
});
