//! canvas の図形 (`FigureRaster`) を RGBA の絵にする (ABI 18。`docs/media-object-model.md` の「図形」)。
//!
//! パスの組み方 (単位・角の丸め・円弧) は core (`biwa_player_core::figure`) が決め、ここは決まった px のパスを
//! tiny-skia で塗り、線を引くだけである。結果は画像と同じく乗算済みでない sRGB の値の RGBA。
//! Web の `engine/nodejs/src/engine/canvas/figure.ts` は同じパスを Canvas 2D で描く (線の端・角・miter の規則は同じ)。

use biwa_player_core::figure::{FigureRaster, FillRule, LineCap, LineJoin};
use biwa_player_core::geometry::Color;
use biwa_player_core::image::DecodedImage;
use tiny_skia::{FillRule as SkFill, LineCap as SkCap, LineJoin as SkJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// 図形を描いた絵。パスが空なら透明な絵。
pub fn rasterize(raster: &FigureRaster) -> DecodedImage {
    let (w, h) = (raster.width.max(1), raster.height.max(1));
    let Some(mut pixmap) = Pixmap::new(w, h) else {
        return DecodedImage { width: w, height: h, rgba: vec![0; (w * h * 4) as usize] };
    };
    if let Some(path) = build_path(&raster.path) {
        if let Some((color, rule)) = raster.fill {
            let rule = match rule {
                FillRule::NonZero => SkFill::Winding,
                FillRule::EvenOdd => SkFill::EvenOdd,
            };
            pixmap.fill_path(&path, &paint(color), rule, Transform::identity(), None);
        }
        if let Some(s) = raster.stroke
            && s.width > 0.0
        {
            let stroke = Stroke {
                width: s.width,
                miter_limit: s.miter_limit.max(1.0),
                line_cap: match s.cap {
                    LineCap::Butt => SkCap::Butt,
                    LineCap::Round => SkCap::Round,
                    LineCap::Square => SkCap::Square,
                },
                line_join: match s.join {
                    LineJoin::Miter => SkJoin::Miter,
                    LineJoin::Round => SkJoin::Round,
                    LineJoin::Bevel => SkJoin::Bevel,
                },
                dash: None,
            };
            pixmap.stroke_path(&path, &paint(s.color), &stroke, Transform::identity(), None);
        }
    }
    // 乗算済みアルファを外す (画像のテクスチャは乗算済みでない値で持つ)。
    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    DecodedImage { width: w, height: h, rgba }
}

fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(color.r, color.g, color.b, color.a);
    p.anti_alias = true;
    p
}

/// `FigureRaster::path` (命令の番号と点の列) を tiny-skia のパスにする。
fn build_path(cmds: &[f32]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let mut i = 0;
    let at = |i: usize| cmds.get(i).copied().unwrap_or(0.0);
    while i < cmds.len() {
        match at(i) as u32 {
            0 => {
                pb.move_to(at(i + 1), at(i + 2));
                i += 3;
            }
            1 => {
                pb.line_to(at(i + 1), at(i + 2));
                i += 3;
            }
            2 => {
                pb.quad_to(at(i + 1), at(i + 2), at(i + 3), at(i + 4));
                i += 5;
            }
            3 => {
                pb.cubic_to(at(i + 1), at(i + 2), at(i + 3), at(i + 4), at(i + 5), at(i + 6));
                i += 7;
            }
            4 => {
                pb.close();
                i += 1;
            }
            _ => return None,
        }
    }
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use biwa_player_core::figure::RasterStroke;
    use biwa_player_core::image::ImageHandle;

    fn square(path_size: f32, size: u32) -> FigureRaster {
        let (a, b) = (2.0, path_size - 2.0);
        FigureRaster {
            image: ImageHandle(1),
            key: 0,
            width: size,
            height: size,
            path: vec![0.0, a, a, 1.0, b, a, 1.0, b, b, 1.0, a, b, 4.0],
            fill: Some((Color::rgba(255, 0, 0, 255), FillRule::NonZero)),
            stroke: None,
        }
    }

    fn pixel(img: &DecodedImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2], img.rgba[i + 3]]
    }

    #[test]
    fn fills_inside_and_leaves_outside_transparent() {
        let img = rasterize(&square(20.0, 20));
        assert_eq!(pixel(&img, 10, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(&img, 0, 0)[3], 0);
    }

    #[test]
    fn strokes_are_centered_on_the_path_and_keep_straight_colors() {
        let mut r = square(20.0, 20);
        r.fill = None;
        r.stroke = Some(RasterStroke { color: Color::rgba(0, 0, 255, 128), width: 2.0, cap: LineCap::Butt, join: LineJoin::Miter, miter_limit: 4.0 });
        let img = rasterize(&r);
        // 辺 (x = 2) の上は線、内側は空。
        let on = pixel(&img, 2, 10);
        assert_eq!(on[2], 255, "the color is not premultiplied: {on:?}");
        assert!(on[3] > 100, "{on:?}");
        assert_eq!(pixel(&img, 10, 10)[3], 0);
    }

    #[test]
    fn even_odd_leaves_holes() {
        let mut r = square(20.0, 20);
        // 内側にもう 1 つの四角。
        r.path.extend([0.0, 6.0, 6.0, 1.0, 14.0, 6.0, 1.0, 14.0, 14.0, 1.0, 6.0, 14.0, 4.0]);
        r.fill = Some((Color::rgba(255, 0, 0, 255), FillRule::EvenOdd));
        assert_eq!(rasterize(&r).rgba[((10 * 20 + 10) * 4 + 3) as usize], 0);
        r.fill = Some((Color::rgba(255, 0, 0, 255), FillRule::NonZero));
        assert_eq!(rasterize(&r).rgba[((10 * 20 + 10) * 4 + 3) as usize], 255);
    }
}
