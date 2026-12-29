//! canvas の図形 (ABI 18。`docs/media-object-model.md` の「図形」)。
//!
//! 図形は std が組んだパス (`sys_canvas_figure_path`) を持つ。パスの点は図形の位置 (ふつうは外接矩形の中心) からのずれで、
//! 値は 1 つずつ長さの単位 (canvas の幅・高さ、親の箱の幅・高さの 1/100) を持って届く。描くときに px に直し、
//! 角を丸め (`corner`)、円弧を 3 次ベジェにして、移動・直線・2 次・3 次・閉じるだけのパス ([`PxPath`]) にする。
//! 塗りと線をテクスチャに描く (ラスタライズ) のは描画の側 (`biwa-player-figure`) で、ここはその指示 ([`FigureRaster`]) を作る。
//!
//! Web の `engine/nodejs/src/engine/canvas/figure.ts` は同じ規則で同じパスを作る (片方を変えたらもう片方も)。

use std::collections::hash_map::DefaultHasher;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::hash::{Hash, Hasher};

use crate::geometry::Color;
use crate::image::ImageHandle;

/// 長さの単位 (`sys_canvas_figure_*` の単位の番号)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LengthUnit {
    /// canvas の幅の 1/100。
    CanvasWidth,
    /// canvas の高さの 1/100。
    CanvasHeight,
    /// 親の箱の幅の 1/100。
    GroupWidth,
    /// 親の箱の高さの 1/100。
    GroupHeight,
}

impl LengthUnit {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw & 3 {
            0 => Self::CanvasWidth,
            1 => Self::CanvasHeight,
            2 => Self::GroupWidth,
            _ => Self::GroupHeight,
        })
    }
}

/// 単位つきの長さ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Length {
    pub value: f64,
    pub unit: LengthUnit,
}

impl Length {
    pub const ZERO: Self = Self { value: 0.0, unit: LengthUnit::CanvasHeight };

    pub fn new(value: f64, unit: LengthUnit) -> Self {
        Self { value, unit }
    }

    /// px に直す。`unit` は canvas の単位 1 つの px、`pb` は親の箱の大きさ [px]。
    pub fn px(self, unit: (f64, f64), pb: (f64, f64)) -> f64 {
        match self.unit {
            LengthUnit::CanvasWidth => self.value * unit.0,
            LengthUnit::CanvasHeight => self.value * unit.1,
            LengthUnit::GroupWidth => self.value / 100.0 * pb.0,
            LengthUnit::GroupHeight => self.value / 100.0 * pb.1,
        }
    }
}

/// パスの点 (図形の位置からのずれ。y は上が正)。
pub type Point = (Length, Length);

/// パスの命令。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathCmd {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    /// 楕円の弧で `to` へ (SVG の `A`)。`large` は大きい方の弧、`clockwise` は画面の上で時計回り。
    Arc { to: Point, rx: Length, ry: Length, large: bool, clockwise: bool },
    Close,
}

impl PathCmd {
    /// `sys_canvas_figure_path` の引数から作る。`units` は値ごとの長さの単位 (値 i がビット 2i〜2i+1) と、
    /// ビット 12 が大きい方の弧、ビット 13 が時計回り。円弧の値は (x, y, rx, ry)。
    pub fn from_raw(op: i32, v: [f64; 6], units: i32) -> Option<Self> {
        let l = |i: usize| Length::new(v[i], LengthUnit::from_raw(units >> (2 * i)).expect("two bits"));
        let p = |i: usize| (l(i), l(i + 1));
        Some(match op {
            0 => Self::Move(p(0)),
            1 => Self::Line(p(0)),
            2 => Self::Quad(p(0), p(2)),
            3 => Self::Cubic(p(0), p(2), p(4)),
            4 => Self::Arc { to: p(0), rx: l(2), ry: l(3), large: units & (1 << 12) != 0, clockwise: units & (1 << 13) != 0 },
            5 => Self::Close,
            _ => return None,
        })
    }
}

/// 塗りの規則。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// 線の端の形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineCap {
    /// 端点で切る (端点が短い辺の中央の長方形)。
    Butt,
    Round,
    /// 太さの半分だけ外へ伸ばす。
    Square,
}

/// 線の角の形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineJoin {
    /// 両辺の延長が交わる角 (尖りが `miter_limit` × 太さを超えたら切り落とす)。
    Miter,
    Round,
    Bevel,
}

/// 図形の書式 (`sys_canvas_figure_style`)。色は物体のパラメータ ([`FILL_COLOR`]・[`STROKE_COLOR`]) にある。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FigureStyle {
    /// 塗るなら塗りの規則。
    pub fill: Option<FillRule>,
    /// 線を引くなら太さ。
    pub stroke: Option<Length>,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
    /// 角 (直線と直線の継ぎ目) の丸めの半径。
    pub corner: Length,
    /// ふちのぼかし (ガウスぼかしの標準偏差)。
    pub softness: Length,
}

impl Default for FigureStyle {
    fn default() -> Self {
        Self {
            fill: Some(FillRule::NonZero),
            stroke: None,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            corner: Length::ZERO,
            softness: Length::ZERO,
        }
    }
}

impl FigureStyle {
    /// `sys_canvas_figure_style` の引数から作る。`fill` は 0 塗らない・1 nonzero・2 evenodd、`stroke_unit` が負なら線を引かない。
    #[allow(clippy::too_many_arguments)]
    pub fn from_raw(
        fill: i32,
        stroke_width: f64,
        stroke_unit: i32,
        cap: i32,
        join: i32,
        miter_limit: f64,
        corner: (f64, i32),
        softness: (f64, i32),
    ) -> Option<Self> {
        Some(Self {
            fill: match fill {
                0 => None,
                1 => Some(FillRule::NonZero),
                2 => Some(FillRule::EvenOdd),
                _ => return None,
            },
            stroke: if stroke_unit < 0 { None } else { Some(Length::new(stroke_width, LengthUnit::from_raw(stroke_unit)?)) },
            cap: match cap {
                0 => LineCap::Butt,
                1 => LineCap::Round,
                2 => LineCap::Square,
                _ => return None,
            },
            join: match join {
                0 => LineJoin::Miter,
                1 => LineJoin::Round,
                2 => LineJoin::Bevel,
                _ => return None,
            },
            miter_limit: if miter_limit.is_finite() && miter_limit >= 1.0 { miter_limit } else { 4.0 },
            corner: Length::new(corner.0.max(0.0), LengthUnit::from_raw(corner.1)?),
            softness: Length::new(softness.0.max(0.0), LengthUnit::from_raw(softness.1)?),
        })
    }
}

/// 塗りの色の物体のパラメータ (r・g・b・a の 4 つ。0〜255)。
pub const FILL_COLOR: u8 = 20;
/// 線の色の物体のパラメータ (r・g・b・a の 4 つ。0〜255)。
pub const STROKE_COLOR: u8 = 24;

/// 図形の形の種類 (粒の元にしたとき、楕円なら粒ごとのぼかしを式で決められる)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    Path,
    /// パスは楕円 1 つ (中心が図形の位置、半径が箱の半分)。
    Ellipse,
}

/// 図形の物体の中身。
#[derive(Debug, Clone, PartialEq)]
pub struct FigureSpec {
    pub primitive: Primitive,
    /// 箱の半分の幅・高さ。
    pub half: (Length, Length),
    pub path: Vec<PathCmd>,
    pub style: FigureStyle,
}

impl FigureSpec {
    pub fn new(primitive: Primitive, half: (Length, Length)) -> Self {
        Self { primitive, half, path: Vec::new(), style: FigureStyle::default() }
    }

    /// 箱の大きさ [px]。
    pub fn size(&self, unit: (f64, f64), pb: (f64, f64)) -> (f64, f64) {
        ((self.half.0.px(unit, pb) * 2.0).max(0.0), (self.half.1.px(unit, pb) * 2.0).max(0.0))
    }

    /// パスを px (図形の位置が原点、y は下が正) に直し、角を丸め、円弧をベジェにする。
    pub fn px_path(&self, unit: (f64, f64), pb: (f64, f64)) -> PxPath {
        let pt = |p: Point| (p.0.px(unit, pb), -p.1.px(unit, pb));
        let mut out = PxPath::default();
        let mut start = (0.0, 0.0);
        let mut at = (0.0, 0.0);
        for cmd in &self.path {
            match *cmd {
                PathCmd::Move(p) => {
                    at = pt(p);
                    start = at;
                    out.push(Seg::Move(at.0, at.1));
                }
                PathCmd::Line(p) => {
                    at = pt(p);
                    out.push(Seg::Line(at.0, at.1));
                }
                PathCmd::Quad(c, p) => {
                    at = pt(p);
                    let c = pt(c);
                    out.push(Seg::Quad(c.0, c.1, at.0, at.1));
                }
                PathCmd::Cubic(c1, c2, p) => {
                    at = pt(p);
                    let (c1, c2) = (pt(c1), pt(c2));
                    out.push(Seg::Cubic(c1.0, c1.1, c2.0, c2.1, at.0, at.1));
                }
                PathCmd::Arc { to, rx, ry, large, clockwise } => {
                    let to = pt(to);
                    arc_to_cubics(at, to, rx.px(unit, pb).abs(), ry.px(unit, pb).abs(), large, clockwise, &mut out);
                    at = to;
                }
                PathCmd::Close => {
                    out.push(Seg::Close);
                    at = start;
                }
            }
        }
        let r = self.style.corner.px(unit, pb);
        if r > 0.0 { round_corners(&out, r) } else { out }
    }

    /// 線と角が外へはみ出す幅 [px] (塗りだけなら 0)。
    pub fn stroke_pad(&self, unit: (f64, f64), pb: (f64, f64)) -> f64 {
        let Some(w) = self.style.stroke else { return 0.0 };
        let half = w.px(unit, pb).max(0.0) / 2.0;
        let join = match self.style.join {
            LineJoin::Miter => self.style.miter_limit.max(1.0),
            _ => 1.0,
        };
        let cap = if self.style.cap == LineCap::Square { std::f64::consts::SQRT_2 } else { 1.0 };
        half * join.max(cap)
    }
}

/// px のパスの区間 (図形の位置が原点、y は下が正)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(f64, f64),
    Line(f64, f64),
    Quad(f64, f64, f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

/// px のパス。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PxPath {
    pub segs: Vec<Seg>,
}

impl PxPath {
    fn push(&mut self, s: Seg) {
        self.segs.push(s);
    }

    /// 点と制御点の外接矩形 (x0, y0, x1, y1)。空なら `None`。
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut b: Option<(f64, f64, f64, f64)> = None;
        let mut add = |x: f64, y: f64| {
            b = Some(match b {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        };
        for s in &self.segs {
            match *s {
                Seg::Move(x, y) | Seg::Line(x, y) => add(x, y),
                Seg::Quad(a, b2, x, y) => {
                    add(a, b2);
                    add(x, y);
                }
                Seg::Cubic(a, b2, c, d, x, y) => {
                    add(a, b2);
                    add(c, d);
                    add(x, y);
                }
                Seg::Close => {}
            }
        }
        b
    }

    /// 平行移動と拡大 (`(p + offset) * scale`) した版。
    pub fn transformed(&self, offset: (f64, f64), scale: f64) -> Vec<f32> {
        // 命令の番号と点を平らに並べる (描画に渡す形。`FigureRaster::path` を見ること)。
        let t = |x: f64, y: f64| [((x + offset.0) * scale) as f32, ((y + offset.1) * scale) as f32];
        let mut out = Vec::new();
        for s in &self.segs {
            match *s {
                Seg::Move(x, y) => {
                    out.push(0.0);
                    out.extend(t(x, y));
                }
                Seg::Line(x, y) => {
                    out.push(1.0);
                    out.extend(t(x, y));
                }
                Seg::Quad(a, b, x, y) => {
                    out.push(2.0);
                    out.extend(t(a, b));
                    out.extend(t(x, y));
                }
                Seg::Cubic(a, b, c, d, x, y) => {
                    out.push(3.0);
                    out.extend(t(a, b));
                    out.extend(t(c, d));
                    out.extend(t(x, y));
                }
                Seg::Close => out.push(4.0),
            }
        }
        out
    }
}

/// SVG の円弧 (端点で決める形。F.6 の端点から中心への直し方) を 3 次ベジェにする。半径が 0 なら直線。
fn arc_to_cubics(from: (f64, f64), to: (f64, f64), rx: f64, ry: f64, large: bool, sweep: bool, out: &mut PxPath) {
    let (x1, y1) = from;
    let (x2, y2) = to;
    if (x1 - x2).abs() < 1e-9 && (y1 - y2).abs() < 1e-9 {
        return;
    }
    if rx < 1e-9 || ry < 1e-9 {
        out.push(Seg::Line(x2, y2));
        return;
    }
    let (mut rx, mut ry) = (rx, ry);
    // 回転は無い (楕円の軸は画面の軸)。
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    // 半径が足りなければ広げる。
    let lambda = (dx * dx) / (rx * rx) + (dy * dy) / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * dy * dy - ry * ry * dx * dx;
    let den = rx * rx * dy * dy + ry * ry * dx * dx;
    let mut coef = if den > 0.0 { (num / den).max(0.0).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * dy / ry;
    let cyp = -coef * ry * dx / rx;
    let cx = cxp + (x1 + x2) / 2.0;
    let cy = cyp + (y1 + y2) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 { -a } else { a }
    };
    let ux = (dx - cxp) / rx;
    let uy = (dy - cyp) / ry;
    let vx = (-dx - cxp) / rx;
    let vy = (-dy - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut delta = angle(ux, uy, vx, vy);
    if !sweep && delta > 0.0 {
        delta -= TAU;
    } else if sweep && delta < 0.0 {
        delta += TAU;
    }
    ellipse_arc(cx, cy, rx, ry, theta1, delta, out);
}

/// 中心 (cx, cy)・半径 (rx, ry) の楕円の、角度 `start` から `delta` だけの弧を 3 次ベジェで足す (始点へは動かない)。
fn ellipse_arc(cx: f64, cy: f64, rx: f64, ry: f64, start: f64, delta: f64, out: &mut PxPath) {
    let n = (delta.abs() / FRAC_PI_2 - 1e-9).ceil().max(1.0) as usize;
    let step = delta / n as f64;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    for i in 0..n {
        let a0 = start + step * i as f64;
        let a1 = a0 + step;
        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());
        out.push(Seg::Cubic(
            cx + rx * (c0 - k * s0),
            cy + ry * (s0 + k * c0),
            cx + rx * (c1 + k * s1),
            cy + ry * (s1 - k * c1),
            cx + rx * c1,
            cy + ry * s1,
        ));
    }
}

/// 直線と直線の継ぎ目の角を、半径 `r` の円弧で丸める (半径は両辺の半分の短い方までに縮める)。
/// 曲線に接する角と、閉じていない線の端は丸めない。
fn round_corners(path: &PxPath, r: f64) -> PxPath {
    // 輪郭 (Move から次の Move まで) ごとに、直線だけでできた部分の頂点を丸める。
    let mut out = PxPath::default();
    let mut i = 0;
    let segs = &path.segs;
    while i < segs.len() {
        let Seg::Move(mx, my) = segs[i] else {
            out.push(segs[i]);
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < segs.len() && !matches!(segs[j], Seg::Move(..)) {
            j += 1;
        }
        let contour = &segs[i + 1..j];
        let closed = matches!(contour.last(), Some(Seg::Close));
        let body = if closed { &contour[..contour.len() - 1] } else { contour };
        if body.iter().all(|s| matches!(s, Seg::Line(..))) && !body.is_empty() {
            let mut pts: Vec<(f64, f64)> = vec![(mx, my)];
            for s in body {
                if let Seg::Line(x, y) = *s {
                    pts.push((x, y));
                }
            }
            if closed && pts.len() > 1 && dist(pts[0], *pts.last().expect("non-empty")) < 1e-9 {
                pts.pop();
            }
            round_polyline(&pts, closed, r, &mut out);
        } else {
            out.push(Seg::Move(mx, my));
            out.segs.extend_from_slice(contour);
        }
        i = j;
    }
    out
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// 角 1 つの丸め: 入る辺の上の接点・出る辺の上の接点・円の中心・半径。
struct Rounded {
    t1: (f64, f64),
    t2: (f64, f64),
    center: (f64, f64),
    radius: f64,
}

/// 頂点 `p` (前の頂点 `a`・次の頂点 `b`) の角を半径 `r` で丸める形 (両辺の半分までに縮める)。まっすぐなら `None`。
fn round_corner(a: (f64, f64), p: (f64, f64), b: (f64, f64), r: f64) -> Option<Rounded> {
    let (la, lb) = (dist(p, a), dist(p, b));
    if la < 1e-9 || lb < 1e-9 {
        return None;
    }
    let ua = ((a.0 - p.0) / la, (a.1 - p.1) / la);
    let ub = ((b.0 - p.0) / lb, (b.1 - p.1) / lb);
    let cos = (ua.0 * ub.0 + ua.1 * ub.1).clamp(-1.0, 1.0);
    // 辺どうしの間の角の半分。0 なら折り返し、π/2 ならまっすぐ。
    let half = cos.acos() / 2.0;
    if half < 1e-6 || FRAC_PI_2 - half < 1e-6 {
        return None;
    }
    let mut d = r / half.tan();
    let limit = la.min(lb) / 2.0;
    let mut radius = r;
    if d > limit {
        d = limit;
        radius = d * half.tan();
    }
    let t1 = (p.0 + ua.0 * d, p.1 + ua.1 * d);
    let t2 = (p.0 + ub.0 * d, p.1 + ub.1 * d);
    // 中心は角の二等分線の上で、頂点から radius / sin(half)。
    let bis = (ua.0 + ub.0, ua.1 + ub.1);
    let bl = (bis.0 * bis.0 + bis.1 * bis.1).sqrt();
    if bl < 1e-12 {
        return None;
    }
    let k = radius / half.sin() / bl;
    Some(Rounded { t1, t2, center: (p.0 + bis.0 * k, p.1 + bis.1 * k), radius })
}

/// 中心 `c`・半径 `r` の円の、`from` から `to` までの短い方の弧を足す。
fn short_arc(c: (f64, f64), r: f64, from: (f64, f64), to: (f64, f64), out: &mut PxPath) {
    let start = (from.1 - c.1).atan2(from.0 - c.0);
    let mut delta = (to.1 - c.1).atan2(to.0 - c.0) - start;
    while delta > PI {
        delta -= TAU;
    }
    while delta < -PI {
        delta += TAU;
    }
    ellipse_arc(c.0, c.1, r, r, start, delta, out);
}

/// 頂点 `pts` の折れ線 (閉じていれば多角形) の角を丸めて足す。閉じていない線の両端は丸めない。
fn round_polyline(pts: &[(f64, f64)], closed: bool, r: f64, out: &mut PxPath) {
    let n = pts.len();
    if n < 2 || (closed && n < 3) {
        if let Some(&(x, y)) = pts.first() {
            out.push(Seg::Move(x, y));
            for &(x, y) in &pts[1..] {
                out.push(Seg::Line(x, y));
            }
            if closed {
                out.push(Seg::Close);
            }
        }
        return;
    }
    let corner_at = |i: usize| -> Option<Rounded> {
        if !closed && (i == 0 || i == n - 1) {
            return None;
        }
        round_corner(pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n], r)
    };
    let corners: Vec<Option<Rounded>> = (0..n).map(corner_at).collect();
    // 始点: 閉じていれば最初の角の出る側の接点 (丸めないならその頂点)、閉じていなければ最初の頂点。
    let first = match &corners[0] {
        Some(c) => c.t2,
        None => pts[0],
    };
    out.push(Seg::Move(first.0, first.1));
    let last = if closed { n } else { n - 1 };
    for k in 1..=last {
        let i = k % n;
        match &corners[i] {
            Some(c) => {
                out.push(Seg::Line(c.t1.0, c.t1.1));
                short_arc(c.center, c.radius, c.t1, c.t2, out);
            }
            None => out.push(Seg::Line(pts[i].0, pts[i].1)),
        }
    }
    if closed {
        out.push(Seg::Close);
    }
}

/// 図形をテクスチャに描く指示 (描画の側がラスタライズする)。同じ `key` なら前に描いたものを使い回してよい。
#[derive(Debug, Clone, PartialEq)]
pub struct FigureRaster {
    /// 描いたテクスチャの番号 (`DrawItem::Image` がこれで描く)。
    pub image: ImageHandle,
    /// 中身 (パス・色・大きさ) のハッシュ。
    pub key: u64,
    pub width: u32,
    pub height: u32,
    /// テクスチャの px のパス (左上が原点): 命令の番号 (0 移動・1 直線・2 2 次・3 3 次・4 閉じる) に続けて点の x, y。
    pub path: Vec<f32>,
    /// 塗りの色と規則 (塗らないなら `None`)。
    pub fill: Option<(Color, FillRule)>,
    /// 線 (引かないなら `None`)。
    pub stroke: Option<RasterStroke>,
}

/// 線の描き方 (テクスチャの px)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterStroke {
    pub color: Color,
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
}

impl FigureRaster {
    /// 中身のハッシュを入れる。
    pub fn with_key(mut self) -> Self {
        let mut h = DefaultHasher::new();
        (self.width, self.height).hash(&mut h);
        for v in &self.path {
            v.to_bits().hash(&mut h);
        }
        if let Some((c, rule)) = self.fill {
            (c.r, c.g, c.b, c.a, rule).hash(&mut h);
        }
        if let Some(s) = self.stroke {
            (s.color.r, s.color.g, s.color.b, s.color.a, s.width.to_bits(), s.cap, s.join, s.miter_limit.to_bits()).hash(&mut h);
        }
        self.key = h.finish();
        self
    }
}

/// 図形のテクスチャの番号の始まり (画像・動画の番号と重ならない)。図形の物体の id を足す。
pub const FIGURE_IMAGE_BASE: u32 = 0x4000_0000;

#[cfg(test)]
mod tests {
    use super::*;

    fn cw(v: f64) -> Length {
        Length::new(v, LengthUnit::CanvasWidth)
    }

    #[test]
    fn lengths_follow_their_units() {
        let unit = (10.0, 5.0);
        let pb = (200.0, 100.0);
        assert_eq!(cw(2.0).px(unit, pb), 20.0);
        assert_eq!(Length::new(2.0, LengthUnit::CanvasHeight).px(unit, pb), 10.0);
        assert_eq!(Length::new(50.0, LengthUnit::GroupWidth).px(unit, pb), 100.0);
        assert_eq!(Length::new(50.0, LengthUnit::GroupHeight).px(unit, pb), 50.0);
    }

    #[test]
    fn points_flip_y_and_use_their_units() {
        let ch = |v: f64| Length::new(v, LengthUnit::CanvasHeight);
        let gw = |v: f64| Length::new(v, LengthUnit::GroupWidth);
        let gh = |v: f64| Length::new(v, LengthUnit::GroupHeight);
        let mut f = FigureSpec::new(Primitive::Path, (cw(1.0), cw(1.0)));
        f.path = vec![PathCmd::Move((cw(1.0), ch(2.0))), PathCmd::Line((cw(-1.0), ch(-2.0)))];
        let p = f.px_path((10.0, 10.0), (0.0, 0.0));
        assert_eq!(p.segs, vec![Seg::Move(10.0, -20.0), Seg::Line(-10.0, 20.0)]);
        f.path = vec![PathCmd::Move((gw(1.0), gh(2.0))), PathCmd::Line((ch(-1.0), gh(-2.0)))];
        let p = f.px_path((10.0, 10.0), (200.0, 100.0));
        assert_eq!(p.segs, vec![Seg::Move(2.0, -2.0), Seg::Line(-10.0, 2.0)]);
    }

    /// 弧の点が円の上にあるか。
    fn on_circle(p: &PxPath, c: (f64, f64), r: f64) -> bool {
        p.segs.iter().all(|s| match *s {
            Seg::Cubic(_, _, _, _, x, y) => (dist((x, y), c) - r).abs() < 1e-6,
            _ => true,
        })
    }

    #[test]
    fn arcs_become_cubics_on_the_circle() {
        // (10, 0) から (-10, 0) へ半径 10 の半円 (画面で時計回り = y が下の側を通る)。
        let mut out = PxPath::default();
        arc_to_cubics((10.0, 0.0), (-10.0, 0.0), 10.0, 10.0, false, true, &mut out);
        assert_eq!(out.segs.len(), 2);
        assert!(on_circle(&out, (0.0, 0.0), 10.0));
        let Seg::Cubic(_, _, _, _, x, y) = out.segs[0] else { panic!() };
        assert!((x - 0.0).abs() < 1e-6 && (y - 10.0).abs() < 1e-6, "passes below (y down): {x} {y}");
        // 反時計回りは上を通る。
        let mut out = PxPath::default();
        arc_to_cubics((10.0, 0.0), (-10.0, 0.0), 10.0, 10.0, false, false, &mut out);
        let Seg::Cubic(_, _, _, _, x, y) = out.segs[0] else { panic!() };
        assert!((x - 0.0).abs() < 1e-6 && (y + 10.0).abs() < 1e-6, "{x} {y}");
    }

    #[test]
    fn small_radii_are_enlarged_and_zero_radii_are_lines() {
        let mut out = PxPath::default();
        arc_to_cubics((10.0, 0.0), (-10.0, 0.0), 1.0, 1.0, false, true, &mut out);
        assert!(on_circle(&out, (0.0, 0.0), 10.0));
        let mut out = PxPath::default();
        arc_to_cubics((10.0, 0.0), (-10.0, 0.0), 0.0, 5.0, false, true, &mut out);
        assert_eq!(out.segs, vec![Seg::Line(-10.0, 0.0)]);
    }

    #[test]
    fn square_corners_are_rounded_and_limited_to_half_the_sides() {
        let square = PxPath {
            segs: vec![Seg::Move(0.0, 0.0), Seg::Line(10.0, 0.0), Seg::Line(10.0, 10.0), Seg::Line(0.0, 10.0), Seg::Close],
        };
        let r = round_corners(&square, 2.0);
        // 4 つの角それぞれに、辺の直線と 1 つの 90 度の弧 (3 次 1 本)。
        let cubics = r.segs.iter().filter(|s| matches!(s, Seg::Cubic(..))).count();
        assert_eq!(cubics, 4, "{:?}", r.segs);
        let Seg::Move(x, y) = r.segs[0] else { panic!() };
        assert!((x - 2.0).abs() < 1e-9 && y.abs() < 1e-9, "{x} {y}");
        assert!(matches!(r.segs.last(), Some(Seg::Close)));
        // 半径が大きすぎれば辺の半分 (5) までになり、円に近づく。
        let r = round_corners(&square, 100.0);
        assert!(on_circle(&PxPath { segs: r.segs.iter().filter(|s| matches!(s, Seg::Cubic(..))).copied().collect() }, (5.0, 5.0), 5.0));
    }

    #[test]
    fn open_lines_keep_their_ends_and_curves_are_not_rounded() {
        let line = PxPath { segs: vec![Seg::Move(0.0, 0.0), Seg::Line(10.0, 0.0), Seg::Line(10.0, 10.0)] };
        let r = round_corners(&line, 2.0);
        assert_eq!(r.segs[0], Seg::Move(0.0, 0.0));
        assert_eq!(*r.segs.last().unwrap(), Seg::Line(10.0, 10.0));
        assert_eq!(r.segs.iter().filter(|s| matches!(s, Seg::Cubic(..))).count(), 1);
        let curve = PxPath { segs: vec![Seg::Move(0.0, 0.0), Seg::Quad(5.0, 5.0, 10.0, 0.0), Seg::Line(10.0, 10.0)] };
        assert_eq!(round_corners(&curve, 2.0), curve);
    }

    #[test]
    fn pads_cover_the_stroke() {
        let mut f = FigureSpec::new(Primitive::Path, (cw(1.0), cw(1.0)));
        assert_eq!(f.stroke_pad((10.0, 10.0), (0.0, 0.0)), 0.0);
        f.style.stroke = Some(cw(1.0));
        f.style.join = LineJoin::Round;
        assert_eq!(f.stroke_pad((10.0, 10.0), (0.0, 0.0)), 5.0);
        f.style.join = LineJoin::Miter;
        assert_eq!(f.stroke_pad((10.0, 10.0), (0.0, 0.0)), 20.0);
    }
}
