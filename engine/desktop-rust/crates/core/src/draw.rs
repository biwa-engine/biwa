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
    /// 画像。中心と大きさで置き、中心のまわりに回す。画像がまだ無ければ描かない。
    Image {
        image: ImageHandle,
        center_x: f32,
        center_y: f32,
        width: f32,
        height: f32,
        /// ラジアン。画面の上で時計回りが正。
        rotation: f32,
        /// 0〜1。
        alpha: f32,
        /// 角丸の枠 (この外は描かない)。UI の背景画像を角丸の箱で切るのに使う。
        mask: Option<RoundedMask>,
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
            Self::Image { alpha, .. } => *alpha *= opacity,
            Self::Clip(_) => {}
        }
    }
}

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
