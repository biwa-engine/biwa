/**
 * canvas のパラメータのアニメーション (ABI 12)。
 *
 * ネイティブの `crates/core/src/animation.rs` と同じ規則である (片方を変えたらもう片方も)。
 *
 * - **replace**: 下の値を置き換える。時刻の順に並び、次の replace が始まると前はそこで終わる
 *   (その時点の値が落ち着いた値 `base` になる)。時間を決めたものは、終わると最後の値が `base` に残る。
 * - **add / multiply**: replace の結果に掛け、足す (`replace × Π multiply + Σ add`)。互いに独立で、
 *   時間を決めたものは終わると消える。
 *
 * ハンドルで名指しして止められる (`detach`)。`attach` は積むだけで、`start` (timeline の発火) で一斉に始まる。
 */

import type { Expr } from "./expr";

export const Composite = { Replace: 0, Add: 1, Multiply: 2 } as const;

/** `attach` の flags: 発火したときに、そのパラメータで走っているアニメーションを全部止める。 */
export const CLEAR_ON_FIRE = 1;

/** `attach` の flags: 始まったときに、それより前に始まった add / multiply を止める (チェーンの「止める」)。 */
export const CLEAR_ON_START = 2;

interface Layer {
  handle: number;
  composite: number;
  expr: Expr;
  startAt: number;
  /** null ならずっと続く。 */
  duration: number | null;
  from: number;
  activated: boolean;
  clearOnStart: boolean;
}

const end = (l: Layer): number => (l.duration === null ? Infinity : l.startAt + l.duration);

function evalAt(l: Layer, at: number): number {
  const time = Math.max(at - l.startAt, 0);
  const progress = l.duration === null ? 0 : l.duration > 0 ? Math.min(Math.max(time / l.duration, 0), 1) : 1;
  return l.expr.eval({ time, progress, from: l.from });
}

class Track {
  base = 0;
  replaces: Layer[] = [];
  overlays: Layer[] = [];
  value = 0;

  replaced(now: number): number {
    const first = this.replaces[0];
    return first !== undefined && first.activated ? evalAt(first, now) : this.base;
  }

  advance(now: number): void {
    for (;;) {
      const first = this.replaces[0];
      if (first === undefined) break;
      if (!first.activated) {
        if (first.startAt > now) break;
        first.from = this.base;
        first.activated = true;
        if (first.clearOnStart) {
          const at = first.startAt;
          this.overlays = this.overlays.filter((l) => l.startAt > at);
        }
      }
      const next = this.replaces[1]?.startAt ?? Infinity;
      const cut = Math.min(end(first), next);
      if (cut > now) break;
      this.base = evalAt(first, cut);
      this.replaces.shift();
    }
    const replaced = this.replaced(now);
    let scale = 1;
    let offset = 0;
    for (const layer of this.overlays) {
      if (!layer.activated) {
        if (layer.startAt > now) continue;
        layer.from = replaced;
        layer.activated = true;
      }
      if (end(layer) <= now) continue;
      if (layer.composite === Composite.Multiply) scale *= evalAt(layer, now);
      else offset += evalAt(layer, now);
    }
    this.overlays = this.overlays.filter((l) => end(l) > now);
    this.value = replaced * scale + offset;
  }

  clear(now: number): void {
    this.base = this.replaced(now);
    this.replaces = [];
    this.overlays = [];
    this.value = this.base;
  }

  *layers(): Generator<Layer> {
    yield* this.replaces;
    yield* this.overlays;
  }
}

interface Pending {
  owner: string;
  param: number;
  layer: Layer;
  after: number;
  clear: boolean;
}

export class Animations {
  private readonly tracks = new Map<string, Map<number, Track>>();
  private pending: Pending[] = [];
  private syncBatches: number[][] = [];

  define(owner: string, param: number, value: number): void {
    let params = this.tracks.get(owner);
    if (params === undefined) {
      params = new Map();
      this.tracks.set(owner, params);
    }
    const track = params.get(param) ?? new Track();
    track.base = value;
    track.value = value;
    params.set(param, track);
  }

  get(owner: string, param: number): number | undefined {
    return this.tracks.get(owner)?.get(param)?.value;
  }

  /** 落ち着いた値 (アニメーションを除いた値)。無いパラメータは undefined。 */
  base(owner: string, param: number): number | undefined {
    return this.tracks.get(owner)?.get(param)?.base;
  }

  has(owner: string, param: number): boolean {
    return this.tracks.get(owner)?.has(param) ?? false;
  }

  setBase(owner: string, param: number, value: number): void {
    const track = this.tracks.get(owner)?.get(param);
    if (track === undefined) return;
    track.base = value;
    if (track.replaces.length === 0 && track.overlays.length === 0) track.value = value;
  }

  remove(owner: string): void {
    this.tracks.delete(owner);
    this.pending = this.pending.filter((p) => p.owner !== owner);
  }

  attach(
    handle: number,
    owner: string,
    param: number,
    composite: number,
    expr: Expr,
    after: number,
    duration: number | null,
    flags: number,
  ): string | null {
    if (!this.has(owner, param)) return `no animatable parameter ${param} on that object`;
    this.pending.push({
      owner,
      param,
      layer: {
        handle,
        composite,
        expr,
        startAt: 0,
        duration: duration === null ? null : Math.max(duration, 0),
        from: 0,
        activated: false,
        clearOnStart: (flags & CLEAR_ON_START) !== 0,
      },
      after: Math.max(after, 0),
      clear: (flags & CLEAR_ON_FIRE) !== 0,
    });
    return null;
  }

  detach(handle: number, now: number): void {
    this.pending = this.pending.filter((p) => p.layer.handle !== handle);
    for (const track of this.allTracks()) {
      const i = track.replaces.findIndex((l) => l.handle === handle);
      if (i >= 0) {
        if (i === 0 && track.replaces[0].activated) track.base = evalAt(track.replaces[0], now);
        track.replaces.splice(i, 1);
      }
      track.overlays = track.overlays.filter((l) => l.handle !== handle);
      track.advance(now);
    }
  }

  start(sync: boolean, now: number): boolean {
    const pending = this.pending;
    this.pending = [];
    const fired: number[] = [];
    for (const { owner, param, layer, after, clear } of pending) {
      const track = this.tracks.get(owner)?.get(param);
      if (track === undefined) continue;
      if (clear) track.clear(now);
      layer.startAt = now + after;
      fired.push(layer.handle);
      if (layer.composite === Composite.Replace) {
        let at = track.replaces.findIndex((l) => l.startAt > layer.startAt);
        if (at < 0) at = track.replaces.length;
        if (at === 0 && track.replaces[0]?.activated === true) at = 1;
        track.replaces.splice(at, 0, layer);
      } else {
        track.overlays.push(layer);
      }
    }
    if (sync && fired.length > 0) this.syncBatches.push(fired);
    this.update(now);
    return fired.length > 0;
  }

  hasSync(): boolean {
    return this.syncBatches.length > 0;
  }

  private finiteEnd(handle: number): number | null {
    for (const track of this.allTracks()) {
      for (const l of track.layers()) {
        if (l.handle === handle) return l.duration === null ? null : end(l);
      }
    }
    return null;
  }

  skipSync(now: number): boolean {
    let skipped = false;
    for (const batch of [...this.syncBatches]) {
      let last = -Infinity;
      for (const h of batch) {
        const e = this.finiteEnd(h);
        if (e !== null) last = Math.max(last, e);
      }
      const delta = last - now;
      if (!Number.isFinite(delta) || delta <= 0) continue;
      for (const track of this.allTracks()) {
        for (const l of track.layers()) {
          if (batch.includes(l.handle)) l.startAt -= delta;
        }
        track.replaces.sort((a, b) => Number(b.activated) - Number(a.activated) || a.startAt - b.startAt);
      }
      skipped = true;
    }
    if (skipped) this.update(now);
    return skipped;
  }

  update(now: number): void {
    for (const track of this.allTracks()) track.advance(now);
    this.syncBatches = this.syncBatches.filter((batch) =>
      batch.some((h) => {
        for (const track of this.allTracks()) {
          for (const l of track.layers()) {
            if (l.handle === h && l.duration !== null && end(l) > now) return true;
          }
        }
        return false;
      }),
    );
  }

  isAnimating(): boolean {
    if (this.syncBatches.length > 0) return true;
    for (const track of this.allTracks()) {
      if (track.replaces.length > 0 || track.overlays.length > 0) return true;
    }
    return false;
  }

  private *allTracks(): Generator<Track> {
    for (const params of this.tracks.values()) yield* params.values();
  }
}
