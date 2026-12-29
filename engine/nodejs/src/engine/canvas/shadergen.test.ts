import { describe, expect, it } from "vitest";
import { Op, hash, noise, type Instr } from "./expr";
import { GEOMETRY_FRAGMENT, PARTICLE_FRAGMENT, PixelProgram } from "./shadergen";

// ネイティブの `crates/core/src/shader.rs` と `expr.rs` のテストと同じ場面を確かめる (規則を二重に書いているため)。

const i = (op: number, value = 0): Instr => ({ op, value });

/** sample(u + 2 sin(v / 6 + time / 300), v) の色。 */
function wave(two = 2): Instr[] {
  const x = [i(Op.U), i(Op.Const, two), i(Op.V), i(Op.Const, 6), i(Op.Div), i(Op.Time), i(Op.Const, 300), i(Op.Div), i(Op.Add), i(Op.Sin), i(Op.Mul), i(Op.Add)];
  const out: Instr[] = [];
  for (let ch = 0; ch < 4; ch++) out.push(...x, i(Op.V), i(Op.Sample, ch));
  out.push(i(Op.Pack, 4));
  return out;
}

describe("PixelProgram", () => {
  it("merges shared parts and turns constants into slots", () => {
    const p = PixelProgram.build(wave());
    if (typeof p === "string") throw new Error(p);
    expect(p.glsl.match(/sampleAt\(n/g)?.length).toBe(1);
    expect(p.slotCount).toBe(3);
    expect([...p.slotValues(600, [])].sort()).toEqual([2, 2, 6]);
  });

  it("shares a shader between programs that differ only in constants", () => {
    const a = PixelProgram.build(wave(2));
    const b = PixelProgram.build(wave(5));
    if (typeof a === "string" || typeof b === "string") throw new Error("build failed");
    expect(a.glsl).toBe(b.glsl);
  });

  it("rejects animation variables and misplaced colors", () => {
    expect(typeof PixelProgram.build([i(Op.Progress), i(Op.U), i(Op.V), i(Op.U), i(Op.Pack, 4)])).toBe("string");
    expect(typeof PixelProgram.build([i(Op.U)])).toBe("string");
    // 文脈に無い変数。
    expect(typeof PixelProgram.build([i(Op.Age), i(Op.U), i(Op.Pack, 2)], "mesh")).toBe("string");
    expect(typeof PixelProgram.build([i(Op.U), i(Op.V), i(Op.Pack, 2)], "mesh")).toBe("object");
  });
});

describe("GLSL", () => {
  // PixiJS は fragment に `#version 300 es` があるときだけ GLSL ES 3.00 として扱う (無いと `%`・`uint`・配列を返す関数が通らない)。
  it("is GLSL ES 3.00 for every kind", () => {
    const programs = [
      PixelProgram.build([i(Op.U), i(Op.V), i(Op.Const, 0), i(Op.Hash), i(Op.V), i(Op.U), i(Op.Const, 1), i(Op.Pack, 4)]),
      PixelProgram.build([i(Op.U), i(Op.V), i(Op.Pack, 2)], "mesh"),
      PixelProgram.build([i(Op.U), i(Op.V), i(Op.Index), i(Op.CenterX), i(Op.CenterY), i(Op.Pack, 5)], "shard"),
      PixelProgram.build(
        [i(Op.Index), i(Op.Age), i(Op.Life), i(Op.Index), i(Op.Age), i(Op.Const, 1), i(Op.Const, 1), i(Op.Const, 1), i(Op.Const, 1), i(Op.Life), i(Op.Pack, 10)],
        "particle",
      ),
    ];
    for (const p of programs) {
      if (typeof p === "string") throw new Error(p);
      expect(p.glsl.startsWith("#version 300 es\n")).toBe(true);
    }
    expect(GEOMETRY_FRAGMENT.startsWith("#version 300 es\n")).toBe(true);
    expect(PARTICLE_FRAGMENT.startsWith("#version 300 es\n")).toBe(true);
  });
});

describe("hash", () => {
  it("matches the native runtime", () => {
    expect(hash(3.7, -2.2, 42)).toBe(0.7393316626548767);
    expect(hash(-10.5, 7, 1)).toBe(0.38327449560165405);
    expect(noise(5, 6, 1)).toBe(hash(5, 6, 1));
  });
});
