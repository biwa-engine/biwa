//! canvas オブジェクト・グループ・アニメーション・転換 (ABI 12。`docs/media-object-model.md`)。
//!
//! 規則は Web 版 (`engine/nodejs/src/engine/canvas/CanvasObjects.ts`) と同じである。
//!
//! - biwa 側のパラメータを正とし、描くときに毎回 px に射影する。
//!   x / y / w / h は canvas の範囲が -50..50 の単位で持つので、canvas の大きさが変われば追従する。
//! - オブジェクトは画像・単色の面・グループの 3 種類。グループは子の入れ物で、自分の位置・回転・拡大・不透明度を
//!   子に掛ける (子の x / y はグループの位置からの相対)。合成方法 (blend) は、子が normal なら親のものを受け継ぐ。
//! - パラメータのアニメーションは [`Animations`] (replace / add / multiply の層とハンドル)。
//! - 転換: `freeze` で今の canvas を写し取り (オブジェクトと値の写し。描くのは毎フレーム)、以後は写しを描く。
//!   発火すると、写し (前) と今の canvas (後) をそれぞれテクスチャに描いて混ぜる。終わると今の canvas に戻る。
//! - 大きさを指定しない (負の) `w` / `h` は、画像の元の大きさと canvas の大きさから 1 度だけ決める。

use std::collections::{BTreeMap, HashMap};

use crate::animation::{Animations, Composite, Handle};
use crate::draw::{Blend, DrawItem, TransitionKind};
use crate::expr::Expr;
use crate::geometry::{Color, Rect};
use crate::image::ImageHandle;
use crate::syscall::UiId;

/// アニメーションできるパラメータ。値はオブジェクトの状態の添字でもある。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    /// 位置の x。canvas の中央 (グループの中ではグループの位置) が原点で右が正。canvas の範囲が -50..50 の単位。
    X = 0,
    /// 位置の y。**上が正**。
    Y = 1,
    /// 幅。100 が canvas の幅。負なら「指定しない」(画像の元の大きさから決める)。グループでは使わない。
    W = 2,
    /// 高さ。100 が canvas の高さ。
    H = 3,
    /// 不透明度。0 (透明) 〜 255 (不透明)。
    Alpha = 4,
    /// 回転 [度]。正は反時計回り。軸は anchor。
    Theta = 5,
    /// 軸 (anchor) の x。オブジェクトの中の位置で、中央が 0・左端が -50・右端が 50。位置 (x, y) はこの点を指す。
    AnchorX = 6,
    /// 軸の y。中央が 0・下端が -50・上端が 50。
    AnchorY = 7,
    /// 拡大率 (1 が等倍)。軸のまわりに掛ける。
    ScaleX = 8,
    ScaleY = 9,
}

pub const PARAM_COUNT: usize = 10;

impl Param {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::X,
            1 => Self::Y,
            2 => Self::W,
            3 => Self::H,
            4 => Self::Alpha,
            5 => Self::Theta,
            6 => Self::AnchorX,
            7 => Self::AnchorY,
            8 => Self::ScaleX,
            9 => Self::ScaleY,
            _ => return None,
        })
    }
}

/// 作るときの値 (x, y, w, h, alpha, theta)。anchor は 0、拡大率は 1 から始まる。
pub type Placement = [f64; 6];

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Image {
        image: ImageHandle,
        /// 画像の元の大きさ [px]。読み込みが終わるまで `None` (その間は描かない)。
        natural: Option<(u32, u32)>,
        /// 負の w / h を決め終えたか。
        auto_size_resolved: bool,
    },
    Color(Color),
    Group,
}

#[derive(Debug, Clone)]
struct CanvasObject {
    canvas: UiId,
    parent: Option<UiId>,
    kind: Kind,
    z_index: i32,
    /// 作られた順。同じ z_index の中の前後になる。
    order: u64,
    blend: Blend,
    /// 消える予定の時刻。
    delete_at: Option<f64>,
}

/// 写し取った canvas (転換の前の画面)。
#[derive(Debug, Clone, Default)]
struct Snapshot {
    objects: BTreeMap<UiId, CanvasObject>,
    values: HashMap<(UiId, u8), f64>,
}

#[derive(Debug, Clone, Copy)]
struct TransitionSpec {
    kind: TransitionKind,
    rule: Option<ImageHandle>,
    param: f64,
    duration: f64,
}

#[derive(Debug, Clone, Copy)]
struct Running {
    spec: TransitionSpec,
    start_at: f64,
    sync: bool,
}

#[derive(Debug, Default)]
struct Screen {
    frozen: Option<Snapshot>,
    pending: Option<TransitionSpec>,
    running: Option<Running>,
}

/// canvas オブジェクトの全体。時刻はエンジン時計 [ms] を外から受け取る。
#[derive(Debug, Default)]
pub struct Canvas {
    objects: BTreeMap<UiId, CanvasObject>,
    params: Animations<UiId>,
    screens: BTreeMap<UiId, Screen>,
    next_order: u64,
}

/// 物理ピクセルの上の 2x3 のアフィン変換 (`x' = a x + b y + tx`, `y' = c x + d y + ty`)。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Affine {
    fn translate(x: f64, y: f64) -> Self {
        Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: x, ty: y }
    }

    /// `self` の後に `rhs` を掛ける前の変換 (`self · rhs`: 先に rhs、次に self)。
    fn then(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.b * rhs.c,
            b: self.a * rhs.b + self.b * rhs.d,
            c: self.c * rhs.a + self.d * rhs.c,
            d: self.c * rhs.b + self.d * rhs.d,
            tx: self.a * rhs.tx + self.b * rhs.ty + self.tx,
            ty: self.c * rhs.tx + self.d * rhs.ty + self.ty,
        }
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.b * y + self.tx, self.c * x + self.d * y + self.ty)
    }

    /// 位置 (px, py)・回転 (biwa の度。正は反時計回り)・拡大率。
    fn place(px: f64, py: f64, theta: f64, sx: f64, sy: f64) -> Self {
        // 描画は y が下向きなので、反時計回りは負の角度になる。
        let (s, c) = (-theta).to_radians().sin_cos();
        Self { a: c * sx, b: -s * sy, c: s * sx, d: c * sy, tx: px, ty: py }
    }
}

/// 描くときのパラメータの読み方 (今の値か、写し取った値か)。
trait Values {
    fn value(&self, id: UiId, param: Param) -> f64;
}

impl Values for Animations<UiId> {
    fn value(&self, id: UiId, param: Param) -> f64 {
        self.get(id, param as u8).unwrap_or(0.0)
    }
}

impl Values for HashMap<(UiId, u8), f64> {
    fn value(&self, id: UiId, param: Param) -> f64 {
        self.get(&(id, param as u8)).copied().unwrap_or(0.0)
    }
}

impl Canvas {
    /// 画像を置く。画像の読み込みは呼んだ側が依頼する。
    #[allow(clippy::too_many_arguments)]
    pub fn create_image(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        image: ImageHandle,
        z_index: i32,
        values: Placement,
        natural: Option<(u32, u32)>,
    ) -> Result<(), String> {
        self.insert(id, canvas, parent, Kind::Image { image, natural, auto_size_resolved: false }, z_index, values)
    }

    /// 単色の面を置く。
    pub fn create_color(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        color: Color,
        z_index: i32,
        values: Placement,
    ) -> Result<(), String> {
        self.insert(id, canvas, parent, Kind::Color(color), z_index, values)
    }

    /// グループを置く (`w` / `h` は使わない)。
    pub fn create_group(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        z_index: i32,
        values: Placement,
    ) -> Result<(), String> {
        self.insert(id, canvas, parent, Kind::Group, z_index, values)
    }

    fn insert(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        kind: Kind,
        z_index: i32,
        values: Placement,
    ) -> Result<(), String> {
        if self.objects.contains_key(&id) {
            return Err(format!("canvas object {id} already exists"));
        }
        if let Some(p) = parent {
            match self.objects.get(&p) {
                Some(o) if o.kind == Kind::Group && o.canvas == canvas => {}
                Some(_) => return Err(format!("canvas object {p} is not a group of the same Canvas")),
                None => return Err(format!("no such canvas group: {p}")),
            }
        }
        let order = self.next_order;
        self.next_order += 1;
        self.objects.insert(id, CanvasObject { canvas, parent, kind, z_index, order, blend: Blend::Normal, delete_at: None });
        for (param, value) in values.into_iter().enumerate() {
            self.params.define(id, param as u8, value);
        }
        self.params.define(id, Param::AnchorX as u8, 0.0);
        self.params.define(id, Param::AnchorY as u8, 0.0);
        self.params.define(id, Param::ScaleX as u8, 1.0);
        self.params.define(id, Param::ScaleY as u8, 1.0);
        Ok(())
    }

    /// 合成方法を変える。
    pub fn set_blend(&mut self, id: UiId, blend: Blend) -> Result<(), String> {
        self.objects.get_mut(&id).ok_or_else(|| format!("no such canvas object: {id}"))?.blend = blend;
        Ok(())
    }

    /// `after` ミリ秒後に消す (グループなら中身ごと)。
    pub fn remove(&mut self, id: UiId, after: i32, now: f64) -> Result<(), String> {
        let object = self.objects.get_mut(&id).ok_or_else(|| format!("no such canvas object: {id}"))?;
        object.delete_at = Some(now + f64::from(after.max(0)));
        Ok(())
    }

    fn remove_now(&mut self, id: UiId) {
        let children: Vec<UiId> = self.objects.iter().filter(|(_, o)| o.parent == Some(id)).map(|(c, _)| *c).collect();
        for child in children {
            self.remove_now(child);
        }
        self.objects.remove(&id);
        self.params.remove(id);
    }

    /// 出力先 `canvas` のオブジェクトをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。消す予定のものも消す。
    /// 転換のために写し取ったものは残る (消した後の canvas が転換の後の画面になる)。
    pub fn clear(&mut self, canvas: UiId) {
        let ids: Vec<UiId> = self.objects.iter().filter(|(_, o)| o.canvas == canvas).map(|(id, _)| *id).collect();
        for id in ids {
            self.objects.remove(&id);
            self.params.remove(id);
        }
    }

    /// 次の `start` に備えてアニメーションを積む。`duration` が負ならずっと続く。
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &mut self,
        handle: Handle,
        id: UiId,
        param: i32,
        composite: i32,
        expr: Expr,
        after: i32,
        duration: i32,
        flags: i32,
    ) -> Result<(), String> {
        if !self.objects.contains_key(&id) {
            return Err(format!("no such canvas object: {id}"));
        }
        let param = Param::from_raw(param).ok_or_else(|| format!("unknown canvas param: {param}"))?;
        let composite = Composite::from_raw(composite).ok_or_else(|| format!("unknown animation composite: {composite}"))?;
        let duration = (duration >= 0).then(|| f64::from(duration));
        self.params.attach(handle, id, param as u8, composite, expr, f64::from(after), duration, flags)
    }

    /// アニメーションをすぐ止める。
    pub fn detach(&mut self, handle: Handle, now: f64) {
        self.params.detach(handle, now);
    }

    /// 今の canvas を写し取る。以後、転換が終わるまで写しを描く (その間に置いたものは転換の後の画面になる)。
    /// すでに写し取っていれば何もしない (最初に写したものが転換の前の画面)。
    pub fn freeze(&mut self, canvas: UiId) {
        let snapshot = self.snapshot(canvas);
        let screen = self.screens.entry(canvas).or_default();
        if screen.running.is_some() {
            // 走っている転換は終わらせ、今の canvas を前の画面にする。
            screen.running = None;
            screen.frozen = None;
        }
        if screen.frozen.is_none() {
            screen.frozen = Some(snapshot);
        }
    }

    fn snapshot(&self, canvas: UiId) -> Snapshot {
        let objects: BTreeMap<UiId, CanvasObject> =
            self.objects.iter().filter(|(_, o)| o.canvas == canvas).map(|(id, o)| (*id, o.clone())).collect();
        let mut values = HashMap::new();
        for id in objects.keys() {
            for (param, value) in self.params.values_of(*id) {
                values.insert((*id, param), value);
            }
        }
        Snapshot { objects, values }
    }

    /// 次の `start` で始める転換を決める。
    pub fn add_transition(
        &mut self,
        canvas: UiId,
        kind: TransitionKind,
        rule: Option<ImageHandle>,
        param: f32,
        duration: i32,
    ) {
        let spec = TransitionSpec { kind, rule, param: f64::from(param), duration: f64::from(duration.max(0)) };
        self.screens.entry(canvas).or_default().pending = Some(spec);
    }

    /// 積まれたアニメーションと転換を発火する。オブジェクトを跨いで一斉に始まる。
    pub fn start(&mut self, sync: bool, now: f64) {
        self.params.start(sync, now);
        let canvases: Vec<UiId> = self.screens.iter().filter(|(_, s)| s.pending.is_some()).map(|(c, _)| *c).collect();
        for canvas in canvases {
            let snapshot = self.snapshot(canvas);
            let screen = self.screens.get_mut(&canvas).expect("listed above");
            let spec = screen.pending.take().expect("listed above");
            if screen.frozen.is_none() {
                screen.frozen = Some(snapshot);
            }
            screen.running = Some(Running { spec, start_at: now, sync });
        }
        self.finish_transitions(now);
    }

    /// 完了していない sync 印の演出があるか。
    pub fn has_sync(&self) -> bool {
        self.params.has_sync() || self.screens.values().any(|s| s.running.is_some_and(|r| r.sync))
    }

    /// 進行中の sync 印の演出を終わりまで飛ばす。飛ばすものがあったかを返す。
    pub fn skip_sync(&mut self, now: f64) -> bool {
        let mut skipped = self.params.skip_sync(now);
        for screen in self.screens.values_mut() {
            if screen.running.is_some_and(|r| r.sync) {
                screen.running = None;
                screen.frozen = None;
                skipped = true;
            }
        }
        skipped
    }

    fn finish_transitions(&mut self, now: f64) {
        for screen in self.screens.values_mut() {
            if let Some(r) = screen.running
                && now >= r.start_at + r.spec.duration
            {
                screen.running = None;
                screen.frozen = None;
            }
        }
        self.screens.retain(|_, s| s.frozen.is_some() || s.pending.is_some() || s.running.is_some());
    }

    /// 時計を `now` まで進める。
    pub fn update(&mut self, now: f64) {
        let due: Vec<UiId> =
            self.objects.iter().filter(|(_, o)| o.delete_at.is_some_and(|t| now >= t)).map(|(id, _)| *id).collect();
        for id in due {
            self.remove_now(id);
        }
        self.params.update(now);
        self.finish_transitions(now);
    }

    /// 画像が読めた。その画像を使うオブジェクトが描けるようになる。
    pub fn image_loaded(&mut self, image: ImageHandle, width: u32, height: u32) {
        let snapshots = self.screens.values_mut().filter_map(|s| s.frozen.as_mut()).flat_map(|s| s.objects.values_mut());
        for object in self.objects.values_mut().chain(snapshots) {
            if let Kind::Image { image: i, natural, .. } = &mut object.kind
                && *i == image
            {
                *natural = Some((width, height));
            }
        }
    }

    /// 時間で動くものがあるか。
    pub fn is_animating(&self) -> bool {
        self.objects.values().any(|o| o.delete_at.is_some())
            || self.params.is_animating()
            || self.screens.values().any(|s| s.running.is_some())
    }

    #[cfg(test)]
    fn at(&self, id: UiId, param: Param) -> f64 {
        self.params.value(id, param)
    }

    /// `canvas` に置かれたオブジェクトを描く。`area` は canvas の範囲 (物理ピクセル)。
    pub fn draw(&mut self, canvas: UiId, area: Rect, now: f64, out: &mut Vec<DrawItem>) {
        if area.width <= 0.0 || area.height <= 0.0 {
            return;
        }
        self.resolve_auto_sizes(canvas, area);
        let Some(screen) = self.screens.get(&canvas) else {
            draw_tree(&self.objects, &self.params, canvas, area, out);
            return;
        };
        match (&screen.frozen, screen.running) {
            (Some(frozen), Some(r)) => {
                let (old, new) = (canvas.wrapping_mul(2), canvas.wrapping_mul(2).wrapping_add(1));
                out.push(DrawItem::BeginLayer { layer: old, rect: area });
                draw_tree(&frozen.objects, &frozen.values, canvas, area, out);
                out.push(DrawItem::EndLayer);
                out.push(DrawItem::BeginLayer { layer: new, rect: area });
                draw_tree(&self.objects, &self.params, canvas, area, out);
                out.push(DrawItem::EndLayer);
                let progress = if r.spec.duration > 0.0 { ((now - r.start_at) / r.spec.duration).clamp(0.0, 1.0) } else { 1.0 };
                out.push(DrawItem::Transition {
                    old,
                    new,
                    rect: area,
                    kind: r.spec.kind,
                    progress: progress as f32,
                    param: r.spec.param as f32,
                    rule: r.spec.rule,
                    alpha: 1.0,
                });
            }
            (Some(frozen), None) => draw_tree(&frozen.objects, &frozen.values, canvas, area, out),
            _ => draw_tree(&self.objects, &self.params, canvas, area, out),
        }
    }

    /// 負の w / h (= 指定しない) を、画像の元の大きさと canvas の大きさ [px] から canvas の単位で決める。
    ///
    /// - 両方負: 画像の元の大きさ (px) で出る
    /// - 片方だけ負: 画像の縦横比を保つ (canvas の単位は縦横で尺度が違うので、一度 px に直して比を取る)
    ///
    /// 決めるのは最初の 1 回だけで、以降は canvas の単位の値としてアニメーションの起点にもなる。
    fn resolve_auto_sizes(&mut self, canvas: UiId, area: Rect) {
        let (width, height) = (f64::from(area.width), f64::from(area.height));
        let todo: Vec<(UiId, (u32, u32))> = self
            .objects
            .iter()
            .filter(|(_, o)| o.canvas == canvas)
            .filter_map(|(id, o)| match o.kind {
                Kind::Image { natural: Some(n), auto_size_resolved: false, .. } => Some((*id, n)),
                _ => None,
            })
            .collect();
        for (id, natural) in todo {
            let (nw, nh) = (f64::from(natural.0), f64::from(natural.1));
            if nw <= 0.0 || nh <= 0.0 {
                continue;
            }
            if let Some(CanvasObject { kind: Kind::Image { auto_size_resolved, .. }, .. }) = self.objects.get_mut(&id) {
                *auto_size_resolved = true;
            }
            let w = self.params.value(id, Param::W);
            let h = self.params.value(id, Param::H);
            let to_x = |px: f64| px / width * 100.0;
            let to_y = |px: f64| px / height * 100.0;
            let (pw, ph) = (Param::W as u8, Param::H as u8);
            if w < 0.0 && h < 0.0 {
                self.params.set_base(id, pw, to_x(nw));
                self.params.set_base(id, ph, to_y(nh));
            } else if w < 0.0 {
                let h_px = h / 100.0 * height;
                self.params.set_base(id, pw, to_x(nw * (h_px / nh)));
            } else if h < 0.0 {
                let w_px = w / 100.0 * width;
                self.params.set_base(id, ph, to_y(nh * (w_px / nw)));
            }
        }
    }
}

/// `canvas` の木を描く。兄弟を (z_index, 作った順) に並べ、グループの中身はグループの位置にまとめて描く。
fn draw_tree(objects: &BTreeMap<UiId, CanvasObject>, values: &dyn Values, canvas: UiId, area: Rect, out: &mut Vec<DrawItem>) {
    let unit = (f64::from(area.width) / 100.0, f64::from(area.height) / 100.0);
    let origin = Affine::translate(
        f64::from(area.x) + f64::from(area.width) / 2.0,
        f64::from(area.y) + f64::from(area.height) / 2.0,
    );
    draw_children(objects, values, canvas, None, origin, 1.0, Blend::Normal, unit, out);
}

#[allow(clippy::too_many_arguments)]
fn draw_children(
    objects: &BTreeMap<UiId, CanvasObject>,
    values: &dyn Values,
    canvas: UiId,
    parent: Option<UiId>,
    world: Affine,
    alpha: f64,
    blend: Blend,
    unit: (f64, f64),
    out: &mut Vec<DrawItem>,
) {
    let mut ids: Vec<UiId> =
        objects.iter().filter(|(_, o)| o.canvas == canvas && o.parent == parent).map(|(id, _)| *id).collect();
    ids.sort_by_key(|id| (objects[id].z_index, objects[id].order));
    for id in ids {
        let object = &objects[&id];
        let v = |p: Param| values.value(id, p);
        let local = Affine::place(v(Param::X) * unit.0, -v(Param::Y) * unit.1, v(Param::Theta), v(Param::ScaleX), v(Param::ScaleY));
        let m = world.then(local);
        let alpha = alpha * (v(Param::Alpha).clamp(0.0, 255.0) / 255.0);
        let blend = if object.blend == Blend::Normal { blend } else { object.blend };
        let size = match object.kind {
            Kind::Image { natural: Some(n), .. } => auto_size(v(Param::W), v(Param::H), n, unit),
            _ => (v(Param::W).max(0.0) * unit.0, v(Param::H).max(0.0) * unit.1),
        };
        // 軸 (anchor) が位置に来るよう、四角形の中心を軸の反対へずらす。
        let (cx, cy) = m.apply(-v(Param::AnchorX) / 100.0 * size.0, v(Param::AnchorY) / 100.0 * size.1);
        let transform = [m.a as f32, m.b as f32, m.c as f32, m.d as f32];
        match object.kind {
            Kind::Group => draw_children(objects, values, canvas, Some(id), m, alpha, blend, unit, out),
            Kind::Image { image, natural: Some(_), .. } => out.push(DrawItem::Image {
                image,
                center_x: cx as f32,
                center_y: cy as f32,
                width: size.0 as f32,
                height: size.1 as f32,
                transform,
                alpha: alpha as f32,
                mask: None,
                blend,
            }),
            // 読み込み前は大きさが分からないので描かない。
            Kind::Image { .. } => {}
            Kind::Color(color) => out.push(DrawItem::Solid {
                center_x: cx as f32,
                center_y: cy as f32,
                width: size.0 as f32,
                height: size.1 as f32,
                transform,
                color: Color { a: (f64::from(color.a) * alpha).round() as u8, ..color },
                blend,
            }),
        }
    }
}

/// 画像の大きさ [px]。負の w / h (指定しない) は元の大きさから決める (`Canvas::resolve_auto_sizes` と同じ規則。
/// 写し取った canvas は値を決め直さないので、描くときにも求める)。
fn auto_size(w: f64, h: f64, natural: (u32, u32), unit: (f64, f64)) -> (f64, f64) {
    let (nw, nh) = (f64::from(natural.0), f64::from(natural.1));
    if nw <= 0.0 || nh <= 0.0 {
        return (0.0, 0.0);
    }
    match (w < 0.0, h < 0.0) {
        (true, true) => (nw, nh),
        (true, false) => (nw * (h * unit.1 / nh), h * unit.1),
        (false, true) => (w * unit.0, nh * (w * unit.0 / nw)),
        (false, false) => (w * unit.0, h * unit.1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::CLEAR_ON_FIRE;
    use crate::expr::Op;

    const IMG: ImageHandle = ImageHandle(1);

    fn canvas_with_object() -> Canvas {
        let mut c = Canvas::default();
        // x=0, y=0, w=10, h=10, alpha=255, theta=0
        c.create_image(1, 100, None, IMG, 0, [0.0, 0.0, 10.0, 10.0, 255.0, 0.0], Some((64, 64))).unwrap();
        c
    }

    fn to(value: f64) -> Expr {
        Expr::new(vec![Op::From, Op::Const(value), Op::Progress, Op::Mix]).unwrap()
    }

    fn draw(c: &mut Canvas, now: f64) -> Vec<DrawItem> {
        let mut out = Vec::new();
        c.draw(100, Rect::new(0.0, 0.0, 1000.0, 500.0), now, &mut out);
        out
    }

    #[test]
    fn clear_removes_only_the_objects_of_that_canvas() {
        let mut c = canvas_with_object();
        c.create_image(2, 100, None, IMG, 0, [0.0; 6], None).unwrap();
        c.create_image(3, 200, None, IMG, 0, [0.0; 6], None).unwrap();
        c.clear(100);
        assert!(c.attach(1, 1, Param::X as i32, 0, to(1.0), 0, 0, 0).is_err());
        assert!(c.attach(2, 3, Param::X as i32, 0, to(1.0), 0, 0, 0).is_ok());
        // 消したものの id は使い直せる。
        c.create_image(1, 100, None, IMG, 0, [0.0; 6], None).unwrap();
    }

    #[test]
    fn replace_animation_reaches_its_target() {
        let mut c = canvas_with_object();
        c.attach(1, 1, Param::X as i32, 0, to(20.0), 0, 1000, 0).unwrap();
        c.start(false, 0.0);
        c.update(500.0);
        assert!((c.at(1, Param::X) - 10.0).abs() < 1e-9);
        c.update(1500.0);
        assert!((c.at(1, Param::X) - 20.0).abs() < 1e-9);
        assert!(!c.is_animating());
    }

    #[test]
    fn untouched_params_keep_running_and_clear_on_fire_replaces() {
        let mut c = canvas_with_object();
        c.attach(1, 1, Param::X as i32, 0, to(100.0), 0, 1000, 0).unwrap();
        c.start(false, 0.0);
        c.update(500.0);
        c.attach(2, 1, Param::Alpha as i32, 0, to(0.0), 0, 1000, CLEAR_ON_FIRE).unwrap();
        c.start(false, 500.0);
        c.update(1000.0);
        assert!((c.at(1, Param::X) - 100.0).abs() < 1e-9, "X was replaced");
    }

    #[test]
    fn deletes_after_delay_with_children() {
        let mut c = Canvas::default();
        c.create_group(1, 100, None, 0, [0.0; 6]).unwrap();
        c.create_image(2, 100, Some(1), IMG, 0, [0.0; 6], None).unwrap();
        c.remove(1, 300, 0.0).unwrap();
        c.update(200.0);
        assert!(c.objects.contains_key(&2));
        c.update(300.0);
        assert!(c.objects.is_empty());
    }

    #[test]
    fn auto_size_keeps_aspect_and_projects_to_pixels() {
        let mut c = Canvas::default();
        // 幅だけ 50 (canvas の半分) を指定。画像は 200x100 なので高さは px で幅の半分。
        c.create_image(1, 100, None, IMG, 0, [0.0, 10.0, 50.0, -1.0, 255.0, 90.0], Some((200, 100))).unwrap();
        let out = draw(&mut c, 0.0);
        let DrawItem::Image { center_x, center_y, width, height, transform, .. } = out[0] else { panic!("not an image") };
        assert_eq!((center_x, center_y), (500.0, 200.0));
        assert_eq!((width, height), (500.0, 250.0));
        // 反時計回りに 90 度 = 画面の上では -90 度。
        let expected = crate::draw::rotation(-std::f32::consts::FRAC_PI_2);
        for (a, b) in transform.iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{transform:?}");
        }
    }

    #[test]
    fn groups_place_children_relative_to_themselves() {
        let mut c = Canvas::default();
        // グループを右へ 10 (= 100px)、拡大率 2。子はその中で上へ 10 (= 50px の 2 倍 = 100px)。
        c.create_group(1, 100, None, 0, [10.0, 0.0, 0.0, 0.0, 128.0, 0.0]).unwrap();
        c.create_color(2, 100, Some(1), Color::rgba(255, 0, 0, 255), 0, [0.0, 10.0, 10.0, 10.0, 255.0, 0.0]).unwrap();
        c.params.define(1, Param::ScaleX as u8, 2.0);
        c.params.define(1, Param::ScaleY as u8, 2.0);
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid { center_x, center_y, transform, color, .. } = out[0] else { panic!("not a solid") };
        assert_eq!((center_x, center_y), (600.0, 150.0));
        assert_eq!(transform, [2.0, 0.0, 0.0, 2.0]);
        // 不透明度は親から掛かる。
        assert_eq!(color.a, 128);
    }

    #[test]
    fn anchor_is_the_point_the_position_names() {
        let mut c = Canvas::default();
        // 下端の中央を軸にし、その点を canvas の中央に置く。四角形の中心はその上 (高さの半分)。
        c.create_color(1, 100, None, Color::rgba(0, 0, 0, 255), 0, [0.0, 0.0, 10.0, 20.0, 255.0, 0.0]).unwrap();
        c.params.define(1, Param::AnchorY as u8, -50.0);
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid { center_x, center_y, height, .. } = out[0] else { panic!() };
        assert_eq!(height, 100.0);
        assert_eq!((center_x, center_y), (500.0, 200.0));
    }

    #[test]
    fn freeze_draws_the_snapshot_and_the_transition_mixes_both() {
        let mut c = canvas_with_object();
        c.freeze(100);
        c.clear(100);
        c.create_color(5, 100, None, Color::rgba(0, 0, 0, 255), 0, [0.0, 0.0, 100.0, 100.0, 255.0, 0.0]).unwrap();
        // 固定の間は前の画面 (画像) だけが見える。
        let out = draw(&mut c, 0.0);
        assert!(matches!(out.as_slice(), [DrawItem::Image { .. }]));
        c.add_transition(100, TransitionKind::Crossfade, None, 0.0, 1000);
        c.start(true, 0.0);
        assert!(c.has_sync());
        let out = draw(&mut c, 500.0);
        assert!(matches!(out.first(), Some(DrawItem::BeginLayer { .. })));
        let Some(DrawItem::Transition { progress, .. }) = out.last() else { panic!("{out:?}") };
        assert_eq!(*progress, 0.5);
        c.update(1000.0);
        assert!(!c.has_sync());
        let out = draw(&mut c, 1000.0);
        assert!(matches!(out.as_slice(), [DrawItem::Solid { .. }]));
    }

    #[test]
    fn sync_transitions_are_skippable() {
        let mut c = canvas_with_object();
        c.freeze(100);
        c.add_transition(100, TransitionKind::Wipe, None, 0.0, 1000);
        c.start(true, 0.0);
        assert!(c.skip_sync(10.0));
        assert!(!c.has_sync());
        assert!(!c.is_animating());
    }

    #[test]
    fn not_drawn_until_loaded_and_sorted_by_z_index() {
        let mut c = Canvas::default();
        c.create_image(1, 100, None, ImageHandle(1), 2, [0.0, 0.0, 10.0, 10.0, 255.0, 0.0], None).unwrap();
        c.create_image(2, 100, None, ImageHandle(2), 0, [0.0, 0.0, 10.0, 10.0, 255.0, 0.0], Some((1, 1))).unwrap();
        assert_eq!(draw(&mut c, 0.0).len(), 1);
        c.image_loaded(ImageHandle(1), 1, 1);
        let images: Vec<_> = draw(&mut c, 0.0)
            .iter()
            .map(|i| match i {
                DrawItem::Image { image, .. } => *image,
                _ => panic!(),
            })
            .collect();
        assert_eq!(images, vec![ImageHandle(2), ImageHandle(1)]);
    }

    #[test]
    fn parents_must_be_groups_of_the_same_canvas() {
        let mut c = canvas_with_object();
        assert!(c.create_image(2, 100, Some(1), IMG, 0, [0.0; 6], None).is_err());
        c.create_group(3, 200, None, 0, [0.0; 6]).unwrap();
        assert!(c.create_image(4, 100, Some(3), IMG, 0, [0.0; 6], None).is_err());
        assert!(c.create_image(5, 100, Some(9), IMG, 0, [0.0; 6], None).is_err());
    }
}
