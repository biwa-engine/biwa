/**
 * canvas の動画の再生の状態 (ABI 17。`docs/media-object-model.md` の「動画」)。
 *
 * ネイティブの `crates/core/src/video.rs` と同じ規則である (片方を変えたらもう片方も)。時刻を決めるのはここで、
 * `<video>` は決めた時刻に合わせて流すだけ (`CanvasObjects` の `syncVideo`)。開始と停止は積んでおき、次の発火で一斉に始まる。
 * 有限の再生を sync で始めたら、終わるまで sync の待ちに加わり、クリックで終わりへ飛ぶ。
 */

type Command = { kind: "start"; offset: number; repeat: number | null } | { kind: "stop" };

interface Scheduled {
  at: number;
  command: Command;
  sync: boolean;
}

interface Running {
  startAt: number;
  offset: number;
  repeat: number | null;
  sync: boolean;
}

export class Playback {
  /** 長さ [ms] (読めるまで null)。 */
  private duration: number | null = null;
  private queued: Array<[number, Command]> = [];
  private scheduled: Scheduled[] = [];
  private running: Running | null = null;
  /** 流れていないときに見せる時刻 [ms]。 */
  private held = 0;

  setDuration(duration: number): void {
    this.duration = Math.max(Number.isFinite(duration) ? duration : 0, 0);
  }

  addStart(after: number, offset: number, repeat: number | null): void {
    this.queued.push([Math.max(after, 0), { kind: "start", offset: Math.max(offset, 0), repeat }]);
  }

  addStop(after: number): void {
    this.queued.push([Math.max(after, 0), { kind: "stop" }]);
  }

  fire(sync: boolean, now: number): void {
    for (const [after, command] of this.queued) this.scheduled.push({ at: now + after, command, sync });
    this.queued = [];
    this.scheduled.sort((a, b) => a.at - b.at);
  }

  update(now: number): void {
    while (this.scheduled.length > 0 && this.scheduled[0].at <= now) {
      const first = this.scheduled.shift()!;
      this.finishIfEnded(first.at);
      if (first.command.kind === "start") {
        const { offset, repeat } = first.command;
        this.running = { startAt: first.at, offset, repeat, sync: first.sync };
      } else if (this.running !== null) {
        this.held = this.time(first.at);
        this.running = null;
      }
    }
    this.finishIfEnded(now);
  }

  private finishIfEnded(now: number): void {
    const end = this.endOfRun();
    if (this.running !== null && end !== null && now - this.running.startAt >= end) {
      this.held = this.duration ?? 0;
      this.running = null;
    }
  }

  private endOfRun(): number | null {
    const r = this.running;
    const d = this.duration;
    if (r === null || d === null || r.repeat === null) return null;
    return d - Math.min(r.offset, d) + (Math.max(r.repeat, 1) - 1) * d;
  }

  /** 時刻 `now` に見せる動画の中の時刻 [ms]。 */
  time(now: number): number {
    const r = this.running;
    if (r === null) return this.held;
    const t = r.offset + Math.max(now - r.startAt, 0);
    const d = this.duration;
    if (d !== null && d > 0 && t >= d) {
      const end = this.endOfRun();
      if (end !== null && now - r.startAt >= end) return d;
      return (t - d) % d;
    }
    return t;
  }

  /** 流れているか (`<video>` を再生するか)。 */
  isRunning(): boolean {
    return this.running !== null;
  }

  isPlaying(): boolean {
    return this.running !== null || this.scheduled.length > 0;
  }

  hasSync(): boolean {
    if (this.running !== null && this.running.sync && this.running.repeat !== null) return true;
    return this.scheduled.some((s) => s.sync && s.command.kind === "start" && s.command.repeat !== null);
  }

  skipSync(): boolean {
    const before = this.scheduled.length;
    this.scheduled = this.scheduled.filter((s) => !(s.sync && s.command.kind === "start" && s.command.repeat !== null));
    let skipped = before !== this.scheduled.length;
    if (this.running !== null && this.running.sync && this.running.repeat !== null) {
      this.running = null;
      skipped = true;
    }
    if (skipped) this.held = this.duration ?? 0;
    return skipped;
  }
}
