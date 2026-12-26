//! 破片の効果 (`Effect::Shatter`) の形を三角形に分ける (ABI 15。`docs/media-object-model.md`)。
//!
//! 分けるのは効果を作るときに 1 度だけで、結果は頂点の列 (三角形ごとに 3 つ) になる。頂点は
//! (静止した位置 u, v、破片の中心 cx, cy、破片の番号) で、どれも物体の中の座標 (中央 0・端 ±50・v は上が正)。
//! 動かすのは描画の頂点 shader (`shader::ProgramKind::Shard`) の仕事。
//! Web の `engine/nodejs/src/engine/canvas/shards.ts` は同じ規則で同じ頂点を作る (片方を変えたらもう片方も)。

use crate::expr::hash;

/// 1 頂点の数の数 (u, v, cx, cy, 番号)。
pub const VERTEX_FLOATS: usize = 5;

/// 破片の形 (`sys_canvas_effect_shatter_create` の kind)。
#[derive(Debug, Clone, PartialEq)]
pub enum ShardPattern {
    /// `cols` × `rows` の長方形。
    Grid { cols: u32, rows: u32 },
    /// `cols` × `rows` の長方形を、それぞれ 2 つの三角形にしたもの。
    Triangles { cols: u32, rows: u32 },
    /// `count` 個の点 (種 `seed`) のボロノイ分割。
    Voronoi { count: u32, seed: f64 },
    /// 決めた多角形 (凸でなくてよい)。
    Custom(Vec<Vec<(f64, f64)>>),
}

/// 格子の数の上限 (頂点が多くなりすぎないように)。
const MAX_CELLS: u32 = 64;
/// ボロノイの点の数の上限。
const MAX_SITES: u32 = 512;

impl ShardPattern {
    /// 番号から作る。決めた多角形は空で作り、`add_point` で頂点を足す。
    pub fn from_raw(kind: i32, a: u32, b: u32, seed: f64) -> Option<Self> {
        Some(match kind {
            0 => Self::Grid { cols: a.clamp(1, MAX_CELLS), rows: b.clamp(1, MAX_CELLS) },
            1 => Self::Triangles { cols: a.clamp(1, MAX_CELLS), rows: b.clamp(1, MAX_CELLS) },
            2 => Self::Voronoi { count: a.clamp(1, MAX_SITES), seed },
            3 => Self::Custom(Vec::new()),
            _ => return None,
        })
    }

    /// 決めた多角形 `polygon` に頂点を足す (それ以外の形では何もしない)。
    pub fn add_point(&mut self, polygon: usize, x: f64, y: f64) {
        if let Self::Custom(polygons) = self {
            if polygons.len() <= polygon {
                polygons.resize(polygon + 1, Vec::new());
            }
            polygons[polygon].push((x, y));
        }
    }

    /// 三角形の頂点の列にする。
    pub fn triangulate(&self) -> Vec<f32> {
        let mut out = Vec::new();
        let mut index = 0u32;
        let push_polygon = |out: &mut Vec<f32>, polygon: &[(f64, f64)], index: &mut u32| {
            let triangles = triangulate_polygon(polygon);
            if triangles.is_empty() {
                return;
            }
            let (cx, cy) = centroid(polygon);
            for (x, y) in triangles {
                out.extend([x as f32, y as f32, cx as f32, cy as f32, *index as f32]);
            }
            *index += 1;
        };
        match self {
            Self::Grid { cols, rows } | Self::Triangles { cols, rows } => {
                let (cols, rows) = (*cols, *rows);
                for r in 0..rows {
                    for c in 0..cols {
                        let x0 = -50.0 + 100.0 * f64::from(c) / f64::from(cols);
                        let x1 = -50.0 + 100.0 * f64::from(c + 1) / f64::from(cols);
                        let y0 = 50.0 - 100.0 * f64::from(r) / f64::from(rows);
                        let y1 = 50.0 - 100.0 * f64::from(r + 1) / f64::from(rows);
                        if matches!(self, Self::Grid { .. }) {
                            push_polygon(&mut out, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], &mut index);
                        } else if (r + c) % 2 == 0 {
                            push_polygon(&mut out, &[(x0, y0), (x1, y0), (x0, y1)], &mut index);
                            push_polygon(&mut out, &[(x1, y0), (x1, y1), (x0, y1)], &mut index);
                        } else {
                            push_polygon(&mut out, &[(x0, y0), (x1, y0), (x1, y1)], &mut index);
                            push_polygon(&mut out, &[(x0, y0), (x1, y1), (x0, y1)], &mut index);
                        }
                    }
                }
            }
            Self::Voronoi { count, seed } => {
                let sites: Vec<(f64, f64)> = (0..*count)
                    .map(|i| {
                        let i = f64::from(i);
                        (hash(i, 1.0, *seed) * 100.0 - 50.0, hash(i, 2.0, *seed) * 100.0 - 50.0)
                    })
                    .collect();
                for (i, &p) in sites.iter().enumerate() {
                    let mut cell = vec![(-50.0, -50.0), (50.0, -50.0), (50.0, 50.0), (-50.0, 50.0)];
                    for (j, &q) in sites.iter().enumerate() {
                        if i == j || (p.0 - q.0).abs() + (p.1 - q.1).abs() < 1e-9 {
                            continue;
                        }
                        cell = clip_half_plane(&cell, p, q);
                        if cell.is_empty() {
                            break;
                        }
                    }
                    push_polygon(&mut out, &cell, &mut index);
                }
            }
            Self::Custom(polygons) => {
                for polygon in polygons {
                    push_polygon(&mut out, polygon, &mut index);
                }
            }
        }
        out
    }
}

/// 点 `p` の側に残す (p と q の垂直二等分線で切る。Sutherland–Hodgman)。
fn clip_half_plane(polygon: &[(f64, f64)], p: (f64, f64), q: (f64, f64)) -> Vec<(f64, f64)> {
    let (nx, ny) = (q.0 - p.0, q.1 - p.1);
    let (mx, my) = ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
    let side = |a: (f64, f64)| (a.0 - mx) * nx + (a.1 - my) * ny;
    let mut out = Vec::new();
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let (sa, sb) = (side(a), side(b));
        if sa <= 0.0 {
            out.push(a);
        }
        if (sa < 0.0 && sb > 0.0) || (sa > 0.0 && sb < 0.0) {
            let t = sa / (sa - sb);
            out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    out
}

/// 符号付きの面積 (反時計回りが正)。
fn signed_area(polygon: &[(f64, f64)]) -> f64 {
    let mut area = 0.0;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        area += a.0 * b.1 - b.0 * a.1;
    }
    area / 2.0
}

/// 面積の重心 (面積が 0 なら頂点の平均)。
fn centroid(polygon: &[(f64, f64)]) -> (f64, f64) {
    let area = signed_area(polygon);
    if area.abs() < 1e-12 {
        let n = polygon.len().max(1) as f64;
        let (sx, sy) = polygon.iter().fold((0.0, 0.0), |(x, y), p| (x + p.0, y + p.1));
        return (sx / n, sy / n);
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let cross = a.0 * b.1 - b.0 * a.1;
        cx += (a.0 + b.0) * cross;
        cy += (a.1 + b.1) * cross;
    }
    (cx / (6.0 * area), cy / (6.0 * area))
}

/// 多角形を三角形の頂点の列 (3 つずつ) にする (耳切り)。向きはどちらでもよい。
fn triangulate_polygon(polygon: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if polygon.len() < 3 {
        return Vec::new();
    }
    let ccw = signed_area(polygon) >= 0.0;
    let mut rest: Vec<(f64, f64)> = polygon.to_vec();
    let mut out = Vec::new();
    let cross = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let mut guard = 0;
    while rest.len() > 3 && guard < polygon.len() * polygon.len() {
        guard += 1;
        let n = rest.len();
        let mut clipped = false;
        for i in 0..n {
            let (a, b, c) = (rest[(i + n - 1) % n], rest[i], rest[(i + 1) % n]);
            let turn = cross(a, b, c);
            let convex = if ccw { turn > 0.0 } else { turn < 0.0 };
            if !convex {
                continue;
            }
            let inside = rest.iter().enumerate().any(|(k, &p)| {
                if k == i || k == (i + n - 1) % n || k == (i + 1) % n {
                    return false;
                }
                let (d1, d2, d3) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
                if ccw { d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0 } else { d1 <= 0.0 && d2 <= 0.0 && d3 <= 0.0 }
            });
            if inside {
                continue;
            }
            out.extend([a, b, c]);
            rest.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if rest.len() == 3 {
        out.extend(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area_of(vertices: &[f32]) -> f64 {
        vertices
            .chunks(VERTEX_FLOATS * 3)
            .map(|t| {
                let p = |k: usize| (f64::from(t[k * VERTEX_FLOATS]), f64::from(t[k * VERTEX_FLOATS + 1]));
                signed_area(&[p(0), p(1), p(2)]).abs()
            })
            .sum()
    }

    #[test]
    fn patterns_cover_the_whole_object() {
        for pattern in [
            ShardPattern::Grid { cols: 3, rows: 2 },
            ShardPattern::Triangles { cols: 2, rows: 2 },
            ShardPattern::Voronoi { count: 20, seed: 7.0 },
        ] {
            let v = pattern.triangulate();
            assert!((area_of(&v) - 10_000.0).abs() < 1e-3, "{pattern:?} covers {}", area_of(&v));
        }
    }

    #[test]
    fn shards_are_numbered_with_their_centers() {
        let v = ShardPattern::Grid { cols: 2, rows: 1 }.triangulate();
        // 2 つの長方形 = 4 つの三角形。2 つ目の長方形の中心は (25, 0)、番号は 1。
        assert_eq!(v.len(), 4 * 3 * VERTEX_FLOATS);
        let last = &v[v.len() - VERTEX_FLOATS..];
        assert_eq!((last[2], last[3], last[4]), (25.0, 0.0, 1.0));
    }

    #[test]
    fn concave_polygons_are_ear_clipped() {
        let mut p = ShardPattern::Custom(Vec::new());
        // L の字 (面積 3)。
        for (x, y) in [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (1.0, 1.0), (1.0, 2.0), (0.0, 2.0)] {
            p.add_point(0, x, y);
        }
        let v = p.triangulate();
        assert!((area_of(&v) - 3.0).abs() < 1e-9);
    }
}
