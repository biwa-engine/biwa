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
        color: Color,
        blend: Blend,
    },
    /// ここから [`DrawItem::EndLayer`] までを、画面ではなくテクスチャ `layer` に描く (`rect` の範囲。透明から始める)。
    /// 描いたテクスチャは同じフレームの [`DrawItem::Transition`] が使う。入れ子にはしない。
    BeginLayer { layer: u32, rect: Rect },
    EndLayer,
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
            Self::Image { alpha, .. } | Self::Transition { alpha, .. } => *alpha *= opacity,
            Self::Clip(_) | Self::BeginLayer { .. } | Self::EndLayer => {}
        }
    }
}

/// 重ね方 (下に描いてあるものとの合わせ方)。乗算済みアルファの上での式は描画 (`biwa-player-render`) にある。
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
}

impl Blend {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Normal,
            1 => Self::Add,
            2 => Self::Multiply,
            3 => Self::Screen,
            _ => return None,
        })
    }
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
}
