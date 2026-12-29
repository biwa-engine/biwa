//! canvas のパラメータのアニメーション (ABI 12。`docs/media-object-model.md`)。
//!
//! 1 つのパラメータ (持ち主, 番号) は、落ち着いた値 (`base`) と、その上に重なるアニメーションの層を持つ。
//!
//! - **replace**: 下の値を置き換える。replace は時刻の順に並び、次の replace が始まると前はそこで終わる
//!   (終わった時点の値が `base` になる)。時間を決めたものは、終わると最後の値が `base` に残る。
//! - **add / multiply**: replace の結果に掛け、足す (`replace × Π multiply + Σ add`)。互いに独立で、
//!   時間を決めたものは終わると消える (値への寄与も消える)。呼吸・揺れのように、移動を差し替えても残したいもの。
//!
//! アニメーションはハンドルで名指しでき、[`Animations::detach`] で止められる。
//! `attach` は積むだけで、[`Animations::start`] (timeline の発火) で一斉に始まる。sync 印の発火は束として覚え、
//! 時間を決めたものが全部終わるまで待たれ ([`Animations::has_sync`])、[`Animations::skip_sync`] で終わりまで飛ばされる。

use std::collections::BTreeMap;

use crate::expr::{Expr, Vars};

/// アニメーションの名前 (vm が採番する)。
pub type Handle = u32;

/// 下の値との合わせ方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Composite {
    Replace,
    Add,
    Multiply,
}

impl Composite {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Replace,
            1 => Self::Add,
            2 => Self::Multiply,
            _ => return None,
        })
    }
}

/// `attach` の flags: 発火したときに、そのパラメータで走っているアニメーションを全部止める
/// (replace の今の値を `base` に残す。add / multiply の寄与は消える)。
pub const CLEAR_ON_FIRE: i32 = 1;

/// `attach` の flags: そのアニメーションが始まったときに、そのパラメータで走っているものを止める
/// (チェーンの「止める」(`stop_then`)。replace なら前の replace はそこで終わり、add / multiply は消える)。
pub const CLEAR_ON_START: i32 = 2;

#[derive(Debug, Clone)]
struct Layer {
    handle: Handle,
    composite: Composite,
    expr: Expr,
    start_at: f64,
    duration: Option<f64>,
    /// 始まった瞬間の値。
    from: f64,
    activated: bool,
    /// 始まったときに、それより前に始まった add / multiply を止める。
    clear_on_start: bool,
}

impl Layer {
    fn end(&self) -> f64 {
        self.duration.map_or(f64::INFINITY, |d| self.start_at + d)
    }

    fn eval(&self, at: f64) -> f64 {
        let time = (at - self.start_at).max(0.0);
        let progress = match self.duration {
            Some(d) if d > 0.0 => (time / d).clamp(0.0, 1.0),
            Some(_) => 1.0,
            None => 0.0,
        };
        self.expr.eval(Vars::animation(time, progress, self.from))
    }
}

#[derive(Debug, Default)]
struct Track {
    base: f64,
    /// 時刻の順。先頭が活性なら `activated`。
    replaces: Vec<Layer>,
    overlays: Vec<Layer>,
    /// 最後に求めた値。
    value: f64,
}

impl Track {
    /// replace の今の値 (活性なものが無ければ `base`)。
    fn replaced(&self, now: f64) -> f64 {
        match self.replaces.first() {
            Some(l) if l.activated => l.eval(now),
            _ => self.base,
        }
    }

    fn advance(&mut self, now: f64) {
        while let Some(first) = self.replaces.first_mut() {
            if !first.activated {
                if first.start_at > now {
                    break;
                }
                first.from = self.base;
                first.activated = true;
                if first.clear_on_start {
                    let at = first.start_at;
                    self.overlays.retain(|l| l.start_at > at);
                }
            }
            let next = self.replaces.get(1).map_or(f64::INFINITY, |l| l.start_at);
            let cut = self.replaces[0].end().min(next);
            if cut > now {
                break;
            }
            self.base = self.replaces[0].eval(cut);
            self.replaces.remove(0);
        }
        let replaced = self.replaced(now);
        self.overlays.retain(|l| !(l.activated && l.end() <= now));
        let (mut scale, mut offset) = (1.0, 0.0);
        for layer in &mut self.overlays {
            if !layer.activated {
                if layer.start_at > now {
                    continue;
                }
                layer.from = replaced;
                layer.activated = true;
            }
            if layer.end() <= now {
                continue;
            }
            match layer.composite {
                Composite::Multiply => scale *= layer.eval(now),
                _ => offset += layer.eval(now),
            }
        }
        self.overlays.retain(|l| l.end() > now);
        self.value = replaced * scale + offset;
    }

    /// 走っているものを全部止める。replace の今の値を `base` に残す。
    fn clear(&mut self, now: f64) {
        self.base = self.replaced(now);
        self.replaces.clear();
        self.overlays.clear();
        self.value = self.base;
    }

    fn layers_mut(&mut self) -> impl Iterator<Item = &mut Layer> {
        self.replaces.iter_mut().chain(self.overlays.iter_mut())
    }

    fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.replaces.iter().chain(self.overlays.iter())
    }
}

#[derive(Debug)]
struct Pending<K> {
    owner: K,
    param: u8,
    layer: Layer,
    after: f64,
    clear: bool,
}

/// 持ち主 `K` ごと・パラメータごとの、アニメーションの全体。時刻はエンジン時計 [ms] を外から受け取る。
#[derive(Debug)]
pub struct Animations<K> {
    tracks: BTreeMap<(K, u8), Track>,
    pending: Vec<Pending<K>>,
    /// 完了していない sync 印の束 (ハンドルの列)。
    sync_batches: Vec<Vec<Handle>>,
}

impl<K> Default for Animations<K> {
    fn default() -> Self {
        Self { tracks: BTreeMap::new(), pending: Vec::new(), sync_batches: Vec::new() }
    }
}

impl<K: Ord + Copy> Animations<K> {
    /// パラメータを初期値で置く。
    pub fn define(&mut self, owner: K, param: u8, value: f64) {
        let track = self.tracks.entry((owner, param)).or_default();
        track.base = value;
        track.value = value;
    }

    /// 今の値。無いパラメータは `None`。
    pub fn get(&self, owner: K, param: u8) -> Option<f64> {
        self.tracks.get(&(owner, param)).map(|t| t.value)
    }

    /// 落ち着いた値 (アニメーションを除いた値)。無いパラメータは `None`。
    pub fn base(&self, owner: K, param: u8) -> Option<f64> {
        self.tracks.get(&(owner, param)).map(|t| t.base)
    }

    /// 落ち着いた値を書き換える (画像の大きさが分かって `w` / `h` を決めたときなど)。
    pub fn set_base(&mut self, owner: K, param: u8, value: f64) {
        if let Some(track) = self.tracks.get_mut(&(owner, param)) {
            track.base = value;
            if track.replaces.is_empty() && track.overlays.is_empty() {
                track.value = value;
            }
        }
    }

    /// 持ち主のパラメータとアニメーションをすべて捨てる。
    pub fn remove(&mut self, owner: K) {
        self.tracks.retain(|(o, _), _| *o != owner);
        self.pending.retain(|p| p.owner != owner);
    }

    /// 次の `start` に備えてアニメーションを積む。`duration` が `None` ならずっと続く。
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &mut self,
        handle: Handle,
        owner: K,
        param: u8,
        composite: Composite,
        expr: Expr,
        after: f64,
        duration: Option<f64>,
        flags: i32,
    ) -> Result<(), String> {
        if !self.tracks.contains_key(&(owner, param)) {
            return Err(format!("no animatable parameter {param} on that object"));
        }
        let layer = Layer {
            handle,
            composite,
            expr,
            start_at: 0.0,
            duration: duration.map(|d| d.max(0.0)),
            from: 0.0,
            activated: false,
            clear_on_start: flags & CLEAR_ON_START != 0,
        };
        self.pending.push(Pending { owner, param, layer, after: after.max(0.0), clear: flags & CLEAR_ON_FIRE != 0 });
        Ok(())
    }

    /// アニメーションをすぐ止める。replace なら今の値が残り、add / multiply なら寄与が消える。
    /// まだ発火していないものは取り消す。無いハンドルは何もしない (終わったものを止めてもよい)。
    pub fn detach(&mut self, handle: Handle, now: f64) {
        self.pending.retain(|p| p.layer.handle != handle);
        for track in self.tracks.values_mut() {
            if let Some(i) = track.replaces.iter().position(|l| l.handle == handle) {
                if i == 0 && track.replaces[0].activated {
                    track.base = track.replaces[0].eval(now);
                }
                track.replaces.remove(i);
            }
            track.overlays.retain(|l| l.handle != handle);
            track.advance(now);
        }
    }

    /// 積まれたアニメーションを発火する。持ち主を跨いで一斉に始まる。発火したものがあったかを返す。
    pub fn start(&mut self, sync: bool, now: f64) -> bool {
        let pending = std::mem::take(&mut self.pending);
        let mut fired = Vec::with_capacity(pending.len());
        for Pending { owner, param, mut layer, after, clear } in pending {
            let Some(track) = self.tracks.get_mut(&(owner, param)) else { continue };
            if clear {
                track.clear(now);
            }
            layer.start_at = now + after;
            fired.push(layer.handle);
            match layer.composite {
                Composite::Replace => {
                    // 同じ時刻なら後に積んだものが後ろ (先に積んだものを打ち切る)。
                    let at = track.replaces.iter().position(|l| l.start_at > layer.start_at).unwrap_or(track.replaces.len());
                    // 活性な先頭より前には入れない (始まったものを巻き戻さない)。
                    let at = if at == 0 && track.replaces.first().is_some_and(|l| l.activated) { 1 } else { at };
                    track.replaces.insert(at, layer);
                }
                _ => track.overlays.push(layer),
            }
        }
        let any = !fired.is_empty();
        if sync && any {
            self.sync_batches.push(fired);
        }
        self.update(now);
        any
    }

    /// 完了していない sync 印のアニメーションがあるか。
    pub fn has_sync(&self) -> bool {
        !self.sync_batches.is_empty()
    }

    fn finite_end(&self, handle: Handle) -> Option<f64> {
        self.tracks.values().flat_map(Track::layers).find(|l| l.handle == handle).and_then(|l| l.duration.map(|_| l.end()))
    }

    /// 進行中の sync 印のアニメーションを終わりまで飛ばす。飛ばすものがあったかを返す。
    pub fn skip_sync(&mut self, now: f64) -> bool {
        let mut skipped = false;
        let batches = self.sync_batches.clone();
        for batch in batches {
            let end = batch.iter().filter_map(|h| self.finite_end(*h)).fold(f64::NEG_INFINITY, f64::max);
            let delta = end - now;
            if !delta.is_finite() || delta <= 0.0 {
                continue;
            }
            for track in self.tracks.values_mut() {
                for layer in track.layers_mut() {
                    if batch.contains(&layer.handle) {
                        layer.start_at -= delta;
                    }
                }
                track.replaces.sort_by(|a, b| {
                    // 活性な先頭はそのまま先頭に置く。
                    b.activated.cmp(&a.activated).then(a.start_at.total_cmp(&b.start_at))
                });
            }
            skipped = true;
        }
        if skipped {
            self.update(now);
        }
        skipped
    }

    /// 時計を `now` まで進める。
    pub fn update(&mut self, now: f64) {
        for track in self.tracks.values_mut() {
            track.advance(now);
        }
        let tracks = &self.tracks;
        self.sync_batches.retain(|batch| {
            batch.iter().any(|h| {
                tracks.values().flat_map(Track::layers).any(|l| l.handle == *h && l.duration.is_some() && l.end() > now)
            })
        });
    }

    /// 時間で動いているものがあるか。
    pub fn is_animating(&self) -> bool {
        !self.sync_batches.is_empty() || self.tracks.values().any(|t| !t.replaces.is_empty() || !t.overlays.is_empty())
    }

    /// 持ち主の今の値を全部写す (転換の前の画面を固定するため)。
    pub fn values_of(&self, owner: K) -> impl Iterator<Item = (u8, f64)> + '_ {
        self.tracks.iter().filter(move |((o, _), _)| *o == owner).map(|((_, p), t)| (*p, t.value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::Op;

    fn anims() -> Animations<u32> {
        let mut a = Animations::default();
        a.define(1, 0, 0.0);
        a
    }

    /// `mix(from, to, progress)`
    fn to(value: f64) -> Expr {
        Expr::new(vec![Op::From, Op::Const(value), Op::Progress, Op::Mix]).unwrap()
    }

    /// `amp * wave_triangle(time / period)`
    fn wobble(amp: f64, period: f64) -> Expr {
        Expr::new(vec![Op::Const(amp), Op::Time, Op::Const(period), Op::Div, Op::WaveTriangle, Op::Mul]).unwrap()
    }

    #[test]
    fn replace_reaches_target_and_the_next_takes_over() {
        let mut a = anims();
        a.attach(1, 1, 0, Composite::Replace, to(100.0), 0.0, Some(1000.0), 0).unwrap();
        a.attach(2, 1, 0, Composite::Replace, to(0.0), 500.0, Some(500.0), 0).unwrap();
        a.start(false, 0.0);
        a.update(500.0);
        assert!((a.get(1, 0).unwrap() - 50.0).abs() < 1e-9);
        a.update(750.0);
        assert!((a.get(1, 0).unwrap() - 25.0).abs() < 1e-9);
        a.update(2000.0);
        assert_eq!(a.get(1, 0), Some(0.0));
        assert!(!a.is_animating());
    }

    #[test]
    fn additive_layers_survive_a_new_replace() {
        let mut a = anims();
        // ずっと揺れる (呼吸)。
        a.attach(1, 1, 0, Composite::Add, wobble(4.0, 1000.0), 0.0, None, 0).unwrap();
        a.start(false, 0.0);
        a.update(250.0);
        assert!((a.get(1, 0).unwrap() - 4.0).abs() < 1e-9);
        // 移動を差し替えても揺れは残る。
        a.attach(2, 1, 0, Composite::Replace, to(100.0), 0.0, Some(1000.0), 0).unwrap();
        a.start(false, 250.0);
        a.update(1250.0);
        // 1250ms: 揺れの位相は 0.25 (+4)、移動は終わって 100。
        assert!((a.get(1, 0).unwrap() - 104.0).abs() < 1e-9);
        // 揺れを名指しで止める。
        a.detach(1, 1250.0);
        assert_eq!(a.get(1, 0), Some(100.0));
        assert!(!a.is_animating());
    }

    #[test]
    fn multiply_scales_the_replaced_value() {
        let mut a = anims();
        a.define(1, 1, 2.0);
        a.attach(1, 1, 1, Composite::Multiply, Expr::constant(1.5), 0.0, Some(100.0), 0).unwrap();
        a.start(false, 0.0);
        assert_eq!(a.get(1, 1), Some(3.0));
        a.update(100.0);
        assert_eq!(a.get(1, 1), Some(2.0));
    }

    #[test]
    fn clear_on_fire_stops_everything_running_on_the_param() {
        let mut a = anims();
        a.attach(1, 1, 0, Composite::Add, wobble(4.0, 1000.0), 0.0, None, 0).unwrap();
        a.attach(2, 1, 0, Composite::Replace, to(100.0), 0.0, Some(1000.0), 0).unwrap();
        a.start(false, 0.0);
        a.update(500.0);
        a.attach(3, 1, 0, Composite::Replace, to(0.0), 0.0, Some(1000.0), CLEAR_ON_FIRE).unwrap();
        a.start(false, 500.0);
        // 揺れは消え、50 から 0 へ。
        a.update(1000.0);
        assert!((a.get(1, 0).unwrap() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn sync_batches_wait_for_finite_layers_and_are_skippable() {
        let mut a = anims();
        a.attach(1, 1, 0, Composite::Replace, to(10.0), 0.0, Some(1000.0), 0).unwrap();
        a.attach(2, 1, 0, Composite::Add, wobble(1.0, 100.0), 0.0, None, 0).unwrap();
        a.start(true, 0.0);
        a.update(10.0);
        assert!(a.has_sync());
        assert!(a.skip_sync(10.0));
        assert!(!a.has_sync());
        // 揺れは続く (ずっと続くものは待たれない)。
        assert!(a.is_animating());
        assert!(!a.skip_sync(10.0));
    }

    #[test]
    fn clear_on_start_stops_overlays_when_it_begins() {
        let mut a = anims();
        a.attach(1, 1, 0, Composite::Add, wobble(4.0, 1000.0), 0.0, None, 0).unwrap();
        // 500ms で止める (その時点の落ち着いた値のまま)。
        a.attach(2, 1, 0, Composite::Replace, Expr::new(vec![Op::From]).unwrap(), 500.0, Some(0.0), CLEAR_ON_START).unwrap();
        a.start(false, 0.0);
        a.update(250.0);
        assert!((a.get(1, 0).unwrap() - 4.0).abs() < 1e-9);
        a.update(600.0);
        assert_eq!(a.get(1, 0), Some(0.0));
        assert!(!a.is_animating());
    }

    #[test]
    fn delayed_replace_keeps_the_value_until_it_starts() {
        let mut a = anims();
        a.attach(1, 1, 0, Composite::Replace, to(10.0), 500.0, Some(500.0), 0).unwrap();
        a.start(false, 0.0);
        a.update(250.0);
        assert_eq!(a.get(1, 0), Some(0.0));
        a.update(750.0);
        assert!((a.get(1, 0).unwrap() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn unknown_params_are_refused_and_removed_owners_do_not_block() {
        let mut a = anims();
        assert!(a.attach(1, 1, 9, Composite::Replace, to(1.0), 0.0, None, 0).is_err());
        a.define(2, 0, 0.0);
        a.attach(2, 2, 0, Composite::Replace, to(1.0), 0.0, Some(5000.0), 0).unwrap();
        a.start(true, 0.0);
        assert!(a.has_sync());
        a.remove(2);
        a.update(1.0);
        assert!(!a.has_sync());
    }
}
