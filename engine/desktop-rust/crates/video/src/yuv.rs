//! YUV の平面を RGBA にする (動画の絵を画像と同じテクスチャにするため)。
//!
//! 色は sRGB の値のまま扱う (canvas の合成も sRGB の値の上で行う。`docs/media-object-model.md`)。

/// 色差の平面の大きさ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromaLayout {
    /// 輝度だけ (4:0:0)。
    Gray,
    /// 縦横とも半分 (4:2:0)。
    Half,
    /// 横だけ半分 (4:2:2)。
    HalfWidth,
    /// 同じ大きさ (4:4:4)。
    Full,
}

impl ChromaLayout {
    pub fn chroma_size(self, w: usize, h: usize) -> (usize, usize) {
        match self {
            Self::Gray => (0, 0),
            Self::Half => (w.div_ceil(2), h.div_ceil(2)),
            Self::HalfWidth => (w.div_ceil(2), h),
            Self::Full => (w, h),
        }
    }

    fn shift(self) -> (usize, usize) {
        match self {
            Self::Gray | Self::Full => (0, 0),
            Self::Half => (1, 1),
            Self::HalfWidth => (1, 0),
        }
    }
}

/// YUV から RGB への行列 (色の規格)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
    /// Y・U・V がそのまま G・B・R (4:4:4 の RGB)。
    Identity,
}

impl Matrix {
    /// (Kr, Kb)。
    fn coefficients(self) -> (f32, f32) {
        match self {
            Self::Bt601 => (0.299, 0.114),
            Self::Bt709 | Self::Identity => (0.2126, 0.0722),
            Self::Bt2020 => (0.2627, 0.0593),
        }
    }
}

/// 固定小数点の 0.5 (切り捨てでなく四捨五入にする)。
const HALF: i32 = 1 << 15;

/// 復号した 1 枚の平面。
pub struct Planes<'a> {
    pub width: usize,
    pub height: usize,
    pub layout: ChromaLayout,
    /// 1 画素 2 バイト (10 / 12 bit) ならその bit 数。
    pub high_bit_depth: Option<u32>,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    /// 1 行のバイト数。
    pub y_stride: usize,
    pub c_stride: usize,
    pub matrix: Matrix,
    /// 0〜255 をすべて使う (false なら放送の範囲 16〜235 / 16〜240)。
    pub full_range: bool,
}

impl Planes<'_> {
    /// 8 bit の値にした (x, y) の Y・U・V。
    fn sample(&self, plane: &[u8], stride: usize, x: usize, y: usize) -> i32 {
        match self.high_bit_depth {
            None => i32::from(plane[y * stride + x]),
            Some(bits) => {
                let i = y * stride + x * 2;
                let v = u16::from_le_bytes([plane[i], plane[i + 1]]);
                i32::from(v >> (bits - 8))
            }
        }
    }

    /// RGBA (不透明) にする。
    pub fn to_rgba(&self) -> Vec<u8> {
        let (w, h) = (self.width, self.height);
        let mut out = vec![255u8; w * h * 4];
        if w == 0 || h == 0 || self.y.is_empty() {
            return out;
        }
        // 固定小数点 (16 bit) の係数。
        let (kr, kb) = self.matrix.coefficients();
        let kg = 1.0 - kr - kb;
        let (y_scale, c_scale, y_offset) = if self.full_range { (1.0, 1.0, 0) } else { (255.0 / 219.0, 255.0 / 224.0, 16) };
        let fix = |v: f32| (v * 65536.0).round() as i32;
        let ys = fix(y_scale);
        let rv = fix(2.0 * (1.0 - kr) * c_scale);
        let gu = fix(2.0 * (1.0 - kb) * kb / kg * c_scale);
        let gv = fix(2.0 * (1.0 - kr) * kr / kg * c_scale);
        let bu = fix(2.0 * (1.0 - kb) * c_scale);
        let (sx, sy) = self.layout.shift();
        let gray = self.layout == ChromaLayout::Gray || self.u.is_empty() || self.v.is_empty();
        for row in 0..h {
            let line = &mut out[row * w * 4..(row + 1) * w * 4];
            for col in 0..w {
                let yv = self.sample(self.y, self.y_stride, col, row);
                let (r, g, b) = if gray {
                    let l = ((yv - y_offset) * ys + HALF) >> 16;
                    (l, l, l)
                } else {
                    let (cx, cy) = (col >> sx, row >> sy);
                    let u = self.sample(self.u, self.c_stride, cx, cy) - 128;
                    let v = self.sample(self.v, self.c_stride, cx, cy) - 128;
                    if self.matrix == Matrix::Identity {
                        (v + 128, yv, u + 128)
                    } else {
                        let l = (yv - y_offset) * ys + HALF;
                        ((l + rv * v) >> 16, (l - gu * u - gv * v) >> 16, (l + bu * u) >> 16)
                    }
                };
                let px = &mut line[col * 4..col * 4 + 4];
                px[0] = r.clamp(0, 255) as u8;
                px[1] = g.clamp(0, 255) as u8;
                px[2] = b.clamp(0, 255) as u8;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes<'a>(y: &'a [u8], u: &'a [u8], v: &'a [u8], full_range: bool) -> Planes<'a> {
        Planes {
            width: 2,
            height: 2,
            layout: ChromaLayout::Half,
            high_bit_depth: None,
            y,
            u,
            v,
            y_stride: 2,
            c_stride: 1,
            matrix: Matrix::Bt709,
            full_range,
        }
    }

    #[test]
    fn limited_range_black_and_white() {
        let black = planes(&[16, 16, 16, 16], &[128], &[128], false).to_rgba();
        assert_eq!(&black[0..4], &[0, 0, 0, 255]);
        let white = planes(&[235, 235, 235, 235], &[128], &[128], false).to_rgba();
        assert_eq!(&white[0..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn bt709_red() {
        // BT.709 の限定範囲の赤 (Y 63, Cb 102, Cr 240)。
        let red = planes(&[63; 4], &[102], &[240], false).to_rgba();
        assert!(red[0] > 250 && red[1] < 5 && red[2] < 5, "{:?}", &red[0..4]);
    }
}
