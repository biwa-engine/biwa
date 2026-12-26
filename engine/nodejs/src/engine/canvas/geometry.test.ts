import { describe, expect, it } from "vitest";
import { Fit, Frame, Param, UNIT_H, UNIT_W, UNIT_X, UNIT_Y, type BoxPx, type GeoObject, type Kind } from "./geometry";
import { EffectKind, colorMatrix, compose } from "./effects";
import { Expr, Op } from "./expr";

// ネイティブの `crates/core/src/canvas.rs` と `effect.rs` のテストと同じ場面を確かめる (規則を二重に書いているため)。

type Init = Partial<GeoObject> & { id: number; kind: Kind };

function world(inits: Init[], values: Record<number, number[]>): Frame {
  const objects = new Map<number, GeoObject>();
  for (const [i, init] of inits.entries()) {
    objects.set(init.id, {
      canvasId: 100,
      parentId: null,
      zIndex: 0,
      order: i,
      units: 0,
      fit: Fit.Exact,
      sized: false,
      natural: null,
      hasImage: false,
      resolved: false,
      mask: null,
      ...init,
    });
  }
  // x, y, w, h, alpha, theta, anchor x, anchor y, scale x, scale y
  const at = (id: number, p: number): number => {
    const v = values[id] ?? [];
    const defaults = [0, 0, 0, 0, 255, 0, 0, 0, 1, 1, 0, 0];
    return v[p] ?? defaults[p];
  };
  return new Frame(objects, { value: at, base: at }, [10, 5]);
}

const root: BoxPx = { cx: 0, cy: 0, w: 1000, h: 500 };

describe("Frame", () => {
  it("places children of a sized group in group units", () => {
    const f = world(
      [
        { id: 1, kind: "group", sized: true },
        { id: 2, kind: "color", parentId: 1, units: UNIT_X | UNIT_W | UNIT_H },
      ],
      { 1: [0, 0, 40, 40], 2: [50, 0, 50, 100] },
    );
    const own = f.ownBox(100, 1, root, false);
    expect(own).toEqual({ cx: -0, cy: 0, w: 400, h: 200 });
    expect(f.position(2, own!, false)).toEqual([200, -0]);
    expect(f.size(2, own!, false)).toEqual([200, 200]);
  });

  it("derives an auto box from children in canvas units", () => {
    const f = world(
      [
        { id: 1, kind: "group" },
        { id: 2, kind: "color", parentId: 1 },
        { id: 3, kind: "color", parentId: 1, units: UNIT_X | UNIT_Y | UNIT_W | UNIT_H },
      ],
      { 1: [0, 0, -1, -1], 2: [20, 0, 20, 10], 3: [0, 0, 10, 100] },
    );
    const own = f.ownBox(100, 1, root, false)!;
    expect(own.cx).toBe(200);
    expect(own.w).toBe(200);
    expect(own.h).toBe(50);
    expect(f.position(3, own, false)[0]).toBe(200);
    expect(f.size(3, own, false)).toEqual([20, 50]);
  });

  it("resolves contain and auto sizes once", () => {
    const f = world(
      [
        { id: 1, kind: "image", hasImage: true, natural: { w: 100, h: 100 }, fit: Fit.Contain },
        { id: 2, kind: "image", hasImage: true, natural: { w: 200, h: 100 } },
      ],
      { 1: [0, 0, 50, 50], 2: [0, 10, 50, -1] },
    );
    const out: Array<[number, number, number]> = [];
    f.collectResolutions(100, null, root, true, out);
    // 正方形の画像は短い辺 (250px) に合わせる。幅 50 (500px) の 200x100 の画像は高さ 250px (= 50)。
    expect(out).toEqual([
      [1, 25, 50],
      [2, 50, 50],
    ]);
  });

  it("puts the anchor at the position", () => {
    const f = world([{ id: 1, kind: "color" }], { 1: [0, 0, 10, 20, 255, 0, 0, -50] });
    expect(f.ownBox(100, 1, root, false)).toEqual({ cx: -0, cy: -50, w: 100, h: 100 });
  });

  it("uses Param numbers shared with the native runtime", () => {
    expect(Param.MaskProgress).toBe(10);
    expect(Param.MaskVague).toBe(11);
  });
});

describe("effects", () => {
  const apply = (m: number[], c: number[]): number[] =>
    [0, 1, 2, 3].map((r) => m[r * 5] * c[0] + m[r * 5 + 1] * c[1] + m[r * 5 + 2] * c[2] + m[r * 5 + 3] * c[3] + m[r * 5 + 4]);

  it("keeps colors at neutral amounts", () => {
    const c = [0.2, 0.5, 0.9, 1];
    for (const [kind, amount] of [
      [EffectKind.Grayscale, 0],
      [EffectKind.Sepia, 0],
      [EffectKind.Saturate, 1],
      [EffectKind.HueRotate, 0],
      [EffectKind.Invert, 0],
      [EffectKind.Brightness, 1],
      [EffectKind.Contrast, 1],
    ]) {
      const out = apply(colorMatrix(kind, [amount])!, c);
      out.forEach((v, i) => expect(v).toBeCloseTo(c[i], 4));
    }
  });

  it("composes in order", () => {
    const m = compose(colorMatrix(EffectKind.Brightness, [0.5])!, colorMatrix(EffectKind.Invert, [1])!);
    const out = apply(m, [0.2, 0.4, 0.6, 1]);
    [0.4, 0.3, 0.2, 1].forEach((v, i) => expect(out[i]).toBeCloseTo(v, 6));
  });
});

describe("Expr.affine", () => {
  it("converts replace values and their start", () => {
    const built = Expr.from([{ op: Op.From, value: 0 }, { op: Op.Const, value: 50 }, { op: Op.Progress, value: 0 }, { op: Op.Mix, value: 0 }]);
    if (typeof built === "string") throw new Error(built);
    // v_param = 0.4 v + 0: 式の 50 は 20 になり、始まりの値 (パラメータの単位の 8) は式の単位の 20 として使われる。
    const converted = built.affine(0.4, 0, true);
    expect(converted.eval({ time: 0, progress: 1, from: 8 })).toBeCloseTo(20);
    expect(converted.eval({ time: 0, progress: 0, from: 8 })).toBeCloseTo(8);
  });
});
