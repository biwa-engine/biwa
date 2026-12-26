//! canvas の動画の再生の状態 (ABI 17。`docs/media-object-model.md` の「動画」)。
//!
//! 時刻を決めるのはここで、絵を作るのはプレイヤー (`crates/video`)。規則は音 (`sound.rs`) に合わせる:
//! 開始と停止は積んでおき、次の発火 (`sys_timeline_fire`) で一斉に始まる。`after` はエンジン時計の ms。
//! 有限の再生 (`repeat` ≥ 1) を sync で始めたら、終わるまで sync の待ちに加わり、クリックで終わりへ飛ぶ。
//! 動画の音は、std が同じファイルを `video` バスの音として同じ時に鳴らす (ここは絵だけ)。
//! Web の `engine/nodejs/src/engine/canvas/Videos.ts` は同じ規則で書いてある (片方を変えたらもう片方も)。

use crate::image::ImageHandle;

/// 動画の読み込みの依頼 (プレイヤーが絵の列を開く)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoRequest {
    /// 絵を書き込むテクスチャの番号 (動画の物体ごとに別)。
    pub image: ImageHandle,
    /// パッケージの `assets/` を基準とした相対パス (検査済み)。
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Command {
    /// `offset` [ms] から `repeat` 回 (None ならずっと) 流す。
    Start { offset: f64, repeat: Option<u32> },
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Scheduled {
    at: f64,
    command: Command,
    sync: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Running {
    start_at: f64,
    offset: f64,
    repeat: Option<u32>,
    sync: bool,
}

/// 1 つの動画の再生。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playback {
    /// 長さ [ms] (読めるまで `None`)。
    duration: Option<f64>,
    /// 積んだまま発火を待つもの (`after` は発火の時刻から)。
    queued: Vec<(f64, Command)>,
    /// 発火して、時刻を待つもの。
    scheduled: Vec<Scheduled>,
    running: Option<Running>,
    /// 流れていないときに見せる時刻 [ms] (始まる前は 0 = 1 枚目、終わったら終わり)。
    held: f64,
}

impl Playback {
    pub fn set_duration(&mut self, duration: f64) {
        self.duration = Some(duration.max(0.0));
    }

    pub fn add_start(&mut self, after: f64, offset: f64, repeat: Option<u32>) {
        self.queued.push((after.max(0.0), Command::Start { offset: offset.max(0.0), repeat }));
    }

    pub fn add_stop(&mut self, after: f64) {
        self.queued.push((after.max(0.0), Command::Stop));
    }

    /// 発火する (積んだものの時刻を決める)。
    pub fn fire(&mut self, sync: bool, now: f64) {
        for (after, command) in self.queued.drain(..) {
            self.scheduled.push(Scheduled { at: now + after, command, sync });
        }
        self.scheduled.sort_by(|a, b| a.at.total_cmp(&b.at));
    }

    /// 時刻 `now` まで進める (時刻の来た開始・停止を当て、終わった有限の再生を止める)。
    pub fn update(&mut self, now: f64) {
        while let Some(first) = self.scheduled.first().copied() {
            if first.at > now {
                break;
            }
            self.scheduled.remove(0);
            self.finish_if_ended(first.at);
            match first.command {
                Command::Start { offset, repeat } => {
                    self.running = Some(Running { start_at: first.at, offset, repeat, sync: first.sync });
                }
                Command::Stop => {
                    if self.running.is_some() {
                        self.held = self.time(first.at);
                        self.running = None;
                    }
                }
            }
        }
        self.finish_if_ended(now);
    }

    /// 有限の再生が `now` までに終わっていれば、終わりの絵で止める。
    fn finish_if_ended(&mut self, now: f64) {
        if let (Some(r), Some(end)) = (self.running, self.end_of_run())
            && now - r.start_at >= end
        {
            self.held = self.duration.unwrap_or(0.0);
            self.running = None;
        }
    }

    /// 走っている有限の再生の長さ [ms] (始まりからの)。無限か、長さが分からなければ `None`。
    fn end_of_run(&self) -> Option<f64> {
        let r = self.running?;
        let d = self.duration?;
        let n = f64::from(r.repeat?.max(1));
        Some((d - r.offset.min(d)) + (n - 1.0) * d)
    }

    /// 時刻 `now` に見せる動画の中の時刻 [ms]。
    pub fn time(&self, now: f64) -> f64 {
        match self.running {
            Some(r) => {
                let t = r.offset + (now - r.start_at).max(0.0);
                match self.duration {
                    // 終わりを越えたら頭へ戻る (ループ)。終わりの判定は `update` がする。
                    Some(d) if d > 0.0 && t >= d => {
                        let wrapped = (t - d) % d;
                        // ちょうど終わりの瞬間の有限の再生は終わりの絵。
                        if self.end_of_run().is_some_and(|end| now - r.start_at >= end) { d } else { wrapped }
                    }
                    _ => t,
                }
            }
            None => self.held,
        }
    }

    /// 流れているか (描き直しを続けるか)。
    pub fn is_playing(&self) -> bool {
        self.running.is_some() || !self.scheduled.is_empty()
    }

    /// 終わっていない sync の有限の再生があるか (読めるまでは終わっていない)。
    pub fn has_sync(&self) -> bool {
        let finite = |repeat: Option<u32>| repeat.is_some();
        self.running.is_some_and(|r| r.sync && finite(r.repeat))
            || self.scheduled.iter().any(|s| s.sync && matches!(s.command, Command::Start { repeat, .. } if finite(repeat)))
    }

    /// sync の有限の再生を終わりへ飛ばす (クリック)。飛ばしたものがあったかを返す。
    pub fn skip_sync(&mut self) -> bool {
        let before = self.scheduled.len();
        self.scheduled
            .retain(|s| !(s.sync && matches!(s.command, Command::Start { repeat: Some(_), .. })));
        let mut skipped = before != self.scheduled.len();
        if self.running.is_some_and(|r| r.sync && r.repeat.is_some()) {
            self.running = None;
            skipped = true;
        }
        if skipped {
            self.held = self.duration.unwrap_or(0.0);
        }
        skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(duration: f64) -> Playback {
        let mut p = Playback::default();
        p.set_duration(duration);
        p
    }

    #[test]
    fn starts_on_fire_and_loops_or_stops() {
        let mut p = played(1000.0);
        p.add_start(100.0, 0.0, None);
        assert_eq!(p.time(500.0), 0.0, "nothing happens before the fire");
        p.fire(false, 1000.0);
        p.update(1050.0);
        assert_eq!(p.time(1050.0), 0.0, "still waiting for `after`");
        p.update(1600.0);
        assert_eq!(p.time(1600.0), 500.0);
        // ずっと流すものは頭へ戻る。
        assert_eq!(p.time(2350.0), 250.0);
        p.add_stop(0.0);
        p.fire(false, 2350.0);
        p.update(2350.0);
        assert!(!p.is_playing());
        assert_eq!(p.time(5000.0), 250.0, "a stopped video holds its picture");
    }

    #[test]
    fn finite_runs_end_on_the_last_picture_and_join_sync() {
        let mut p = played(1000.0);
        p.add_start(0.0, 400.0, Some(2));
        p.fire(true, 0.0);
        p.update(0.0);
        assert!(p.has_sync());
        // 600 ms で 1 回目が終わり、2 回目は頭から 1000 ms。
        assert_eq!(p.time(700.0), 100.0);
        p.update(1600.0);
        assert!(!p.has_sync());
        assert_eq!(p.time(2000.0), 1000.0);
    }

    #[test]
    fn skipping_jumps_to_the_end() {
        let mut p = played(1000.0);
        p.add_start(0.0, 0.0, Some(1));
        p.fire(true, 0.0);
        p.update(10.0);
        assert!(p.skip_sync());
        assert!(!p.has_sync());
        assert_eq!(p.time(20.0), 1000.0);
    }

    #[test]
    fn unknown_length_does_not_end() {
        let mut p = Playback::default();
        p.add_start(0.0, 0.0, Some(1));
        p.fire(true, 0.0);
        p.update(100_000.0);
        assert!(p.has_sync(), "a video that is not read yet has not ended");
        p.set_duration(1000.0);
        p.update(100_001.0);
        assert!(!p.has_sync());
    }
}
