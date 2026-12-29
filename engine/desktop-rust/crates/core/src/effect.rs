//! canvas の物体に掛ける効果 (ABI 13。`docs/media-object-model.md`)。
//!
//! 効果は物体ごとの列で、列の順に掛ける。効果はそれぞれ id (オブジェクトと同じ空間) を持ち、
//! パラメータはアニメーションで動かせる (`sys_canvas_animation_attach` に効果の id を渡す)。
//! 番号は Web の `engine/nodejs/src/engine/canvas/effects.ts` と std の `game::runtime::canvas` と同じ取り決めである。
//!
//! 色の効果 (色の行列・grayscale など) は CSS の filter 関数 (Filter Effects Module Level 1) と同じ行列で、
//! sRGB の値の上で掛ける。乗算済みアルファを外して掛け、掛け直すのは描画 (`crates/render`) の仕事である。

/// 効果の種類 (`sys_canvas_effect_create` の `kind`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    /// 4×5 の色の行列 (パラメータ 0..19。行の順で、5 列目は 0〜1 の足す値)。
    ColorMatrix,
    /// 白黒にする (0〜1)。
    Grayscale,
    /// セピアにする (0〜1)。
    Sepia,
    /// 彩度 (1 で変わらない、0 で白黒)。
    Saturate,
    /// 色相を回す [度]。
    HueRotate,
    /// 色を反転する (0〜1)。
    Invert,
    /// 明るさ (1 で変わらない)。
    Brightness,
    /// コントラスト (1 で変わらない)。
    Contrast,
    /// ぼかし (ガウス)。パラメータ 0 は横の標準偏差 (canvas の幅の 1/100 が 1)、1 は縦 (高さの 1/100 が 1)。
    Blur,
    /// モザイク。パラメータ 0 はブロックの幅 (canvas の幅の 1/100 が 1)、1 は高さ。
    Mosaic,
    /// ピクセルの式 (`shader::PixelProgram`)。パラメータ 0..15 は式の `Param` が読む。
    Shader,
    /// メッシュの式 (頂点を動かす)。パラメータ 0..15 は式の `Param` が読む。
    Mesh,
    /// 破片の式 (破片ごとに動かす)。パラメータ 0..15 は式の `Param` が読む。
    Shatter,
}

impl EffectKind {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::ColorMatrix,
            1 => Self::Grayscale,
            2 => Self::Sepia,
            3 => Self::Saturate,
            4 => Self::HueRotate,
            5 => Self::Invert,
            6 => Self::Brightness,
            7 => Self::Contrast,
            10 => Self::Blur,
            11 => Self::Mosaic,
            12 => Self::Shader,
            13 => Self::Mesh,
            14 => Self::Shatter,
            _ => return None,
        })
    }

    /// パラメータの数。
    pub fn param_count(self) -> u8 {
        match self {
            Self::ColorMatrix => 20,
            Self::Blur | Self::Mosaic => 2,
            Self::Shader | Self::Mesh | Self::Shatter => 16,
            _ => 1,
        }
    }

    /// 作るときの初期値。`given` (`sys_canvas_effect_create` の p0..p3) を前から使い、足りない分は既定値。
    pub fn initial(self, given: [f64; 4]) -> Vec<f64> {
        match self {
            Self::ColorMatrix => {
                // 単位行列から始め、先頭の 4 つだけ given で上書きする (残りは param_set で決める)。
                let mut m: Vec<f64> = IDENTITY.iter().map(|v| f64::from(*v)).collect();
                m[..4].copy_from_slice(&given);
                m
            }
            Self::Shader | Self::Mesh | Self::Shatter => vec![0.0; 16],
            _ => given[..usize::from(self.param_count())].to_vec(),
        }
    }

    /// 色の効果 (行列 1 つで表せる) か。
    pub fn is_color(self) -> bool {
        !matches!(self, Self::Blur | Self::Mosaic | Self::Shader | Self::Mesh | Self::Shatter)
    }
}

/// 4×5 の色の行列 (行の順)。`R' = m0 R + m1 G + m2 B + m3 A + m4` (値は 0〜1)。
pub type ColorMatrix = [f32; 20];

pub const IDENTITY: ColorMatrix = [
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0,
];

/// 色の効果の行列。`params` はその効果のパラメータ (数は `param_count`)。色の効果でなければ `None`。
pub fn color_matrix(kind: EffectKind, params: &[f64]) -> Option<ColorMatrix> {
    let p = |i: usize| params.get(i).copied().unwrap_or(0.0);
    let rgb = |m: [f64; 9]| -> ColorMatrix {
        [
            m[0] as f32,
            m[1] as f32,
            m[2] as f32,
            0.0,
            0.0, //
            m[3] as f32,
            m[4] as f32,
            m[5] as f32,
            0.0,
            0.0, //
            m[6] as f32,
            m[7] as f32,
            m[8] as f32,
            0.0,
            0.0, //
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
        ]
    };
    let linear = |slope: f64, intercept: f64| -> ColorMatrix {
        let (s, i) = (slope as f32, intercept as f32);
        [
            s, 0.0, 0.0, 0.0, i, //
            0.0, s, 0.0, 0.0, i, //
            0.0, 0.0, s, 0.0, i, //
            0.0, 0.0, 0.0, 1.0, 0.0,
        ]
    };
    Some(match kind {
        EffectKind::ColorMatrix => {
            let mut m = IDENTITY;
            for (i, v) in m.iter_mut().enumerate() {
                *v = p(i) as f32;
            }
            m
        }
        EffectKind::Grayscale => {
            let s = 1.0 - p(0).clamp(0.0, 1.0);
            rgb([
                0.2126 + 0.7874 * s,
                0.7152 - 0.7152 * s,
                0.0722 - 0.0722 * s, //
                0.2126 - 0.2126 * s,
                0.7152 + 0.2848 * s,
                0.0722 - 0.0722 * s, //
                0.2126 - 0.2126 * s,
                0.7152 - 0.7152 * s,
                0.0722 + 0.9278 * s,
            ])
        }
        EffectKind::Sepia => {
            let s = 1.0 - p(0).clamp(0.0, 1.0);
            rgb([
                0.393 + 0.607 * s,
                0.769 - 0.769 * s,
                0.189 - 0.189 * s, //
                0.349 - 0.349 * s,
                0.686 + 0.314 * s,
                0.168 - 0.168 * s, //
                0.272 - 0.272 * s,
                0.534 - 0.534 * s,
                0.131 + 0.869 * s,
            ])
        }
        EffectKind::Saturate => {
            let s = p(0).max(0.0);
            rgb([
                0.213 + 0.787 * s,
                0.715 - 0.715 * s,
                0.072 - 0.072 * s, //
                0.213 - 0.213 * s,
                0.715 + 0.285 * s,
                0.072 - 0.072 * s, //
                0.213 - 0.213 * s,
                0.715 - 0.715 * s,
                0.072 + 0.928 * s,
            ])
        }
        EffectKind::HueRotate => {
            let (sin, cos) = p(0).to_radians().sin_cos();
            rgb([
                0.213 + cos * 0.787 - sin * 0.213,
                0.715 - cos * 0.715 - sin * 0.715,
                0.072 - cos * 0.072 + sin * 0.928,
                0.213 - cos * 0.213 + sin * 0.143,
                0.715 + cos * 0.285 + sin * 0.140,
                0.072 - cos * 0.072 - sin * 0.283,
                0.213 - cos * 0.213 - sin * 0.787,
                0.715 - cos * 0.715 + sin * 0.715,
                0.072 + cos * 0.928 + sin * 0.072,
            ])
        }
        EffectKind::Invert => {
            let a = p(0).clamp(0.0, 1.0);
            linear(1.0 - 2.0 * a, a)
        }
        EffectKind::Brightness => linear(p(0).max(0.0), 0.0),
        EffectKind::Contrast => {
            let a = p(0).max(0.0);
            linear(a, 0.5 - 0.5 * a)
        }
        EffectKind::Blur | EffectKind::Mosaic | EffectKind::Shader | EffectKind::Mesh | EffectKind::Shatter => {
            return None;
        }
    })
}

/// `first` を掛けてから `then` を掛けるのと同じ行列。
pub fn compose(then: &ColorMatrix, first: &ColorMatrix) -> ColorMatrix {
    let mut out = [0.0f32; 20];
    for r in 0..4 {
        for c in 0..5 {
            let mut v = 0.0;
            for k in 0..4 {
                v += then[r * 5 + k] * first[k * 5 + c];
            }
            if c == 4 {
                v += then[r * 5 + 4];
            }
            out[r * 5 + c] = v;
        }
    }
    out
}

/// ガウスぼかしが外へ広がる幅 (標準偏差の何倍まで読むか)。
pub const BLUR_EXTENT: f64 = 3.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &ColorMatrix, c: [f32; 4]) -> [f32; 4] {
        let mut out = [0.0; 4];
        for (r, o) in out.iter_mut().enumerate() {
            *o = m[r * 5] * c[0]
                + m[r * 5 + 1] * c[1]
                + m[r * 5 + 2] * c[2]
                + m[r * 5 + 3] * c[3]
                + m[r * 5 + 4];
        }
        out
    }

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    #[test]
    fn neutral_amounts_are_the_identity() {
        let c = [0.2, 0.5, 0.9, 1.0];
        for (kind, amount) in [
            (EffectKind::Grayscale, 0.0),
            (EffectKind::Sepia, 0.0),
            (EffectKind::Saturate, 1.0),
            (EffectKind::HueRotate, 0.0),
            (EffectKind::Invert, 0.0),
            (EffectKind::Brightness, 1.0),
            (EffectKind::Contrast, 1.0),
        ] {
            let m = color_matrix(kind, &[amount]).unwrap();
            assert!(close(apply(&m, c), c), "{kind:?}");
        }
    }

    #[test]
    fn grayscale_makes_channels_equal_and_invert_flips() {
        let m = color_matrix(EffectKind::Grayscale, &[1.0]).unwrap();
        let g = apply(&m, [1.0, 0.0, 0.0, 1.0]);
        assert!((g[0] - g[1]).abs() < 1e-6 && (g[1] - g[2]).abs() < 1e-6);
        let m = color_matrix(EffectKind::Invert, &[1.0]).unwrap();
        assert!(close(
            apply(&m, [0.25, 0.5, 1.0, 1.0]),
            [0.75, 0.5, 0.0, 1.0]
        ));
    }

    #[test]
    fn compose_applies_first_then_second() {
        let invert = color_matrix(EffectKind::Invert, &[1.0]).unwrap();
        let half = color_matrix(EffectKind::Brightness, &[0.5]).unwrap();
        let m = compose(&half, &invert);
        assert!(close(apply(&m, [0.2, 0.4, 0.6, 1.0]), [0.4, 0.3, 0.2, 1.0]));
    }
}
