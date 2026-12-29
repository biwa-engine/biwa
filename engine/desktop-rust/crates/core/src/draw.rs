//! 1 フレームに描くもの。エンジンが組み立て、描画 (`biwa-player-render`) が GPU に流す。
//!
//! 座標はすべて**物理ピクセル**で、原点は左上。描く順は配列の順 (後ろほど上) である。

use crate::geometry::{Color, Rect};
use crate::image::ImageHandle;
use crate::text::GlyphKey;

/// 描くもの 1 つ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DrawItem {
    /// 塗りつぶした矩形。
    Rect { rect: Rect, color: Color },
    /// 角を丸めた矩形 (`radius` は左上・右上・右下・左下の半径。物理ピクセル)。`border` が 0 なら塗りつぶし、正ならその太さの枠だけを描く。
    RoundedRect { rect: Rect, color: Color, radius: [f32; 4], border: f32 },
    /// グリフ。`x` / `y` はベースライン上の位置。
    Glyph { key: GlyphKey, x: f32, y: f32, color: Color },
    /// 画像。中心と大きさで置き、中心のまわりに `transform` を掛ける。画像がまだ無ければ描かない。
    Image {
        image: ImageHandle,
        center_x: f32,
        center_y: f32,
        width: f32,
        height: f32,
        /// 中心からの位置に掛ける 2x2 の行列 (行の順に a, b, c, d: `x' = a x + b y`, `y' = c x + d y`)。
        /// 回転・拡大・せん断 (グループの入れ子)。物理ピクセルの座標 (y は下が正) の上で掛ける。
        transform: [f32; 4],
        /// 射影の行 (g, h, i)。中心からの位置 (x, y) は `(a x + b y + center_x, c x + d y + center_y) / (g x + h y + i)` に写る
        /// (canvas の物体の回転の残り 2 軸と perspective)。アフィンなら [`NO_PERSPECTIVE`]。
        perspective: [f32; 3],
        /// 0〜1。
        alpha: f32,
        /// 角丸の枠 (この外は描かない)。UI の背景画像を角丸の箱で切るのに使う。
        mask: Option<RoundedMask>,
        blend: Blend,
    },
    /// 塗りの四角形 (canvas の単色の面)。置き方は `Image` と同じ。
    Solid {
        center_x: f32,
        center_y: f32,
        width: f32,
        height: f32,
        transform: [f32; 4],
        /// 射影の行 (`Image` と同じ)。
        perspective: [f32; 3],
        color: Color,
        blend: Blend,
    },
    /// ここから [`DrawItem::EndLayer`] までを、画面ではなくテクスチャ `layer` に描く (`rect` の範囲。透明から始める)。
    /// 入れ子にしてよい (内側から先に描き終わる)。描いたテクスチャは、同じフレームの後ろの
    /// [`DrawItem::Transition`]・[`DrawItem::Filter`]・[`DrawItem::Mask`]・[`DrawItem::Layer`] が使う。
    BeginLayer {
        layer: u32,
        rect: Rect,
    },
    EndLayer,
    /// テクスチャ `src` に効果を掛けて、同じ大きさのテクスチャ `dst` に描く。
    Filter {
        src: u32,
        dst: u32,
        op: FilterOp,
    },
    /// テクスチャ `src` にマスク `mask` (同じ大きさ) を掛けて `dst` に描く。
    Mask {
        src: u32,
        mask: u32,
        dst: u32,
        mode: MaskMode,
        invert: bool,
        /// rule の進み具合 (0〜1)。
        progress: f32,
        /// rule の境目のぼかし (0〜1)。
        vague: f32,
    },
    /// テクスチャ `layer` (乗算済みアルファ) を、`Image` と同じ置き方で描く。
    /// 4 以上の合成方法 ([`Blend::is_advanced`]) では、描く先の今の中身を写して読む (描く先はテクスチャであること)。
    Layer {
        layer: u32,
        center_x: f32,
        center_y: f32,
        width: f32,
        height: f32,
        transform: [f32; 4],
        /// 射影の行 (`Image` と同じ)。
        perspective: [f32; 3],
        alpha: f32,
        blend: Blend,
    },
    /// パーティクル (粒 `count` 個のインスタンス)。shader は [`DrawList::shaders`] の `key`、uniform は
    /// [`DrawList::uniforms`] の `uniforms` 番目から 88 個 (`shader.rs` の粒の `Params`。変換の平行移動は `origin_x` / `origin_y`)。
    Particles {
        texture: ParticleTexture,
        key: u64,
        uniforms: u32,
        count: u32,
        origin_x: f32,
        origin_y: f32,
        blend: Blend,
    },
    /// 左が黒・右が白の横のグラデーション (ワイプのマスク)。置き方は `Image` と同じ。
    Ramp {
        center_x: f32,
        center_y: f32,
        width: f32,
        height: f32,
        transform: [f32; 4],
        /// 射影の行 (`Image` と同じ)。
        perspective: [f32; 3],
    },
    /// 2 枚のテクスチャ (転換の前と後) を `rect` に合わせて描く。
    Transition {
        old: u32,
        new: u32,
        rect: Rect,
        kind: TransitionKind,
        /// 進み具合 (0〜1)。
        progress: f32,
        /// ワイプでは向き (0: 左から右・1: 右から左・2: 上から下・3: 下から上)、ルール画像では境目のぼかし (0〜1)。
        param: f32,
        /// ルール画像 (まだ読めていなければクロスフェードにする)。
        rule: Option<ImageHandle>,
        alpha: f32,
    },
    /// これ以降に描くものを `Some` の範囲の中だけに切る (`None` で切らない)。
    Clip(Option<Rect>),
}

impl DrawItem {
    /// 不透明度を掛ける (UI の `opacity`)。
    pub fn fade(&mut self, opacity: f32) {
        let fade = |c: &mut Color| c.a = (f32::from(c.a) * opacity).round() as u8;
        match self {
            Self::Rect { color, .. } | Self::RoundedRect { color, .. } | Self::Glyph { color, .. } => fade(color),
            Self::Solid { color, .. } => fade(color),
            Self::Image { alpha, .. }
            | Self::Transition { alpha, .. }
            | Self::Layer { alpha, .. } => *alpha *= opacity,
            Self::Clip(_)
            | Self::BeginLayer { .. }
            | Self::EndLayer
            | Self::Filter { .. }
            | Self::Mask { .. }
            | Self::Particles { .. }
            | Self::Ramp { .. } => {}
        }
    }
}

/// 重ね方 (下に描いてあるものとの合わせ方)。乗算済みアルファの上での式は描画 (`biwa-player-render`) にある。
///
/// 0〜3 は GPU の合成で描ける。4 以上 (高度な合成) は W3C の Compositing and Blending Level 1 の式で、
/// 下の絵 (背景) を読んで描画のシェーダで混ぜる。どれも sRGB の値の上で計算する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Blend {
    #[default]
    Normal,
    /// 加算 (光)。
    Add,
    /// 乗算 (影)。
    Multiply,
    /// スクリーン (明るくする)。
    Screen,
    Overlay,
    SoftLight,
    HardLight,
    ColorDodge,
    ColorBurn,
    Darken,
    Lighten,
    Difference,
    Exclusion,
    /// 下から引く。
    Subtract,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Normal,
            1 => Self::Add,
            2 => Self::Multiply,
            3 => Self::Screen,
            4 => Self::Overlay,
            5 => Self::SoftLight,
            6 => Self::HardLight,
            7 => Self::ColorDodge,
            8 => Self::ColorBurn,
            9 => Self::Darken,
            10 => Self::Lighten,
            11 => Self::Difference,
            12 => Self::Exclusion,
            13 => Self::Subtract,
            14 => Self::Hue,
            15 => Self::Saturation,
            16 => Self::Color,
            17 => Self::Luminosity,
            _ => return None,
        })
    }

    /// 番号 (`from_raw` の逆)。
    pub fn raw(self) -> u32 {
        self as u32
    }

    /// 背景を読む合成方法 (4 以上) か。
    pub fn is_advanced(self) -> bool {
        self.raw() >= 4
    }
}

/// テクスチャに掛ける効果 1 つ ([`DrawItem::Filter`])。長さはどれもテクスチャのピクセル。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilterOp {
    /// 4×5 の色の行列 (`effect::ColorMatrix`)。乗算済みアルファを外して掛け、掛け直す。
    ColorMatrix([f32; 20]),
    /// 1 方向のガウスぼかし。`dx` / `dy` は向き (横なら (1, 0))、`sigma` は標準偏差。
    Blur { dx: f32, dy: f32, sigma: f32 },
    /// モザイク。ブロックの大きさと、格子の原点 (物体の軸の点)。
    Mosaic {
        block_w: f32,
        block_h: f32,
        origin_x: f32,
        origin_y: f32,
    },
    /// ピクセルの式の shader ([`DrawList::shaders`] の `key` のもの)。uniform は [`DrawList::uniforms`] の `uniforms` 番目から
    /// 68 個 (箱の中心と大きさ 4 つ・スロット 64 個)。
    Shader { key: u64, uniforms: u32 },
    /// メッシュの式の shader。uniform は 72 個 (箱 4・(幅, 高さ, 列, 行) 4・スロット 64)。格子は `cols` × `rows`。
    Mesh { key: u64, uniforms: u32, cols: u32, rows: u32 },
    /// 破片の式の shader。uniform は `Mesh` と同じ並び。頂点は [`DrawList::geometries`] の `geometry` のもの。
    Shatter { key: u64, uniforms: u32, geometry: u64 },
}

/// 破片の頂点の列 (`shards::ShardPattern::triangulate`)。
#[derive(Debug, Clone, PartialEq)]
pub struct GeometrySource {
    pub key: u64,
    pub vertices: std::sync::Arc<Vec<f32>>,
}

/// ピクセルの式から作った shader の元 (`shader::PixelProgram`)。
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderSource {
    pub key: u64,
    pub wgsl: std::sync::Arc<str>,
}

/// マスクの値の取り方 ([`DrawItem::Mask`])。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaskMode {
    /// マスクの不透明度。
    Alpha,
    /// マスクの輝度 (sRGB の値。透明な所は黒)。
    Luminance,
    /// 輝度をしきい値にして、進み具合で暗い所から先に見せる (ルール画像・ワイプ)。
    Rule,
    /// 色キー (ABI 18): マスクの色 (乗算済みアルファを外した sRGB の値) と不透明度が `color` に近いほど見える。
    /// `ranges` は (色の距離のしきい値, 不透明度の距離のしきい値, 色のぼかしの幅, 不透明度のぼかしの幅)。
    /// 色の距離は sRGB の値の距離を √3 で割ったもの (0〜1)。ピクセルかキーのどちらかが透明なら色の距離は見ない。
    ColorKey { color: [f32; 4], ranges: [f32; 4] },
}

/// パーティクルの粒の絵。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ParticleTexture {
    /// 絵を読まない (粒の形は shader が決める。図形の楕円)。
    None,
    /// 同じフレームの前に描いたテクスチャ (元の物体の姿)。
    Layer(u32),
}

/// 転換のかかり方 (`sys_canvas_transition_add`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    Crossfade,
    Wipe,
    /// ルール画像 (暗いところから先に切り替わる)。
    Rule,
}

impl TransitionKind {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Crossfade,
            1 => Self::Wipe,
            2 => Self::Rule,
            _ => return None,
        })
    }
}

/// 回転だけの [`DrawItem::Image`] の `transform` (ラジアン。画面の上で時計回りが正)。
pub fn rotation(radians: f32) -> [f32; 4] {
    let (s, c) = radians.sin_cos();
    [c, -s, s, c]
}

/// 射影の無い `perspective` (アフィン)。
pub const NO_PERSPECTIVE: [f32; 3] = [0.0, 0.0, 1.0];

/// 何もしない `transform`。
pub const IDENTITY: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// 角丸の矩形の枠 (物理ピクセル)。`radius` は左上・右上・右下・左下の半径。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundedMask {
    pub rect: Rect,
    pub radius: [f32; 4],
}

/// 1 フレームぶんの描画の指示。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawList {
    /// 最初に塗る色。
    pub clear: Color,
    pub items: Vec<DrawItem>,
    /// このフレームで使うピクセルの式の shader。
    pub shaders: Vec<ShaderSource>,
    /// ピクセルの式の uniform。
    pub uniforms: Vec<f32>,
    /// このフレームで使う破片の頂点の列。
    pub geometries: Vec<GeometrySource>,
    /// このフレームで描く図形のテクスチャ (描画がラスタライズしてから、`items` の `Image` が使う。ABI 18)。
    pub figures: Vec<crate::figure::FigureRaster>,
}
