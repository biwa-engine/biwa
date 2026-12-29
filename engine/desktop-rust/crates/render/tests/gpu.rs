//! 実際の GPU のパイプラインで canvas を描き、画素を確かめる (`Renderer::headless`)。
//!
//! core の `Canvas` で場面を組み、その描画の指示を描く。GPU (ソフトウェアの実装、Mesa の lavapipe など) が無い環境では
//! 何も確かめずに通る (CI に GPU が無くても落ちないように)。色は sRGB の値 (0〜255) で比べる。

use biwa_player_core::canvas::{Canvas, Fit, MaskKind, Param, UNIT_H, UNIT_W, UNIT_X, UNIT_Y};
use biwa_player_core::draw::{Blend, DrawList, TransitionKind};
use biwa_player_core::effect::EffectKind;
use biwa_player_core::expr::{Expr, Op};
use biwa_player_core::geometry::{Color, Rect};
use biwa_player_core::text::{GlyphImage, GlyphKey, GlyphRasterizer, ParagraphStyle, ShapedText, TextShaper, TextSpan};
use biwa_player_render::Renderer;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, PoisonError};

const W: u32 = 100;
const H: u32 = 100;
const CANVAS: u32 = 1;

/// 文字を描かない整形器 (この場面に文字は無い)。
struct NoText;

impl TextShaper for NoText {
    fn shape(&mut self, _spans: &[TextSpan], _paragraph: ParagraphStyle) -> ShapedText {
        ShapedText::default()
    }
}

struct NoGlyphs;

impl GlyphRasterizer for NoGlyphs {
    fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
        None
    }
}

/// GPU のテストを 1 つずつにする鍵。Windows の CI (WARP) は、いくつもの装置を同時に使うとアクセス違反で落ちる。
static GPU: Mutex<()> = Mutex::new(());

/// 描画器と、それを使う間 GPU を独り占めする鍵。`Renderer` として使える。
struct Gpu {
    renderer: Renderer,
    _lock: MutexGuard<'static, ()>,
}

impl Deref for Gpu {
    type Target = Renderer;

    fn deref(&self) -> &Renderer {
        &self.renderer
    }
}

impl DerefMut for Gpu {
    fn deref_mut(&mut self) -> &mut Renderer {
        &mut self.renderer
    }
}

/// GPU が無ければ `None` (テストは何もせずに通る)。
fn renderer() -> Option<Gpu> {
    // 前のテストが落ちて鍵が毒されていても、GPU は使える。
    let lock = GPU.lock().unwrap_or_else(PoisonError::into_inner);
    match Renderer::headless(W, H) {
        Ok(renderer) => Some(Gpu { renderer, _lock: lock }),
        Err(e) => {
            eprintln!("skipping GPU test: {e}");
            None
        }
    }
}

/// canvas を描いて画素を返す。背景は黒。
fn draw(renderer: &mut Renderer, canvas: &mut Canvas, now: f64) -> Vec<u8> {
    let area = Rect::new(0.0, 0.0, W as f32, H as f32);
    let mut items = Vec::new();
    canvas.begin_frame();
    canvas.draw(CANVAS, area, now, &mut NoText, &mut items);
    if std::env::var("GPU_DEBUG").is_ok() {
        eprintln!("{items:#?}");
    }
    let data = canvas.take_frame_data();
    let list = DrawList {
        clear: Color::BLACK,
        items,
        shaders: data.shaders,
        uniforms: data.uniforms,
        geometries: data.geometries,
        figures: data.figures,
    };
    renderer
        .render_offscreen(&list, &mut NoGlyphs, area)
        .expect("render")
}

fn pixel(frame: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]
}

fn assert_near(actual: [u8; 4], expected: [u8; 3], tolerance: i32) {
    for c in 0..3 {
        assert!(
            (i32::from(actual[c]) - i32::from(expected[c])).abs() <= tolerance,
            "pixel {actual:?} is not near {expected:?}"
        );
    }
}

/// x, y, w, h, alpha, theta (canvas の単位。canvas は 100 x 100 px なので 1 単位が 1 px)。
fn place(x: f64, y: f64, w: f64, h: f64, alpha: f64) -> [f64; 6] {
    [x, y, w, h, alpha, 0.0]
}

#[test]
fn blending_happens_on_srgb_values() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 半透明の白を黒の上に: sRGB の値で混ぜるので 128 前後 (線形で混ぜると 188 前後になる)。
    c.create_color(
        1,
        CANVAS,
        None,
        Color::WHITE,
        0,
        place(0.0, 0.0, 100.0, 100.0, 128.0),
        0,
    )
    .unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert_near(pixel(&frame, 50, 50), [128, 128, 128], 3);
}

#[test]
fn translucent_groups_do_not_show_overlaps_twice() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_group(1, CANVAS, None, 0, place(0.0, 0.0, -1.0, -1.0, 128.0), 0)
        .unwrap();
    // 重なった 2 枚の白 (x 0..60 と 40..100)。
    c.create_color(
        2,
        CANVAS,
        Some(1),
        Color::WHITE,
        0,
        place(-20.0, 0.0, 60.0, 40.0, 255.0),
        0,
    )
    .unwrap();
    c.create_color(
        3,
        CANVAS,
        Some(1),
        Color::WHITE,
        0,
        place(20.0, 0.0, 60.0, 40.0, 255.0),
        0,
    )
    .unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    let single = pixel(&frame, 10, 50);
    let overlap = pixel(&frame, 50, 50);
    assert_near(single, [128, 128, 128], 3);
    assert_near(overlap, [single[0], single[1], single[2]], 2);
}

#[test]
fn grayscale_and_invert_follow_css() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(
        1,
        CANVAS,
        None,
        Color::rgba(255, 0, 0, 255),
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_effect(10, 1, EffectKind::Grayscale, [1.0, 0.0, 0.0, 0.0])
        .unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    // 0.2126 × 255 ≈ 54。
    assert_near(pixel(&frame, 50, 50), [54, 54, 54], 3);
    c.create_effect(11, 1, EffectKind::Invert, [1.0, 0.0, 0.0, 0.0])
        .unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert_near(pixel(&frame, 50, 50), [201, 201, 201], 3);
}

#[test]
fn blur_spreads_outside_the_object() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 中央の 20 x 20 の白。
    c.create_color(
        1,
        CANVAS,
        None,
        Color::WHITE,
        0,
        place(0.0, 0.0, 20.0, 20.0, 255.0),
        0,
    )
    .unwrap();
    let sharp = draw(&mut r, &mut c, 0.0);
    assert_eq!(
        pixel(&sharp, 50, 63)[0],
        0,
        "outside the square is black before blurring"
    );
    c.create_effect(10, 1, EffectKind::Blur, [3.0, 3.0, 0.0, 0.0])
        .unwrap();
    let blurred = draw(&mut r, &mut c, 0.0);
    let just_outside = pixel(&blurred, 50, 63)[0];
    assert!(just_outside > 10, "blur did not spread: {just_outside}");
    assert!(pixel(&blurred, 50, 50)[0] > 200, "the center stays bright");
}

#[test]
fn mosaic_makes_blocks() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 黒 (x 0..60) と白 (x 60..100) の境目を、幅 20 のブロックで包む。
    c.create_group(2, CANVAS, None, 0, place(0.0, 0.0, 100.0, 100.0, 255.0), 0)
        .unwrap();
    c.create_color(
        3,
        CANVAS,
        Some(2),
        Color::BLACK,
        0,
        place(-20.0, 0.0, 60.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_color(
        4,
        CANVAS,
        Some(2),
        Color::WHITE,
        0,
        place(30.0, 0.0, 40.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_effect(10, 2, EffectKind::Mosaic, [20.0, 20.0, 0.0, 0.0])
        .unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    // 格子は軸 (中央 x = 50) に揃うので、x 50..70 は境目 (60) をまたぐ 1 つのブロックで、全部同じ色。
    let left = pixel(&frame, 52, 50);
    let right = pixel(&frame, 68, 50);
    assert_eq!(left, right, "one block has one color");
    // 隣のブロック (x 30..50) は黒だけ。
    assert_eq!(pixel(&frame, 35, 50)[0], 0);
}

#[test]
fn wipe_masks_show_the_left_part_first() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(
        1,
        CANVAS,
        None,
        Color::WHITE,
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_mask(
        20,
        1,
        None,
        None,
        MaskKind::Wipe,
        false,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        UNIT_X | UNIT_Y | UNIT_W | UNIT_H,
        Fit::Exact,
    )
    .unwrap();
    c.set_param(20, Param::MaskProgress as i32, 0.5).unwrap();
    c.set_param(20, Param::MaskVague as i32, 0.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert!(pixel(&frame, 10, 50)[0] > 240, "left is shown");
    assert!(pixel(&frame, 90, 50)[0] < 15, "right is hidden");
}

#[test]
fn difference_reads_the_backdrop() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(
        1,
        CANVAS,
        None,
        Color::rgba(255, 0, 0, 255),
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_color(
        2,
        CANVAS,
        None,
        Color::WHITE,
        1,
        place(0.0, 0.0, 50.0, 50.0, 255.0),
        0,
    )
    .unwrap();
    c.set_blend(2, Blend::Difference).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    // |赤 - 白| = シアン。外は赤のまま。
    assert_near(pixel(&frame, 50, 50), [0, 255, 255], 3);
    assert_near(pixel(&frame, 5, 5), [255, 0, 0], 3);
}

#[test]
fn group_transitions_crossfade_the_contents() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_group(1, CANVAS, None, 0, place(0.0, 0.0, -1.0, -1.0, 255.0), 0)
        .unwrap();
    c.create_color(
        2,
        CANVAS,
        Some(1),
        Color::BLACK,
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.freeze_group(1).unwrap();
    c.remove(2, 0, 0.0).unwrap();
    c.update(0.0);
    c.create_color(
        3,
        CANVAS,
        Some(1),
        Color::WHITE,
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.add_group_transition(1, TransitionKind::Crossfade, None, 0.0, 1000)
        .unwrap();
    c.start(true, 0.0);
    let frame = draw(&mut r, &mut c, 500.0);
    assert_near(pixel(&frame, 50, 50), [128, 128, 128], 4);
}

#[test]
fn animated_effect_parameters_are_drawn() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(
        1,
        CANVAS,
        None,
        Color::rgba(200, 100, 50, 255),
        0,
        place(0.0, 0.0, 100.0, 100.0, 255.0),
        0,
    )
    .unwrap();
    c.create_effect(10, 1, EffectKind::Brightness, [1.0, 0.0, 0.0, 0.0])
        .unwrap();
    // 明るさを 1 から 0 へ 1000 ms で。
    let to_zero = Expr::new(vec![Op::From, Op::Const(0.0), Op::Progress, Op::Mix]).unwrap();
    c.attach(1, 10, 0, 0, to_zero, 0, 1000, 0).unwrap();
    c.start(false, 0.0);
    c.update(500.0);
    let frame = draw(&mut r, &mut c, 500.0);
    assert_near(pixel(&frame, 50, 50), [100, 50, 25], 3);
}

/// 色の式: 成分ごとに `channel(sample(at))` を積んで Pack4。
fn color_of(at_x: &[Op], at_y: &[Op], channel: impl Fn(u8) -> Vec<Op>) -> Vec<Op> {
    let mut ops = Vec::new();
    for ch in 0..4u8 {
        let mut sample = at_x.to_vec();
        sample.extend_from_slice(at_y);
        sample.push(Op::Sample(ch));
        let mut c = channel(ch);
        // `channel` の中の Op::Sample(9) を、今の成分の読み取りに置き換える。
        let mut out = Vec::new();
        for op in c.drain(..) {
            if op == Op::Sample(9) {
                out.extend(sample.iter().copied());
            } else {
                out.push(op);
            }
        }
        ops.extend(out);
    }
    ops.push(Op::Pack(4));
    ops
}

#[test]
fn pixel_expressions_invert_colors() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(1, CANVAS, None, Color::rgba(255, 64, 0, 255), 0, place(0.0, 0.0, 100.0, 100.0, 255.0), 0)
        .unwrap();
    // 色は 1 - 元の色、不透明度はそのまま。
    let ops = color_of(&[Op::U], &[Op::V], |ch| {
        if ch == 3 { vec![Op::Sample(9)] } else { vec![Op::Const(1.0), Op::Sample(9), Op::Sub] }
    });
    let program = biwa_player_core::shader::PixelProgram::build(ops).unwrap();
    c.create_shader_effect(10, 1, program, 0.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert_near(pixel(&frame, 50, 50), [0, 191, 255], 3);
}

#[test]
fn pixel_expressions_read_other_places_and_use_params() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 左半分が白、右半分が透明の物体 (100 x 100)。
    c.create_group(1, CANVAS, None, 0, place(0.0, 0.0, 100.0, 100.0, 255.0), 0).unwrap();
    c.create_color(2, CANVAS, Some(1), Color::WHITE, 0, place(-25.0, 0.0, 50.0, 100.0, 255.0), 0).unwrap();
    // sample(u - param0, v): param0 だけ右へずらして見せる。
    let ops = color_of(&[Op::U, Op::Param(0), Op::Sub], &[Op::V], |_| vec![Op::Sample(9)]);
    let program = biwa_player_core::shader::PixelProgram::build(ops).unwrap();
    c.create_shader_effect(10, 1, program, 0.0).unwrap();
    c.set_param(10, 0, 30.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    // 白は x 0..50 から 30..80 へ動く。
    assert!(pixel(&frame, 10, 50)[0] < 10, "left edge is now empty");
    assert!(pixel(&frame, 70, 50)[0] > 240, "white moved right");
    assert!(pixel(&frame, 90, 50)[0] < 10, "far right stays empty");
}

fn white_left_half(c: &mut Canvas) {
    c.create_group(1, CANVAS, None, 0, place(0.0, 0.0, 100.0, 100.0, 255.0), 0).unwrap();
    c.create_color(2, CANVAS, Some(1), Color::WHITE, 0, place(-25.0, 0.0, 50.0, 100.0, 255.0), 0).unwrap();
}

#[test]
fn meshes_move_their_vertices() {
    use biwa_player_core::shader::{PixelProgram, ProgramKind};
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    white_left_half(&mut c);
    // 頂点を右へ 30 ずらす (x = u + 30, y = v)。
    let ops = vec![Op::U, Op::Const(30.0), Op::Add, Op::V, Op::Pack(2)];
    let program = PixelProgram::build_kind(ops, ProgramKind::Mesh).unwrap();
    if let Err(e) = naga::front::wgsl::parse_str(&program.wgsl) {
        panic!("{}", e.emit_to_string(&program.wgsl));
    }
    c.create_mesh_effect(10, 1, program, 0, 0, (0.0, 0.0), 0.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert!(pixel(&frame, 10, 50)[0] < 10, "left edge is now empty");
    assert!(pixel(&frame, 70, 50)[0] > 240, "white moved right");
}

#[test]
fn shards_move_one_by_one() {
    use biwa_player_core::shader::{PixelProgram, ProgramKind};
    use biwa_player_core::shards::ShardPattern;
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    c.create_color(1, CANVAS, None, Color::WHITE, 0, place(0.0, 0.0, 100.0, 100.0, 255.0), 0).unwrap();
    // 2 つの破片 (左右)。右の破片 (番号 1) だけ透明にし、左の破片は上へ 20 ずらす。
    let ops = vec![
        Op::Const(0.0),
        Op::Const(20.0),
        Op::Const(1.0),
        Op::Index,
        Op::Sub,
        Op::Mul,
        Op::Const(0.0),
        Op::Const(1.0),
        Op::Const(1.0),
        Op::Index,
        Op::Sub,
        Op::Pack(5),
    ];
    let program = PixelProgram::build_kind(ops, ProgramKind::Shard).unwrap();
    if let Err(e) = naga::front::wgsl::parse_str(&program.wgsl) {
        panic!("{}", e.emit_to_string(&program.wgsl));
    }
    c.create_shatter_effect(10, 1, program, ShardPattern::Grid { cols: 2, rows: 1 }, (0.0, 0.0), 0.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    assert!(pixel(&frame, 75, 50)[0] < 10, "the right shard is transparent");
    assert!(pixel(&frame, 25, 5)[0] > 240, "the left shard moved up");
    assert!(pixel(&frame, 25, 95)[0] < 10, "below the moved left shard is empty");
}

#[test]
fn particles_are_born_one_by_one() {
    use biwa_player_core::shader::{PixelProgram, ProgramKind};
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 粒の元: 描かない白い面。
    c.create_color(7, CANVAS, None, Color::WHITE, 0, place(0.0, 0.0, 10.0, 10.0, 255.0), 0).unwrap();
    c.set_reference(7, true).unwrap();
    // 粒は番号 × 30 だけ右 (x = index × 30 - 30)、高さ 10。1000 ms ごとに生まれる。
    let ops = vec![
        Op::Index,
        Op::Const(30.0),
        Op::Mul,
        Op::Const(30.0),
        Op::Sub,
        Op::Const(0.0),
        Op::Const(1.0),
        Op::Const(0.0),
        Op::Const(1.0),
        // 色に掛けるもの (1, 1, 1, 1) とぼかし (0)。
        Op::Const(1.0),
        Op::Const(1.0),
        Op::Const(1.0),
        Op::Const(1.0),
        Op::Const(0.0),
        Op::Pack(10),
    ];
    let program = PixelProgram::build_kind(ops, ProgramKind::Particle).unwrap();
    assert!(naga::front::wgsl::parse_str(&program.wgsl).is_ok(), "{}", program.wgsl);
    c.create_particles(20, CANVAS, None, 7, 0, 0.0, 0.0, 0, program, (1000.0, 10_000.0, -1.0), 10.0, 0.0)
        .unwrap();
    // 500 ms: 番号 0 (x = -30) だけ。
    let frame = draw(&mut r, &mut c, 500.0);
    assert!(pixel(&frame, 20, 50)[0] > 240, "particle 0 is born");
    assert!(pixel(&frame, 50, 50)[0] < 10, "particle 1 is not born yet (and the reference source is not drawn)");
    // 1500 ms: 番号 1 (x = 0) も。
    let frame = draw(&mut r, &mut c, 1500.0);
    assert!(pixel(&frame, 50, 50)[0] > 240, "particle 1 is born");
}

/// 白の列の縦の長さ (画素の数)。
fn white_run(frame: &[u8], x: u32) -> u32 {
    (0..H).filter(|&y| pixel(frame, x, y)[0] > 128).count() as u32
}

#[test]
fn psi_draws_a_trapezoid_under_perspective() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 60 x 60 の白の面を縦の軸で 50 度回す。根の perspective (canvas の高さの 2 倍 = 200 px) で右端が奥へ行き、短く見える。
    c.create_color(1, CANVAS, None, Color::WHITE, 0, place(0.0, 0.0, 60.0, 60.0, 255.0), 0).unwrap();
    c.set_param(1, Param::Psi as i32, 50.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    let (left, right) = (white_run(&frame, 34), white_run(&frame, 66));
    assert!(left > right + 4, "left {left} should be taller than right {right}");
    // 幅は cos 50° ほど (約 39 px) に縮む: 端の外は黒。
    assert_near(pixel(&frame, 22, 50), [0, 0, 0], 3);
    assert_near(pixel(&frame, 50, 50), [255, 255, 255], 3);
}

#[test]
fn tilted_groups_flatten_their_contents_with_effects() {
    let Some(mut r) = renderer() else { return };
    let mut c = Canvas::default();
    // 効果 (テクスチャに描く) を持つグループを横の軸で回しても、テクスチャが射影で貼られる: 上端が手前で幅が広い。
    c.create_group(5, CANVAS, None, 0, place(0.0, 0.0, 60.0, 60.0, 255.0), 0).unwrap();
    c.create_color(1, CANVAS, Some(5), Color::WHITE, 0, place(0.0, 0.0, 60.0, 60.0, 255.0), 0).unwrap();
    c.create_effect(9, 5, EffectKind::Grayscale, [1.0, 0.0, 0.0, 0.0]).unwrap();
    c.set_param(5, Param::Phi as i32, 45.0).unwrap();
    let frame = draw(&mut r, &mut c, 0.0);
    let row = |y: u32| (0..W).filter(|&x| pixel(&frame, x, y)[0] > 128).count();
    let (top, bottom) = (row(36), row(62));
    assert!(top > bottom + 4, "top {top} should be wider than bottom {bottom}");
}
