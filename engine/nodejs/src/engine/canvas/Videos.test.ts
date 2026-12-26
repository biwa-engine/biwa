import { describe, expect, it } from "vitest";
import { Playback } from "./Videos";

// ネイティブの `crates/core/src/video.rs` のテストと同じ場面。
function played(duration: number): Playback {
  const p = new Playback();
  p.setDuration(duration);
  return p;
}

describe("Playback", () => {
  it("starts on fire and loops or stops", () => {
    const p = played(1000);
    p.addStart(100, 0, null);
    expect(p.time(500)).toBe(0);
    p.fire(false, 1000);
    p.update(1050);
    expect(p.time(1050)).toBe(0);
    p.update(1600);
    expect(p.time(1600)).toBe(500);
    expect(p.time(2350)).toBe(250);
    p.addStop(0);
    p.fire(false, 2350);
    p.update(2350);
    expect(p.isPlaying()).toBe(false);
    expect(p.time(5000)).toBe(250);
  });

  it("ends finite runs on the last picture and joins sync", () => {
    const p = played(1000);
    p.addStart(0, 400, 2);
    p.fire(true, 0);
    p.update(0);
    expect(p.hasSync()).toBe(true);
    expect(p.time(700)).toBe(100);
    p.update(1600);
    expect(p.hasSync()).toBe(false);
    expect(p.time(2000)).toBe(1000);
  });

  it("jumps to the end when skipped", () => {
    const p = played(1000);
    p.addStart(0, 0, 1);
    p.fire(true, 0);
    p.update(10);
    expect(p.skipSync()).toBe(true);
    expect(p.time(20)).toBe(1000);
  });

  it("does not end while the length is unknown", () => {
    const p = new Playback();
    p.addStart(0, 0, 1);
    p.fire(true, 0);
    p.update(100_000);
    expect(p.hasSync()).toBe(true);
    p.setDuration(1000);
    p.update(100_001);
    expect(p.hasSync()).toBe(false);
  });
});
