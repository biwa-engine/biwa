import { describe, expect, it } from "vitest";
import { Animations, CLEAR_ON_FIRE, CLEAR_ON_START, Composite } from "./Animations";
import { Expr, Op, type Instr } from "./expr";

// ネイティブの `crates/core/src/animation.rs` と `expr.rs` のテストと同じ場面を確かめる (規則を二重に書いているため)。

function expr(...instrs: Array<[number, number?]>): Expr {
  const built = Expr.from(instrs.map(([op, value]): Instr => ({ op, value: value ?? 0 })));
  if (typeof built === "string") throw new Error(built);
  return built;
}

/** `mix(from, value, progress)` */
const to = (value: number): Expr => expr([Op.From], [Op.Const, value], [Op.Progress], [Op.Mix]);
/** `amp * wave_triangle(time / period)` */
const wobble = (amp: number, period: number): Expr =>
  expr([Op.Const, amp], [Op.Time], [Op.Const, period], [Op.Div], [Op.WaveTriangle], [Op.Mul]);

function anims(): Animations {
  const a = new Animations();
  a.define("o", 0, 0);
  return a;
}

describe("Expr", () => {
  it("rejects bad stacks", () => {
    expect(typeof Expr.from([{ op: Op.Add, value: 0 }])).toBe("string");
    expect(typeof Expr.from([])).toBe("string");
    expect(typeof Expr.from([{ op: 99, value: 0 }])).toBe("string");
  });

  it("evaluates postfix and turns non-finite results into 0", () => {
    const e = expr([Op.From], [Op.Const, 10], [Op.Progress], [Op.EaseOut], [Op.Mix]);
    expect(e.eval({ time: 0, progress: 1, from: 2 })).toBe(10);
    expect(expr([Op.Const, 1], [Op.Const, 0], [Op.Div]).eval({ time: 0, progress: 0, from: 0 })).toBe(0);
  });
});

describe("Animations", () => {
  it("replace reaches its target and the next takes over", () => {
    const a = anims();
    a.attach(1, "o", 0, Composite.Replace, to(100), 0, 1000, 0);
    a.attach(2, "o", 0, Composite.Replace, to(0), 500, 500, 0);
    a.start(false, 0);
    a.update(500);
    expect(a.get("o", 0)).toBeCloseTo(50);
    a.update(750);
    expect(a.get("o", 0)).toBeCloseTo(25);
    a.update(2000);
    expect(a.get("o", 0)).toBe(0);
    expect(a.isAnimating()).toBe(false);
  });

  it("additive layers survive a new replace and can be stopped by name", () => {
    const a = anims();
    a.attach(1, "o", 0, Composite.Add, wobble(4, 1000), 0, null, 0);
    a.start(false, 0);
    a.update(250);
    expect(a.get("o", 0)).toBeCloseTo(4);
    a.attach(2, "o", 0, Composite.Replace, to(100), 0, 1000, 0);
    a.start(false, 250);
    a.update(1250);
    expect(a.get("o", 0)).toBeCloseTo(104);
    a.detach(1, 1250);
    expect(a.get("o", 0)).toBe(100);
    expect(a.isAnimating()).toBe(false);
  });

  it("clear flags stop what runs on the param", () => {
    const a = anims();
    a.attach(1, "o", 0, Composite.Add, wobble(4, 1000), 0, null, 0);
    a.attach(2, "o", 0, Composite.Replace, expr([Op.From]), 500, 0, CLEAR_ON_START);
    a.start(false, 0);
    a.update(600);
    expect(a.get("o", 0)).toBe(0);
    a.attach(3, "o", 0, Composite.Add, wobble(4, 1000), 0, null, 0);
    a.start(false, 600);
    a.attach(4, "o", 0, Composite.Replace, to(10), 0, 100, CLEAR_ON_FIRE);
    a.start(false, 850);
    a.update(950);
    expect(a.get("o", 0)).toBe(10);
  });

  it("sync batches wait only for finite layers and are skippable", () => {
    const a = anims();
    a.attach(1, "o", 0, Composite.Replace, to(10), 0, 1000, 0);
    a.attach(2, "o", 0, Composite.Add, wobble(1, 100), 0, null, 0);
    a.start(true, 0);
    a.update(10);
    expect(a.hasSync()).toBe(true);
    expect(a.skipSync(10)).toBe(true);
    expect(a.hasSync()).toBe(false);
    expect(a.isAnimating()).toBe(true);
  });
});
