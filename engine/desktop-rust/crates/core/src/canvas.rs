//! canvas オブジェクト・グループ・効果・マスク・アニメーション・転換 (ABI 13。`docs/media-object-model.md`)。
//!
//! 規則は Web 版 (`engine/nodejs/src/engine/canvas/CanvasObjects.ts`) と同じである。
//!
//! - biwa 側のパラメータを正とし、描くときに毎回 px に射影する。
//!   x / y / w / h は canvas の単位 (canvas の範囲が -50..50) か、グループの単位 (入っているグループの箱の範囲が -50..50。
//!   原点は箱の中心) で持つ。どちらかはパラメータごとに作るときに決める (`units`)。根の箱は canvas。
//! - オブジェクトは画像・単色の面・グループ・マスクの 4 種類。グループは子の入れ物で、自分の変換を子に掛ける。
//!   グループの箱は、大きさを指定したもの (Sized) なら自分の矩形、そうでなければ (Auto) canvas の単位で置いた子の
//!   落ち着いた値 (アニメーションを除く) の外接矩形。
//! - 効果・マスク・不透明度 < 1 のグループ・normal 以外の合成のグループ・高度な合成・箱で切るもの・転換中のグループは、
//!   テクスチャに描いてから合成する ([`Painter::draw_offscreen`])。テクスチャは物体の中の座標 (軸が原点、
//!   自分の回転・拡大の前) で、画面の上の拡大率に合わせた解像度で描く。
//! - パラメータのアニメーションは [`Animations`] (replace / add / multiply の層とハンドル)。効果のパラメータも同じ表に入る。
//! - 転換: `freeze` で今の canvas (またはグループの中身) を写し取り (オブジェクトと値の写し。描くのは毎フレーム)、
//!   以後は写しを描く。発火すると、写し (前) と今 (後) をそれぞれテクスチャに描いて混ぜる。終わると今に戻る。
//! - 大きさを指定しない (負の) `w` / `h` と Contain は、画像の元の大きさと箱の大きさから 1 度だけ決める。

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::animation::{Animations, Composite, Handle};
use crate::draw::{Blend, DrawItem, FilterOp, GeometrySource, MaskMode, ParticleTexture, ShaderSource, TransitionKind};
use crate::effect::{self, ColorMatrix, EffectKind};
use crate::expr::Expr;
use crate::figure::{self, FigureRaster, FigureSpec, PathCmd, Primitive, RasterStroke};
use crate::geometry::{Color, Rect};
use crate::image::ImageHandle;
use crate::shader::{self, PixelProgram};
use crate::shards::ShardPattern;
use crate::video::Playback;
use crate::text::{LineHeight, ParagraphStyle, ShapedText, TextAlign, TextShaper, TextSpan, TextStyle};
use crate::font::SharedFontStack;
use crate::syscall::UiId;

/// アニメーションできるパラメータ。値はオブジェクトの状態の添字でもある。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    /// 位置の x。右が正。canvas の単位なら親の原点 (グループの位置) から、グループの単位なら親の箱の中心から測る。
    X = 0,
    /// 位置の y。**上が正**。
    Y = 1,
    /// 幅。canvas の単位なら 100 が canvas の幅、グループの単位なら親の箱の幅。負なら「指定しない」。
    W = 2,
    /// 高さ。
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
    /// マスクの rule / wipe の進み具合 (0〜1)。マスクだけが持つ。
    MaskProgress = 10,
    /// マスクの rule / wipe の境目のぼかし (0〜1)。マスクだけが持つ。
    MaskVague = 11,
    /// 横の軸 (x 軸) のまわりの回転 [度]。正で上端が手前へ倒れる (x 右・y 上・z 手前の右手系)。軸は anchor。
    Phi = 12,
    /// 縦の軸 (y 軸) のまわりの回転 [度]。正で右端が奥へ行く。
    Psi = 13,
    /// 横のせん断 [度] (`x' = x + tan(a) y`。正で上が右へ傾く)。軸は anchor。
    ShearX = 14,
    /// 縦のせん断 [度] (`y' = y + tan(b) x`。正で右が上がる)。
    ShearY = 15,
    /// 視点の距離 (canvas の高さの 1/100 が 1)。グループだけが持ち、子の phi / psi に奥行きを付ける
    /// (CSS の親の `perspective`。視点はグループの箱の中心の正面)。0 以下なら奥行きを付けない。
    Perspective = 16,
}

/// グループと canvas の根の視点の距離の既定値 (canvas の高さの 2 倍)。
pub const DEFAULT_PERSPECTIVE: f64 = 200.0;

/// せん断の角度の上限 [度] (90 度で無限に伸びるため)。
const MAX_SHEAR: f64 = 89.0;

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
            10 => Self::MaskProgress,
            11 => Self::MaskVague,
            12 => Self::Phi,
            13 => Self::Psi,
            14 => Self::ShearX,
            15 => Self::ShearY,
            16 => Self::Perspective,
            _ => return None,
        })
    }

    /// `units` の中で、このパラメータがグループの単位かを表すビット (x / y / w / h 以外は 0)。
    fn unit_bit(self) -> u8 {
        match self {
            Self::X => UNIT_X,
            Self::Y => UNIT_Y,
            Self::W => UNIT_W,
            Self::H => UNIT_H,
            _ => 0,
        }
    }
}

/// `units` のビット: x / y / w / h がグループの単位 (入っているグループの箱が基準)。
pub const UNIT_X: u8 = 1;
pub const UNIT_Y: u8 = 2;
pub const UNIT_W: u8 = 4;
pub const UNIT_H: u8 = 8;

/// `sys_canvas_animation_attach` の flags: 式の値がグループの単位 (x / y / w / h のとき。違えばパラメータの単位に直す)。
pub const GROUP_UNITS: i32 = 4;

/// 作るときの値 (x, y, w, h, alpha, theta)。anchor は 0、拡大率は 1 から始まる。
pub type Placement = [f64; 6];

/// 大きさの決め方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// 決めた幅・高さ。負 (指定しない) の方は画像の縦横比から、両方負なら画像の元の大きさ (px)。
    #[default]
    Exact,
    /// 縦横比を保って w × h の枠に収める。
    Contain,
}

impl Fit {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Exact,
            1 => Self::Contain,
            _ => return None,
        })
    }
}

/// マスクの種類 (`sys_canvas_mask_create` の `kind`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskKind {
    Alpha,
    Luminance,
    /// 輝度をしきい値にして、進み具合 (`MaskProgress`) で暗い所から先に見せる。
    Rule,
    /// マスクの物体の中の x が -50 から 50 の順に見せる (回せば向きが変わる)。
    Wipe,
}

impl MaskKind {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Alpha,
            1 => Self::Luminance,
            2 => Self::Rule,
            3 => Self::Wipe,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Image {
        image: ImageHandle,
        /// 画像の元の大きさ [px]。読み込みが終わるまで `None` (その間は描かない)。
        natural: Option<(u32, u32)>,
        /// 負の w / h と Contain を決め終えたか。
        resolved: bool,
        /// 動画なら再生の状態 (絵は `image` のテクスチャにプレイヤーが書き込む。大きさの決め方と描き方は画像と同じ)。
        video: Option<Box<Playback>>,
    },
    Color(Color),
    Group {
        /// 大きさを指定したグループ (箱が自分の矩形)。偽なら箱は子から決まる。
        sized: bool,
    },
    /// 親の物体のマスク。それ自体は描かない。
    Mask {
        image: Option<ImageHandle>,
        natural: Option<(u32, u32)>,
        resolved: bool,
        kind: MaskKind,
        invert: bool,
    },
    /// パーティクルの発生源。粒は式 (`ProgramKind::Particle`) で描く。
    Particles(Box<ParticleSpec>),
    /// 文字。いつもテクスチャに描くので、画像と同じ効果・マスク・合成を掛けられる (文字の外は透明)。
    Text(Box<TextSpec>),
    /// 図形 (ABI 18)。パスを描く先の倍率でテクスチャに描き ([`FigureRaster`])、画像と同じに描く。
    Figure(Box<FigureSpec>),
    /// 別の物体 (元) を元にした、親の物体のマスク (ABI 18)。元の描かれた位置と姿に追従する。それ自体は描かない。
    NodeMask {
        source: UiId,
        mode: NodeMaskMode,
        invert: bool,
    },
}

/// 物体を元にしたマスクの値の取り方 (`sys_canvas_mask_node_create` の `mode`)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeMaskMode {
    Alpha,
    Luminance,
    /// 色キー: 色 (sRGB の値 0〜1) と不透明度の 2 軸で、キーに近いほど見える。
    ColorKey(ColorKey),
}

/// 色キーのマスクの決め方。距離はどちらも 0〜1 (色は sRGB の値の距離を √3 で割ったもの)。
/// 距離が `*_range` までなら一致 (1)、そこから `*_softness` の幅で 0 へ落ちる。ピクセルかキーのどちらかが透明なら
/// 色の距離は見ず、不透明度の距離だけで決める。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorKey {
    pub color: [f32; 4],
    pub color_range: f32,
    pub alpha_range: f32,
    pub color_softness: f32,
    pub alpha_softness: f32,
}

/// 文字の物体の中身 (`sys_canvas_text_create`)。
#[derive(Debug, Clone, PartialEq)]
pub struct TextSpec {
    pub text: String,
    /// 文字の大きさ (canvas の高さの単位)。
    pub size: f64,
    /// 100〜900。
    pub weight: u16,
    pub color: Color,
    pub family: Option<SharedFontStack>,
    /// 折り返す幅 (canvas の幅の単位)。負なら折り返さない。
    pub max_width: f64,
    pub align: TextAlign,
    /// 整形した大きさ [px] (箱)。まだ整形していなければ `None`。
    natural: Option<(f64, f64)>,
    /// `natural` を求めたときの canvas の単位 (変われば整形し直す)。
    natural_unit: (f64, f64),
}

impl TextSpec {
    pub fn new(
        text: String,
        size: f64,
        weight: u16,
        color: Color,
        family: Option<SharedFontStack>,
        max_width: f64,
        align: TextAlign,
    ) -> Self {
        Self { text, size, weight, color, family, max_width, align, natural: None, natural_unit: (0.0, 0.0) }
    }

    /// 倍率 `s` で整形する (`unit` は canvas の単位 1 つの px)。
    fn shape(&self, shaper: &mut dyn TextShaper, unit: (f64, f64), s: f64) -> ShapedText {
        let size = (self.size * unit.1 * s).max(0.0) as f32;
        let span = TextSpan {
            text: self.text.clone(),
            style: TextStyle { size, weight: self.weight, color: self.color, family: self.family.clone() },
        };
        let max_width = if self.max_width < 0.0 { f32::INFINITY } else { (self.max_width * unit.0 * s) as f32 };
        shaper.shape(&[span], ParagraphStyle { max_width, line_height: LineHeight::Normal, align: self.align, base_size: size })
    }
}

/// パーティクルの出し方 (`sys_canvas_particles_create`)。
#[derive(Debug, Clone, PartialEq)]
struct ParticleSpec {
    /// 粒の元の物体 (ABI 18)。元の姿 (自分の位置・回転を外し、効果とマスクは込み) を粒にする。消えたら描かない。
    source: UiId,
    program: Arc<PixelProgram>,
    /// 粒が生まれる間隔と寿命 [ms]。
    interval: f64,
    lifetime: f64,
    /// 生む時間 [ms] (負ならずっと)。
    emit_for: f64,
    /// 粒の高さ (canvas の単位)。
    height: f64,
    /// 置いた時刻 [ms]。
    created: f64,
}

/// パーティクルの式のパラメータ 0..15 は、物体のパラメータ 32..47。
pub const PARTICLE_PARAMS: u8 = 32;

/// 粒の数の上限。
const MAX_PARTICLES: f64 = 4096.0;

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
    /// x / y / w / h のどれがグループの単位か (`UNIT_*`)。
    units: u8,
    fit: Fit,
    /// 箱の外を切る。
    clip: bool,
    /// 効果の列 (掛ける順)。
    effects: Vec<UiId>,
    /// マスクの物体。
    mask: Option<UiId>,
    /// 描かない物体 (マスクやパーティクルの元に使う参照。ABI 18)。中身 (グループなら子) も描かれない。
    reference: bool,
}

impl CanvasObject {
    fn is_mask(&self) -> bool {
        matches!(self.kind, Kind::Mask { .. } | Kind::NodeMask { .. })
    }
}

#[derive(Debug, Clone)]
struct Effect {
    object: UiId,
    kind: EffectKind,
    /// ピクセルの式 (`EffectKind::Shader` だけ)。
    program: Option<Arc<PixelProgram>>,
    /// 足した時刻 [ms] (ピクセルの式の `time` の起点)。
    created: f64,
    /// メッシュ・破片の効果の形。
    shape: EffectShape,
}

/// メッシュ・破片の効果の形と、外へ広げる幅 (canvas の単位)。
#[derive(Debug, Clone, Default)]
enum EffectShape {
    #[default]
    None,
    Mesh {
        cols: u32,
        rows: u32,
        margin: (f64, f64),
    },
    Shatter {
        pattern: ShardPattern,
        /// 三角形の頂点 (`pattern` を変えたら作り直す) と、その鍵。
        vertices: Arc<Vec<f32>>,
        key: u64,
        margin: (f64, f64),
    },
}

/// 1 フレームの描画で集めるもの (`Canvas::begin_frame` で空にし、`take_frame_data` で描画の指示に移す)。
#[derive(Debug, Default)]
struct FrameState {
    /// 使ったテクスチャの番号。
    layer_seq: u32,
    /// このフレームで使うピクセルの式の shader。
    shaders: Vec<ShaderSource>,
    /// ピクセルの式の uniform (`FilterOp::Shader` が位置で指す)。
    uniforms: Vec<f32>,
    /// このフレームで使う破片の頂点の列。
    geometries: Vec<GeometrySource>,
    /// このフレームで描く図形のテクスチャ。
    figures: Vec<FigureRaster>,
}

/// 1 フレームの描画で集めた、描画の指示 (`DrawList`) に入れるもの。
pub struct FrameData {
    pub shaders: Vec<ShaderSource>,
    pub uniforms: Vec<f32>,
    pub geometries: Vec<GeometrySource>,
    pub figures: Vec<FigureRaster>,
}

/// テクスチャに描いた物体の姿 (`Painter::render_layer`)。
struct Rendered {
    layer: u32,
    /// テクスチャの範囲 (自分の中の座標 × `s`)。
    region: Bounds,
    s: f64,
}

impl FrameState {
    fn register_shader(&mut self, program: &PixelProgram) {
        if !self.shaders.iter().any(|s| s.key == program.key) {
            self.shaders.push(ShaderSource { key: program.key, wgsl: program.wgsl.clone() });
        }
    }
}

/// 写し取った画面 (転換の前)。canvas 全体か、グループの子孫。
#[derive(Debug, Clone, Default)]
struct Snapshot {
    objects: BTreeMap<UiId, CanvasObject>,
    effects: BTreeMap<UiId, Effect>,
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

impl Screen {
    fn progress(&self, now: f64) -> Option<(Running, f64)> {
        let r = self.running?;
        let p = if r.spec.duration > 0.0 {
            ((now - r.start_at) / r.spec.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        Some((r, p))
    }
}

/// canvas オブジェクトの全体。時刻はエンジン時計 [ms] を外から受け取る。
#[derive(Debug, Default)]
pub struct Canvas {
    objects: BTreeMap<UiId, CanvasObject>,
    effects: BTreeMap<UiId, Effect>,
    params: Animations<UiId>,
    /// 出力先の canvas ごとの転換。
    screens: BTreeMap<UiId, Screen>,
    /// グループごとの転換。
    group_screens: BTreeMap<UiId, Screen>,
    next_order: u64,
    /// 最後に描いたときの canvas の範囲 (単位の違うアニメーションを直すのに使う)。
    areas: HashMap<UiId, Rect>,
    /// このフレームの描画で集めるもの (`begin_frame` で空にする)。
    frame: FrameState,
}

/// 物理ピクセルの上の 3x3 の射影変換 (同次座標: `(X, Y, W) = m · (x, y, 1)`、写った点は `(X / W, Y / W)`)。
///
/// 回転の残り 2 軸 (phi / psi) と親の perspective が無ければアフィン (`m[2] = [0, 0, 1]`)。
/// 見る人の前の点は `W > 0` になるように作る (`place`)。GPU には同次座標のまま渡し、`W <= 0` の所は描かれない。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Projective {
    m: [[f64; 3]; 3],
}

/// 写った点の `W` がこれ以下なら、見る人の後ろ (か無限遠) とみなす。
const MIN_W: f64 = 1e-6;
/// 外接矩形を求めるときの座標の上限 [px] (見る人の後ろへ回った物体の外接矩形が無限にならないように)。
const MAX_EXTENT: f64 = 100_000.0;

impl Projective {
    #[cfg(test)]
    const IDENTITY: Self = Self { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };

    fn translate(x: f64, y: f64) -> Self {
        Self { m: [[1.0, 0.0, x], [0.0, 1.0, y], [0.0, 0.0, 1.0]] }
    }

    fn scale(s: f64) -> Self {
        Self { m: [[s, 0.0, 0.0], [0.0, s, 0.0], [0.0, 0.0, 1.0]] }
    }

    /// 逆の変換 (行列が特異なら `None`)。
    fn inverse(self) -> Option<Self> {
        let m = self.m;
        let cof = |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
        let adj = [
            [cof(1, 2, 1, 2), -cof(0, 2, 1, 2), cof(0, 1, 1, 2)],
            [-cof(1, 2, 0, 2), cof(0, 2, 0, 2), -cof(0, 1, 0, 2)],
            [cof(1, 2, 0, 1), -cof(0, 2, 0, 1), cof(0, 1, 0, 1)],
        ];
        let det = m[0][0] * adj[0][0] + m[0][1] * adj[1][0] + m[0][2] * adj[2][0];
        if det.abs() < 1e-12 {
            return None;
        }
        Some(Self { m: adj.map(|row| row.map(|v| v / det)) })
    }

    /// `self` の後に `rhs` を掛ける前の変換 (`self · rhs`: 先に rhs、次に self)。
    fn then(self, rhs: Self) -> Self {
        let mut m = [[0.0; 3]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| self.m[r][k] * rhs.m[k][c]).sum();
            }
        }
        Self { m }
    }

    /// 同次座標 (X, Y, W)。
    fn apply_h(self, x: f64, y: f64) -> (f64, f64, f64) {
        let m = self.m;
        (
            m[0][0] * x + m[0][1] * y + m[0][2],
            m[1][0] * x + m[1][1] * y + m[1][2],
            m[2][0] * x + m[2][1] * y + m[2][2],
        )
    }

    /// 写った点。見る人の後ろの点は遠くへ飛ばす (`MAX_EXTENT`)。
    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let (hx, hy, w) = self.apply_h(x, y);
        if w <= MIN_W {
            return (hx.signum() * MAX_EXTENT, hy.signum() * MAX_EXTENT);
        }
        ((hx / w).clamp(-MAX_EXTENT, MAX_EXTENT), (hy / w).clamp(-MAX_EXTENT, MAX_EXTENT))
    }

    /// 点 (x, y) での拡大率 (写像の微分の大きい方の特異値)。
    fn scale_at(self, x: f64, y: f64) -> f64 {
        let (hx, hy, w) = self.apply_h(x, y);
        if w <= MIN_W {
            return 0.0;
        }
        let m = self.m;
        let (px, py) = (hx / w, hy / w);
        let j = [
            (m[0][0] - m[2][0] * px) / w,
            (m[0][1] - m[2][1] * px) / w,
            (m[1][0] - m[2][0] * py) / w,
            (m[1][1] - m[2][1] * py) / w,
        ];
        // J^T J の大きい方の固有値の平方根。
        let (a, b, d) = (j[0] * j[0] + j[2] * j[2], j[0] * j[1] + j[2] * j[3], j[1] * j[1] + j[3] * j[3]);
        let mean = (a + d) / 2.0;
        (mean + (((a - d) / 2.0).powi(2) + b * b).sqrt()).sqrt()
    }

    /// 画面の上の拡大率 (縦横の大きい方)。射影なら矩形 `b` の角と中心での最大。
    fn magnitude_over(self, b: Bounds) -> f64 {
        let (cx, cy) = b.center();
        [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1), (cx, cy)]
            .into_iter()
            .map(|(x, y)| self.scale_at(x, y))
            .fold(0.0, f64::max)
    }

    /// 中心 (`cx`, `cy`) の矩形を描く `DrawItem` の置き方 (中心・2x2・射影の行)。中心からの位置 (x, y) は
    /// `(a x + b y + cx, c x + d y + cy) / (g x + h y + i)` に写る。アフィンなら射影の行は `[0, 0, 1]`。
    fn placement(self, cx: f64, cy: f64) -> ItemPlacement {
        let mut h = self.then(Self::translate(cx, cy)).m;
        // 中心が見る人の前なら W = 1 に揃える (アフィンの物体は今までと同じ値になる)。
        if h[2][2] > MIN_W {
            let k = h[2][2];
            for row in &mut h {
                for v in row {
                    *v /= k;
                }
            }
        }
        ItemPlacement {
            center: (h[0][2] as f32, h[1][2] as f32),
            transform: [h[0][0] as f32, h[0][1] as f32, h[1][0] as f32, h[1][1] as f32],
            perspective: [h[2][0] as f32, h[2][1] as f32, h[2][2] as f32],
        }
    }

    /// `DrawItem` の置き方 (`placement`) から戻す。
    fn of_item(center: (f32, f32), t: [f32; 4], p: [f32; 3]) -> Self {
        let f = f64::from;
        Self {
            m: [
                [f(t[0]), f(t[1]), f(center.0)],
                [f(t[2]), f(t[3]), f(center.1)],
                [f(p[0]), f(p[1]), f(p[2])],
            ],
        }
    }

    /// 物体の変換。位置 (px, py)・回転 (biwa の度。theta は反時計回り、phi は上端が手前、psi は右端が奥)・
    /// せん断 (度)・拡大率を、軸の点が原点の物体の中の座標 (px、y は下向き) に掛けて、親の平面に写す。
    /// `perspective` は親の視点の距離 [px] と、視点の正面の点 (親の中の座標)。距離が 0 以下なら奥行きを付けない。
    #[allow(clippy::too_many_arguments)]
    fn place(
        px: f64,
        py: f64,
        rotation: (f64, f64, f64),
        shear: (f64, f64),
        sx: f64,
        sy: f64,
        perspective: (f64, (f64, f64)),
    ) -> Self {
        // y が上向き・z が手前の右手系で組んでから、y が下向きの座標に直す。
        let (theta, phi, psi) = rotation;
        let rz = rot_z(theta.to_radians());
        let rx = rot_x(phi.to_radians());
        let ry = rot_y(psi.to_radians());
        let (ta, tb) = (
            shear.0.clamp(-MAX_SHEAR, MAX_SHEAR).to_radians().tan(),
            shear.1.clamp(-MAX_SHEAR, MAX_SHEAR).to_radians().tan(),
        );
        let sh = [[1.0, ta, 0.0], [tb, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let sc = [[sx, 0.0, 0.0], [0.0, sy, 0.0], [0.0, 0.0, 1.0]];
        let l = mul3(rz, mul3(rx, mul3(ry, mul3(sh, sc))));
        // 入力 (x, y_down) は (x, -y_up)。出力の Y は y_down = -Y_up。
        let (a, b, c, d) = (l[0][0], -l[0][1], -l[1][0], l[1][1]);
        let (zx, zy) = (l[2][0], -l[2][1]);
        let (dist, (ox, oy)) = perspective;
        if dist <= 0.0 || (zx == 0.0 && zy == 0.0) {
            return Self { m: [[a, b, px], [c, d, py], [0.0, 0.0, 1.0]] };
        }
        // x' = o + (P - o) d / (d - Z) の同次座標: (P - o Z / d, 1 - Z / d)。
        let (gx, gy) = (zx / dist, zy / dist);
        Self {
            m: [
                [a - ox * gx, b - ox * gy, px],
                [c - oy * gx, d - oy * gy, py],
                [-gx, -gy, 1.0],
            ],
        }
    }
}

/// `DrawItem` の置き方 (`Projective::placement`)。
struct ItemPlacement {
    center: (f32, f32),
    transform: [f32; 4],
    perspective: [f32; 3],
}

fn mul3(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut m = [[0.0; 3]; 3];
    for (r, row) in m.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    m
}

fn rot_z(t: f64) -> [[f64; 3]; 3] {
    let (s, c) = t.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn rot_x(t: f64) -> [[f64; 3]; 3] {
    let (s, c) = t.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn rot_y(t: f64) -> [[f64; 3]; 3] {
    let (s, c) = t.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

/// 物体の中の座標 (px、y は下向き、原点は軸の点) の上の矩形。箱や描く範囲。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bounds {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Bounds {
    fn centered(cx: f64, cy: f64, w: f64, h: f64) -> Self {
        Self {
            x0: cx - w / 2.0,
            y0: cy - h / 2.0,
            x1: cx + w / 2.0,
            y1: cy + h / 2.0,
        }
    }

    fn width(self) -> f64 {
        self.x1 - self.x0
    }

    fn height(self) -> f64 {
        self.y1 - self.y0
    }

    fn center(self) -> (f64, f64) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }

    fn union(self, o: Self) -> Self {
        Self {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    fn pad(self, x: f64, y: f64) -> Self {
        Self {
            x0: self.x0 - x,
            y0: self.y0 - y,
            x1: self.x1 + x,
            y1: self.y1 + y,
        }
    }

    fn scaled(self, s: f64) -> Self {
        Self {
            x0: self.x0 * s,
            y0: self.y0 * s,
            x1: self.x1 * s,
            y1: self.y1 * s,
        }
    }

    /// 中心が `center`、半分の大きさが `half` の矩形を `m` で写した外接矩形。
    fn of_quad(m: Projective, center: (f64, f64), half: (f64, f64)) -> Self {
        let mut b = Self {
            x0: f64::INFINITY,
            y0: f64::INFINITY,
            x1: f64::NEG_INFINITY,
            y1: f64::NEG_INFINITY,
        };
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let (x, y) = m.apply(center.0 + sx * half.0, center.1 + sy * half.1);
            b = Self {
                x0: b.x0.min(x),
                y0: b.y0.min(y),
                x1: b.x1.max(x),
                y1: b.y1.max(y),
            };
        }
        b
    }
}

/// 箱 (グループの単位の基準)。物体の中の座標で、中心と大きさ。
#[derive(Debug, Clone, Copy, PartialEq)]
struct BoxPx {
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
}

impl BoxPx {
    fn bounds(self) -> Bounds {
        Bounds::centered(self.cx, self.cy, self.w, self.h)
    }
}

/// テクスチャの 1 辺の上限 [px] (WebGL2 でも大抵使える大きさ)。
const MAX_TEXTURE: f64 = 4096.0;

/// 描くときのパラメータの読み方 (今の値か、写し取った値か)。
trait Values {
    fn value(&self, id: UiId, param: u8) -> f64;
    /// 落ち着いた値 (Auto の箱に使う)。写しでは今の値と同じ。
    fn base(&self, id: UiId, param: u8) -> f64;
}

impl Values for Animations<UiId> {
    fn value(&self, id: UiId, param: u8) -> f64 {
        self.get(id, param).unwrap_or(0.0)
    }

    fn base(&self, id: UiId, param: u8) -> f64 {
        Animations::base(self, id, param).unwrap_or(0.0)
    }
}

impl Values for HashMap<(UiId, u8), f64> {
    fn value(&self, id: UiId, param: u8) -> f64 {
        self.get(&(id, param)).copied().unwrap_or(0.0)
    }

    fn base(&self, id: UiId, param: u8) -> f64 {
        self.value(id, param)
    }
}

/// オブジェクトの木と値の読み方。大きさ・位置・箱を px で求める。
struct Frame<'a> {
    objects: &'a BTreeMap<UiId, CanvasObject>,
    values: &'a dyn Values,
    /// canvas の単位 1 つが何 px か (横, 縦)。
    unit: (f64, f64),
}

impl Frame<'_> {
    fn v(&self, id: UiId, p: Param, base: bool) -> f64 {
        if base {
            self.values.base(id, p as u8)
        } else {
            self.values.value(id, p as u8)
        }
    }

    /// 親 `parent` の描く子 (マスクと参照を除く) を、描く順 (z_index, 作った順) に並べる。
    fn children(&self, canvas: UiId, parent: Option<UiId>) -> Vec<UiId> {
        let mut ids = self.children_all(canvas, parent);
        ids.retain(|id| !self.objects[id].reference);
        ids
    }

    /// 親 `parent` の子 (マスクを除く。参照も含む) を、描く順に並べる。
    fn children_all(&self, canvas: UiId, parent: Option<UiId>) -> Vec<UiId> {
        let mut ids: Vec<UiId> = self
            .objects
            .iter()
            .filter(|(_, o)| o.canvas == canvas && o.parent == parent && !o.is_mask())
            .map(|(id, _)| *id)
            .collect();
        ids.sort_by_key(|id| (self.objects[id].z_index, self.objects[id].order));
        ids
    }

    /// 位置 [px] (親の中の座標)。`pb` は親の箱。
    fn position(&self, id: UiId, pb: BoxPx, base: bool) -> (f64, f64) {
        let units = self.objects[&id].units;
        let x = self.v(id, Param::X, base);
        let y = self.v(id, Param::Y, base);
        let px = if units & UNIT_X != 0 {
            pb.cx + x / 100.0 * pb.w
        } else {
            x * self.unit.0
        };
        let py = if units & UNIT_Y != 0 {
            pb.cy - y / 100.0 * pb.h
        } else {
            -y * self.unit.1
        };
        (px, py)
    }

    /// w / h の値 [px] (負なら指定しない)。
    fn raw_size(&self, id: UiId, pb: BoxPx, base: bool) -> (f64, f64) {
        let units = self.objects[&id].units;
        let w = self.v(id, Param::W, base);
        let h = self.v(id, Param::H, base);
        let to_px = |v: f64, group: bool, box_len: f64, unit: f64| {
            if v < 0.0 {
                -1.0
            } else if group {
                v / 100.0 * box_len
            } else {
                v * unit
            }
        };
        (
            to_px(w, units & UNIT_W != 0, pb.w, self.unit.0),
            to_px(h, units & UNIT_H != 0, pb.h, self.unit.1),
        )
    }

    /// 自分の矩形の大きさ [px]。画像がまだ読めていなければ `None`。Auto のグループは `None`。
    fn size(&self, id: UiId, pb: BoxPx, base: bool) -> Option<(f64, f64)> {
        let (w, h) = self.raw_size(id, pb, base);
        match self.objects[&id].kind {
            Kind::Image { natural, .. }
            | Kind::Mask {
                natural,
                image: Some(_),
                ..
            } => natural.map(|n| auto_size(w, h, n)),
            Kind::Mask { image: None, .. } => Some((
                if w < 0.0 { pb.w } else { w },
                if h < 0.0 { pb.h } else { h },
            )),
            Kind::Color(_) | Kind::Group { sized: true } => Some((w.max(0.0), h.max(0.0))),
            Kind::Group { sized: false } => None,
            // パーティクルの粒の広がりは式で決まるので、箱は大きさ 0 (発生源の点)。
            Kind::Particles(_) => Some((0.0, 0.0)),
            // 文字の箱は整形した大きさ (w / h は使わない。大きさを変えるなら文字の大きさか拡大率で)。
            Kind::Text(ref spec) => spec.natural,
            // 図形の箱は std が決めた外接矩形 (線とぼかしは外へはみ出す)。
            Kind::Figure(ref spec) => Some(spec.size(self.unit, (pb.w, pb.h))),
            // 物体を元にしたマスクは自分では置かれない (元の物体の置き方に従う)。
            Kind::NodeMask { .. } => None,
        }
    }

    /// 自分の中の座標 (原点は軸の点) での箱。
    fn own_box(&self, canvas: UiId, id: UiId, pb: BoxPx, base: bool) -> Option<BoxPx> {
        if let Kind::Group { sized: false } = self.objects[&id].kind {
            return Some(self.auto_box(canvas, id, base));
        }
        let (w, h) = self.size(id, pb, base)?;
        let (ax, ay) = (
            self.v(id, Param::AnchorX, base),
            self.v(id, Param::AnchorY, base),
        );
        // 軸 (anchor) が原点に来るよう、矩形の中心を軸の反対へずらす。
        Some(BoxPx {
            cx: -ax / 100.0 * w,
            cy: ay / 100.0 * h,
            w,
            h,
        })
    }

    /// 子から決まる箱 (canvas の単位で置いた子の落ち着いた値の外接矩形)。子が無ければ原点の大きさ 0 の箱。
    fn auto_box(&self, canvas: UiId, id: UiId, base: bool) -> BoxPx {
        // 子の canvas の単位の位置は箱に依らないので、仮の箱で求めてよい。
        let dummy = BoxPx {
            cx: 0.0,
            cy: 0.0,
            w: 0.0,
            h: 0.0,
        };
        let mut all: Option<Bounds> = None;
        for child in self.children(canvas, Some(id)) {
            let o = &self.objects[&child];
            if o.units != 0 {
                continue;
            }
            let Some(cb) = self.own_box(canvas, child, dummy, base) else {
                continue;
            };
            // 奥行きは付けない (平行投影)。視点は箱の中心の正面なので、箱を決めるのに使うと循環する。
            let m = self.transform(child, dummy, base, (0.0, (0.0, 0.0)));
            let b = Bounds::of_quad(m, (cb.cx, cb.cy), (cb.w / 2.0, cb.h / 2.0));
            all = Some(all.map_or(b, |a| a.union(b)));
        }
        match all {
            Some(b) => {
                let (cx, cy) = b.center();
                BoxPx {
                    cx,
                    cy,
                    w: b.width(),
                    h: b.height(),
                }
            }
            None => BoxPx {
                cx: 0.0,
                cy: 0.0,
                w: 0.0,
                h: 0.0,
            },
        }
    }

    /// 親の中での変換 (位置・回転・せん断・拡大率と、親の perspective)。`pb` は親の箱。
    fn local(&self, id: UiId, pb: BoxPx) -> Projective {
        let distance = match self.objects[&id].parent {
            Some(parent) => self.v(parent, Param::Perspective, false),
            None => DEFAULT_PERSPECTIVE,
        };
        self.transform(id, pb, false, (distance * self.unit.1, (pb.cx, pb.cy)))
    }

    /// 物体の変換 (`Projective::place`)。`perspective` は視点の距離 [px] と視点の正面の点。
    fn transform(&self, id: UiId, pb: BoxPx, base: bool, perspective: (f64, (f64, f64))) -> Projective {
        let (px, py) = self.position(id, pb, base);
        Projective::place(
            px,
            py,
            (self.v(id, Param::Theta, base), self.v(id, Param::Phi, base), self.v(id, Param::Psi, base)),
            (self.v(id, Param::ShearX, base), self.v(id, Param::ShearY, base)),
            self.v(id, Param::ScaleX, base),
            self.v(id, Param::ScaleY, base),
            perspective,
        )
    }

    /// 根 (canvas) から `id` の親までたどって、親の箱を求める。
    fn parent_box(&self, canvas: UiId, id: UiId, root: BoxPx) -> BoxPx {
        let mut chain = Vec::new();
        let mut at = self.objects.get(&id).and_then(|o| o.parent);
        while let Some(p) = at {
            chain.push(p);
            at = self.objects.get(&p).and_then(|o| o.parent);
        }
        let mut pb = root;
        for g in chain.into_iter().rev() {
            pb = self.own_box(canvas, g, pb, false).unwrap_or(pb);
        }
        pb
    }
}

/// 画像の大きさ [px]。負の w / h (指定しない) は元の大きさから決める (`Canvas::resolve_sizes` と同じ規則。
/// 写し取った canvas は値を決め直さないので、描くときにも求める)。
fn auto_size(w: f64, h: f64, natural: (u32, u32)) -> (f64, f64) {
    let (nw, nh) = (f64::from(natural.0), f64::from(natural.1));
    if nw <= 0.0 || nh <= 0.0 {
        return (0.0, 0.0);
    }
    match (w < 0.0, h < 0.0) {
        (true, true) => (nw, nh),
        (true, false) => (nw * (h / nh), h),
        (false, true) => (w, nh * (w / nw)),
        (false, false) => (w, h),
    }
}

/// 描く物体の木 (今の canvas か、写し)。
struct Tree<'a> {
    objects: &'a BTreeMap<UiId, CanvasObject>,
    effects: &'a BTreeMap<UiId, Effect>,
    values: &'a dyn Values,
}

/// 描画の指示を組み立てる。
struct Painter<'a> {
    canvas: UiId,
    unit: (f64, f64),
    now: f64,
    tree: Tree<'a>,
    /// グループごとの転換 (今の canvas を描くときだけ)。
    group_screens: Option<&'a BTreeMap<UiId, Screen>>,
    frame_state: &'a mut FrameState,
    /// 今描いている物体 (パーティクルの式のパラメータを読むため)。
    current: Option<UiId>,
    /// 文字の物体を整形する者。
    shaper: &'a mut dyn TextShaper,
    /// canvas の箱と、canvas の中の座標から描く先 (画面) への変換 (物体の画面の上の変換を求めるのに使う)。
    root: BoxPx,
    origin: Projective,
    /// 描いている途中の物体 (マスクや粒の元に自分を含むものを描いて回り続けないように)。
    visiting: Vec<UiId>,
}

impl<'a> Painter<'a> {
    fn frame(&self) -> Frame<'a> {
        Frame {
            objects: self.tree.objects,
            values: self.tree.values,
            unit: self.unit,
        }
    }

    fn alloc(&mut self) -> u32 {
        self.frame_state.layer_seq += 1;
        self.frame_state.layer_seq
    }

    fn draw_children(
        &mut self,
        parent: Option<UiId>,
        pb: BoxPx,
        world: Projective,
        alpha: f64,
        out: &mut Vec<DrawItem>,
    ) {
        for id in self.frame().children(self.canvas, parent) {
            self.draw_object(id, pb, world, alpha, out);
        }
    }

    /// テクスチャに描いてから合成するか。
    fn needs_layer(&self, id: UiId) -> bool {
        let o = &self.tree.objects[&id];
        // 文字はグリフ (画面に平行な矩形) でしか描けないので、いつもテクスチャに描いて変換を掛ける。
        if !o.effects.is_empty() || o.mask.is_some() || o.blend.is_advanced() || matches!(o.kind, Kind::Text(_)) {
            return true;
        }
        match &o.kind {
            Kind::Group { .. } => {
                o.blend != Blend::Normal
                    || o.clip
                    || self.tree.values.value(id, Param::Alpha as u8) < 255.0
                    || self.group_screen(id).is_some_and(|s| s.frozen.is_some())
            }
            // ふちのぼかしはテクスチャに掛ける。
            Kind::Figure(spec) => spec.style.softness.value > 0.0,
            _ => false,
        }
    }

    fn group_screen(&self, id: UiId) -> Option<&'a Screen> {
        self.group_screens.and_then(|s| s.get(&id))
    }

    fn draw_object(
        &mut self,
        id: UiId,
        pb: BoxPx,
        world: Projective,
        alpha: f64,
        out: &mut Vec<DrawItem>,
    ) {
        if self.visiting.contains(&id) {
            return;
        }
        let frame = self.frame();
        let alpha = alpha * (frame.v(id, Param::Alpha, false).clamp(0.0, 255.0) / 255.0);
        if alpha <= 0.0 {
            return;
        }
        let m = world.then(frame.local(id, pb));
        self.visiting.push(id);
        if self.needs_layer(id) {
            self.draw_offscreen(id, pb, m, alpha, out);
        } else if let Some(own) = frame.own_box(self.canvas, id, pb, false) {
            let object = &self.tree.objects[&id];
            self.current = Some(id);
            match &object.kind {
                Kind::Group { .. } => self.draw_children(Some(id), own, m, alpha, out),
                Kind::Particles(spec) => {
                    let spec = spec.clone();
                    self.emit_particles(id, &spec, m, alpha, object.blend, out);
                }
                Kind::Figure(spec) => {
                    let spec = spec.clone();
                    let blend = object.blend;
                    let k = m.magnitude_over(own.bounds()).max(1e-6);
                    self.emit_figure(id, &spec, pb, own, m, k, alpha, blend, out);
                }
                _ => emit_plain(object, own, m, alpha, object.blend, out),
            }
        }
        self.visiting.pop();
    }

    /// 物体 `id` の、canvas の中の座標から描く先 (画面) への変換と、親の箱 (どちらも今の値)。
    fn placement_of(&self, id: UiId) -> (Projective, BoxPx) {
        let frame = self.frame();
        let mut chain = Vec::new();
        let mut at = self.tree.objects.get(&id).and_then(|o| o.parent);
        while let Some(p) = at {
            chain.push(p);
            at = self.tree.objects.get(&p).and_then(|o| o.parent);
        }
        let mut world = self.origin;
        let mut pb = self.root;
        for g in chain.into_iter().rev() {
            world = world.then(frame.local(g, pb));
            pb = frame.own_box(self.canvas, g, pb, false).unwrap_or(pb);
        }
        (world, pb)
    }

    /// 物体 `id` の自分の中の座標から描く先 (画面) への変換。
    fn world_of(&self, id: UiId) -> Projective {
        let (parent, pb) = self.placement_of(id);
        parent.then(self.frame().local(id, pb))
    }

    /// 図形を描く (`DrawItem::Image`)。テクスチャは倍率 `k` (自分の中の px あたりの描く先の px) で描く指示を出す。
    #[allow(clippy::too_many_arguments)]
    fn emit_figure(
        &mut self,
        id: UiId,
        spec: &FigureSpec,
        pb: BoxPx,
        own: BoxPx,
        m: Projective,
        k: f64,
        alpha: f64,
        blend: Blend,
        out: &mut Vec<DrawItem>,
    ) {
        let pbs = (pb.w, pb.h);
        let path = spec.px_path(self.unit, pbs);
        let Some((x0, y0, x1, y1)) = path.bounds() else { return };
        let pad = spec.stroke_pad(self.unit, pbs) + 1.0 / k;
        let (x0, y0, x1, y1) = (x0 - pad, y0 - pad, x1 + pad, y1 + pad);
        // テクスチャの大きさ (上限まで)。
        let k = k.min(MAX_TEXTURE / (x1 - x0).max(y1 - y0).max(1e-6));
        let width = ((x1 - x0) * k).ceil().max(1.0) as u32;
        let height = ((y1 - y0) * k).ceil().max(1.0) as u32;
        let color = |base: u8| {
            let c = |i: u8| self.tree.values.value(id, base + i).round().clamp(0.0, 255.0) as u8;
            Color::rgba(c(0), c(1), c(2), c(3))
        };
        let image = ImageHandle(figure::FIGURE_IMAGE_BASE + id);
        let raster = FigureRaster {
            image,
            key: 0,
            width,
            height,
            path: path.transformed((-x0, -y0), k),
            fill: spec.style.fill.map(|rule| (color(figure::FILL_COLOR), rule)),
            stroke: spec.style.stroke.map(|w| RasterStroke {
                color: color(figure::STROKE_COLOR),
                width: (w.px(self.unit, pbs) * k) as f32,
                cap: spec.style.cap,
                join: spec.style.join,
                miter_limit: spec.style.miter_limit as f32,
            }),
        }
        .with_key();
        // 同じ物体を 2 度描くとき (マスクや粒の元) は、細かい方で描く。
        match self.frame_state.figures.iter_mut().find(|r| r.image == image) {
            Some(r) if u64::from(r.width) * u64::from(r.height) < u64::from(width) * u64::from(height) => *r = raster,
            Some(_) => {}
            None => self.frame_state.figures.push(raster),
        }
        // パスは箱の中心が原点なので、自分の中の座標では箱の中心からずらす。
        let (cx, cy) = (own.cx + (x0 + x1) / 2.0, own.cy + (y0 + y1) / 2.0);
        let p = m.placement(cx, cy);
        out.push(DrawItem::Image {
            image,
            center_x: p.center.0,
            center_y: p.center.1,
            width: (x1 - x0) as f32,
            height: (y1 - y0) as f32,
            transform: p.transform,
            perspective: p.perspective,
            alpha: alpha as f32,
            mask: None,
            blend,
        });
    }

    /// パーティクルを描く (`DrawItem::Particles`)。`m` は発生源の変換まで含めた変換。
    fn emit_particles(&mut self, id: UiId, spec: &ParticleSpec, m: Projective, alpha: f64, blend: Blend, out: &mut Vec<DrawItem>) {
        if spec.interval <= 0.0 || spec.lifetime <= 0.0 || self.visiting.contains(&spec.source) {
            return;
        }
        // 元を描くと `current` が変わるので、式のパラメータを先に読む。
        let params = self.particle_params();
        let Some(source) = self.tree.objects.get(&spec.source) else { return };
        // 粒は発生源の点での線形近似で置く (射影なら、発生源の点での微分)。発生源が見る人の後ろなら描かない。
        let p = m.placement(0.0, 0.0);
        if p.perspective[2] <= MIN_W as f32 {
            return;
        }
        let frame = self.frame();
        let (_, spb) = self.placement_of(spec.source);
        let Some(sbox) = frame.own_box(self.canvas, spec.source, spb, false) else { return };
        if sbox.w <= 0.0 || sbox.h <= 0.0 {
            return;
        }
        let h_px = spec.height * self.unit.1;
        // 元の箱の高さを粒の高さに合わせる倍率 (元の px あたりの粒の px)。
        let k = h_px / sbox.h;
        // 楕円の図形 (塗りだけ・効果とマスクなし) なら、粒ごとのぼかしを shader で計算する。それ以外は元をテクスチャに描く。
        let analytic = match &source.kind {
            Kind::Figure(f) => {
                f.primitive == Primitive::Ellipse
                    && f.style.fill.is_some()
                    && f.style.stroke.is_none()
                    && source.effects.is_empty()
                    && source.mask.is_none()
            }
            _ => false,
        };
        let (texture, quad, mode, fill) = if analytic {
            let c = |i: u8| self.tree.values.value(spec.source, figure::FILL_COLOR + i).clamp(0.0, 255.0) / 255.0;
            let a = c(3) * frame.v(spec.source, Param::Alpha, false).clamp(0.0, 255.0) / 255.0;
            (ParticleTexture::None, (sbox.w * k, sbox.h * k), 1.0, [c(0), c(1), c(2), a])
        } else {
            let scale = m.scale_at(0.0, 0.0).max(1e-6);
            self.visiting.push(id);
            let layer = self.render_layer(spec.source, spb, (k * scale).max(1e-3), out);
            self.visiting.pop();
            let Some(rendered) = layer else { return };
            let region = rendered.region;
            // テクスチャの範囲 (元の px × s) を粒の px にする。元の姿の不透明度もテクスチャに入れる。
            let src_alpha = frame.v(spec.source, Param::Alpha, false).clamp(0.0, 255.0) / 255.0;
            (
                ParticleTexture::Layer(rendered.layer),
                (region.width() / rendered.s * k, region.height() / rendered.s * k),
                0.0,
                [1.0, 1.0, 1.0, src_alpha],
            )
        };
        let count = (spec.lifetime / spec.interval).ceil().clamp(1.0, MAX_PARTICLES);
        let cycle = count * spec.interval;
        let t = (self.now - spec.created).max(0.0);
        let generation = (t / cycle).floor();
        let phase = t - generation * cycle;
        let (ox, oy) = (f64::from(p.center.0), f64::from(p.center.1));
        let [g, h, _] = p.perspective.map(f64::from);
        let [a, b, c, d] = p.transform.map(f64::from);
        let (ja, jb, jc, jd) = (a - g * ox, b - h * ox, c - g * oy, d - h * oy);
        let at = self.frame_state.uniforms.len() as u32;
        self.frame_state.uniforms.extend(
            [
                ja, jb, jc, jd, // m0
                0.0, 0.0, self.unit.0, self.unit.1, // m1 (平行移動は origin_x / origin_y で渡す)
                spec.interval, spec.lifetime, count, spec.emit_for, // e0
                phase, generation, quad.0, quad.1, // e1
                alpha, mode, 0.0, 0.0, // e2
                fill[0], fill[1], fill[2], fill[3], // e3
            ]
            .map(|v| v as f32),
        );
        let mut slots = spec.program.slot_values(t, params);
        slots.resize(shader::MAX_SLOTS, 0.0);
        self.frame_state.uniforms.extend(slots);
        self.frame_state.register_shader(&spec.program);
        out.push(DrawItem::Particles {
            texture,
            key: spec.program.key,
            uniforms: at,
            count: count as u32,
            origin_x: ox as f32,
            origin_y: oy as f32,
            blend,
        });
    }

    /// 文字を倍率 `s` で整形し、グリフを自分の中の座標 × `s` に置く (箱の左上が段落の左上)。
    fn emit_text(&mut self, spec: &TextSpec, own: BoxPx, s: f64, out: &mut Vec<DrawItem>) {
        let shaped = spec.shape(self.shaper, self.unit, s);
        // 整形器は折り返す幅の中で行を揃えるので、箱 (いちばん長い行の幅) の中の揃えに直す。
        let slack = if spec.max_width < 0.0 { 0.0 } else { (spec.max_width * self.unit.0 * s - f64::from(shaped.width)).max(0.0) };
        let shift = match spec.align {
            TextAlign::Left => 0.0,
            TextAlign::Center => slack / 2.0,
            TextAlign::Right => slack,
        };
        let (x0, y0) = ((own.cx - own.w / 2.0) * s - shift, (own.cy - own.h / 2.0) * s);
        for g in shaped.glyphs {
            out.push(DrawItem::Glyph { key: g.key, x: (x0 + f64::from(g.x)) as f32, y: (y0 + f64::from(g.y)) as f32, color: g.color });
        }
    }

    /// 今描いている物体 (パーティクル) の式のパラメータ。`emit_particles` の前に `current` に入れておく。
    fn particle_params(&self) -> [f64; 16] {
        let mut out = [0.0; 16];
        if let Some(id) = self.current {
            for (i, v) in out.iter_mut().enumerate() {
                *v = self.tree.values.value(id, PARTICLE_PARAMS + i as u8);
            }
        }
        out
    }

    /// テクスチャに描いてから合成する。`m` は自分の変換まで含めた、描く先の上の変換。
    fn draw_offscreen(&mut self, id: UiId, pb: BoxPx, m: Projective, alpha: f64, out: &mut Vec<DrawItem>) {
        let Some(own) = self.frame().own_box(self.canvas, id, pb, false) else { return };
        // 射影なら場所で拡大率が違うので、箱の角で一番大きいものに合わせる (近い側がぼけないように)。
        let s = m.magnitude_over(own.bounds()).max(1e-6);
        let Some(rendered) = self.render_layer(id, pb, s, out) else { return };
        let (region, s) = (rendered.region, rendered.s);
        let (cx, cy) = region.center();
        let p = m.placement(cx / s, cy / s);
        out.push(DrawItem::Layer {
            layer: rendered.layer,
            center_x: p.center.0,
            center_y: p.center.1,
            width: (region.width() / s) as f32,
            height: (region.height() / s) as f32,
            transform: p.transform,
            perspective: p.perspective,
            alpha: alpha as f32,
            blend: self.tree.objects[&id].blend,
        });
    }

    /// 物体 `id` の姿 (自分の中の座標。自分の位置・回転などは掛けない。効果・マスクは掛ける。不透明度は掛けない) を、
    /// 倍率 `s` でテクスチャに描く。大きすぎれば倍率を落とす。描くものが無ければ `None`。
    fn render_layer(&mut self, id: UiId, pb: BoxPx, s: f64, out: &mut Vec<DrawItem>) -> Option<Rendered> {
        let frame = self.frame();
        let object = self.tree.objects[&id].clone();
        let own = frame.own_box(self.canvas, id, pb, false)?;
        // マスクの画像が読めるまでは描かない (中身が一瞬だけ全部見えないように)。
        let mask = object.mask.filter(|mid| self.tree.objects.contains_key(mid));
        if let Some(mid) = mask
            && let Kind::Mask { image: Some(_), natural: None, .. } = self.tree.objects[&mid].kind
        {
            return None;
        }
        let pad = self.blur_padding(&object, pb);
        let mut s = s.max(1e-6);
        for _ in 0..2 {
            // 前の中身 (グループの転換の写し) と今の中身を、倍率 s の自分の中の座標で描く。
            let screen = match object.kind {
                Kind::Group { .. } => self.group_screen(id).filter(|s| s.frozen.is_some()),
                _ => None,
            };
            let mut content = Vec::new();
            let mut old = Vec::new();
            let inner = Projective::scale(s);
            match &object.kind {
                Kind::Group { .. } => match screen.map(|sc| (sc, sc.progress(self.now))) {
                    Some((sc, Some(_))) => {
                        self.draw_snapshot(sc.frozen.as_ref().expect("filtered"), id, own, inner, &mut old);
                        self.draw_children(Some(id), own, inner, 1.0, &mut content);
                    }
                    // 写し取ってまだ発火していない間は、前の中身だけを見せる。
                    Some((sc, None)) => self.draw_snapshot(sc.frozen.as_ref().expect("filtered"), id, own, inner, &mut content),
                    None => self.draw_children(Some(id), own, inner, 1.0, &mut content),
                },
                Kind::Particles(spec) => {
                    self.current = Some(id);
                    let spec = spec.as_ref().clone();
                    self.emit_particles(id, &spec, inner, 1.0, Blend::Normal, &mut content);
                }
                Kind::Text(spec) => self.emit_text(spec, own, s, &mut content),
                Kind::Figure(spec) => {
                    let spec = spec.as_ref().clone();
                    self.emit_figure(id, &spec, pb, own, inner, s, 1.0, Blend::Normal, &mut content);
                }
                _ => emit_plain(&object, own, inner, 1.0, Blend::Normal, &mut content),
            }
            let boxed = own.bounds().scaled(s);
            let mut region = boxed;
            if !object.clip {
                for b in [items_bounds(&content), items_bounds(&old)].into_iter().flatten() {
                    region = region.union(b);
                }
            }
            let region = region.pad(pad.0 * s, pad.1 * s);
            if !(region.width() > 0.0 && region.height() > 0.0) {
                return None;
            }
            let longest = region.width().max(region.height());
            if longest > MAX_TEXTURE && s > 1e-6 {
                // 大きすぎるので解像度を落として描き直す。
                s *= MAX_TEXTURE / longest;
                continue;
            }
            let size = (region.width().ceil().max(1.0), region.height().ceil().max(1.0));
            let shift = Projective::translate(-region.x0, -region.y0);
            let rect = Rect::new(0.0, 0.0, size.0 as f32, size.1 as f32);
            let mut current = self.alloc();
            out.push(DrawItem::BeginLayer { layer: current, rect });
            out.extend(translate_items(content, (-region.x0, -region.y0)));
            out.push(DrawItem::EndLayer);
            if let Some((running, progress)) = screen.and_then(|sc| sc.progress(self.now)) {
                let before = self.alloc();
                out.push(DrawItem::BeginLayer { layer: before, rect });
                out.extend(translate_items(old, (-region.x0, -region.y0)));
                out.push(DrawItem::EndLayer);
                let mixed = self.alloc();
                out.push(DrawItem::BeginLayer { layer: mixed, rect });
                out.push(DrawItem::Transition {
                    old: before,
                    new: current,
                    rect,
                    kind: running.spec.kind,
                    progress: progress as f32,
                    param: running.spec.param as f32,
                    rule: running.spec.rule,
                    alpha: 1.0,
                });
                out.push(DrawItem::EndLayer);
                current = mixed;
            }
            // 図形のふちのぼかし (効果より先に掛ける)。
            if let Kind::Figure(spec) = &object.kind {
                let sigma = spec.style.softness.px(self.unit, (pb.w, pb.h)) * s;
                current = self.blur(current, (sigma, sigma), out);
            }
            let boxed_px = BoxPx { cx: own.cx * s - region.x0, cy: own.cy * s - region.y0, w: own.w * s, h: own.h * s };
            current = self.apply_effects(&object, current, s, (-region.x0, -region.y0), boxed_px, size, out);
            if let Some(mid) = mask {
                current = self.apply_mask(id, mid, own, shift.then(inner), rect, current, out);
            }
            return Some(Rendered { layer: current, region, s });
        }
        None
    }

    /// テクスチャ `src` に横・縦の標準偏差 (描く先の px) のガウスぼかしを掛け、最後のテクスチャを返す。
    fn blur(&mut self, mut current: u32, sigma: (f64, f64), out: &mut Vec<DrawItem>) -> u32 {
        for (i, (dx, dy)) in [(1.0, 0.0), (0.0, 1.0)].into_iter().enumerate() {
            let sigma = if i == 0 { sigma.0 } else { sigma.1 };
            if sigma < 0.05 {
                continue;
            }
            let dst = self.alloc();
            out.push(DrawItem::Filter { src: current, dst, op: FilterOp::Blur { dx, dy, sigma: sigma as f32 } });
            current = dst;
        }
        current
    }

    /// 物体 `id` のテクスチャ `current` (範囲 `rect`) にマスク `mid` を掛け、結果のテクスチャを返す。
    /// `to_layer` は物体の中の座標からテクスチャの px への変換。
    #[allow(clippy::too_many_arguments)]
    fn apply_mask(
        &mut self,
        id: UiId,
        mid: UiId,
        own: BoxPx,
        to_layer: Projective,
        rect: Rect,
        current: u32,
        out: &mut Vec<DrawItem>,
    ) -> u32 {
        let target = self.alloc();
        out.push(DrawItem::BeginLayer { layer: target, rect });
        let mask_object = self.tree.objects[&mid].clone();
        let mframe = self.frame();
        let mode = match mask_object.kind {
            Kind::NodeMask { source, mode, invert } => {
                // 元を、描かれた位置のまま、物体の中の座標へ持ってくる (物体の画面の上の変換の逆を掛ける)。
                if self.tree.objects.contains_key(&source) && !self.visiting.contains(&source) {
                    let (parent, spb) = self.placement_of(source);
                    if let Some(back) = self.world_of(id).inverse() {
                        self.draw_object(source, spb, to_layer.then(back).then(parent), 1.0, out);
                    }
                }
                let mode = match mode {
                    NodeMaskMode::Alpha => MaskMode::Alpha,
                    NodeMaskMode::Luminance => MaskMode::Luminance,
                    NodeMaskMode::ColorKey(key) => MaskMode::ColorKey {
                        color: key.color,
                        ranges: [key.color_range, key.alpha_range, key.color_softness, key.alpha_softness],
                    },
                };
                (mode, invert, 0.0, 0.0)
            }
            Kind::Mask { kind, invert, .. } => {
                if let Some(mb) = mframe.own_box(self.canvas, mid, own, false) {
                    let mm = to_layer.then(mframe.local(mid, own));
                    emit_plain(&mask_object, mb, mm, 1.0, Blend::Normal, out);
                }
                let mode = match kind {
                    MaskKind::Alpha => MaskMode::Alpha,
                    MaskKind::Luminance => MaskMode::Luminance,
                    MaskKind::Rule | MaskKind::Wipe => MaskMode::Rule,
                };
                (mode, invert, mframe.v(mid, Param::MaskProgress, false) as f32, mframe.v(mid, Param::MaskVague, false) as f32)
            }
            _ => unreachable!("masks are Kind::Mask or Kind::NodeMask"),
        };
        out.push(DrawItem::EndLayer);
        let dst = self.alloc();
        out.push(DrawItem::Mask { src: current, mask: target, dst, mode: mode.0, invert: mode.1, progress: mode.2, vague: mode.3 });
        dst
    }

    /// グループの転換の写しから、そのグループの中身を描く。
    fn draw_snapshot(
        &mut self,
        snapshot: &'a Snapshot,
        group: UiId,
        own: BoxPx,
        world: Projective,
        out: &mut Vec<DrawItem>,
    ) {
        let mut inner = Painter {
            canvas: self.canvas,
            unit: self.unit,
            now: self.now,
            tree: Tree {
                objects: &snapshot.objects,
                effects: &snapshot.effects,
                values: &snapshot.values,
            },
            group_screens: None,
            frame_state: &mut *self.frame_state,
            current: None,
            shaper: &mut *self.shaper,
            root: self.root,
            origin: self.origin,
            visiting: self.visiting.clone(),
        };
        inner.draw_children(Some(group), own, world, 1.0, out);
    }

    /// ぼかしが外へ広がる幅 [物体の中の px] (横, 縦)。
    fn blur_padding(&self, object: &CanvasObject, pb: BoxPx) -> (f64, f64) {
        let mut pad = (0.0, 0.0);
        if let Kind::Figure(spec) = &object.kind {
            let soft = spec.style.softness.px(self.unit, (pb.w, pb.h)).max(0.0) * effect::BLUR_EXTENT;
            pad = (soft, soft);
        }
        for e in &object.effects {
            if let Some(Effect {
                kind: EffectKind::Blur,
                ..
            }) = self.tree.effects.get(e)
            {
                let sx = self.tree.values.value(*e, 0).max(0.0) * self.unit.0;
                let sy = self.tree.values.value(*e, 1).max(0.0) * self.unit.1;
                pad.0 += sx * effect::BLUR_EXTENT;
                pad.1 += sy * effect::BLUR_EXTENT;
            }
            if let Some(Effect {
                shape: EffectShape::Mesh { margin, .. } | EffectShape::Shatter { margin, .. },
                ..
            }) = self.tree.effects.get(e)
            {
                pad.0 += margin.0.max(0.0) * self.unit.0;
                pad.1 += margin.1.max(0.0) * self.unit.1;
            }
        }
        pad
    }

    /// 効果を順に掛け、最後のテクスチャの番号を返す。続いた色の効果は 1 つの行列にまとめる。
    #[allow(clippy::too_many_arguments)]
    fn apply_effects(
        &mut self,
        object: &CanvasObject,
        mut current: u32,
        s: f64,
        origin: (f64, f64),
        boxed: BoxPx,
        size: (f64, f64),
        out: &mut Vec<DrawItem>,
    ) -> u32 {
        let mut pending: Option<ColorMatrix> = None;
        let flush = |painter: &mut Self,
                     pending: &mut Option<ColorMatrix>,
                     current: &mut u32,
                     out: &mut Vec<DrawItem>| {
            if let Some(m) = pending.take()
                && m != effect::IDENTITY
            {
                let dst = painter.alloc();
                out.push(DrawItem::Filter {
                    src: *current,
                    dst,
                    op: FilterOp::ColorMatrix(m),
                });
                *current = dst;
            }
        };
        for e in &object.effects {
            let Some(effect) = self.tree.effects.get(e).cloned() else {
                continue;
            };
            let params: Vec<f64> = (0..effect.kind.param_count())
                .map(|p| self.tree.values.value(*e, p))
                .collect();
            if let Some(m) = effect::color_matrix(effect.kind, &params) {
                pending = Some(match pending {
                    Some(prev) => effect::compose(&m, &prev),
                    None => m,
                });
                continue;
            }
            flush(self, &mut pending, &mut current, out);
            match effect.kind {
                EffectKind::Blur => {
                    for (i, (dx, dy)) in [(1.0, 0.0), (0.0, 1.0)].into_iter().enumerate() {
                        let unit = if i == 0 { self.unit.0 } else { self.unit.1 };
                        let sigma = params[i].max(0.0) * unit * s;
                        if sigma < 0.05 {
                            continue;
                        }
                        let dst = self.alloc();
                        out.push(DrawItem::Filter {
                            src: current,
                            dst,
                            op: FilterOp::Blur {
                                dx,
                                dy,
                                sigma: sigma as f32,
                            },
                        });
                        current = dst;
                    }
                }
                EffectKind::Mosaic => {
                    let bw = params[0].max(0.0) * self.unit.0 * s;
                    let bh = params[1].max(0.0) * self.unit.1 * s;
                    if bw >= 1.0 || bh >= 1.0 {
                        let dst = self.alloc();
                        out.push(DrawItem::Filter {
                            src: current,
                            dst,
                            op: FilterOp::Mosaic {
                                block_w: bw.max(1.0) as f32,
                                block_h: bh.max(1.0) as f32,
                                origin_x: origin.0 as f32,
                                origin_y: origin.1 as f32,
                            },
                        });
                        current = dst;
                    }
                }
                EffectKind::Shader => {
                    let Some(program) = &effect.program else { continue };
                    let mut values = [0.0f64; 16];
                    for (i, v) in values.iter_mut().enumerate() {
                        *v = params.get(i).copied().unwrap_or(0.0);
                    }
                    let at = self.frame_state.uniforms.len() as u32;
                    self.frame_state
                        .uniforms
                        .extend([boxed.cx as f32, boxed.cy as f32, boxed.w as f32, boxed.h as f32]);
                    let mut slots = program.slot_values(self.now - effect.created, values);
                    slots.resize(shader::MAX_SLOTS, 0.0);
                    self.frame_state.uniforms.extend(slots);
                    self.frame_state.register_shader(program);
                    let dst = self.alloc();
                    out.push(DrawItem::Filter {
                        src: current,
                        dst,
                        op: FilterOp::Shader {
                            key: program.key,
                            uniforms: at,
                        },
                    });
                    current = dst;
                }
                EffectKind::Mesh | EffectKind::Shatter => {
                    let Some(program) = &effect.program else { continue };
                    let mut values = [0.0f64; 16];
                    for (i, v) in values.iter_mut().enumerate() {
                        *v = params.get(i).copied().unwrap_or(0.0);
                    }
                    // 格子の細かさ: 0 なら 16 px ごと (1〜128)。
                    let grid = |given: u32, len: f64| {
                        if given > 0 { given.min(128) } else { ((len / 16.0).ceil() as u32).clamp(1, 128) }
                    };
                    let (cols, rows) = match &effect.shape {
                        EffectShape::Mesh { cols, rows, .. } => (grid(*cols, boxed.w), grid(*rows, boxed.h)),
                        _ => (0, 0),
                    };
                    let at = self.frame_state.uniforms.len() as u32;
                    self.frame_state.uniforms.extend(
                        [boxed.cx, boxed.cy, boxed.w, boxed.h, size.0, size.1, f64::from(cols), f64::from(rows)]
                            .map(|v| v as f32),
                    );
                    let mut slots = program.slot_values(self.now - effect.created, values);
                    slots.resize(shader::MAX_SLOTS, 0.0);
                    self.frame_state.uniforms.extend(slots);
                    self.frame_state.register_shader(program);
                    let op = match &effect.shape {
                        EffectShape::Shatter { vertices, key, .. } => {
                            if !self.frame_state.geometries.iter().any(|g| g.key == *key) {
                                self.frame_state.geometries.push(GeometrySource { key: *key, vertices: vertices.clone() });
                            }
                            FilterOp::Shatter { key: program.key, uniforms: at, geometry: *key }
                        }
                        _ => FilterOp::Mesh { key: program.key, uniforms: at, cols, rows },
                    };
                    let dst = self.alloc();
                    out.push(DrawItem::Filter { src: current, dst, op });
                    current = dst;
                }
                _ => {}
            }
        }
        flush(self, &mut pending, &mut current, out);
        current
    }
}

/// 画像・単色の面・マスクを 1 つ描く (テクスチャを使わない描き方)。`own` は自分の箱、`m` は自分の変換まで含めた変換。
fn emit_plain(
    object: &CanvasObject,
    own: BoxPx,
    m: Projective,
    alpha: f64,
    blend: Blend,
    out: &mut Vec<DrawItem>,
) {
    let p = m.placement(own.cx, own.cy);
    let (transform, perspective) = (p.transform, p.perspective);
    let (center_x, center_y, width, height) = (p.center.0, p.center.1, own.w as f32, own.h as f32);
    match object.kind {
        Kind::Image {
            image,
            natural: Some(_),
            ..
        }
        | Kind::Mask {
            image: Some(image),
            natural: Some(_),
            ..
        } => out.push(DrawItem::Image {
            image,
            center_x,
            center_y,
            width,
            height,
            transform,
            perspective,
            alpha: alpha as f32,
            mask: None,
            blend,
        }),
        Kind::Mask { image: None, .. } => out.push(DrawItem::Ramp {
            center_x,
            center_y,
            width,
            height,
            transform,
            perspective,
        }),
        Kind::Color(color) => out.push(DrawItem::Solid {
            center_x,
            center_y,
            width,
            height,
            transform,
            perspective,
            color: Color {
                a: (f64::from(color.a) * alpha).round() as u8,
                ..color
            },
            blend,
        }),
        // 読み込み前は大きさが分からないので描かない。グループはここに来ない。
        _ => {}
    }
}

/// 描く先に直接描かれるもの (入れ子のテクスチャの中身を除く) の外接矩形。
fn items_bounds(items: &[DrawItem]) -> Option<Bounds> {
    let mut depth = 0usize;
    let mut all: Option<Bounds> = None;
    for item in items {
        let quad = match *item {
            DrawItem::BeginLayer { .. } => {
                depth += 1;
                None
            }
            DrawItem::EndLayer => {
                depth = depth.saturating_sub(1);
                None
            }
            _ if depth > 0 => None,
            DrawItem::Image { center_x, center_y, width, height, transform, perspective, .. }
            | DrawItem::Solid { center_x, center_y, width, height, transform, perspective, .. }
            | DrawItem::Layer { center_x, center_y, width, height, transform, perspective, .. }
            | DrawItem::Ramp { center_x, center_y, width, height, transform, perspective } => {
                Some((center_x, center_y, width, height, transform, perspective))
            }
            _ => None,
        };
        if let Some((cx, cy, w, h, t, p)) = quad {
            let m = Projective::of_item((cx, cy), t, p);
            let b = Bounds::of_quad(m, (0.0, 0.0), (f64::from(w) / 2.0, f64::from(h) / 2.0));
            all = Some(all.map_or(b, |a| a.union(b)));
        }
    }
    all
}

/// 描く先に直接描かれるものを (dx, dy) だけ平行移動する (入れ子のテクスチャの中身はそれ自身の座標なので触らない)。
fn translate_items(mut items: Vec<DrawItem>, (dx, dy): (f64, f64)) -> Vec<DrawItem> {
    let (dx, dy) = (dx as f32, dy as f32);
    let mut depth = 0usize;
    for item in &mut items {
        match item {
            DrawItem::BeginLayer { .. } => depth += 1,
            DrawItem::EndLayer => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            DrawItem::Image { center_x, center_y, transform, perspective, .. }
            | DrawItem::Solid { center_x, center_y, transform, perspective, .. }
            | DrawItem::Layer { center_x, center_y, transform, perspective, .. }
            | DrawItem::Ramp { center_x, center_y, transform, perspective, .. } => {
                // 同次座標で平行移動を前から掛ける (X' = X + dx W)。アフィンなら中心がずれるだけ。
                let [g, h, i] = *perspective;
                transform[0] += dx * g;
                transform[1] += dx * h;
                transform[2] += dy * g;
                transform[3] += dy * h;
                *center_x += dx * i;
                *center_y += dy * i;
            }
            DrawItem::Particles { origin_x, origin_y, .. } => {
                *origin_x += dx;
                *origin_y += dy;
            }
            DrawItem::Glyph { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            _ => {}
        }
    }
    items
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
        units: u8,
        fit: Fit,
        natural: Option<(u32, u32)>,
    ) -> Result<(), String> {
        self.insert(
            id,
            canvas,
            parent,
            Kind::Image {
                image,
                natural,
                resolved: false,
                video: None,
            },
            z_index,
            values,
            units,
            fit,
        )
    }

    /// 動画を置く。絵は `image` のテクスチャにプレイヤーが書き込む。大きさの決め方は画像と同じで、絵の大きさが分かるまで描かない。
    #[allow(clippy::too_many_arguments)]
    pub fn create_video(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        image: ImageHandle,
        z_index: i32,
        values: Placement,
        units: u8,
        fit: Fit,
    ) -> Result<(), String> {
        self.insert(
            id,
            canvas,
            parent,
            Kind::Image { image, natural: None, resolved: false, video: Some(Box::default()) },
            z_index,
            values,
            units,
            fit,
        )
    }

    fn playback_mut(&mut self, id: UiId) -> Result<&mut Playback, String> {
        match &mut self.object_mut(id)?.kind {
            Kind::Image { video: Some(p), .. } => Ok(p),
            _ => Err(format!("canvas object {id} is not a video")),
        }
    }

    /// 動画の開始を積む (次の発火で始まる)。`repeat` が `None` ならずっと流す。
    pub fn video_add_start(&mut self, id: UiId, after: f64, offset: f64, repeat: Option<u32>) -> Result<(), String> {
        self.playback_mut(id)?.add_start(after, offset, repeat);
        Ok(())
    }

    /// 動画の停止を積む (次の発火から `after` 後に、その絵で止まる)。
    pub fn video_add_stop(&mut self, id: UiId, after: f64) -> Result<(), String> {
        self.playback_mut(id)?.add_stop(after);
        Ok(())
    }

    /// 動画の長さが分かった (絵の大きさは `image_loaded`)。
    pub fn video_loaded(&mut self, image: ImageHandle, duration: f64) {
        for object in self.objects.values_mut() {
            if let Kind::Image { image: i, video: Some(p), .. } = &mut object.kind
                && *i == image
            {
                p.set_duration(duration);
            }
        }
    }

    /// 今ある動画と、時刻 `now` に見せる動画の中の時刻 [ms] (プレイヤーがその絵を作る)。
    pub fn video_times(&self, now: f64) -> Vec<(ImageHandle, f64)> {
        self.objects
            .values()
            .filter_map(|o| match &o.kind {
                Kind::Image { image, video: Some(p), .. } => Some((*image, p.time(now))),
                _ => None,
            })
            .collect()
    }

    fn playbacks(&mut self) -> impl Iterator<Item = &mut Playback> {
        self.objects.values_mut().filter_map(|o| match &mut o.kind {
            Kind::Image { video: Some(p), .. } => Some(p.as_mut()),
            _ => None,
        })
    }

    /// 文字を置く。箱は整形した大きさで、最初に描くときに決まる (それまでは描かない)。`values` の w / h は使わない。
    #[allow(clippy::too_many_arguments)]
    pub fn create_text(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        spec: TextSpec,
        z_index: i32,
        values: Placement,
        units: u8,
    ) -> Result<(), String> {
        let [x, y, _, _, alpha, theta] = values;
        self.insert(
            id,
            canvas,
            parent,
            Kind::Text(Box::new(spec)),
            z_index,
            [x, y, -1.0, -1.0, alpha, theta],
            units & (UNIT_X | UNIT_Y),
            Fit::Exact,
        )
    }

    /// 文字の物体の文字列を変える (次に描くときに整形し直す)。
    pub fn set_text(&mut self, id: UiId, text: String) -> Result<(), String> {
        let object = self.object_mut(id)?;
        let Kind::Text(spec) = &mut object.kind else {
            return Err(format!("canvas object {id} is not text"));
        };
        spec.text = text;
        spec.natural_unit = (0.0, 0.0);
        Ok(())
    }

    /// 文字の物体の箱 (整形した大きさ) を、今の canvas の単位で求め直す (変わったものだけ)。
    fn measure_texts(&mut self, canvas: UiId, unit: (f64, f64), shaper: &mut dyn TextShaper) {
        for object in self.objects.values_mut() {
            if object.canvas != canvas {
                continue;
            }
            if let Kind::Text(spec) = &mut object.kind
                && spec.natural_unit != unit
            {
                let shaped = spec.shape(shaper, unit, 1.0);
                spec.natural = Some((f64::from(shaped.width), f64::from(shaped.height)));
                spec.natural_unit = unit;
            }
        }
    }

    /// 単色の面を置く。
    #[allow(clippy::too_many_arguments)]
    pub fn create_color(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        color: Color,
        z_index: i32,
        values: Placement,
        units: u8,
    ) -> Result<(), String> {
        self.insert(
            id,
            canvas,
            parent,
            Kind::Color(color),
            z_index,
            values,
            units,
            Fit::Exact,
        )
    }

    /// グループを置く。`w` / `h` が負なら箱は子から決まる (Auto)。
    pub fn create_group(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        z_index: i32,
        values: Placement,
        units: u8,
    ) -> Result<(), String> {
        let sized = values[2] >= 0.0 && values[3] >= 0.0;
        let values = if sized {
            values
        } else {
            [values[0], values[1], -1.0, -1.0, values[4], values[5]]
        };
        self.insert(
            id,
            canvas,
            parent,
            Kind::Group { sized },
            z_index,
            values,
            units,
            Fit::Exact,
        )
    }

    /// 物体 `object` のマスクを置く (前のマスクは消える)。位置は `object` の中の座標 (グループの単位は `object` の箱が基準)。
    #[allow(clippy::too_many_arguments)]
    pub fn create_mask(
        &mut self,
        id: UiId,
        object: UiId,
        image: Option<ImageHandle>,
        natural: Option<(u32, u32)>,
        kind: MaskKind,
        invert: bool,
        values: Placement,
        units: u8,
        fit: Fit,
    ) -> Result<(), String> {
        let canvas = self
            .objects
            .get(&object)
            .ok_or_else(|| format!("no such canvas object: {object}"))?
            .canvas;
        if self.objects[&object].is_mask() {
            return Err(format!(
                "canvas object {object} is a mask and cannot have a mask"
            ));
        }
        if let Some(old) = self.objects[&object].mask {
            self.remove_now(old);
        }
        let natural = if image.is_some() { natural } else { None };
        let kind = Kind::Mask {
            image,
            natural,
            resolved: false,
            kind,
            invert,
        };
        self.insert(id, canvas, Some(object), kind, 0, values, units, fit)?;
        self.params.define(id, Param::MaskProgress as u8, 0.0);
        self.params.define(id, Param::MaskVague as u8, 0.0);
        if let Some(o) = self.objects.get_mut(&object) {
            o.mask = Some(id);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        kind: Kind,
        z_index: i32,
        values: Placement,
        units: u8,
        fit: Fit,
    ) -> Result<(), String> {
        if self.objects.contains_key(&id) || self.effects.contains_key(&id) {
            return Err(format!("canvas object {id} already exists"));
        }
        let is_mask = matches!(kind, Kind::Mask { .. } | Kind::NodeMask { .. });
        if let Some(p) = parent {
            match self.objects.get(&p) {
                Some(o) if o.canvas != canvas => {
                    return Err(format!("canvas object {p} is not on the same Canvas"));
                }
                Some(o) if !is_mask && !matches!(o.kind, Kind::Group { .. }) => {
                    return Err(format!("canvas object {p} is not a group"));
                }
                Some(_) => {}
                None => return Err(format!("no such canvas group: {p}")),
            }
        }
        let order = self.next_order;
        self.next_order += 1;
        self.objects.insert(
            id,
            CanvasObject {
                canvas,
                parent,
                kind,
                z_index,
                order,
                blend: Blend::Normal,
                delete_at: None,
                units: units & (UNIT_X | UNIT_Y | UNIT_W | UNIT_H),
                fit,
                clip: false,
                effects: Vec::new(),
                mask: None,
                reference: false,
            },
        );
        for (param, value) in values.into_iter().enumerate() {
            self.params.define(id, param as u8, value);
        }
        self.params.define(id, Param::AnchorX as u8, 0.0);
        self.params.define(id, Param::AnchorY as u8, 0.0);
        self.params.define(id, Param::ScaleX as u8, 1.0);
        self.params.define(id, Param::ScaleY as u8, 1.0);
        for p in [Param::Phi, Param::Psi, Param::ShearX, Param::ShearY] {
            self.params.define(id, p as u8, 0.0);
        }
        if let Kind::Group { .. } = self.objects[&id].kind {
            self.params.define(id, Param::Perspective as u8, DEFAULT_PERSPECTIVE);
        }
        Ok(())
    }

    fn object_mut(&mut self, id: UiId) -> Result<&mut CanvasObject, String> {
        self.objects
            .get_mut(&id)
            .ok_or_else(|| format!("no such canvas object: {id}"))
    }

    /// 合成方法を変える。
    pub fn set_blend(&mut self, id: UiId, blend: Blend) -> Result<(), String> {
        self.object_mut(id)?.blend = blend;
        Ok(())
    }

    /// 箱の外を切るか。
    pub fn set_overflow(&mut self, id: UiId, clip: bool) -> Result<(), String> {
        self.object_mut(id)?.clip = clip;
        Ok(())
    }

    /// パラメータの落ち着いた値をすぐ変える (オブジェクトでも効果でもよい)。
    pub fn set_param(&mut self, id: UiId, param: i32, value: f64) -> Result<(), String> {
        let p = self.param_index(id, param)?;
        self.params.set_base(id, p, value);
        Ok(())
    }

    /// `id` (オブジェクトか効果) のパラメータ番号を確かめる。
    fn param_index(&self, id: UiId, param: i32) -> Result<u8, String> {
        if let Some(e) = self.effects.get(&id) {
            return u8::try_from(param)
                .ok()
                .filter(|p| *p < e.kind.param_count())
                .ok_or_else(|| format!("effect {:?} has no parameter {param}", e.kind));
        }
        let object = self
            .objects
            .get(&id)
            .ok_or_else(|| format!("no such canvas object or effect: {id}"))?;
        if let Kind::Particles(_) = object.kind
            && (i32::from(PARTICLE_PARAMS)..i32::from(PARTICLE_PARAMS) + 16).contains(&param)
        {
            return Ok(param as u8);
        }
        if let Kind::Figure(_) = object.kind
            && (i32::from(figure::FILL_COLOR)..i32::from(figure::STROKE_COLOR) + 4).contains(&param)
        {
            return Ok(param as u8);
        }
        let p = Param::from_raw(param).ok_or_else(|| format!("unknown canvas param: {param}"))?;
        if p == Param::Perspective && !matches!(object.kind, Kind::Group { .. }) {
            return Err(format!("canvas object {id} is not a group (param {param} belongs to groups)"));
        }
        if matches!(p, Param::MaskProgress | Param::MaskVague) && !object.is_mask() {
            return Err(format!(
                "canvas object {id} is not a mask (param {param} belongs to masks)"
            ));
        }
        Ok(p as u8)
    }

    /// 効果を物体の列の末尾に足す。
    pub fn create_effect(
        &mut self,
        id: UiId,
        object: UiId,
        kind: EffectKind,
        given: [f64; 4],
    ) -> Result<(), String> {
        if self.objects.contains_key(&id) || self.effects.contains_key(&id) {
            return Err(format!("canvas effect {id} already exists"));
        }
        let o = self.object_mut(object)?;
        if o.is_mask() {
            return Err(format!(
                "canvas object {object} is a mask and cannot have effects"
            ));
        }
        o.effects.push(id);
        self.effects.insert(id, Effect { object, kind, program: None, created: 0.0, shape: EffectShape::None });
        for (p, v) in kind.initial(given).into_iter().enumerate() {
            self.params.define(id, p as u8, v);
        }
        Ok(())
    }

    /// ピクセルの式の効果を物体の列の末尾に足す。パラメータ 0..15 は 0 から始まる。
    pub fn create_shader_effect(
        &mut self,
        id: UiId,
        object: UiId,
        program: PixelProgram,
        now: f64,
    ) -> Result<(), String> {
        self.create_effect(id, object, EffectKind::Shader, [0.0; 4])?;
        if let Some(e) = self.effects.get_mut(&id) {
            e.program = Some(Arc::new(program));
            e.created = now;
        }
        Ok(())
    }

    /// このフレームの描画で集めた shader と uniform を取り出す (描画の指示に入れる)。
    pub fn take_frame_data(&mut self) -> FrameData {
        FrameData {
            shaders: std::mem::take(&mut self.frame.shaders),
            uniforms: std::mem::take(&mut self.frame.uniforms),
            geometries: std::mem::take(&mut self.frame.geometries),
            figures: std::mem::take(&mut self.frame.figures),
        }
    }

    /// メッシュの効果を物体の列の末尾に足す。`cols` / `rows` が 0 なら格子は自動。
    #[allow(clippy::too_many_arguments)]
    pub fn create_mesh_effect(
        &mut self,
        id: UiId,
        object: UiId,
        program: PixelProgram,
        cols: u32,
        rows: u32,
        margin: (f64, f64),
        now: f64,
    ) -> Result<(), String> {
        self.create_effect(id, object, EffectKind::Mesh, [0.0; 4])?;
        if let Some(e) = self.effects.get_mut(&id) {
            e.program = Some(Arc::new(program));
            e.created = now;
            e.shape = EffectShape::Mesh { cols, rows, margin };
        }
        Ok(())
    }

    /// 破片の効果を物体の列の末尾に足す。
    pub fn create_shatter_effect(
        &mut self,
        id: UiId,
        object: UiId,
        program: PixelProgram,
        pattern: ShardPattern,
        margin: (f64, f64),
        now: f64,
    ) -> Result<(), String> {
        self.create_effect(id, object, EffectKind::Shatter, [0.0; 4])?;
        let vertices = Arc::new(pattern.triangulate());
        if let Some(e) = self.effects.get_mut(&id) {
            e.program = Some(Arc::new(program));
            e.created = now;
            e.shape = EffectShape::Shatter { pattern, vertices, key: shatter_key(id, 0), margin };
        }
        Ok(())
    }

    /// 決めた多角形の破片に頂点を足す。
    pub fn add_shatter_point(&mut self, id: UiId, polygon: u32, x: f64, y: f64) -> Result<(), String> {
        let e = self.effects.get_mut(&id).ok_or_else(|| format!("no such canvas effect: {id}"))?;
        let EffectShape::Shatter { pattern, vertices, key, .. } = &mut e.shape else {
            return Err(format!("canvas effect {id} is not a shatter effect"));
        };
        pattern.add_point(polygon as usize, x, y);
        *vertices = Arc::new(pattern.triangulate());
        *key = shatter_key(id, (*key & 0xffff_ffff) + 1);
        Ok(())
    }

    /// パーティクルの発生源を置く。粒は物体 `source` の姿 (同じ canvas の物体かグループ。参照でもよい)。
    #[allow(clippy::too_many_arguments)]
    pub fn create_particles(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        source: UiId,
        z_index: i32,
        x: f64,
        y: f64,
        units: u8,
        program: PixelProgram,
        timing: (f64, f64, f64),
        height: f64,
        now: f64,
    ) -> Result<(), String> {
        match self.objects.get(&source) {
            Some(o) if o.canvas != canvas => return Err(format!("canvas object {source} is not on the same Canvas")),
            Some(o) if o.is_mask() => return Err(format!("canvas object {source} is a mask and cannot be a source")),
            Some(_) => {}
            None => return Err(format!("no such canvas object: {source}")),
        }
        let (interval, lifetime, emit_for) = timing;
        let spec = ParticleSpec { source, program: Arc::new(program), interval, lifetime, emit_for, height, created: now };
        self.insert(
            id,
            canvas,
            parent,
            Kind::Particles(Box::new(spec)),
            z_index,
            [x, y, 0.0, 0.0, 255.0, 0.0],
            units & (UNIT_X | UNIT_Y),
            Fit::Exact,
        )?;
        for i in 0..16 {
            self.params.define(id, PARTICLE_PARAMS + i, 0.0);
        }
        Ok(())
    }

    /// 図形を置く。パス (`add_figure_path`) と書式 (`set_figure_style`) は続けて決める。`position` は図形の位置
    /// (箱の中心。パスの点はここからのずれ)。
    #[allow(clippy::too_many_arguments)]
    pub fn create_figure(
        &mut self,
        id: UiId,
        canvas: UiId,
        parent: Option<UiId>,
        z_index: i32,
        position: (f64, f64),
        units: u8,
        spec: FigureSpec,
    ) -> Result<(), String> {
        self.insert(
            id,
            canvas,
            parent,
            Kind::Figure(Box::new(spec)),
            z_index,
            [position.0, position.1, -1.0, -1.0, 255.0, 0.0],
            units & (UNIT_X | UNIT_Y),
            Fit::Exact,
        )?;
        // 色は白で始まる (std がすぐ決める)。
        for i in 0..4 {
            self.params.define(id, figure::FILL_COLOR + i, 255.0);
            self.params.define(id, figure::STROKE_COLOR + i, 255.0);
        }
        Ok(())
    }

    fn figure_mut(&mut self, id: UiId) -> Result<&mut FigureSpec, String> {
        match &mut self.object_mut(id)?.kind {
            Kind::Figure(spec) => Ok(spec),
            _ => Err(format!("canvas object {id} is not a figure")),
        }
    }

    /// 図形のパスに命令を 1 つ足す。
    pub fn add_figure_path(&mut self, id: UiId, cmd: PathCmd) -> Result<(), String> {
        self.figure_mut(id)?.path.push(cmd);
        Ok(())
    }

    /// 図形の書式を決める。
    pub fn set_figure_style(&mut self, id: UiId, style: figure::FigureStyle) -> Result<(), String> {
        self.figure_mut(id)?.style = style;
        Ok(())
    }

    /// 描かない物体 (参照) にする (作った直後に呼ぶ)。
    pub fn set_reference(&mut self, id: UiId, reference: bool) -> Result<(), String> {
        self.object_mut(id)?.reference = reference;
        Ok(())
    }

    /// 物体 `object` に、物体 `source` を元にしたマスクを付ける (前のマスクは消える)。元は同じ canvas の物体かグループで、
    /// `object` 自身とその祖先 (描くと `object` を含む) は元にできない。
    pub fn create_node_mask(&mut self, id: UiId, object: UiId, source: UiId, mode: NodeMaskMode, invert: bool) -> Result<(), String> {
        let target = self.objects.get(&object).ok_or_else(|| format!("no such canvas object: {object}"))?;
        let canvas = target.canvas;
        if target.is_mask() {
            return Err(format!("canvas object {object} is a mask and cannot have a mask"));
        }
        match self.objects.get(&source) {
            Some(o) if o.canvas != canvas => return Err(format!("canvas object {source} is not on the same Canvas")),
            Some(o) if o.is_mask() => return Err(format!("canvas object {source} is a mask and cannot be a source")),
            Some(_) => {}
            None => return Err(format!("no such canvas object: {source}")),
        }
        let mut at = Some(object);
        while let Some(a) = at {
            if a == source {
                return Err(format!("canvas object {source} contains {object} and cannot be its mask"));
            }
            at = self.objects.get(&a).and_then(|o| o.parent);
        }
        if let Some(old) = self.objects[&object].mask {
            self.remove_now(old);
        }
        self.insert(id, canvas, Some(object), Kind::NodeMask { source, mode, invert }, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0, Fit::Exact)?;
        if let Some(o) = self.objects.get_mut(&object) {
            o.mask = Some(id);
        }
        Ok(())
    }

    /// 効果を外す。
    pub fn delete_effect(&mut self, id: UiId) -> Result<(), String> {
        let e = self
            .effects
            .remove(&id)
            .ok_or_else(|| format!("no such canvas effect: {id}"))?;
        if let Some(o) = self.objects.get_mut(&e.object) {
            o.effects.retain(|x| *x != id);
        }
        self.params.remove(id);
        Ok(())
    }

    /// `after` ミリ秒後に消す (グループなら中身ごと。マスクなら親のマスクが外れる)。
    pub fn remove(&mut self, id: UiId, after: i32, now: f64) -> Result<(), String> {
        let object = self.object_mut(id)?;
        object.delete_at = Some(now + f64::from(after.max(0)));
        Ok(())
    }

    fn remove_now(&mut self, id: UiId) {
        let children: Vec<UiId> = self.objects.iter().filter(|(_, o)| o.parent == Some(id)).map(|(c, _)| *c).collect();
        for child in children {
            self.remove_now(child);
        }
        // この物体を元にしたマスクは外れる (物体は全部見えるようになる)。
        let dependents: Vec<UiId> = self
            .objects
            .iter()
            .filter(|(_, o)| matches!(o.kind, Kind::NodeMask { source, .. } if source == id))
            .map(|(m, _)| *m)
            .collect();
        for m in dependents {
            self.remove_now(m);
        }
        if let Some(object) = self.objects.remove(&id) {
            for e in object.effects {
                self.effects.remove(&e);
                self.params.remove(e);
            }
            if let Some(p) = object.parent
                && let Some(parent) = self.objects.get_mut(&p)
                && parent.mask == Some(id)
            {
                parent.mask = None;
            }
        }
        self.params.remove(id);
        self.group_screens.remove(&id);
    }

    /// 出力先 `canvas` のオブジェクトをすべて今すぐ消す (std が scene の切れ目で呼ぶ)。消す予定のものも消す。
    /// 転換のために写し取ったものは残る (消した後の canvas が転換の後の画面になる)。
    pub fn clear(&mut self, canvas: UiId) {
        let ids: Vec<UiId> = self.objects.iter().filter(|(_, o)| o.canvas == canvas).map(|(id, _)| *id).collect();
        for id in ids {
            if let Some(object) = self.objects.remove(&id) {
                for e in object.effects {
                    self.effects.remove(&e);
                    self.params.remove(e);
                }
            }
            self.params.remove(id);
            self.group_screens.remove(&id);
        }
    }

    /// 次の `start` に備えてアニメーションを積む。`duration` が負ならずっと続く。
    /// `id` は物体か効果。式の単位 (`GROUP_UNITS`) がパラメータの単位と違えば、今の箱で直す。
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
        let p = self.param_index(id, param)?;
        let composite = Composite::from_raw(composite)
            .ok_or_else(|| format!("unknown animation composite: {composite}"))?;
        let expr = match (self.objects.get(&id), Param::from_raw(param)) {
            (Some(object), Some(param))
                if param.unit_bit() != 0 && composite != Composite::Multiply =>
            {
                let from_group = flags & GROUP_UNITS != 0;
                let to_group = object.units & param.unit_bit() != 0;
                if from_group == to_group {
                    expr
                } else {
                    let (a, b) = self.unit_conversion(id, param, from_group)?;
                    expr.affine(a, b, composite == Composite::Replace)
                }
            }
            _ => expr,
        };
        let duration = (duration >= 0).then(|| f64::from(duration));
        self.params.attach(
            handle,
            id,
            p,
            composite,
            expr,
            f64::from(after),
            duration,
            flags,
        )
    }

    /// 単位を直す一次変換 (`v_param = a · v_expr + b`)。`from_group` は式の単位がグループの単位か。
    fn unit_conversion(
        &self,
        id: UiId,
        param: Param,
        from_group: bool,
    ) -> Result<(f64, f64), String> {
        let canvas = self.objects[&id].canvas;
        let area = self.areas.get(&canvas).copied().ok_or_else(|| {
            format!("canvas object {id}: cannot convert units before the Canvas is drawn for the first time")
        })?;
        let unit = (
            f64::from(area.width) / 100.0,
            f64::from(area.height) / 100.0,
        );
        let frame = Frame {
            objects: &self.objects,
            values: &self.params,
            unit,
        };
        let root = BoxPx {
            cx: 0.0,
            cy: 0.0,
            w: f64::from(area.width),
            h: f64::from(area.height),
        };
        let pb = frame.parent_box(canvas, id, root);
        // (px = a · v + b) を canvas の単位とグループの単位で求める。
        let (canvas_ab, group_ab) = match param {
            Param::X => ((unit.0, 0.0), (pb.w / 100.0, pb.cx)),
            Param::Y => ((-unit.1, 0.0), (-pb.h / 100.0, pb.cy)),
            Param::W => ((unit.0, 0.0), (pb.w / 100.0, 0.0)),
            _ => ((unit.1, 0.0), (pb.h / 100.0, 0.0)),
        };
        let (from, to) = if from_group {
            (group_ab, canvas_ab)
        } else {
            (canvas_ab, group_ab)
        };
        if to.0.abs() < 1e-9 {
            return Err(format!(
                "canvas object {id}: the box of its group has no size, so units cannot be converted"
            ));
        }
        Ok((from.0 / to.0, (from.1 - to.1) / to.0))
    }

    /// アニメーションをすぐ止める。
    pub fn detach(&mut self, handle: Handle, now: f64) {
        self.params.detach(handle, now);
    }

    /// 今の canvas を写し取る。以後、転換が終わるまで写しを描く (その間に置いたものは転換の後の画面になる)。
    /// すでに写し取っていれば何もしない (最初に写したものが転換の前の画面)。
    pub fn freeze(&mut self, canvas: UiId) {
        let snapshot = self.snapshot(|o, _| o.canvas == canvas);
        let screen = self.screens.entry(canvas).or_default();
        freeze_screen(screen, snapshot);
    }

    /// グループの中身を写し取る (グループの転換の前)。規則は `freeze` と同じ。
    pub fn freeze_group(&mut self, group: UiId) -> Result<(), String> {
        match self.objects.get(&group) {
            Some(CanvasObject {
                kind: Kind::Group { .. },
                ..
            }) => {}
            Some(_) => return Err(format!("canvas object {group} is not a group")),
            None => return Err(format!("no such canvas group: {group}")),
        }
        let descendants = self.descendants(group);
        let snapshot = self.snapshot(|_, id| descendants.contains(&id));
        let screen = self.group_screens.entry(group).or_default();
        freeze_screen(screen, snapshot);
        Ok(())
    }

    fn descendants(&self, group: UiId) -> Vec<UiId> {
        let mut out = Vec::new();
        let mut stack = vec![group];
        while let Some(p) = stack.pop() {
            for (id, o) in &self.objects {
                if o.parent == Some(p) {
                    out.push(*id);
                    stack.push(*id);
                }
            }
        }
        out
    }

    fn snapshot(&self, keep: impl Fn(&CanvasObject, UiId) -> bool) -> Snapshot {
        let objects: BTreeMap<UiId, CanvasObject> = self
            .objects
            .iter()
            .filter(|(id, o)| keep(o, **id))
            .map(|(id, o)| (*id, o.clone()))
            .collect();
        let effects: BTreeMap<UiId, Effect> = self
            .effects
            .iter()
            .filter(|(_, e)| objects.contains_key(&e.object))
            .map(|(id, e)| (*id, e.clone()))
            .collect();
        let mut values = HashMap::new();
        for id in objects.keys().chain(effects.keys()) {
            for (param, value) in self.params.values_of(*id) {
                values.insert((*id, param), value);
            }
        }
        Snapshot {
            objects,
            effects,
            values,
        }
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
        self.screens.entry(canvas).or_default().pending = Some(spec(kind, rule, param, duration));
    }

    /// 次の `start` で始めるグループの転換を決める。
    pub fn add_group_transition(
        &mut self,
        group: UiId,
        kind: TransitionKind,
        rule: Option<ImageHandle>,
        param: f32,
        duration: i32,
    ) -> Result<(), String> {
        if !matches!(
            self.objects.get(&group),
            Some(CanvasObject {
                kind: Kind::Group { .. },
                ..
            })
        ) {
            return Err(format!("no such canvas group: {group}"));
        }
        self.group_screens.entry(group).or_default().pending =
            Some(spec(kind, rule, param, duration));
        Ok(())
    }

    /// 積まれたアニメーションと転換を発火する。オブジェクトを跨いで一斉に始まる。
    pub fn start(&mut self, sync: bool, now: f64) {
        self.params.start(sync, now);
        for p in self.playbacks() {
            p.fire(sync, now);
            p.update(now);
        }
        let canvases: Vec<UiId> = self.screens.iter().filter(|(_, s)| s.pending.is_some()).map(|(c, _)| *c).collect();
        for canvas in canvases {
            let snapshot = self.snapshot(|o, _| o.canvas == canvas);
            start_screen(
                self.screens.get_mut(&canvas).expect("listed above"),
                snapshot,
                sync,
                now,
            );
        }
        let groups: Vec<UiId> = self
            .group_screens
            .iter()
            .filter(|(_, s)| s.pending.is_some())
            .map(|(g, _)| *g)
            .collect();
        for group in groups {
            let descendants = self.descendants(group);
            let snapshot = self.snapshot(|_, id| descendants.contains(&id));
            start_screen(
                self.group_screens.get_mut(&group).expect("listed above"),
                snapshot,
                sync,
                now,
            );
        }
        self.finish_transitions(now);
    }

    fn all_screens(&self) -> impl Iterator<Item = &Screen> {
        self.screens.values().chain(self.group_screens.values())
    }

    /// 完了していない sync 印の演出があるか。
    pub fn has_sync(&self) -> bool {
        self.params.has_sync()
            || self.objects.values().any(|o| matches!(&o.kind, Kind::Image { video: Some(p), .. } if p.has_sync()))
            || self
                .all_screens()
                .any(|s| s.running.is_some_and(|r| r.sync))
    }

    /// 進行中の sync 印の演出を終わりまで飛ばす。飛ばすものがあったかを返す。
    pub fn skip_sync(&mut self, now: f64) -> bool {
        let mut skipped = self.params.skip_sync(now);
        for p in self.playbacks() {
            skipped |= p.skip_sync();
        }
        for screen in self
            .screens
            .values_mut()
            .chain(self.group_screens.values_mut())
        {
            if screen.running.is_some_and(|r| r.sync) {
                screen.running = None;
                screen.frozen = None;
                skipped = true;
            }
        }
        skipped
    }

    fn finish_transitions(&mut self, now: f64) {
        for screen in self
            .screens
            .values_mut()
            .chain(self.group_screens.values_mut())
        {
            if let Some(r) = screen.running
                && now >= r.start_at + r.spec.duration
            {
                screen.running = None;
                screen.frozen = None;
            }
        }
        let keep = |s: &Screen| s.frozen.is_some() || s.pending.is_some() || s.running.is_some();
        self.screens.retain(|_, s| keep(s));
        self.group_screens.retain(|_, s| keep(s));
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
        for p in self.playbacks() {
            p.update(now);
        }
    }

    /// 画像が読めた。その画像を使うオブジェクトが描けるようになる。
    pub fn image_loaded(&mut self, image: ImageHandle, width: u32, height: u32) {
        let snapshots = self
            .screens
            .values_mut()
            .chain(self.group_screens.values_mut())
            .filter_map(|s| s.frozen.as_mut())
            .flat_map(|s| s.objects.values_mut());
        for object in self.objects.values_mut().chain(snapshots) {
            match &mut object.kind {
                Kind::Image {
                    image: i, natural, ..
                }
                | Kind::Mask {
                    image: Some(i),
                    natural,
                    ..
                } if *i == image => {
                    *natural = Some((width, height));
                }
                _ => {}
            }
        }
    }

    /// 時間で動くものがあるか。
    pub fn is_animating(&self) -> bool {
        self.objects.values().any(|o| {
            o.delete_at.is_some()
                || matches!(o.kind, Kind::Particles(_))
                || matches!(&o.kind, Kind::Image { video: Some(p), .. } if p.is_playing())
        })
            || self.params.is_animating()
            || self.all_screens().any(|s| s.running.is_some())
            // 式の効果は時間で動きうる (式に time があるかは見ない)。
            || self.effects.values().any(|e| e.program.is_some())
    }

    #[cfg(test)]
    fn at(&self, id: UiId, param: Param) -> f64 {
        self.params.value(id, param as u8)
    }

    /// フレームの始めに呼ぶ (テクスチャの番号を振り直す)。
    pub fn begin_frame(&mut self) {
        self.frame = FrameState::default();
    }

    /// `canvas` に置かれたオブジェクトを描く。`area` は canvas の範囲 (物理ピクセル)。
    pub fn draw(&mut self, canvas: UiId, area: Rect, now: f64, shaper: &mut dyn TextShaper, out: &mut Vec<DrawItem>) {
        if area.width <= 0.0 || area.height <= 0.0 {
            return;
        }
        self.areas.insert(canvas, area);
        let unit = (
            f64::from(area.width) / 100.0,
            f64::from(area.height) / 100.0,
        );
        self.measure_texts(canvas, unit, shaper);
        self.resolve_sizes(canvas, area);
        let origin = Projective::translate(
            f64::from(area.x) + f64::from(area.width) / 2.0,
            f64::from(area.y) + f64::from(area.height) / 2.0,
        );
        let root = BoxPx {
            cx: 0.0,
            cy: 0.0,
            w: f64::from(area.width),
            h: f64::from(area.height),
        };
        let live = Tree {
            objects: &self.objects,
            effects: &self.effects,
            values: &self.params,
        };
        let screen = self.screens.get(&canvas);
        let mut painter = Painter {
            canvas,
            unit,
            now,
            tree: live,
            group_screens: Some(&self.group_screens),
            frame_state: &mut self.frame,
            current: None,
            shaper,
            root,
            origin,
            visiting: Vec::new(),
        };
        match screen.map(|s| (s, s.progress(now))) {
            Some((s, Some((running, progress)))) => {
                let frozen = s
                    .frozen
                    .as_ref()
                    .expect("a running transition has a snapshot");
                let old = painter.alloc();
                out.push(DrawItem::BeginLayer {
                    layer: old,
                    rect: area,
                });
                painter.draw_snapshot_canvas(frozen, root, origin, out);
                out.push(DrawItem::EndLayer);
                let new = painter.alloc();
                out.push(DrawItem::BeginLayer {
                    layer: new,
                    rect: area,
                });
                painter.draw_children(None, root, origin, 1.0, out);
                out.push(DrawItem::EndLayer);
                out.push(DrawItem::Transition {
                    old,
                    new,
                    rect: area,
                    kind: running.spec.kind,
                    progress: progress as f32,
                    param: running.spec.param as f32,
                    rule: running.spec.rule,
                    alpha: 1.0,
                });
            }
            Some((s, None)) if s.frozen.is_some() => {
                let frozen = s.frozen.as_ref().expect("checked");
                painter.wrapped(area, out, |p, out| {
                    p.draw_snapshot_canvas(frozen, root, origin, out)
                });
            }
            _ => painter.wrapped(area, out, |p, out| {
                p.draw_children(None, root, origin, 1.0, out)
            }),
        }
    }

    /// 負の w / h (= 指定しない) と Contain を、画像の元の大きさと箱の大きさから、その物体の単位の値で決める。
    ///
    /// - 両方負: 画像の元の大きさ (px) で出る
    /// - 片方だけ負: 画像の縦横比を保つ (単位は縦横で尺度が違うので、一度 px に直して比を取る)
    /// - Contain: 縦横比を保って枠に収める
    /// - 画像の無いマスク (ワイプ): 負なら親の箱の大きさ
    ///
    /// 決めるのは最初の 1 回だけで、以降は値としてアニメーションの起点にもなる。グループの単位の大きさは、
    /// 親の箱が決まってから (Auto の箱なら、canvas の単位の子が全部決まってから) 決める。
    fn resolve_sizes(&mut self, canvas: UiId, area: Rect) {
        let unit = (
            f64::from(area.width) / 100.0,
            f64::from(area.height) / 100.0,
        );
        let root = BoxPx {
            cx: 0.0,
            cy: 0.0,
            w: f64::from(area.width),
            h: f64::from(area.height),
        };
        for _ in 0..8 {
            let mut todo: Vec<(UiId, f64, f64)> = Vec::new();
            {
                let frame = Frame {
                    objects: &self.objects,
                    values: &self.params,
                    unit,
                };
                collect_resolutions(&frame, canvas, None, root, true, &mut todo);
            }
            if todo.is_empty() {
                return;
            }
            for (id, w, h) in todo {
                if let Some(o) = self.objects.get_mut(&id) {
                    match &mut o.kind {
                        Kind::Image { resolved, .. } | Kind::Mask { resolved, .. } => {
                            *resolved = true
                        }
                        _ => {}
                    }
                }
                self.params.set_base(id, Param::W as u8, w);
                self.params.set_base(id, Param::H as u8, h);
            }
        }
    }
}

fn spec(
    kind: TransitionKind,
    rule: Option<ImageHandle>,
    param: f32,
    duration: i32,
) -> TransitionSpec {
    TransitionSpec {
        kind,
        rule,
        param: f64::from(param),
        duration: f64::from(duration.max(0)),
    }
}

fn freeze_screen(screen: &mut Screen, snapshot: Snapshot) {
    if screen.running.is_some() {
        // 走っている転換は終わらせ、今の状態を前の画面にする。
        screen.running = None;
        screen.frozen = None;
    }
    if screen.frozen.is_none() {
        screen.frozen = Some(snapshot);
    }
}

fn start_screen(screen: &mut Screen, snapshot: Snapshot, sync: bool, now: f64) {
    let spec = screen
        .pending
        .take()
        .expect("only screens with a pending transition start");
    if screen.frozen.is_none() {
        screen.frozen = Some(snapshot);
    }
    screen.running = Some(Running {
        spec,
        start_at: now,
        sync,
    });
}

/// 大きさを決める物体を集める (`Canvas::resolve_sizes`)。`settled` は、親の箱が確かなもの (Auto の箱なら canvas の単位の子が全部決まった) か。
fn collect_resolutions(
    frame: &Frame<'_>,
    canvas: UiId,
    parent: Option<UiId>,
    pb: BoxPx,
    settled: bool,
    todo: &mut Vec<(UiId, f64, f64)>,
) {
    let mut ids = frame.children_all(canvas, parent);
    // マスクも決める (親は物体)。
    if let Some(p) = parent
        && let Some(m) = frame.objects[&p].mask
    {
        ids.push(m);
    }
    for id in ids {
        let o = &frame.objects[&id];
        let group_sized = o.units & (UNIT_W | UNIT_H) != 0;
        let ready = settled || !group_sized;
        match o.kind {
            Kind::Image {
                natural: Some(n),
                resolved: false,
                ..
            }
            | Kind::Mask {
                image: Some(_),
                natural: Some(n),
                resolved: false,
                ..
            } if ready => {
                let (w, h) = frame.raw_size(id, pb, true);
                let (nw, nh) = (f64::from(n.0), f64::from(n.1));
                if nw > 0.0 && nh > 0.0 {
                    let (pw, ph) = match o.fit {
                        Fit::Contain if w >= 0.0 && h >= 0.0 => {
                            let k = (w / nw).min(h / nh);
                            (nw * k, nh * k)
                        }
                        _ => auto_size(w, h, n),
                    };
                    let (rw, rh) = to_units(o.units, pw, ph, pb, frame.unit);
                    todo.push((id, rw, rh));
                }
            }
            Kind::Mask {
                image: None,
                resolved: false,
                ..
            } if ready => {
                let (w, h) = frame.raw_size(id, pb, true);
                let (pw, ph) = (
                    if w < 0.0 { pb.w } else { w },
                    if h < 0.0 { pb.h } else { h },
                );
                let (rw, rh) = to_units(o.units, pw, ph, pb, frame.unit);
                todo.push((id, rw, rh));
            }
            _ => {}
        }
        // 子 (グループの中身・物体のマスク) の箱。
        let has_mask = o.mask.is_some();
        if (matches!(o.kind, Kind::Group { .. }) || has_mask)
            && let Some(own) = frame.own_box(canvas, id, pb, true)
        {
            let child_settled = match o.kind {
                // Auto の箱は、canvas の単位の子 (画像) が全部決まってから確かになる。
                Kind::Group { sized: false } => !frame.children(canvas, Some(id)).iter().any(|c| {
                    let co = &frame.objects[c];
                    co.units == 0
                        && matches!(
                            co.kind,
                            Kind::Image {
                                resolved: false,
                                ..
                            }
                        )
                }),
                _ => true,
            } && (settled || !group_sized);
            collect_resolutions(frame, canvas, Some(id), own, child_settled, todo);
        }
    }
}

/// 破片の頂点の列の鍵 (効果の id と、作り直した回数)。
fn shatter_key(id: UiId, version: u64) -> u64 {
    (u64::from(id) << 32) | (version & 0xffff_ffff)
}

/// px の大きさを、その物体の単位の値に直す。
fn to_units(units: u8, pw: f64, ph: f64, pb: BoxPx, unit: (f64, f64)) -> (f64, f64) {
    let w = if units & UNIT_W != 0 {
        if pb.w > 0.0 { pw / pb.w * 100.0 } else { 0.0 }
    } else {
        pw / unit.0
    };
    let h = if units & UNIT_H != 0 {
        if pb.h > 0.0 { ph / pb.h * 100.0 } else { 0.0 }
    } else {
        ph / unit.1
    };
    (w, h)
}

impl<'a> Painter<'a> {
    /// 写し取った canvas 全体を描く。
    fn draw_snapshot_canvas(
        &mut self,
        snapshot: &'a Snapshot,
        root: BoxPx,
        origin: Projective,
        out: &mut Vec<DrawItem>,
    ) {
        let mut inner = Painter {
            canvas: self.canvas,
            unit: self.unit,
            now: self.now,
            tree: Tree {
                objects: &snapshot.objects,
                effects: &snapshot.effects,
                values: &snapshot.values,
            },
            group_screens: None,
            frame_state: &mut *self.frame_state,
            current: None,
            shaper: &mut *self.shaper,
            root: self.root,
            origin: self.origin,
            visiting: self.visiting.clone(),
        };
        inner.draw_children(None, root, origin, 1.0, out);
    }

    /// 高度な合成 (背景を読む) を使う物体があれば、canvas 全体を 1 枚のテクスチャに描いてから出す
    /// (画面そのものからは背景を読めないため)。
    fn wrapped(
        &mut self,
        area: Rect,
        out: &mut Vec<DrawItem>,
        draw: impl FnOnce(&mut Self, &mut Vec<DrawItem>),
    ) {
        let canvas = self.canvas;
        let advanced = self
            .tree
            .objects
            .values()
            .any(|o| o.canvas == canvas && o.blend.is_advanced());
        if !advanced {
            draw(self, out);
            return;
        }
        let layer = self.alloc();
        out.push(DrawItem::BeginLayer { layer, rect: area });
        draw(self, out);
        out.push(DrawItem::EndLayer);
        out.push(DrawItem::Layer {
            layer,
            center_x: area.x + area.width / 2.0,
            center_y: area.y + area.height / 2.0,
            width: area.width,
            height: area.height,
            transform: crate::draw::IDENTITY,
            perspective: crate::draw::NO_PERSPECTIVE,
            alpha: 1.0,
            blend: Blend::Normal,
        });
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
        c.create_image(
            1,
            100,
            None,
            IMG,
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
            Fit::Exact,
            Some((64, 64)),
        )
        .unwrap();
        c
    }

    fn to(value: f64) -> Expr {
        Expr::new(vec![Op::From, Op::Const(value), Op::Progress, Op::Mix]).unwrap()
    }

    /// 1 文字を幅 0.5 em・高さ 1 em の箱に並べる整形器 (折り返さない)。
    struct Boxes;

    impl TextShaper for Boxes {
        fn shape(&mut self, spans: &[TextSpan], _paragraph: ParagraphStyle) -> ShapedText {
            let mut glyphs = Vec::new();
            let mut x = 0.0;
            let mut height: f32 = 0.0;
            for (i, span) in spans.iter().enumerate() {
                let size = span.style.size;
                for (char_index, _) in span.text.chars().enumerate() {
                    let key = crate::text::GlyphKey { font: 0, glyph: char_index as u32, size: (size * 64.0) as u32, weight: 400 };
                    glyphs.push(crate::text::ShapedGlyph { key, x, y: size * 0.8, color: span.style.color, span: i, char_index });
                    x += size * 0.5;
                }
                height = height.max(size);
            }
            ShapedText { glyphs, width: x, height }
        }
    }

    fn draw(c: &mut Canvas, now: f64) -> Vec<DrawItem> {
        let mut out = Vec::new();
        c.begin_frame();
        c.draw(100, Rect::new(0.0, 0.0, 1000.0, 500.0), now, &mut Boxes, &mut out);
        out
    }

    #[test]
    fn clear_removes_only_the_objects_of_that_canvas() {
        let mut c = canvas_with_object();
        c.create_image(2, 100, None, IMG, 0, [0.0; 6], 0, Fit::Exact, None)
            .unwrap();
        c.create_image(3, 200, None, IMG, 0, [0.0; 6], 0, Fit::Exact, None)
            .unwrap();
        c.clear(100);
        assert!(c.attach(1, 1, Param::X as i32, 0, to(1.0), 0, 0, 0).is_err());
        assert!(c.attach(2, 3, Param::X as i32, 0, to(1.0), 0, 0, 0).is_ok());
        // 消したものの id は使い直せる。
        c.create_image(1, 100, None, IMG, 0, [0.0; 6], 0, Fit::Exact, None)
            .unwrap();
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
        c.create_group(1, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_image(2, 100, Some(1), IMG, 0, [0.0; 6], 0, Fit::Exact, None)
            .unwrap();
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
        c.create_image(
            1,
            100,
            None,
            IMG,
            0,
            [0.0, 10.0, 50.0, -1.0, 255.0, 90.0],
            0,
            Fit::Exact,
            Some((200, 100)),
        )
        .unwrap();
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
    fn contain_fits_inside_the_box_keeping_the_aspect() {
        let mut c = Canvas::default();
        // 枠は 50 x 50 (500px x 250px)。画像は 200x100 なので、幅 500px・高さ 250px でちょうど収まる。
        c.create_image(
            1,
            100,
            None,
            IMG,
            0,
            [0.0, 0.0, 50.0, 50.0, 255.0, 0.0],
            0,
            Fit::Contain,
            Some((100, 100)),
        )
        .unwrap();
        let out = draw(&mut c, 0.0);
        let DrawItem::Image { width, height, .. } = out[0] else {
            panic!()
        };
        // 正方形の画像は短い辺 (250px) に合わせる。
        assert_eq!((width, height), (250.0, 250.0));
    }

    #[test]
    fn groups_place_children_relative_to_themselves() {
        let mut c = Canvas::default();
        // グループを右へ 10 (= 100px)、拡大率 2。子はその中で上へ 10 (= 50px の 2 倍 = 100px)。
        c.create_group(1, 100, None, 0, [10.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::rgba(255, 0, 0, 255),
            0,
            [0.0, 10.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        c.params.define(1, Param::ScaleX as u8, 2.0);
        c.params.define(1, Param::ScaleY as u8, 2.0);
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid { center_x, center_y, transform, color, .. } = out[0] else { panic!("not a solid") };
        assert_eq!((center_x, center_y), (600.0, 150.0));
        assert_eq!(transform, [2.0, 0.0, 0.0, 2.0]);
        assert_eq!(color.a, 255);
    }

    #[test]
    fn group_units_are_relative_to_the_box_of_the_group() {
        let mut c = Canvas::default();
        // 大きさ 40 x 40 (400px x 200px) のグループ。子は箱の右端 (gx 50) に、箱の半分の幅 (gw 50) で置く。
        c.create_group(1, 100, None, 0, [0.0, 0.0, 40.0, 40.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::BLACK,
            0,
            [50.0, 0.0, 50.0, 100.0, 255.0, 0.0],
            UNIT_X | UNIT_W | UNIT_H,
        )
        .unwrap();
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid {
            center_x,
            center_y,
            width,
            height,
            ..
        } = out[0]
        else {
            panic!("{out:?}")
        };
        assert_eq!((center_x, center_y), (700.0, 250.0));
        assert_eq!((width, height), (200.0, 200.0));
    }

    #[test]
    fn auto_box_comes_from_children_in_canvas_units() {
        let mut c = Canvas::default();
        // 子 (canvas の単位) は x 10..30 (100px..300px) を占める。G の子はその箱の中心 (200px) に来る。
        c.create_group(1, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::BLACK,
            0,
            [20.0, 0.0, 20.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        c.create_color(
            3,
            100,
            Some(1),
            Color::WHITE,
            1,
            [0.0, 0.0, 10.0, 100.0, 255.0, 0.0],
            UNIT_X | UNIT_Y | UNIT_W | UNIT_H,
        )
        .unwrap();
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid {
            center_x,
            width,
            height,
            ..
        } = out[1]
        else {
            panic!("{out:?}")
        };
        assert_eq!(center_x, 700.0);
        // 箱の幅 200px の 10% と、箱の高さ 50px の 100%。
        assert_eq!((width, height), (20.0, 50.0));
    }

    #[test]
    fn anchor_is_the_point_the_position_names() {
        let mut c = Canvas::default();
        // 下端の中央を軸にし、その点を canvas の中央に置く。四角形の中心はその上 (高さの半分)。
        c.create_color(
            1,
            100,
            None,
            Color::rgba(0, 0, 0, 255),
            0,
            [0.0, 0.0, 10.0, 20.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        c.params.define(1, Param::AnchorY as u8, -50.0);
        let out = draw(&mut c, 0.0);
        let DrawItem::Solid { center_x, center_y, height, .. } = out[0] else { panic!() };
        assert_eq!(height, 100.0);
        assert_eq!((center_x, center_y), (500.0, 200.0));
    }

    #[test]
    fn translucent_groups_are_drawn_through_a_texture() {
        let mut c = Canvas::default();
        c.create_group(1, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 128.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::BLACK,
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        c.create_color(
            3,
            100,
            Some(1),
            Color::WHITE,
            0,
            [5.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        let out = draw(&mut c, 0.0);
        assert!(matches!(out[0], DrawItem::BeginLayer { .. }), "{out:?}");
        // 中身は不透明のまま描き、最後に不透明度を掛ける (重なりが二重に透けない)。
        let solids: Vec<u8> = out
            .iter()
            .filter_map(|i| {
                if let DrawItem::Solid { color, .. } = i {
                    Some(color.a)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(solids, vec![255, 255]);
        let Some(DrawItem::Layer {
            alpha,
            width,
            height,
            center_x,
            ..
        }) = out.last()
        else {
            panic!("{out:?}")
        };
        assert!((alpha - 128.0 / 255.0).abs() < 1e-6);
        // 描く範囲は 2 つの子の和 (x 0..150 の 100px 幅 + 50px のずれ)。
        assert_eq!((*width, *height), (150.0, 50.0));
        assert_eq!(*center_x, 525.0);
    }

    #[test]
    fn effects_are_applied_in_order_and_colors_are_merged() {
        let mut c = canvas_with_object();
        c.create_effect(10, 1, EffectKind::Grayscale, [1.0, 0.0, 0.0, 0.0])
            .unwrap();
        c.create_effect(11, 1, EffectKind::Invert, [1.0, 0.0, 0.0, 0.0])
            .unwrap();
        c.create_effect(12, 1, EffectKind::Blur, [1.0, 0.0, 0.0, 0.0])
            .unwrap();
        c.image_loaded(IMG, 64, 64);
        let out = draw(&mut c, 0.0);
        let filters: Vec<FilterOp> = out
            .iter()
            .filter_map(|i| {
                if let DrawItem::Filter { op, .. } = i {
                    Some(*op)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(filters.len(), 2, "{filters:?}");
        assert!(matches!(filters[0], FilterOp::ColorMatrix(_)));
        // 横のぼかし (σ = 1 × 10px)。縦は 0 なので掛けない。
        assert!(
            matches!(filters[1], FilterOp::Blur { dx: 1.0, dy: 0.0, sigma } if (sigma - 10.0).abs() < 1e-4)
        );
        // ぼかしの分 (3σ = 30px) だけ広く描く。
        let Some(DrawItem::Layer { width, .. }) = out.last() else {
            panic!()
        };
        assert_eq!(*width, 100.0 + 60.0);
        // 効果のパラメータはアニメーションできる。
        assert!(c.attach(5, 12, 1, 0, to(2.0), 0, 100, 0).is_ok());
        assert!(c.attach(6, 12, 2, 0, to(2.0), 0, 100, 0).is_err());
        c.delete_effect(12).unwrap();
        assert!(c.attach(7, 12, 0, 0, to(2.0), 0, 100, 0).is_err());
    }

    #[test]
    fn masks_are_drawn_into_their_own_texture() {
        let mut c = canvas_with_object();
        c.create_mask(
            20,
            1,
            None,
            None,
            MaskKind::Wipe,
            false,
            [0.0, 0.0, -1.0, -1.0, 255.0, 0.0],
            0,
            Fit::Exact,
        )
        .unwrap();
        let out = draw(&mut c, 0.0);
        assert!(
            out.iter()
                .any(|i| matches!(i, DrawItem::Ramp { width, .. } if *width == 100.0)),
            "{out:?}"
        );
        assert!(out.iter().any(|i| matches!(
            i,
            DrawItem::Mask {
                mode: MaskMode::Rule,
                ..
            }
        )));
        assert!(
            c.attach(8, 20, Param::MaskProgress as i32, 0, to(1.0), 0, 100, 0)
                .is_ok()
        );
        assert!(
            c.attach(9, 1, Param::MaskProgress as i32, 0, to(1.0), 0, 100, 0)
                .is_err()
        );
        // マスクを消すと元に戻る。
        c.remove(20, 0, 0.0).unwrap();
        c.update(0.0);
        assert!(matches!(
            draw(&mut c, 0.0).as_slice(),
            [DrawItem::Image { .. }]
        ));
    }

    #[test]
    fn animations_in_other_units_are_converted() {
        let mut c = Canvas::default();
        c.create_group(1, 100, None, 0, [0.0, 0.0, 40.0, 40.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::BLACK,
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        // 最初に描くまでは単位を直せない。
        assert!(
            c.attach(1, 2, Param::X as i32, 0, to(50.0), 0, 0, GROUP_UNITS)
                .is_err()
        );
        draw(&mut c, 0.0);
        // グループの単位の 50 (箱の右端 = 200px) は、canvas の単位では 20。
        c.attach(1, 2, Param::X as i32, 0, to(50.0), 0, 0, GROUP_UNITS)
            .unwrap();
        c.start(false, 0.0);
        assert!((c.at(2, Param::X) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn freeze_draws_the_snapshot_and_the_transition_mixes_both() {
        let mut c = canvas_with_object();
        c.freeze(100);
        c.clear(100);
        c.create_color(
            5,
            100,
            None,
            Color::rgba(0, 0, 0, 255),
            0,
            [0.0, 0.0, 100.0, 100.0, 255.0, 0.0],
            0,
        )
        .unwrap();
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
    fn group_transitions_mix_the_old_and_new_contents() {
        let mut c = Canvas::default();
        c.create_group(1, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0)
            .unwrap();
        c.create_color(
            2,
            100,
            Some(1),
            Color::BLACK,
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        c.freeze_group(1).unwrap();
        c.remove(2, 0, 0.0).unwrap();
        c.update(0.0);
        c.create_color(
            3,
            100,
            Some(1),
            Color::WHITE,
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
        )
        .unwrap();
        // 発火の前は前の中身 (黒) だけ。
        let out = draw(&mut c, 0.0);
        let colors: Vec<Color> = out
            .iter()
            .filter_map(|i| {
                if let DrawItem::Solid { color, .. } = i {
                    Some(*color)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(colors, vec![Color::BLACK]);
        c.add_group_transition(1, TransitionKind::Crossfade, None, 0.0, 1000)
            .unwrap();
        c.start(true, 0.0);
        let out = draw(&mut c, 250.0);
        let Some(DrawItem::Transition { progress, .. }) = out
            .iter()
            .find(|i| matches!(i, DrawItem::Transition { .. }))
        else {
            panic!("{out:?}")
        };
        assert_eq!(*progress, 0.25);
        assert!(c.has_sync());
        c.update(1000.0);
        let out = draw(&mut c, 1000.0);
        assert!(
            matches!(
                out.as_slice(),
                [DrawItem::Solid {
                    color: Color::WHITE,
                    ..
                }]
            ),
            "{out:?}"
        );
    }

    #[test]
    fn advanced_blends_wrap_the_canvas_in_a_texture() {
        let mut c = canvas_with_object();
        c.set_blend(1, Blend::Overlay).unwrap();
        let out = draw(&mut c, 0.0);
        assert!(matches!(out.first(), Some(DrawItem::BeginLayer { .. })));
        let layers: Vec<Blend> = out
            .iter()
            .filter_map(|i| {
                if let DrawItem::Layer { blend, .. } = i {
                    Some(*blend)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(layers, vec![Blend::Overlay, Blend::Normal]);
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
        c.create_image(
            1,
            100,
            None,
            ImageHandle(1),
            2,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
            Fit::Exact,
            None,
        )
        .unwrap();
        c.create_image(
            2,
            100,
            None,
            ImageHandle(2),
            0,
            [0.0, 0.0, 10.0, 10.0, 255.0, 0.0],
            0,
            Fit::Exact,
            Some((1, 1)),
        )
        .unwrap();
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
        assert!(
            c.create_image(2, 100, Some(1), IMG, 0, [0.0; 6], 0, Fit::Exact, None)
                .is_err()
        );
        c.create_group(3, 200, None, 0, [0.0; 6], 0).unwrap();
        assert!(
            c.create_image(4, 100, Some(3), IMG, 0, [0.0; 6], 0, Fit::Exact, None)
                .is_err()
        );
        assert!(
            c.create_image(5, 100, Some(9), IMG, 0, [0.0; 6], 0, Fit::Exact, None)
                .is_err()
        );
    }

    /// 画像 1 の Image の置き方を、四隅の点 (左上・右上・右下・左下) にして返す。
    fn corners(items: &[DrawItem]) -> [(f64, f64); 4] {
        let Some(DrawItem::Image { center_x, center_y, width, height, transform, perspective, .. }) =
            items.iter().find(|i| matches!(i, DrawItem::Image { .. }))
        else {
            panic!("no image in {items:?}")
        };
        let m = Projective::of_item((*center_x, *center_y), *transform, *perspective);
        let (hw, hh) = (f64::from(*width) / 2.0, f64::from(*height) / 2.0);
        [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)].map(|(x, y)| m.apply(x, y))
    }

    #[test]
    fn projective_identity_and_composition() {
        let t = Projective::translate(3.0, 4.0).then(Projective::scale(2.0));
        assert_eq!(t.apply(1.0, 1.0), (5.0, 6.0));
        assert_eq!(Projective::IDENTITY.then(t), t);
        // 奥行きの無い変換は今までのアフィンと同じ置き方になる。
        let p = Projective::place(10.0, 20.0, (90.0, 0.0, 0.0), (0.0, 0.0), 1.0, 1.0, (0.0, (0.0, 0.0))).placement(0.0, 0.0);
        assert_eq!(p.perspective, [0.0, 0.0, 1.0]);
        // 反時計回り 90 度: 右 (x+) は上 (y-, 画面の座標) へ。
        let m = Projective::of_item(p.center, p.transform, p.perspective);
        let (x, y) = m.apply(1.0, 0.0);
        assert!((x - 10.0).abs() < 1e-9 && (y - 19.0).abs() < 1e-9, "{x} {y}");
    }

    #[test]
    fn psi_turns_the_right_edge_away_under_perspective() {
        let mut c = canvas_with_object();
        // 幅 10 (100 px) の画像を縦の軸で 40 度回す。根の perspective (既定 200 = 1000 px) で右端が奥へ行き、短くなる。
        c.set_param(1, Param::Psi as i32, 40.0).unwrap();
        let [tl, tr, br, bl] = corners(&draw(&mut c, 0.0));
        let left = bl.1 - tl.1;
        let right = br.1 - tr.1;
        assert!(right < left, "right edge {right} should be shorter than the left edge {left}");
        // 幅は cos(40°) ほどに縮む (遠近で少し違う)。
        let width = (tr.0 - tl.0 + br.0 - bl.0) / 2.0;
        assert!((width - 100.0 * 40f64.to_radians().cos()).abs() < 5.0, "width {width}");
    }

    #[test]
    fn phi_brings_the_top_edge_closer() {
        let mut c = canvas_with_object();
        c.set_param(1, Param::Phi as i32, 30.0).unwrap();
        let [tl, tr, br, bl] = corners(&draw(&mut c, 0.0));
        // 上端が手前に来て、下端より長く見える。
        assert!(tr.0 - tl.0 > br.0 - bl.0);
    }

    #[test]
    fn groups_without_perspective_are_flat() {
        let mut c = Canvas::default();
        c.create_group(5, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0).unwrap();
        c.create_image(1, 100, Some(5), IMG, 0, [0.0, 0.0, 10.0, 10.0, 255.0, 0.0], 0, Fit::Exact, Some((64, 64)))
            .unwrap();
        c.set_param(1, Param::Psi as i32, 40.0).unwrap();
        c.set_param(5, Param::Perspective as i32, 0.0).unwrap();
        let [tl, tr, br, bl] = corners(&draw(&mut c, 0.0));
        assert!(((bl.1 - tl.1) - (br.1 - tr.1)).abs() < 1e-3, "no perspective: both edges are equal");
        // perspective はグループだけが持つ。
        assert!(c.set_param(1, Param::Perspective as i32, 100.0).is_err());
    }

    #[test]
    fn shear_leans_the_top_to_the_right() {
        let mut c = canvas_with_object();
        c.set_param(1, Param::ShearX as i32, 45.0).unwrap();
        let [tl, _, _, bl] = corners(&draw(&mut c, 0.0));
        // 高さ 50 px (h=10 は 500 px の 10%) を 45 度で傾けると、上端は下端より 50 px 右。
        assert!((tl.0 - bl.0 - 50.0).abs() < 1e-3, "{tl:?} {bl:?}");
    }

    #[test]
    fn text_is_drawn_into_a_texture_with_its_shaped_size() {
        let mut c = Canvas::default();
        let spec = TextSpec::new("abcd".into(), 10.0, 400, Color::WHITE, None, -1.0, TextAlign::Left);
        c.create_text(1, 100, None, spec, 0, [0.0, 0.0, 0.0, 0.0, 255.0, 0.0], 0).unwrap();
        // 大きさ 10 (500 px の 10% = 50 px) の 4 文字: 幅 100 px・高さ 50 px の箱。
        let items = draw(&mut c, 0.0);
        let glyphs = items.iter().filter(|i| matches!(i, DrawItem::Glyph { .. })).count();
        assert_eq!(glyphs, 4);
        let layer = items.iter().find_map(|i| match i {
            DrawItem::Layer { width, height, .. } => Some((*width, *height)),
            _ => None,
        });
        let (w, h) = layer.expect("text is drawn through a layer");
        assert!((w - 100.0).abs() < 1.0 && (h - 50.0).abs() < 1.0, "{w} x {h}");
        // 文字列を変えると箱も変わる。
        c.set_text(1, "ab".into()).unwrap();
        let items = draw(&mut c, 0.0);
        let w = items.iter().find_map(|i| match i {
            DrawItem::Layer { width, .. } => Some(*width),
            _ => None,
        });
        assert!((w.unwrap() - 50.0).abs() < 1.0);
        assert!(c.set_text(2, "x".into()).is_err());
    }

    /// 図形: 中心 (0, 0)・半分の幅と高さが 10 (canvas の単位) の四角のパス。
    fn square_figure(c: &mut Canvas, id: UiId) {
        use crate::figure::{Length, LengthUnit};
        let half = (Length::new(10.0, LengthUnit::CanvasWidth), Length::new(10.0, LengthUnit::CanvasHeight));
        let mut spec = FigureSpec::new(Primitive::Path, half);
        let p = |x: f64, y: f64| (Length::new(x, LengthUnit::CanvasWidth), Length::new(y, LengthUnit::CanvasHeight));
        spec.path = vec![
            PathCmd::Move(p(-10.0, 10.0)),
            PathCmd::Line(p(10.0, 10.0)),
            PathCmd::Line(p(10.0, -10.0)),
            PathCmd::Line(p(-10.0, -10.0)),
            PathCmd::Close,
        ];
        c.create_figure(id, 100, None, 0, (0.0, 0.0), 0, spec).unwrap();
    }

    #[test]
    fn references_are_not_drawn_but_can_be_sources() {
        let mut c = canvas_with_object();
        c.set_reference(1, true).unwrap();
        assert!(draw(&mut c, 0.0).is_empty());
        // 描く面に、その参照を元にしたマスク: 参照は面のテクスチャの中にだけ描かれる。
        c.create_color(2, 100, None, Color::WHITE, 0, [0.0, 0.0, 20.0, 20.0, 255.0, 0.0], 0).unwrap();
        c.create_node_mask(3, 2, 1, NodeMaskMode::Alpha, false).unwrap();
        let out = draw(&mut c, 0.0);
        let image_inside_layer = out.iter().position(|i| matches!(i, DrawItem::Image { .. }));
        let mask = out.iter().position(|i| matches!(i, DrawItem::Mask { mode: MaskMode::Alpha, .. }));
        assert!(image_inside_layer.is_some() && mask.is_some(), "{out:?}");
        assert!(image_inside_layer < mask);
        // 元を消すとマスクも外れる。
        c.remove(1, 0, 0.0).unwrap();
        c.update(0.0);
        assert!(!draw(&mut c, 0.0).iter().any(|i| matches!(i, DrawItem::Mask { .. })));
        assert_eq!(c.objects[&2].mask, None);
    }

    #[test]
    fn masks_cannot_come_from_an_ancestor_or_itself() {
        let mut c = Canvas::default();
        c.create_group(5, 100, None, 0, [0.0, 0.0, -1.0, -1.0, 255.0, 0.0], 0).unwrap();
        c.create_color(1, 100, Some(5), Color::WHITE, 0, [0.0, 0.0, 10.0, 10.0, 255.0, 0.0], 0).unwrap();
        assert!(c.create_node_mask(9, 1, 5, NodeMaskMode::Alpha, false).is_err());
        assert!(c.create_node_mask(9, 1, 1, NodeMaskMode::Alpha, false).is_err());
        assert!(c.create_node_mask(9, 5, 1, NodeMaskMode::Luminance, true).is_ok(), "a descendant is fine");
    }

    #[test]
    fn figures_are_drawn_from_a_raster_at_the_drawn_scale() {
        let mut c = Canvas::default();
        square_figure(&mut c, 7);
        c.set_param(7, figure::FILL_COLOR as i32, 200.0).unwrap();
        let out = draw(&mut c, 0.0);
        let [DrawItem::Image { image, width, height, .. }] = out.as_slice() else { panic!("{out:?}") };
        assert_eq!(*image, ImageHandle(figure::FIGURE_IMAGE_BASE + 7));
        // 20 x 20 (canvas の単位) は 200 x 100 px。ふちに 1 px の余白。
        assert!((*width - 202.0).abs() < 1e-3 && (*height - 102.0).abs() < 1e-3, "{width} {height}");
        let data = c.take_frame_data();
        let [raster] = data.figures.as_slice() else { panic!() };
        assert_eq!((raster.width, raster.height), (202, 102));
        assert_eq!(raster.fill.map(|(c, _)| c.r), Some(200));
        // 拡大して描けば細かく描く。
        c.set_param(7, Param::ScaleX as i32, 2.0).unwrap();
        c.set_param(7, Param::ScaleY as i32, 2.0).unwrap();
        draw(&mut c, 0.0);
        let data = c.take_frame_data();
        assert_eq!((data.figures[0].width, data.figures[0].height), (402, 202));
    }

    #[test]
    fn soft_figures_are_blurred_through_a_texture() {
        let mut c = Canvas::default();
        square_figure(&mut c, 7);
        let style = figure::FigureStyle {
            softness: crate::figure::Length::new(1.0, crate::figure::LengthUnit::CanvasHeight),
            ..Default::default()
        };
        c.set_figure_style(7, style).unwrap();
        let out = draw(&mut c, 0.0);
        assert!(out.iter().any(|i| matches!(i, DrawItem::Filter { op: FilterOp::Blur { .. }, .. })), "{out:?}");
        assert!(matches!(out.last(), Some(DrawItem::Layer { .. })));
    }

    #[test]
    fn particles_draw_their_source_or_an_analytic_ellipse() {
        use crate::shader::ProgramKind;
        let mut ops: Vec<Op> = (0..10).map(|i| Op::Const(if i == 2 || (4..9).contains(&i) { 1.0 } else { 0.0 })).collect();
        ops.push(Op::Pack(10));
        let program = PixelProgram::build_kind(ops, ProgramKind::Particle).unwrap();
        let mut c = canvas_with_object();
        c.set_reference(1, true).unwrap();
        c.create_particles(20, 100, None, 1, 0, 0.0, 0.0, 0, program.clone(), (100.0, 1000.0, -1.0), 5.0, 0.0).unwrap();
        let out = draw(&mut c, 50.0);
        assert!(out.iter().any(|i| matches!(i, DrawItem::Particles { texture: ParticleTexture::Layer(_), .. })), "{out:?}");
        // 楕円の図形なら、テクスチャを使わない。
        use crate::figure::{Length, LengthUnit};
        let half = (Length::new(2.0, LengthUnit::CanvasHeight), Length::new(2.0, LengthUnit::CanvasHeight));
        c.create_figure(30, 100, None, 0, (0.0, 0.0), 0, FigureSpec::new(Primitive::Ellipse, half)).unwrap();
        c.set_reference(30, true).unwrap();
        c.create_particles(21, 100, None, 30, 0, 0.0, 0.0, 0, program, (100.0, 1000.0, -1.0), 5.0, 0.0).unwrap();
        let out = draw(&mut c, 50.0);
        assert!(out.iter().any(|i| matches!(i, DrawItem::Particles { texture: ParticleTexture::None, .. })), "{out:?}");
        // 元が消えたら描かない。
        c.remove(30, 0, 0.0).unwrap();
        c.update(50.0);
        assert!(!draw(&mut c, 50.0).iter().any(|i| matches!(i, DrawItem::Particles { texture: ParticleTexture::None, .. })));
    }
}
