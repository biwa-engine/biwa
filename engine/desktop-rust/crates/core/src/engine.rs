//! エンジン本体。メインスレッドで動き、ゲーム (vm) からの syscall を受けて状態を変え、
//! 1 フレームぶんの描画の指示 ([`DrawList`]) を組み立てる。
//!
//! ゲームを止める syscall (クリック待ち・sleep・演出待ち) は、エンジンが「まだ」と言っている間
//! 呼んだ側 (player) が返事を保留する。エンジンは返事の手段 (チャネル) を知らない。
//! 画像も同じで、エンジンは番号を振って読み込みを依頼するだけである ([`Engine::take_image_requests`])。
//!
//! 画面は UI の木 (`ui.rs`) をレイアウトして (`Layouter`)、木の順に描く。
//! 背景・画像・文字のほか、Canvas の中に canvas オブジェクトを、MessageArea の中に Message Window を描く。

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::canvas::{Canvas, ColorKey, Fit, MaskKind, NodeMaskMode, Placement, TextSpec};
use crate::figure::{FigureSpec, FigureStyle, Length, LengthUnit, PathCmd, Primitive};
use crate::video::VideoRequest;
use crate::draw::{Blend, DrawItem, DrawList, IDENTITY, RoundedMask, TransitionKind};
use crate::effect::EffectKind;
use crate::shader::{PixelProgram, ProgramKind};
use crate::shards::ShardPattern;
use crate::event::{self, CallValue, Event};
use crate::expr::{Expr, Op};
use crate::font::{FontStack, SharedFontStack};
use crate::geometry::{Color, Rect, Viewport};
use crate::image::{ImageHandle, ImageRequest, normalize_asset_path};
use crate::layout::{Align, Justify, LayoutBox, LayoutTree, Layouter, Overflow};
use crate::message::{Fragment, MessageContent, SizeUnit};
use crate::sound::{AudioCommand, Mixer, SoundHandle, SoundRequest};
use crate::syscall::{Syscall, UiId};
use crate::text::{
    DEFAULT_FONT_SIZE, LineHeight, ParagraphStyle, ShapedText, TextAlign, TextShaper, TextSpan,
    TextStyle,
};
use crate::ui::{Background, ElementKind, LayoutSlot, NodeView, ScrollAnchor, UiError, UiTree};

/// Message Window の文字の行の高さ (文字の大きさに対する倍率)。TypeScript 版の `line-height: 1.8` と揃える。

/// 止まる syscall の進み具合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStatus {
    /// もう終わった。すぐに返事をしてよい。
    Done,
    /// まだ。終わったら [`Engine::take_finished_call`] が true を返す。
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PendingCall {
    /// イベント待ち。`remaining` [ms] が尽きたら Timeout (None なら時間切れ無し)。
    WaitEvent { remaining: Option<f64>, mask: i32 },
}

/// 整形の結果の使い回し。中身と大きさが同じなら整形し直さない。
#[derive(Debug)]
struct ShapeCache {
    generation: u64,
    width: u32,
    scale: u32,
    align: TextAlign,
    line_height: LineHeight,
    shaped: ShapedText,
}

/// UI の文字の整形の結果の使い回し。文字と書式と大きさが同じなら整形し直さない
/// (UI の木のどこかが変わっても、その要素の文字が同じなら使い回す)。
#[derive(Debug)]
struct TextShapeCache {
    text: crate::layout::LayoutText,
    width: u32,
    scale: u32,
    shaped: ShapedText,
}

/// レイアウトの結果の使い回し。UI と画面の大きさが同じなら計算し直さない。
#[derive(Debug)]
struct LayoutCache {
    generation: u64,
    viewport: (u32, u32, u32),
    tree: LayoutTree,
    slots: Vec<LayoutSlot>,
    boxes: Vec<LayoutBox>,
}

#[derive(Debug, Default)]
pub struct Engine {
    ui: UiTree,
    contents: HashMap<UiId, MessageContent>,
    canvas: Canvas,
    /// エンジン時計 [ms]。`update` の差分を積む (ポーズ・早送りはここに集める)。
    now: f64,
    call: Option<PendingCall>,
    call_finished: bool,
    /// 終わった止まる syscall の返す値。
    call_result: CallValue,
    /// 溜めているイベント (scene の間だけ。上限 [`crate::event::QUEUE_LIMIT`])。
    queue: VecDeque<Event>,
    /// 文字送りの途中の MessageArea (終わったら Notify を出す)。
    revealing: BTreeSet<UiId>,
    /// sync 印の演出が進行中だったか (終わったら Notify を出す)。
    had_sync: bool,
    /// 押されたままのキーとボタン (フォーカスを失ったら Up を出す)。
    held_keys: BTreeSet<i32>,
    held_buttons: BTreeSet<i32>,
    /// 最後に描いたフレームの、すべての Element とその範囲 (論理ピクセル、描いた順。後ろほど手前で深い)。
    hits: Vec<(UiId, Rect)>,
    /// ボタンを押したときに当たった要素 (つかんだ要素)。押したまま動かしたイベントと、離したイベントはこれに対して出す。
    captured: Option<UiId>,
    /// ポインタの位置 (画面の論理ピクセル)。画面の外なら None。
    pointer_at: Option<(f32, f32)>,
    /// ポインタの下の一番手前の要素 (hover)。変わったら Hover イベントを出す。
    hover_target: Option<UiId>,
    /// 早送りモード (`Syscall::SetSkip`)。早送りの間は画面を出さず、読み込み中の画面 ([`Engine::loading_frame`]) を描く。
    skip: bool,
    /// Message Window の整形の使い回し (MessageArea ごと)。
    message_shapes: HashMap<UiId, ShapeCache>,
    /// UI の文字の整形の使い回し (Element ごと)。
    text_shapes: HashMap<UiId, TextShapeCache>,
    layout: Option<LayoutCache>,
    /// 最後に描いたときの [`UiTree::paint_generation`]。違えば描き直す。
    drawn_paint: u64,
    /// パス → 画像の番号。同じパスは 1 度だけ読む。
    images: HashMap<String, ImageHandle>,
    /// 読めた画像の元の大きさ。
    image_sizes: HashMap<ImageHandle, (u32, u32)>,
    /// まだ渡していない読み込みの依頼。
    image_requests: Vec<ImageRequest>,
    /// 動画の絵のテクスチャに振った番号の数 (画像の番号と重ならないよう `VIDEO_IMAGES` から振る)。
    videos: u32,
    /// まだ渡していない動画の読み込みの依頼。
    video_requests: Vec<VideoRequest>,
    /// 組んでいる途中のアニメーションの式 (`sys_canvas_animation_*_expression`)。
    expressions: HashMap<u32, Vec<Op>>,
    /// スクロールする要素 (`overflow: scroll`) の状態 (ABI 11)。
    scrolls: HashMap<UiId, ScrollState>,
    /// [`Self::frame`] を呼んだ回数 (スクロールする要素が見えるようになったことを見分ける)。
    frame_count: u64,
    /// スクロールの位置が変わった (描き直す)。
    scroll_moved: bool,
    /// std に渡す前の、1 ノッチに満たないホイールの量 (縦・横)。
    wheel_rest: (f32, f32),
    /// 描いている間の切り取りの重なり (物理ピクセル。内側ほど後ろ)。
    clip_stack: Vec<Rect>,
    /// 描いている間の、論理ピクセル 1 つが物理ピクセルいくつか。
    draw_scale: f32,
    /// 音のミキサー (論理状態)。
    sound: Mixer,
    /// パス → 音のファイルの番号。同じパスは 1 度だけ読む。
    sounds: HashMap<String, SoundHandle>,
    /// まだ渡していない音の読み込みの依頼。
    sound_requests: Vec<SoundRequest>,
}

/// スクロールする要素 1 つの状態。
#[derive(Debug, Clone, Copy, Default)]
struct ScrollState {
    /// 上端からスクロールした量 (論理ピクセル。描く位置)。
    offset: f32,
    /// 行き先。ホイールのノッチは行き先を動かし、`offset` は時間をかけてここへ近づく。
    target: f32,
    /// スクロールできる量 (最後に描いたとき)。
    range: f32,
    /// 最後に描いた [`Engine::frame_count`]。前のフレームで描いていなければ、見えるようになったところ。
    drawn: u64,
    /// 最後に描いた padding box (論理ピクセル。ホイールの当たりを見る)。
    area: Rect,
}

impl ScrollState {
    fn at_end(&self) -> bool {
        self.target >= self.range - 0.5
    }

    /// 行き先へ `delta_ms` 分だけ近づける (指数的に詰め、0.5 論理ピクセルより近ければ着く)。
    fn ease(&mut self, delta_ms: f32) {
        let gap = self.target - self.offset;
        if gap.abs() < 0.5 {
            self.offset = self.target;
        } else {
            self.offset += gap * (1.0 - (-delta_ms / SCROLL_EASE_MS).exp());
        }
    }
}

/// ホイールの 1 ノッチでスクロールする量 (論理ピクセル)。
const WHEEL_STEP: f32 = 48.0;
/// ピクセルで来るホイール (トラックパッド) を std に渡すとき、何論理ピクセルを 1 ノッチとするか。
const PIXELS_PER_NOTCH: f32 = 100.0;
/// ノッチでスクロールするときの、行き先へ近づく速さ (時定数 [ms])。約 3 倍の時間でほぼ着く。
const SCROLL_EASE_MS: f32 = 40.0;
/// スクロールバーの太さと、padding box の端からの間 (論理ピクセル)。
const SCROLLBAR_WIDTH: f32 = 4.0;
const SCROLLBAR_GAP: f32 = 2.0;

/// 早送りで 1 度に進める時間 [ms] (約 2.8 時間)。有限の遷移・音・文字送りはこれで終わる。
const FAST_FORWARD_MS: f32 = 10_000_000.0;

/// 読み込み中の画面 ([`Engine::loading_frame`]) の文字。
const LOADING_TEXT: &str = "Now Loading...";
/// 読み込み中の画面の文字の大きさ (画面の高さに対する割合)。
const LOADING_TEXT_SIZE: f32 = 0.04;

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 止まらない syscall を当てる。契約違反はエラーで返す (呼んだ側はログに出して続ける)。
    pub fn apply(&mut self, syscall: Syscall) -> Result<(), UiError> {
        let result = self.apply_inner(syscall);
        // 消えた Element に紐づく状態を捨てる (Box に積み直したときなど)。
        for id in self.ui.take_destroyed() {
            self.contents.remove(&id);
            self.message_shapes.remove(&id);
            self.text_shapes.remove(&id);
        }
        result
    }

    fn apply_inner(&mut self, syscall: Syscall) -> Result<(), UiError> {
        match syscall {
            Syscall::MessagePushText {
                ui,
                text,
                speed,
                size_unit,
                size_value,
                weight,
                r,
                g,
                b,
                a,
                font,
            } => {
                let font = FontStack::parse(&font)
                    .map_err(UiError)?
                    .map(SharedFontStack::new);
                self.content_mut(ui)?.push(Fragment {
                    text,
                    speed,
                    size_unit: SizeUnit::from_raw(size_unit),
                    size_value,
                    weight: weight.clamp(1, 1000) as u16,
                    color: Color::from_channels(r, g, b, a),
                    font,
                });
            }
            Syscall::MessageFlush { ui } => {
                let skip = self.skip;
                let content = self.content_mut(ui)?;
                content.flush();
                if skip {
                    // 早送りの間は文字送りをしない。
                    content.skip();
                }
                // 文字送りが終わったら (何も無くてすぐ終わっても) Notify を出す。
                self.revealing.insert(ui);
                self.notify_finished();
            }
            Syscall::SetSkip { on } => {
                // 終えるときは、早送りの間に始まった有限のもの (遷移・音・消す予定) を終端まで進めてから戻る。
                // 残すと、早送りを終えた後に、それまでの演出が普通の速さで流れてしまう。
                if self.skip && !on {
                    self.fast_forward();
                }
                self.skip = on;
                self.sound.set_skip(on, self.now);
                if on {
                    self.fast_forward();
                }
            }
            Syscall::MessageClear { ui } => self.content_mut(ui)?.clear(),

            Syscall::CreateObject {
                id,
                canvas,
                parent,
                path,
                z_index,
                x,
                y,
                width,
                height,
                alpha,
                theta,
                units,
                fit,
                reference,
            } => {
                self.check_canvas(canvas)?;
                let fit = Fit::from_raw(fit)
                    .ok_or_else(|| UiError(format!("unknown canvas fit: {fit}")))?;
                let image = register_image(&mut self.images, &mut self.image_requests, &path)
                    .map_err(UiError)?;
                let natural = self.image_sizes.get(&image).copied();
                self.canvas
                    .create_image(
                        id,
                        canvas,
                        (parent != 0).then_some(parent),
                        image,
                        z_index,
                        placement(x, y, width, height, alpha, theta),
                        units as u8,
                        fit,
                        natural,
                    )
                    .map_err(UiError)?;
                self.canvas.set_reference(id, reference != 0).map_err(UiError)?;
            }
            Syscall::CreateText {
                id,
                canvas,
                parent,
                text,
                z_index,
                x,
                y,
                units,
                size,
                weight,
                rgb,
                font,
                max_width,
                align,
                reference,
            } => {
                self.check_canvas(canvas)?;
                let family = FontStack::parse(&font).map_err(UiError)?.map(SharedFontStack::new);
                let align = match align {
                    0 => TextAlign::Left,
                    1 => TextAlign::Center,
                    2 => TextAlign::Right,
                    other => return Err(UiError(format!("unknown text align: {other}"))),
                };
                let color = Color::rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255);
                let spec = TextSpec::new(
                    text,
                    f64::from(size),
                    weight.clamp(1, 1000) as u16,
                    color,
                    family,
                    f64::from(max_width),
                    align,
                );
                self.canvas
                    .create_text(
                        id,
                        canvas,
                        (parent != 0).then_some(parent),
                        spec,
                        z_index,
                        placement(x, y, -1.0, -1.0, 255.0, 0.0),
                        units as u8,
                    )
                    .map_err(UiError)?;
                self.canvas.set_reference(id, reference != 0).map_err(UiError)?;
            }
            Syscall::SetText { id, text } => self.canvas.set_text(id, text).map_err(UiError)?,
            Syscall::CreateVideo { id, canvas, parent, path, z_index, x, y, width, height, alpha, units, fit, reference } => {
                self.check_canvas(canvas)?;
                let fit = Fit::from_raw(fit).ok_or_else(|| UiError(format!("unknown canvas fit: {fit}")))?;
                let path = normalize_asset_path(&path).map_err(UiError)?;
                self.videos += 1;
                let image = ImageHandle(VIDEO_IMAGES + self.videos);
                self.canvas
                    .create_video(
                        id,
                        canvas,
                        (parent != 0).then_some(parent),
                        image,
                        z_index,
                        placement(x, y, width, height, alpha, 0.0),
                        units as u8,
                        fit,
                    )
                    .map_err(UiError)?;
                self.canvas.set_reference(id, reference != 0).map_err(UiError)?;
                self.video_requests.push(VideoRequest { image, path });
            }
            Syscall::VideoAddStart { id, after, offset, repeat } => self
                .canvas
                .video_add_start(id, f64::from(after), f64::from(offset), (repeat > 0).then_some(repeat as u32))
                .map_err(UiError)?,
            Syscall::VideoAddStop { id, after } => self.canvas.video_add_stop(id, f64::from(after)).map_err(UiError)?,
            Syscall::CreateGroup {
                id,
                canvas,
                parent,
                z_index,
                x,
                y,
                width,
                height,
                alpha,
                theta,
                units,
                reference,
            } => {
                self.check_canvas(canvas)?;
                self.canvas
                    .create_group(
                        id,
                        canvas,
                        (parent != 0).then_some(parent),
                        z_index,
                        placement(x, y, width, height, alpha, theta),
                        units as u8,
                    )
                    .map_err(UiError)?;
                self.canvas.set_reference(id, reference != 0).map_err(UiError)?;
            }
            Syscall::CreateMask {
                id,
                object,
                path,
                kind,
                invert,
                x,
                y,
                width,
                height,
                theta,
                units,
                fit,
            } => {
                let kind = MaskKind::from_raw(kind)
                    .ok_or_else(|| UiError(format!("unknown canvas mask kind: {kind}")))?;
                let fit = Fit::from_raw(fit)
                    .ok_or_else(|| UiError(format!("unknown canvas fit: {fit}")))?;
                let image = if path.is_empty() {
                    None
                } else {
                    Some(
                        register_image(&mut self.images, &mut self.image_requests, &path)
                            .map_err(UiError)?,
                    )
                };
                let natural = image.and_then(|i| self.image_sizes.get(&i).copied());
                self.canvas
                    .create_mask(
                        id,
                        object,
                        image,
                        natural,
                        kind,
                        invert != 0,
                        placement(x, y, width, height, 255.0, theta),
                        units as u8,
                        fit,
                    )
                    .map_err(UiError)?;
            }
            Syscall::CreateFigure {
                id,
                canvas,
                parent,
                z_index,
                x,
                y,
                units,
                half_w,
                half_h,
                size_units,
                primitive,
                reference,
            } => {
                self.check_canvas(canvas)?;
                let unit = |raw: i32| LengthUnit::from_raw(raw).ok_or_else(|| UiError(format!("unknown length unit: {raw}")));
                let half = (Length::new(f64::from(half_w), unit(size_units)?), Length::new(f64::from(half_h), unit(size_units >> 2)?));
                let primitive = match primitive {
                    0 => Primitive::Path,
                    1 => Primitive::Ellipse,
                    other => return Err(UiError(format!("unknown figure primitive: {other}"))),
                };
                let spec = FigureSpec::new(primitive, half);
                self.canvas
                    .create_figure(id, canvas, (parent != 0).then_some(parent), z_index, (f64::from(x), f64::from(y)), units as u8, spec)
                    .map_err(UiError)?;
                self.canvas.set_reference(id, reference != 0).map_err(UiError)?;
            }
            Syscall::FigurePath { id, op, values, units } => {
                let cmd = PathCmd::from_raw(op, values.map(f64::from), units)
                    .ok_or_else(|| UiError(format!("unknown figure path op: {op}")))?;
                self.canvas.add_figure_path(id, cmd).map_err(UiError)?;
            }
            Syscall::FigureStyle {
                id,
                fill,
                stroke_width,
                stroke_unit,
                cap,
                join,
                miter_limit,
                corner,
                corner_unit,
                softness,
                softness_unit,
            } => {
                let style = FigureStyle::from_raw(
                    fill,
                    f64::from(stroke_width),
                    stroke_unit,
                    cap,
                    join,
                    f64::from(miter_limit),
                    (f64::from(corner), corner_unit),
                    (f64::from(softness), softness_unit),
                )
                .ok_or_else(|| UiError(format!("bad figure style for canvas object {id}")))?;
                self.canvas.set_figure_style(id, style).map_err(UiError)?;
            }
            Syscall::CreateNodeMask {
                id,
                object,
                source,
                mode,
                invert,
                key_rgb,
                key_a,
                color_range,
                alpha_range,
                color_softness,
                alpha_softness,
            } => {
                let mode = match mode {
                    0 => NodeMaskMode::Alpha,
                    1 => NodeMaskMode::Luminance,
                    2 => NodeMaskMode::ColorKey(ColorKey {
                        color: [
                            ((key_rgb >> 16) & 255) as f32 / 255.0,
                            ((key_rgb >> 8) & 255) as f32 / 255.0,
                            (key_rgb & 255) as f32 / 255.0,
                            (key_a / 255.0).clamp(0.0, 1.0),
                        ],
                        color_range: color_range.max(0.0),
                        alpha_range: alpha_range.max(0.0),
                        color_softness: color_softness.max(0.0),
                        alpha_softness: alpha_softness.max(0.0),
                    }),
                    other => return Err(UiError(format!("unknown node mask mode: {other}"))),
                };
                self.canvas.create_node_mask(id, object, source, mode, invert != 0).map_err(UiError)?;
            }
            Syscall::SetOverflow { id, clip } => {
                self.canvas.set_overflow(id, clip != 0).map_err(UiError)?
            }
            Syscall::SetParam { id, param, value } => self
                .canvas
                .set_param(id, param, f64::from(value))
                .map_err(UiError)?,
            Syscall::CreateEffect {
                id,
                object,
                kind,
                params,
            } => {
                let kind = EffectKind::from_raw(kind)
                    .ok_or_else(|| UiError(format!("unknown canvas effect: {kind}")))?;
                self.canvas
                    .create_effect(id, object, kind, params.map(f64::from))
                    .map_err(UiError)?;
            }
            Syscall::DeleteEffect { id } => self.canvas.delete_effect(id).map_err(UiError)?,
            Syscall::CreateMeshEffect { id, object, expr, cols, rows, margin } => {
                let ops = self.take_expression(expr)?;
                let program = PixelProgram::build_kind(ops, ProgramKind::Mesh).map_err(UiError)?;
                let margin = (f64::from(margin[0]), f64::from(margin[1]));
                self.canvas
                    .create_mesh_effect(id, object, program, cols.max(0) as u32, rows.max(0) as u32, margin, self.now)
                    .map_err(UiError)?;
            }
            Syscall::CreateShatterEffect { id, object, expr, kind, a, b, seed, margin } => {
                let ops = self.take_expression(expr)?;
                let program = PixelProgram::build_kind(ops, ProgramKind::Shard).map_err(UiError)?;
                let pattern = ShardPattern::from_raw(kind, a.max(1) as u32, b.max(1) as u32, f64::from(seed))
                    .ok_or_else(|| UiError(format!("unknown shard pattern: {kind}")))?;
                let margin = (f64::from(margin[0]), f64::from(margin[1]));
                self.canvas
                    .create_shatter_effect(id, object, program, pattern, margin, self.now)
                    .map_err(UiError)?;
            }
            Syscall::AddShatterPoint { effect, polygon, x, y } => self
                .canvas
                .add_shatter_point(effect, polygon.max(0) as u32, f64::from(x), f64::from(y))
                .map_err(UiError)?,
            Syscall::CreateParticles {
                id,
                canvas,
                parent,
                source,
                z_index,
                x,
                y,
                units,
                expr,
                interval,
                lifetime,
                emit_for,
                height,
            } => {
                self.check_canvas(canvas)?;
                let ops = self.take_expression(expr)?;
                let program = PixelProgram::build_kind(ops, ProgramKind::Particle).map_err(UiError)?;
                self.canvas
                    .create_particles(
                        id,
                        canvas,
                        (parent != 0).then_some(parent),
                        source,
                        z_index,
                        f64::from(x),
                        f64::from(y),
                        units as u8,
                        program,
                        (f64::from(interval.max(1)), f64::from(lifetime.max(1)), f64::from(emit_for)),
                        f64::from(height),
                        self.now,
                    )
                    .map_err(UiError)?;
            }
            Syscall::CreateShaderEffect { id, object, expr } => {
                let ops = self
                    .expressions
                    .remove(&expr)
                    .ok_or_else(|| UiError(format!("no such expression: {expr}")))?;
                let program = PixelProgram::build(ops).map_err(UiError)?;
                self.canvas
                    .create_shader_effect(id, object, program, self.now)
                    .map_err(UiError)?;
            }
            Syscall::FreezeGroup { id } => self.canvas.freeze_group(id).map_err(UiError)?,
            Syscall::AddGroupTransition {
                id,
                kind,
                rule,
                param,
                duration,
            } => {
                let kind = TransitionKind::from_raw(kind)
                    .ok_or_else(|| UiError(format!("unknown canvas transition: {kind}")))?;
                let rule = if rule.is_empty() {
                    None
                } else {
                    Some(
                        register_image(&mut self.images, &mut self.image_requests, &rule)
                            .map_err(UiError)?,
                    )
                };
                self.canvas
                    .add_group_transition(id, kind, rule, param, duration)
                    .map_err(UiError)?;
            }
            Syscall::SetBlend { id, blend } => {
                let blend = Blend::from_raw(blend)
                    .ok_or_else(|| UiError(format!("unknown blend mode: {blend}")))?;
                self.canvas.set_blend(id, blend).map_err(UiError)?;
            }
            Syscall::DeleteObject { id, after } => {
                self.canvas.remove(id, after, self.now).map_err(UiError)?
            }
            Syscall::ClearCanvas { canvas } => self.canvas.clear(canvas),
            Syscall::CreateExpression { expr } => {
                self.expressions.insert(expr, Vec::new());
            }
            Syscall::PushExpression { expr, op, value } => {
                let op = Op::from_raw(op, value)
                    .ok_or_else(|| UiError(format!("unknown expression op: {op}")))?;
                self.expressions
                    .get_mut(&expr)
                    .ok_or_else(|| UiError(format!("no such expression: {expr}")))?
                    .push(op);
            }
            Syscall::AttachAnimation {
                handle,
                id,
                param,
                composite,
                expr,
                after,
                duration,
                flags,
            } => {
                let ops = self
                    .expressions
                    .remove(&expr)
                    .ok_or_else(|| UiError(format!("no such expression: {expr}")))?;
                let expr = Expr::new(ops).map_err(UiError)?;
                self.canvas
                    .attach(handle, id, param, composite, expr, after, duration, flags)
                    .map_err(UiError)?;
            }
            Syscall::DetachAnimation { handle } => self.canvas.detach(handle, self.now),
            Syscall::FreezeCanvas { canvas } => {
                self.check_canvas(canvas)?;
                self.canvas.freeze(canvas);
            }
            Syscall::AddCanvasTransition {
                canvas,
                kind,
                rule,
                param,
                duration,
            } => {
                self.check_canvas(canvas)?;
                let kind = TransitionKind::from_raw(kind)
                    .ok_or_else(|| UiError(format!("unknown canvas transition: {kind}")))?;
                let rule = if rule.is_empty() {
                    None
                } else {
                    Some(
                        register_image(&mut self.images, &mut self.image_requests, &rule)
                            .map_err(UiError)?,
                    )
                };
                self.canvas
                    .add_transition(canvas, kind, rule, param, duration);
            }
            Syscall::StartTransitions { sync } => {
                self.canvas.start(sync != 0, self.now);
                self.sound.start(sync != 0, self.now);
                // 始まったことを覚えておく (同じ時計の 1 歩の中で終わっても、終わりの Notify を出すため)。
                self.had_sync |= self.has_sync();
                // 早送りの間は、発火したものをすぐ終端にする (Web の `startTransitions` と同じ)。
                if self.skip {
                    self.fast_forward();
                }
            }

            Syscall::SoundBusCreate { bus } => self.sound.bus_create(bus).map_err(UiError)?,
            Syscall::SoundBusAddEffect { bus, effect } => {
                self.sound.bus_add_effect(bus, effect).map_err(UiError)?
            }
            Syscall::SoundEffectCreate {
                effect,
                kind,
                cfg1,
                cfg2,
            } => self
                .sound
                .effect_create(effect, kind, cfg1, cfg2)
                .map_err(UiError)?,
            Syscall::SoundBusAttach { bus, parent } => {
                self.sound.bus_attach(bus, parent).map_err(UiError)?
            }
            Syscall::SoundOutputAttach { bus } => self.sound.output_attach(bus).map_err(UiError)?,
            Syscall::SoundBusAddStopAll { bus, after } => {
                self.sound.bus_add_stop_all(bus, after).map_err(UiError)?
            }
            Syscall::SoundBusDelete { bus, after } => self
                .sound
                .bus_delete(bus, after, self.now)
                .map_err(UiError)?,
            Syscall::SoundBusAddTransition {
                bus,
                param,
                kind,
                value,
                after,
                duration,
            } => self
                .sound
                .bus_add_transition(bus, param, kind, value, after, duration)
                .map_err(UiError)?,
            Syscall::SoundBusSetParam { bus, param, value } => self
                .sound
                .bus_set_param(bus, param, value)
                .map_err(UiError)?,
            Syscall::SoundEffectAddParam {
                effect,
                param,
                i1,
                i2,
                f1,
                f2,
                f3,
            } => self
                .sound
                .effect_add_param(effect, param, i1, i2, f1, f2, f3)
                .map_err(UiError)?,
            Syscall::SoundEffectAddTransition {
                effect,
                param,
                index,
                kind,
                value,
                after,
                duration,
            } => self
                .sound
                .effect_add_transition(effect, param, index, kind, value, after, duration)
                .map_err(UiError)?,
            Syscall::SoundEffectSetParam {
                effect,
                param,
                index,
                value,
            } => self
                .sound
                .effect_set_param(effect, param, index, value)
                .map_err(UiError)?,
            Syscall::SoundCreate {
                id,
                path,
                bus,
                volume_db,
                x,
                y,
                loop_start_ms,
                loop_end_ms,
                normalize: _,
            } => {
                // `normalize` (ラウドネス正規化) は段 2 で入れる。それまでは受け取って捨てる。
                let sound = self.register_sound(&path).map_err(UiError)?;
                self.sound
                    .create(id, sound, bus, volume_db, x, y, loop_start_ms, loop_end_ms)
                    .map_err(UiError)?
            }
            Syscall::SoundAddStart {
                id,
                after,
                offset_ms,
                repeat,
            } => self
                .sound
                .add_start(id, after, offset_ms, repeat)
                .map_err(UiError)?,
            Syscall::SoundAddStop { id, after } => {
                self.sound.add_stop(id, after).map_err(UiError)?
            }
            Syscall::SoundAddTransition {
                id,
                param,
                kind,
                value,
                after,
                duration,
            } => self
                .sound
                .add_transition(id, param, kind, value, after, duration)
                .map_err(UiError)?,
            Syscall::SoundPreload { path } => {
                self.register_sound(&path).map_err(UiError)?;
            }

            Syscall::UiCreate { id, kind } => {
                self.ui.create(id, kind)?;
                if self.ui.kind(id) == Some(ElementKind::MessageArea) {
                    self.contents.insert(id, MessageContent::default());
                }
            }
            Syscall::UiSetProperty {
                id,
                state,
                kind,
                u1,
                u2,
                u3,
                u4,
                i1,
                i2,
                f,
                s,
            } => {
                let (images, requests) = (&mut self.images, &mut self.image_requests);
                self.ui.set_property(
                    id,
                    state as u32,
                    kind,
                    [u1, u2, u3, u4],
                    [i1, i2],
                    f,
                    s,
                    &mut |path| register_image(images, requests, path),
                )?;
            }
            Syscall::UiSetState { ui, state, on } => self.ui.set_state(ui, state as u32, on)?,
            Syscall::UiPushChild { parent, child } => self.ui.push_child(parent, child)?,
            Syscall::UiDelete { ui } => self.ui.delete(ui)?,

            Syscall::WaitEvent { .. }
            | Syscall::RevealAll { .. }
            | Syscall::IsRevealing { .. }
            | Syscall::CompleteSynced
            | Syscall::HasSynced => {
                return Err(UiError(format!(
                    "{} blocks and must go through begin_call",
                    syscall.name()
                )));
            }
        }
        Ok(())
    }

    /// 値を返す syscall (止まるものを含む) を始める。すぐ終われば `Done` で、値は [`Self::take_call_result`]。
    pub fn begin_call(&mut self, syscall: &Syscall) -> CallStatus {
        self.call_result = CallValue::Unit;
        match *syscall {
            Syscall::WaitEvent { timeout, mask } => {
                if self.skip {
                    // 早送りの間は待たない。時間で動くものを終端まで進め、溜まっているもの (Notify など) か Timeout を返す。
                    self.fast_forward();
                    let event = self.take_event(mask).unwrap_or(Event::TIMEOUT);
                    self.call_result = CallValue::Event(event);
                    return CallStatus::Done;
                }
                if let Some(event) = self.take_event(mask) {
                    self.call_result = CallValue::Event(event);
                    return CallStatus::Done;
                }
                if timeout == 0 {
                    self.call_result = CallValue::Event(Event::TIMEOUT);
                    return CallStatus::Done;
                }
                let remaining = (timeout > 0).then(|| f64::from(timeout));
                self.call = Some(PendingCall::WaitEvent { remaining, mask });
                self.call_finished = false;
                CallStatus::Pending
            }
            Syscall::RevealAll { ui } => {
                let was = self.contents.get_mut(&ui).is_some_and(MessageContent::skip);
                self.update(0.0);
                self.call_result = CallValue::Int(i32::from(was));
                CallStatus::Done
            }
            Syscall::IsRevealing { ui } => {
                let r = self
                    .contents
                    .get(&ui)
                    .is_some_and(MessageContent::is_revealing);
                self.call_result = CallValue::Int(i32::from(r));
                CallStatus::Done
            }
            Syscall::CompleteSynced => {
                // 短絡させない。canvas も音も畳む。
                let canvas = self.canvas.skip_sync(self.now);
                let sound = self.sound.skip_sync(self.now);
                if canvas || sound {
                    self.update(0.0);
                }
                self.call_result = CallValue::Int(i32::from(canvas || sound));
                CallStatus::Done
            }
            Syscall::HasSynced => {
                self.call_result = CallValue::Int(i32::from(self.has_sync()));
                CallStatus::Done
            }
            _ => CallStatus::Done,
        }
    }

    /// 保留中の止まる syscall が終わったか。終わっていれば 1 度だけ true を返す。
    pub fn take_finished_call(&mut self) -> bool {
        std::mem::take(&mut self.call_finished)
    }

    /// 終わった syscall の返す値。
    pub fn take_call_result(&mut self) -> CallValue {
        std::mem::take(&mut self.call_result)
    }

    /// 早送り: エンジン時計を大きく進めて、時間で動くもの (文字送り・遷移・有限の音・消す予定) を終端にする。
    /// 周期の遷移と無限の音は続く。
    fn fast_forward(&mut self) {
        for content in self.contents.values_mut() {
            content.skip();
        }
        self.canvas.skip_sync(self.now);
        self.sound.skip_sync(self.now);
        // UI の遷移は実時間で進むので、早送りしない。
        self.advance(FAST_FORWARD_MS);
    }

    // ---- イベント ----

    /// `mask` に入る、いちばん古い溜まっているイベントを取り出す。
    fn take_event(&mut self, mask: i32) -> Option<Event> {
        let index = self.queue.iter().position(|e| e.matches(mask))?;
        self.queue.remove(index)
    }

    /// イベントを溜める。Window を出す前は溜めない (待つ者がいない)。イベント待ちがそれを待っていれば終わらせる。
    fn push_event(&mut self, event: Event) {
        if !self.ui.has_window() && event.kind != event::kind::CLOSE {
            return;
        }
        if self.queue.len() >= crate::event::QUEUE_LIMIT {
            self.queue.pop_front();
        }
        self.queue.push_back(event);
        if let Some(PendingCall::WaitEvent { mask, .. }) = self.call
            && let Some(event) = self.take_event(mask)
        {
            self.call_result = CallValue::Event(event);
            self.finish_call();
        }
    }

    /// キーが押された・離された (`key` は USB HID の Usage ID)。
    pub fn key(&mut self, key: i32, down: bool, repeat: bool) {
        if down {
            self.held_keys.insert(key);
            self.push_event(Event::new(event::kind::KEY_DOWN, key, i32::from(repeat)));
        } else {
            self.held_keys.remove(&key);
            self.push_event(Event::new(event::kind::KEY_UP, key, 0));
        }
    }

    /// ホイール (ノッチ数。下・右が正)。[`Self::wheel_lines`] と同じ。
    pub fn wheel(&mut self, dy: i32, dx: i32) {
        self.wheel_lines(dy as f32, dx as f32);
    }

    /// ノッチ (行) で来るホイール (マウス。下・右が正。端数もありうる)。
    ///
    /// ポインタの下にスクロールできる要素 (`overflow: scroll` で中身がはみ出しているもの) があれば、
    /// いちばん内側のものをスクロールし、std には渡さない (ABI 11)。スクロールは 1 ノッチ [`WHEEL_STEP`] で、
    /// 一度に飛ばず数フレームかけて動く。無ければ、まとまったノッチ数をイベントとして std に渡す。
    pub fn wheel_lines(&mut self, dy: f32, dx: f32) {
        if dy != 0.0
            && let Some(id) = self.scroll_target()
        {
            self.scroll_by(id, dy * WHEEL_STEP, true);
            return;
        }
        self.wheel_notches(dy, dx);
    }

    /// ピクセル (論理ピクセル) で来るホイール (トラックパッド。下・右が正)。
    ///
    /// スクロールできる要素は来た量だけそのまま動かす (指の動きにすでに慣性などが乗っている)。
    /// std には [`PIXELS_PER_NOTCH`] を 1 ノッチとして渡す。
    pub fn wheel_pixels(&mut self, dy: f32, dx: f32) {
        if dy != 0.0
            && let Some(id) = self.scroll_target()
        {
            self.scroll_by(id, dy, false);
            return;
        }
        self.wheel_notches(dy / PIXELS_PER_NOTCH, dx / PIXELS_PER_NOTCH);
    }

    /// スクロールの行き先を動かす。`smooth` でなければ描く位置もすぐ動かす。
    fn scroll_by(&mut self, id: UiId, delta: f32, smooth: bool) {
        let Some(st) = self.scrolls.get_mut(&id) else {
            return;
        };
        let next = (st.target + delta).clamp(0.0, st.range);
        if next != st.target || (!smooth && next != st.offset) {
            st.target = next;
            if !smooth {
                st.offset = next;
            }
            self.scroll_moved = true;
        }
    }

    /// ノッチ数を溜め、まとまった分を std に渡す。
    fn wheel_notches(&mut self, dy: f32, dx: f32) {
        self.wheel_rest.0 += dy;
        self.wheel_rest.1 += dx;
        let (ny, nx) = (self.wheel_rest.0.trunc(), self.wheel_rest.1.trunc());
        self.wheel_rest.0 -= ny;
        self.wheel_rest.1 -= nx;
        if ny != 0.0 || nx != 0.0 {
            self.push_event(Event::new(event::kind::WHEEL, ny as i32, nx as i32));
        }
    }

    /// ポインタの下の、スクロールできるいちばん内側の要素。
    fn scroll_target(&self) -> Option<UiId> {
        let (x, y) = self.pointer_at?;
        let mut cur = self.hit(x, y);
        while let Some(id) = cur {
            if let Some(st) = self.scrolls.get(&id) {
                let a = st.area;
                let inside = x >= a.x && y >= a.y && x < a.x + a.width && y < a.y + a.height;
                if st.drawn == self.frame_count && st.range > 0.0 && inside {
                    return Some(id);
                }
            }
            cur = self.ui.parent_of(id);
        }
        None
    }

    /// ウィンドウがフォーカスを失った。押されたままのキーとボタンを離したことにする。
    pub fn focus_lost(&mut self) {
        for key in std::mem::take(&mut self.held_keys) {
            self.push_event(Event::new(event::kind::KEY_UP, key, 0));
        }
        for button in std::mem::take(&mut self.held_buttons) {
            self.push_event(Event::new(
                event::kind::CLICK_UP,
                button | (event::target::NONE << 8),
                0,
            ));
        }
    }

    /// マウスのボタンが押された・離された。(`x`, `y`) は画面の論理ピクセル。
    ///
    /// 当たった要素 (一番手前に描かれた、見えている要素) と、その要素の中の座標を添えてイベントにする。エンジンは何もしない。
    /// 押したときの要素をつかみ、離すまでの動き ([`Self::pointer_move`]) と離したイベントはその要素に対して出す。
    pub fn pointer(&mut self, button: i32, down: bool, x: f32, y: f32) {
        self.pointer_at = (x >= 0.0 && y >= 0.0).then_some((x, y));
        let target = if down {
            self.held_buttons.insert(button);
            let hit = self.hit(x, y);
            self.captured = hit;
            hit
        } else {
            self.held_buttons.remove(&button);
            let target = self.captured.or_else(|| self.hit(x, y));
            if self.held_buttons.is_empty() {
                self.captured = None;
            }
            target
        };
        let kind = if down {
            event::kind::CLICK_DOWN
        } else {
            event::kind::CLICK_UP
        };
        self.push_event(self.pointer_event(kind, button, target, x, y));
        self.update_pointer_states();
    }

    /// `id` property が `name` の要素を、その中央で押して離す (ヘッドレスの `--inputs click:#name`)。
    /// 描いていなくても使える。その要素が無ければ何もせず `false`。
    pub fn click_element(&mut self, button: i32, name: &str) -> bool {
        let Some(id) = self.ui.resolve_name(name) else {
            return false;
        };
        let a = button | (event::target::UI << 8);
        self.push_event(Event {
            kind: event::kind::CLICK_DOWN,
            a,
            b: id as i32,
            x: 0.0,
            y: 0.0,
        });
        self.push_event(Event {
            kind: event::kind::CLICK_UP,
            a,
            b: id as i32,
            x: 0.0,
            y: 0.0,
        });
        true
    }

    /// ポインタが動いた。hover を決め直し、ボタンを押したままなら、つかんだ要素に対して `PointerMove` を出す。
    /// (`x`, `y`) が負なら画面の外 (何にも乗っていない)。
    pub fn pointer_move(&mut self, x: f32, y: f32) {
        self.pointer_at = (x >= 0.0 && y >= 0.0).then_some((x, y));
        self.update_pointer_states();
        let Some(&button) = self.held_buttons.iter().next() else {
            return;
        };
        let target = self.captured;
        self.push_event(self.pointer_event(event::kind::POINTER_MOVE, button, target, x, y));
    }

    /// ポインタがウィンドウの外に出た。
    pub fn pointer_left(&mut self) {
        self.pointer_at = None;
        self.update_pointer_states();
    }

    /// hover (ポインタの下の要素) と active (つかんだ要素) を決め直す。
    /// 当たり判定は最後に描いたフレームのもの (`frame` も描いた後に呼ぶ)。hover の要素が変わったら Hover を出す。
    fn update_pointer_states(&mut self) {
        let hover = self.pointer_at.and_then(|(x, y)| self.hit(x, y));
        self.ui.set_pointer_targets(hover, self.captured);
        if hover != self.hover_target {
            self.hover_target = hover;
            self.push_hover(hover);
        }
    }

    /// Hover を溜める。溜まっている Hover は捨てる (最新のものだけが意味を持つ)。
    fn push_hover(&mut self, target: Option<UiId>) {
        self.queue.retain(|e| e.kind != event::kind::HOVER);
        let (target_kind, id) = match target {
            Some(id) => (event::target::UI, id as i32),
            None => (event::target::NONE, 0),
        };
        self.push_event(Event::new(event::kind::HOVER, target_kind << 8, id));
    }

    /// `id` property が `name` の要素にポインタを乗せたことにする (ヘッドレスの `--inputs hover:#name`)。
    /// 描いていなくても使える。その要素が無ければ何もせず `false`。
    pub fn hover_element(&mut self, name: &str) -> bool {
        let Some(id) = self.ui.resolve_name(name) else {
            return false;
        };
        self.ui.set_pointer_targets(Some(id), self.captured);
        self.hover_target = Some(id);
        self.push_hover(Some(id));
        true
    }

    /// ウィンドウを閉じる要求 (×)。std に伝えるだけで、エンジンは閉じない。
    pub fn close_requested(&mut self) {
        self.push_event(Event::new(event::kind::CLOSE, 0, 0));
    }

    /// (`x`, `y`) にある、一番手前に描かれた (描く順で最後の)、見えている要素。
    fn hit(&self, x: f32, y: f32) -> Option<UiId> {
        self.hits
            .iter()
            .rev()
            .find(|(_, r)| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height)
            .map(|(id, _)| *id)
    }

    /// 要素の中の座標 (中央が原点、-50〜50、y は上が正) を添えたポインタのイベント。
    fn pointer_event(&self, kind: i32, button: i32, target: Option<UiId>, x: f32, y: f32) -> Event {
        let rect = target.and_then(|id| {
            self.hits
                .iter()
                .rev()
                .find(|(h, _)| *h == id)
                .map(|(_, r)| *r)
        });
        let (cx, cy) = match rect {
            Some(r) if r.width > 0.0 && r.height > 0.0 => (
                (x - (r.x + r.width / 2.0)) / r.width * 100.0,
                -(y - (r.y + r.height / 2.0)) / r.height * 100.0,
            ),
            _ => (0.0, 0.0),
        };
        let (target_kind, id) = match target {
            Some(id) => (event::target::UI, id as i32),
            None => (event::target::NONE, 0),
        };
        Event {
            kind,
            a: button | (target_kind << 8),
            b: id,
            x: cx,
            y: cy,
        }
    }

    /// 文字送りと sync の演出が終わったら Notify を出す。
    fn notify_finished(&mut self) {
        let finished: Vec<UiId> = self
            .revealing
            .iter()
            .copied()
            .filter(|id| {
                !self
                    .contents
                    .get(id)
                    .is_some_and(MessageContent::is_revealing)
            })
            .collect();
        for id in finished {
            self.revealing.remove(&id);
            self.push_event(Event::new(
                event::kind::NOTIFY,
                event::notify::REVEAL_FINISHED,
                id as i32,
            ));
        }
        let has_sync = self.has_sync();
        if self.had_sync && !has_sync {
            self.push_event(Event::new(
                event::kind::NOTIFY,
                event::notify::SYNC_FINISHED,
                0,
            ));
        }
        self.had_sync = has_sync;
    }

    /// 時計を進める (実時間 [ms])。UI の遷移の時計と、エンジン時計。
    pub fn update(&mut self, delta_ms: f32) {
        self.ui.tick(f64::from(delta_ms));
        for st in self.scrolls.values_mut() {
            st.ease(delta_ms);
        }
        self.advance(delta_ms);
    }

    /// エンジン時計を進める。
    fn advance(&mut self, delta_ms: f32) {
        let delta = f64::from(delta_ms);
        self.now += delta;
        for content in self.contents.values_mut() {
            content.update(delta_ms);
        }
        self.canvas.update(self.now);
        self.sound.update(self.now);
        self.notify_finished();
        if let Some(PendingCall::WaitEvent {
            remaining: Some(remaining),
            ..
        }) = &mut self.call
        {
            *remaining -= delta;
            if *remaining <= 0.0 {
                self.call_result = CallValue::Event(Event::TIMEOUT);
                self.finish_call();
            }
        }
    }

    /// 時間で動くものがあるか (無ければ描き直さずに眠ってよい)。
    pub fn is_animating(&self) -> bool {
        matches!(
            self.call,
            Some(PendingCall::WaitEvent {
                remaining: Some(_),
                ..
            })
        ) || self.contents.values().any(MessageContent::is_revealing)
            || self.canvas.is_animating()
            || self.sound.is_animating(self.now)
            || self.ui.is_animating()
            // 描いた後に状態が変わった (木が変わってポインタの下の要素が変わったなど)。描き直す。
            || self.layout.as_ref().is_some_and(|l| l.generation != self.ui.generation())
            || (self.layout.is_some() && self.drawn_paint != self.ui.paint_generation())
            || self.scroll_moved
            || self.scrolls.values().any(|st| st.offset != st.target)
    }

    /// sync 印の演出・音で、終わっていないものがあるか。
    fn has_sync(&self) -> bool {
        self.canvas.has_sync() || self.sound.has_sync()
    }

    /// まだ渡していない音の読み込みの依頼を取り出す。
    pub fn take_sound_requests(&mut self) -> Vec<SoundRequest> {
        std::mem::take(&mut self.sound_requests)
    }

    /// 音のファイルが読めた (`length_ms`)、または読めなかった (`None`。長さ 0 の音として扱う)。
    pub fn sound_loaded(&mut self, sound: SoundHandle, length_ms: Option<f64>) {
        self.sound.sound_loaded(sound, length_ms, self.now);
    }

    /// 音を鳴らす側への指示を取り出す (論理状態の変化の写し)。
    pub fn take_audio_commands(&mut self) -> Vec<AudioCommand> {
        self.sound.take_commands()
    }

    /// パスに音のファイルの番号を振る。初めてのパスなら読み込みを依頼する。
    fn register_sound(&mut self, path: &str) -> Result<SoundHandle, String> {
        let path = normalize_asset_path(path)?;
        if let Some(sound) = self.sounds.get(&path) {
            return Ok(*sound);
        }
        let sound = SoundHandle(self.sounds.len() as u32 + 1);
        self.sounds.insert(path.clone(), sound);
        self.sound_requests.push(SoundRequest { sound, path });
        Ok(sound)
    }

    /// まだ渡していない画像の読み込みの依頼を取り出す。
    pub fn take_image_requests(&mut self) -> Vec<ImageRequest> {
        std::mem::take(&mut self.image_requests)
    }

    /// まだ渡していない動画の読み込みの依頼を取り出す。
    pub fn take_video_requests(&mut self) -> Vec<VideoRequest> {
        std::mem::take(&mut self.video_requests)
    }

    /// 動画が開けた (大きさと長さ [ms])。開けなければ `None` で、その動画は描かず、長さ 0 として扱う。
    pub fn video_loaded(&mut self, image: ImageHandle, info: Option<(u32, u32, f64)>) {
        match info {
            Some((w, h, duration)) => {
                self.canvas.image_loaded(image, w, h);
                self.canvas.video_loaded(image, duration);
            }
            None => self.canvas.video_loaded(image, 0.0),
        }
    }

    /// 今ある動画と、今見せる動画の中の時刻 [ms] (プレイヤーがその絵を `image` のテクスチャに書き込む)。
    pub fn video_times(&self) -> Vec<(ImageHandle, f64)> {
        self.canvas.video_times(self.now)
    }

    /// 画像が読めた。
    pub fn image_loaded(&mut self, image: ImageHandle, width: u32, height: u32) {
        self.image_sizes.insert(image, (width, height));
        self.canvas.image_loaded(image, width, height);
    }

    /// MessageArea に出し始めた文字列 (ウィンドウを持たない動かし方のログ用)。すべての MessageArea のもの。
    pub fn message_text(&self) -> String {
        let mut areas: Vec<&UiId> = self.contents.keys().collect();
        areas.sort();
        areas
            .into_iter()
            .map(|area| {
                self.contents[area]
                    .fragments()
                    .map(|f| f.text.as_str())
                    .collect::<String>()
            })
            .collect()
    }

    /// 組み終えた式の命令の列を取り出す (使い切る)。
    fn take_expression(&mut self, expr: u32) -> Result<Vec<Op>, UiError> {
        self.expressions.remove(&expr).ok_or_else(|| UiError(format!("no such expression: {expr}")))
    }

    /// 1 フレームぶんの描画の指示を組み立てる。
    pub fn frame(
        &mut self,
        viewport: Viewport,
        shaper: &mut dyn TextShaper,
        layouter: &mut dyn Layouter,
    ) -> DrawList {
        if self.skip {
            return self.loading_frame(viewport, shaper);
        }
        self.ensure_layout(viewport, shaper, layouter);
        let mut list = DrawList {
            clear: Color::BLACK,
            items: Vec::new(),
            shaders: Vec::new(),
            uniforms: Vec::new(),
            geometries: Vec::new(),
            figures: Vec::new(),
        };

        self.hits.clear();
        self.drawn_paint = self.ui.paint_generation();
        self.frame_count += 1;
        self.scroll_moved = false;
        self.clip_stack.clear();
        self.draw_scale = viewport.scale;
        self.canvas.begin_frame();
        let Some(layout) = self.layout.take() else {
            return list;
        };
        self.draw_layout_node(
            &layout,
            layout.tree.root,
            viewport,
            Transform::IDENTITY,
            shaper,
            &mut list.items,
        );
        let data = self.canvas.take_frame_data();
        (list.shaders, list.uniforms, list.geometries, list.figures) = (data.shaders, data.uniforms, data.geometries, data.figures);
        self.layout = Some(layout);
        // 木や配置が変われば、ポインタが動かなくても下の要素が変わる。
        if self.pointer_at.is_some() || self.hover_target.is_some() {
            self.update_pointer_states();
        }
        list
    }

    /// 早送り (ロード) の間に描く画面: 黒地の中央に白で `Now Loading...`。早送りで進む途中の状態は見せない。
    /// Web 版 (`engine/nodejs/src/engine/Renderer.ts` の `setLoading`) も同じ見た目にする。
    fn loading_frame(&mut self, viewport: Viewport, shaper: &mut dyn TextShaper) -> DrawList {
        // 早送りの間は何も押させない (前のフレームの要素に当てない)。
        self.hits.clear();
        let size = viewport.height * LOADING_TEXT_SIZE * viewport.scale;
        let shaped = shaper.shape(
            &[TextSpan {
                text: LOADING_TEXT.to_string(),
                style: TextStyle { size, weight: 400, color: Color::WHITE, family: None },
            }],
            ParagraphStyle {
                max_width: f32::INFINITY,
                line_height: LineHeight::Normal,
                align: TextAlign::Left,
                base_size: size,
            },
        );
        let left = (viewport.width * viewport.scale - shaped.width) / 2.0;
        let top = (viewport.height * viewport.scale - shaped.height) / 2.0;
        DrawList {
            clear: Color::BLACK,
            items: shaped
                .glyphs
                .iter()
                .map(|g| DrawItem::Glyph { key: g.key, x: left + g.x, y: top + g.y, color: g.color })
                .collect(),
            shaders: Vec::new(),
            uniforms: Vec::new(),
            geometries: Vec::new(),
            figures: Vec::new(),
        }
    }

    fn ensure_layout(
        &mut self,
        viewport: Viewport,
        shaper: &mut dyn TextShaper,
        layouter: &mut dyn Layouter,
    ) {
        // 文字は描くときの大きさ (物理ピクセル) で測るので、拡大率も鍵に入れる。
        let key = (
            viewport.width.to_bits(),
            viewport.height.to_bits(),
            viewport.scale.to_bits(),
        );
        if self
            .layout
            .as_ref()
            .is_some_and(|l| l.generation == self.ui.generation() && l.viewport == key)
        {
            return;
        }
        let (tree, slots) = self.ui.layout_tree(viewport);
        let boxes = layouter.layout(&tree, viewport, shaper);
        self.layout = Some(LayoutCache {
            generation: self.ui.generation(),
            viewport: key,
            tree,
            slots,
            boxes,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_layout_node(
        &mut self,
        layout: &LayoutCache,
        index: usize,
        viewport: Viewport,
        xf: Transform,
        shaper: &mut dyn TextShaper,
        out: &mut Vec<DrawItem>,
    ) {
        let node = &layout.tree.nodes[index];
        if node.style.hidden || node.style.invisible {
            return;
        }
        let b = layout.boxes.get(index).copied().unwrap_or_default();
        let start = out.len();
        let mut xf = xf;
        let mut opacity = 1.0;
        match layout.slots[index] {
            LayoutSlot::Root => {}
            LayoutSlot::Element(id) => {
                let Some(view) = self.ui.node_view(id) else {
                    return;
                };
                // 拡大は要素の中央を中心に、子も含めて描く大きさを変える (レイアウトは変えない)。
                if view.scale != 1.0 {
                    xf = xf.then_scale_about(b.frame, view.scale);
                }
                opacity = view.opacity;
                let s = viewport.scale * xf.k;
                let frame = scaled(xf.rect(b.frame), viewport.scale);
                let radius = view
                    .corner_radius
                    .map(|r| r.map_or(0.0, |r| r.resolve(viewport, 0.0) * s));
                let rounded = radius.iter().any(|r| *r > 0.0);
                let border = view.border.map_or(0.0, |w| w.resolve(viewport, 0.0) * s);
                match view.background {
                    // 透明な背景 (std の既定) は描かない。
                    Some(Background::Color(color)) if color.a == 0 => {}
                    Some(Background::Color(color)) if rounded => out.push(DrawItem::RoundedRect {
                        rect: frame,
                        color,
                        radius,
                        border: 0.0,
                    }),
                    Some(Background::Color(color)) => {
                        out.push(DrawItem::Rect { rect: frame, color })
                    }
                    Some(Background::Image(image)) => self.draw_cover(image, frame, radius, out),
                    None => {}
                }
                if border > 0.0 {
                    out.push(DrawItem::RoundedRect {
                        rect: frame,
                        color: view.border_color,
                        radius,
                        border,
                    });
                }
                match view.kind {
                    ElementKind::Image => {
                        if let Some(image) = view.image {
                            self.draw_cover(image, frame, radius, out);
                        }
                    }
                    ElementKind::Canvas => {
                        // canvas の外にはみ出した分は描かない。
                        self.push_clip(frame, out);
                        self.canvas.draw(id, frame, self.now, shaper, out);
                        self.pop_clip(out);
                    }
                    ElementKind::MessageArea => self.draw_message_area(
                        id,
                        &view,
                        xf.rect(b.content),
                        xf.rect(b.padding_box),
                        viewport,
                        xf.k,
                        shaper,
                        out,
                    ),
                    _ => {}
                }
                // 当たり判定は描いた範囲 (拡大した後) で行う。切り取られた外は当たらない。
                let hit = self.clipped_logical(xf.rect(b.frame));
                self.hits.push((id, hit));
                // はみ出した子を切る・スクロールする (padding box の外を切る)。
                // MessageArea は子を持たず、本文の切り取りとスクロールは `draw_message_area` が行う。
                if view.overflow != Overflow::Visible && view.kind != ElementKind::MessageArea {
                    let area = xf.rect(b.padding_box);
                    self.push_clip(scaled(area, viewport.scale), out);
                    if view.overflow == Overflow::Scroll {
                        let offset =
                            self.update_scroll(id, view.scroll_anchor, b.scroll_range, area);
                        let inner = xf.then_translate(0.0, -offset);
                        for child in &node.children {
                            self.draw_layout_node(layout, *child, viewport, inner, shaper, out);
                        }
                        self.draw_scrollbar(area, offset, b.scroll_range, xf.k, viewport, out);
                    } else {
                        for child in &node.children {
                            self.draw_layout_node(layout, *child, viewport, xf, shaper, out);
                        }
                    }
                    self.pop_clip(out);
                    if opacity < 1.0 {
                        for item in &mut out[start..] {
                            item.fade(opacity);
                        }
                    }
                    return;
                }
            }
            LayoutSlot::Text(id) => {
                if let Some(text) = &node.text {
                    // はみ出した文字は切る (文字の葉の箱で)。
                    self.push_clip(scaled(xf.rect(b.frame), viewport.scale), out);
                    self.draw_text(
                        id,
                        text,
                        scaled(xf.rect(b.content), viewport.scale),
                        viewport.scale * xf.k,
                        shaper,
                        out,
                    );
                    self.pop_clip(out);
                }
            }
        }
        for child in &node.children {
            self.draw_layout_node(layout, *child, viewport, xf, shaper, out);
        }
        // 不透明度は子も含めて掛ける。
        if opacity < 1.0 {
            for item in &mut out[start..] {
                item.fade(opacity);
            }
        }
    }

    /// 切り取りを重ねる (`rect` は物理ピクセル)。外側の切り取りとの重なりだけを描く。
    fn push_clip(&mut self, rect: Rect, out: &mut Vec<DrawItem>) {
        let r = match self.clip_stack.last() {
            Some(outer) => intersect(*outer, rect),
            None => rect,
        };
        self.clip_stack.push(r);
        out.push(DrawItem::Clip(Some(r)));
    }

    /// 重ねた切り取りを 1 つ外す (外側の切り取りに戻る)。
    fn pop_clip(&mut self, out: &mut Vec<DrawItem>) {
        self.clip_stack.pop();
        out.push(DrawItem::Clip(self.clip_stack.last().copied()));
    }

    /// 論理ピクセルの矩形を、今の切り取りの中に収める (当たり判定)。
    fn clipped_logical(&self, r: Rect) -> Rect {
        match self.clip_stack.last() {
            Some(c) if self.draw_scale > 0.0 => {
                let s = self.draw_scale;
                intersect(Rect::new(c.x / s, c.y / s, c.width / s, c.height / s), r)
            }
            _ => r,
        }
    }

    /// スクロールする要素を描く前に、位置を決める。`area` はその padding box (論理ピクセル)。
    ///
    /// - 範囲 (`range`) に収める。
    /// - 寄せ方が end なら、見えるようになったとき (前のフレームで描いていない) と、いちばん下にいる間に
    ///   範囲が変わったときに、いちばん下にする。
    fn update_scroll(&mut self, id: UiId, anchor: ScrollAnchor, range: f32, area: Rect) -> f32 {
        let frame = self.frame_count;
        let st = self.scrolls.entry(id).or_default();
        let shown_now = st.drawn == 0 || st.drawn + 1 != frame;
        if shown_now {
            // 隠れている間に動き終わらなかった分は捨てる。
            st.offset = st.target;
        }
        if anchor == ScrollAnchor::End && (shown_now || (st.at_end() && st.range != range)) {
            st.offset = range;
            st.target = range;
        }
        st.offset = st.offset.clamp(0.0, range);
        st.target = st.target.clamp(0.0, range);
        st.range = range;
        st.drawn = frame;
        st.area = area;
        st.offset
    }

    /// スクロールバー (位置の目印)。padding box の右端に、中身のうち見えている割合の長さで描く。
    fn draw_scrollbar(
        &self,
        area: Rect,
        offset: f32,
        range: f32,
        zoom: f32,
        viewport: Viewport,
        out: &mut Vec<DrawItem>,
    ) {
        if range <= 0.0 || area.height <= 0.0 {
            return;
        }
        let total = area.height + range;
        let length = (area.height * area.height / total).max(area.height.min(16.0 * zoom));
        let y = area.y + (area.height - length) * (offset / range);
        let w = SCROLLBAR_WIDTH * zoom;
        let x = area.x + area.width - w - SCROLLBAR_GAP * zoom;
        let s = viewport.scale;
        out.push(DrawItem::RoundedRect {
            rect: scaled(Rect::new(x, y, w, length), s),
            color: Color::from_channels(255, 255, 255, 140),
            radius: [w * s / 2.0; 4],
            border: 0.0,
        });
    }

    /// 画像を `area` いっぱいに、縦横比を保って敷く (`background-size: cover; background-position: center`)。
    fn draw_cover(
        &mut self,
        image: ImageHandle,
        area: Rect,
        radius: [f32; 4],
        out: &mut Vec<DrawItem>,
    ) {
        let Some(&(w, h)) = self.image_sizes.get(&image) else {
            return;
        };
        if w == 0 || h == 0 || area.width <= 0.0 || area.height <= 0.0 {
            return;
        }
        let scale = (area.width / w as f32).max(area.height / h as f32);
        self.push_clip(area, out);
        out.push(DrawItem::Image {
            image,
            center_x: area.x + area.width / 2.0,
            center_y: area.y + area.height / 2.0,
            width: w as f32 * scale,
            height: h as f32 * scale,
            transform: IDENTITY,
            perspective: crate::draw::NO_PERSPECTIVE,
            alpha: 1.0,
            blend: Blend::Normal,
            // 角丸の箱なら、角の外も描かない。
            mask: radius
                .iter()
                .any(|r| *r > 0.0)
                .then_some(RoundedMask { rect: area, radius }),
        });
        self.pop_clip(out);
    }

    /// UI の文字 (Box・Link の `text`) を `area` (物理ピクセル) に描く。
    fn draw_text(
        &mut self,
        id: UiId,
        text: &crate::layout::LayoutText,
        area: Rect,
        scale: f32,
        shaper: &mut dyn TextShaper,
        out: &mut Vec<DrawItem>,
    ) {
        let fresh = self.text_shapes.get(&id).is_some_and(|c| {
            c.width == area.width.to_bits() && c.scale == scale.to_bits() && c.text == *text
        });
        if !fresh {
            let spans: Vec<TextSpan> = text
                .spans
                .iter()
                .map(|span| TextSpan {
                    text: span.text.clone(),
                    style: TextStyle {
                        size: span.style.size * scale,
                        ..span.style.clone()
                    },
                })
                .collect();
            // レイアウトが測った幅で折り返す。レイアウトは位置と大きさを論理ピクセルの整数に丸めるので、
            // 箱が測った幅より最大 1 論理ピクセル狭くなりうる。そのぶん余計に折り返さないよう足す。
            let slack = scale.max(1.0);
            let shaped = shaper.shape(
                &spans,
                ParagraphStyle {
                    max_width: area.width + slack,
                    line_height: text.line_height,
                    align: text.align,
                    base_size: DEFAULT_FONT_SIZE * scale,
                },
            );
            self.text_shapes.insert(
                id,
                TextShapeCache {
                    text: text.clone(),
                    width: area.width.to_bits(),
                    scale: scale.to_bits(),
                    shaped,
                },
            );
        }
        // 中央・右寄せは折り返しの幅 (`area.width + slack`) の中で行われるので、足した分 (の半分) だけ戻す。
        let shift = match text.align {
            TextAlign::Left => 0.0,
            TextAlign::Center => -scale.max(1.0) / 2.0,
            TextAlign::Right => -scale.max(1.0),
        };
        for glyph in &self.text_shapes[&id].shaped.glyphs {
            out.push(DrawItem::Glyph {
                key: glyph.key,
                x: area.x + glyph.x + shift,
                y: area.y + glyph.y,
                color: glyph.color,
            });
        }
    }

    /// Message Window を MessageArea の中に描く。`content` と `padding_box` は MessageArea の箱 (拡大を当てた論理ピクセル)。
    ///
    /// - 本文は `content` の幅で折り返し、`text_align` (受け継ぐ) で行を揃える。
    /// - 本文の塊は `align` (横。stretch なら幅いっぱい) と `justify` (縦) で置く。はみ出すときは始め (上) に寄せる
    ///   (CSS の auto margin と同じ。Web 版はそれで置く)。
    /// - `overflow` が hidden なら padding box の外を切り、scroll なら加えて縦にスクロールする (`scroll_anchor` も効く)。
    #[allow(clippy::too_many_arguments)]
    fn draw_message_area(
        &mut self,
        id: UiId,
        view: &NodeView,
        content_box: Rect,
        padding_box: Rect,
        viewport: Viewport,
        zoom: f32,
        shaper: &mut dyn TextShaper,
        out: &mut Vec<DrawItem>,
    ) {
        let Some(content) = self.contents.get(&id) else {
            return;
        };
        let area = scaled(content_box, viewport.scale);
        // 拡大の中にあれば、文字もその倍率で描く。
        let s = viewport.scale * zoom;
        let align = self.ui.text_align(id);
        let line_height = self.ui.line_height(id);
        let fresh = self.message_shapes.get(&id).is_some_and(|c| {
            c.generation == content.generation()
                && c.width == area.width.to_bits()
                && c.scale == s.to_bits()
                && c.align == align
                && c.line_height == line_height
        });
        if !fresh {
            // 断片がフォントを指定していなければ MessageArea (とその祖先) のものを受け継ぐ。
            let inherited = self.ui.font(id);
            let mut spans: Vec<TextSpan> = content
                .fragments()
                .map(|f| TextSpan {
                    text: f.text.clone(),
                    style: TextStyle {
                        size: font_size(f, viewport) * s,
                        weight: f.weight,
                        color: f.color,
                        family: f.font.clone().or_else(|| inherited.clone()),
                    },
                })
                .collect();
            // 末尾の改行 1 つは空の行を作らない (CSS の `white-space: pre-wrap` と同じ。Web 版と揃える)。
            // 本文の塊の高さ (縦の置き方とスクロールの範囲) に効く。前の文字の位置は変わらない。
            if let Some(last) = spans.iter_mut().rev().find(|span| !span.text.is_empty())
                && last.text.ends_with('\n')
            {
                last.text.pop();
            }
            let shaped = shaper.shape(
                &spans,
                ParagraphStyle {
                    max_width: area.width,
                    line_height,
                    align,
                    base_size: DEFAULT_FONT_SIZE * s,
                },
            );
            self.message_shapes.insert(
                id,
                ShapeCache {
                    generation: content.generation(),
                    width: area.width.to_bits(),
                    scale: s.to_bits(),
                    align,
                    line_height,
                    shaped,
                },
            );
        }
        let shaped = &self.message_shapes[&id].shaped;
        let (text_w, text_h) = (shaped.width, shaped.height);
        // 横: 行は `area` の幅の中で `text_align` に揃えてある。塊を幅 `text_w` に縮めて `align` で置いたときとの差だけずらす。
        let dx = match view.align {
            None | Some(Align::Stretch) => 0.0,
            Some(a) => {
                let place = match a {
                    Align::Start | Align::Stretch => 0.0,
                    Align::Center => 0.5,
                    Align::End => 1.0,
                };
                let line = match align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => 0.5,
                    TextAlign::Right => 1.0,
                };
                (area.width - text_w).max(0.0) * (place - line)
            }
        };
        // 縦: 子が 1 つの flex の `justify-content` と同じ (between は始め、around・evenly は中央)。
        let place = match view.justify {
            None | Some(Justify::Start) | Some(Justify::SpaceBetween) => 0.0,
            Some(Justify::Center) | Some(Justify::SpaceAround) | Some(Justify::SpaceEvenly) => 0.5,
            Some(Justify::End) => 1.0,
        };
        let mut dy = (area.height - text_h).max(0.0) * place;
        let clip = view.overflow != Overflow::Visible;
        if clip {
            self.push_clip(scaled(padding_box, viewport.scale), out);
        }
        let mut scroll = None;
        if view.overflow == Overflow::Scroll {
            // 範囲と位置は拡大する前の論理ピクセル (Box の子のスクロールと同じ)。
            let range = ((text_h - area.height) / s).max(0.0);
            let offset = self.update_scroll(id, view.scroll_anchor, range, padding_box);
            dy -= offset * s;
            scroll = Some((offset, range));
        }
        let (content, shaped) = (&self.contents[&id], &self.message_shapes[&id].shaped);
        for glyph in &shaped.glyphs {
            // まだ出ていない文字は描かない (場所は整形で取ってあるので行は動かない)。
            if glyph.char_index >= content.revealed(glyph.span) {
                continue;
            }
            out.push(DrawItem::Glyph {
                key: glyph.key,
                x: area.x + dx + glyph.x,
                y: area.y + dy + glyph.y,
                color: glyph.color,
            });
        }
        if let Some((offset, range)) = scroll {
            self.draw_scrollbar(padding_box, offset, range, zoom, viewport, out);
        }
        if clip {
            self.pop_clip(out);
        }
    }

    fn check_canvas(&self, canvas: UiId) -> Result<(), UiError> {
        if self.ui.kind(canvas) == Some(ElementKind::Canvas) {
            Ok(())
        } else {
            Err(UiError(format!("ui element {canvas} is not a Canvas")))
        }
    }

    fn content_mut(&mut self, ui: UiId) -> Result<&mut MessageContent, UiError> {
        self.contents
            .get_mut(&ui)
            .ok_or_else(|| UiError(format!("ui element {ui} is not a MessageArea")))
    }

    fn finish_call(&mut self) {
        self.call = None;
        self.call_finished = true;
    }
}

/// 動画の絵のテクスチャの番号の始まり (画像の番号はパスごとに 1 から振るので、重ならないよう離す)。
const VIDEO_IMAGES: u32 = 0x8000_0000;

/// パスの画像の番号。初めてのパスなら番号を振って読み込みを依頼する。
fn register_image(
    images: &mut HashMap<String, ImageHandle>,
    requests: &mut Vec<ImageRequest>,
    path: &str,
) -> Result<ImageHandle, String> {
    let path = normalize_asset_path(path)?;
    if let Some(image) = images.get(&path) {
        return Ok(*image);
    }
    let image = ImageHandle(images.len() as u32 + 1);
    images.insert(path.clone(), image);
    requests.push(ImageRequest { image, path });
    Ok(image)
}

fn font_size(fragment: &Fragment, viewport: Viewport) -> f32 {
    let base = match fragment.size_unit {
        SizeUnit::Vw => viewport.width,
        SizeUnit::Vh => viewport.height,
    };
    base * fragment.size_value / 100.0
}

/// 描く位置の変換 (論理ピクセル)。`x' = ox + x * k` (拡大の積み重ね)。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Transform {
    k: f32,
    ox: f32,
    oy: f32,
}

impl Transform {
    const IDENTITY: Self = Self {
        k: 1.0,
        ox: 0.0,
        oy: 0.0,
    };

    /// `frame` の中央を中心に `scale` 倍してから、この変換を当てる。
    fn then_scale_about(self, frame: Rect, scale: f32) -> Self {
        let cx = frame.x + frame.width / 2.0;
        let cy = frame.y + frame.height / 2.0;
        Self {
            k: self.k * scale,
            ox: self.ox + cx * (1.0 - scale) * self.k,
            oy: self.oy + cy * (1.0 - scale) * self.k,
        }
    }

    /// (`dx`, `dy`) (論理ピクセル) ずらしてから、この変換を当てる。
    fn then_translate(self, dx: f32, dy: f32) -> Self {
        Self {
            k: self.k,
            ox: self.ox + dx * self.k,
            oy: self.oy + dy * self.k,
        }
    }

    fn rect(self, r: Rect) -> Rect {
        Rect::new(
            self.ox + r.x * self.k,
            self.oy + r.y * self.k,
            r.width * self.k,
            r.height * self.k,
        )
    }
}

/// 2 つの矩形の重なり (重ならなければ大きさ 0)。
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

fn scaled(rect: Rect, scale: f32) -> Rect {
    Rect::new(
        rect.x * scale,
        rect.y * scale,
        rect.width * scale,
        rect.height * scale,
    )
}

/// canvas のオブジェクトを作るときの値 (x, y, w, h, alpha, theta)。
fn placement(x: f32, y: f32, width: f32, height: f32, alpha: f32, theta: f32) -> Placement {
    [x, y, width, height, alpha, theta].map(f64::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{GlyphKey, ShapedGlyph};

    /// 1 文字 1 グリフ、等幅で並べるだけの整形。
    struct Mono;

    impl TextShaper for Mono {
        fn shape(&mut self, spans: &[TextSpan], _: ParagraphStyle) -> ShapedText {
            let mut glyphs = Vec::new();
            for (span, s) in spans.iter().enumerate() {
                for (i, _) in s.text.chars().enumerate() {
                    glyphs.push(ShapedGlyph {
                        key: GlyphKey {
                            font: 0,
                            glyph: i as u32,
                            size: 0,
                            weight: 400,
                        },
                        x: glyphs.len() as f32 * 10.0,
                        y: 10.0,
                        color: s.style.color,
                        span,
                        char_index: i,
                    });
                }
            }
            ShapedText {
                glyphs,
                width: 100.0,
                height: 20.0,
            }
        }
    }

    /// どのノードも画面全体に置くだけのレイアウト。
    struct Full;

    impl Layouter for Full {
        fn layout(
            &mut self,
            tree: &LayoutTree,
            viewport: Viewport,
            _: &mut dyn TextShaper,
        ) -> Vec<LayoutBox> {
            let r = Rect::new(0.0, 0.0, viewport.width, viewport.height);
            vec![
                LayoutBox {
                    frame: r,
                    content: r,
                    padding_box: r,
                    scroll_range: 0.0,
                };
                tree.nodes.len()
            ]
        }
    }

    /// 要素を作り、種類ごとに要る property を埋める (ランタイムは既定の値を持たない)。
    fn create(e: &mut Engine, id: UiId, kind: i32) {
        e.apply(Syscall::UiCreate { id, kind }).unwrap();
        e.ui.fill_required(id);
    }

    fn engine_with_scene() -> Engine {
        let mut e = Engine::new();
        for (id, kind) in [(1, 0), (2, 1), (3, 8), (4, 9)] {
            create(&mut e, id, kind);
        }
        let calls = [
            Syscall::UiPushChild {
                parent: 2,
                child: 3,
            },
            Syscall::UiPushChild {
                parent: 2,
                child: 4,
            },
            Syscall::UiPushChild {
                parent: 1,
                child: 2,
            },
        ];
        for c in calls {
            e.apply(c).unwrap();
        }
        e
    }

    fn push(e: &mut Engine, text: &str, speed: f32) {
        e.apply(Syscall::MessagePushText {
            ui: 4,
            text: text.into(),
            speed,
            size_unit: 0,
            size_value: 2.0,
            weight: 400,
            r: 255,
            g: 255,
            b: 255,
            a: 255,
            font: String::new(),
        })
        .unwrap();
    }

    fn glyph_count(e: &mut Engine) -> usize {
        let list = e.frame(Viewport::new(1280.0, 720.0, 1.0), &mut Mono, &mut Full);
        list.items
            .iter()
            .filter(|i| matches!(i, DrawItem::Glyph { .. }))
            .count()
    }

    #[test]
    fn reveals_glyphs_over_time() {
        let mut e = engine_with_scene();
        push(&mut e, "abcd", 10.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        assert_eq!(glyph_count(&mut e), 0);
        e.update(250.0);
        assert_eq!(glyph_count(&mut e), 2);
        assert!(e.is_animating());
    }

    #[test]
    fn draws_message_area_background_behind_text() {
        let mut e = engine_with_scene();
        e.apply(Syscall::UiSetProperty {
            state: 0,
            s: None,
            id: 4,
            kind: 10,
            u1: 0,
            u2: 0,
            u3: 0,
            u4: 191,
            i1: 0,
            i2: 0,
            f: 0.0,
        })
        .unwrap();
        push(&mut e, "ab", 0.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        e.update(0.0);
        let list = e.frame(Viewport::new(1280.0, 720.0, 2.0), &mut Mono, &mut Full);
        // canvas (切り取りの範囲だけ) の上に、背景が先 (下)、文字が後 (上)。HiDPI では物理ピクセルに直っている。
        let full = Rect::new(0.0, 0.0, 2560.0, 1440.0);
        assert_eq!(list.items[0], DrawItem::Clip(Some(full)));
        assert_eq!(list.items[1], DrawItem::Clip(None));
        assert_eq!(
            list.items[2],
            DrawItem::Rect {
                rect: full,
                color: Color::rgba(0, 0, 0, 191)
            }
        );
        assert!(matches!(list.items[3], DrawItem::Glyph { .. }));
    }

    /// 1 行目の最初の文字の位置。
    fn first_glyph(list: &DrawList) -> (f32, f32) {
        list.items
            .iter()
            .find_map(|i| match i {
                DrawItem::Glyph { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn message_area_places_its_text_by_align_and_justify() {
        let mut e = engine_with_scene();
        push(&mut e, "ab", 0.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        e.update(0.0);
        let vp = Viewport::new(1280.0, 720.0, 1.0);
        // 既定は左上 (幅いっぱいに折り返す)。
        assert_eq!(first_glyph(&e.frame(vp, &mut Mono, &mut Full)), (0.0, 10.0));
        // 塊 (幅 100・高さ 20) を横の中央・縦の下に置く。
        set(&mut e, 4, 20, 1);
        set(&mut e, 4, 21, 2);
        assert_eq!(
            first_glyph(&e.frame(vp, &mut Mono, &mut Full)),
            (590.0, 710.0)
        );
        // 行は幅いっぱいの中で揃えてあるので (`Centered`)、塊を縮めたときとの差だけずらす。
        // 揃えが変わったら整形し直す (前の整形を使い回せば 590 + 590 になる)。
        set(&mut e, 4, 19, 1);
        assert_eq!(
            first_glyph(&e.frame(vp, &mut Centered, &mut Full)),
            (590.0, 710.0)
        );
    }

    #[test]
    fn message_area_text_taller_than_the_box_starts_at_the_top() {
        let mut e = engine_with_scene();
        push(&mut e, "ab", 0.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        e.update(0.0);
        set(&mut e, 4, 21, 1);
        let list = e.frame(Viewport::new(1280.0, 720.0, 1.0), &mut Tall, &mut Full);
        assert_eq!(first_glyph(&list), (0.0, 10.0));
    }

    #[test]
    fn message_area_clips_and_scrolls_its_text() {
        let mut e = engine_with_scene();
        push(&mut e, "ab", 0.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        e.update(0.0);
        let vp = Viewport::new(1280.0, 720.0, 1.0);
        let full = Rect::new(0.0, 0.0, 1280.0, 720.0);
        set(&mut e, 4, 31, 1);
        let list = e.frame(vp, &mut Tall, &mut Full);
        assert!(list.items.contains(&DrawItem::Clip(Some(full))));
        assert!(!e.scrolls.contains_key(&4));
        // スクロール: 範囲は本文の高さ (1000) から箱の高さを引いた分。end なら最新 (下) を見せる。
        set(&mut e, 4, 31, 2);
        set(&mut e, 4, 32, 1);
        let list = e.frame(vp, &mut Tall, &mut Full);
        assert_eq!(e.scrolls[&4].range, 280.0);
        assert_eq!(first_glyph(&list), (0.0, 10.0 - 280.0));
        // ホイールで動き、そのホイールは std に渡さない。
        e.pointer_move(100.0, 100.0);
        e.wheel(-1, 0);
        e.update(1000.0);
        let list = e.frame(vp, &mut Tall, &mut Full);
        assert_eq!(first_glyph(&list).1, 10.0 - 280.0 + WHEEL_STEP);
        assert!(e.queue.iter().all(|ev| ev.kind != event::kind::WHEEL));
    }

    #[test]
    fn message_area_does_not_shape_a_trailing_newline_as_an_empty_line() {
        let mut e = engine_with_scene();
        push(&mut e, "ab\n", 0.0);
        push(&mut e, "", 0.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        e.update(0.0);
        let mut rec = Recording(Vec::new());
        e.frame(Viewport::new(1280.0, 720.0, 1.0), &mut rec, &mut Full);
        assert_eq!(rec.0, vec!["ab".to_string(), String::new()]);
    }

    /// 渡された断片の文字を覚える整形。
    struct Recording(Vec<String>);

    impl TextShaper for Recording {
        fn shape(&mut self, spans: &[TextSpan], p: ParagraphStyle) -> ShapedText {
            self.0 = spans.iter().map(|s| s.text.clone()).collect();
            Mono.shape(spans, p)
        }
    }

    /// 行を幅の中で中央に揃える整形 (幅 100 の塊)。
    struct Centered;

    impl TextShaper for Centered {
        fn shape(&mut self, spans: &[TextSpan], p: ParagraphStyle) -> ShapedText {
            let mut t = Mono.shape(spans, p);
            for g in &mut t.glyphs {
                g.x += (p.max_width - t.width) / 2.0;
            }
            t
        }
    }

    /// 高さ 1000 の段落になる整形。
    struct Tall;

    impl TextShaper for Tall {
        fn shape(&mut self, spans: &[TextSpan], p: ParagraphStyle) -> ShapedText {
            ShapedText {
                height: 1000.0,
                ..Mono.shape(spans, p)
            }
        }
    }

    /// Hover (9) を除くすべて。
    const ALL: i32 = 0x1ff;
    const WITH_HOVER: i32 = 0x3ff;

    fn event(e: &mut Engine) -> Event {
        match e.take_call_result() {
            CallValue::Event(ev) => ev,
            other => panic!("expected an event, got {other:?}"),
        }
    }

    fn int(e: &mut Engine) -> i32 {
        match e.take_call_result() {
            CallValue::Int(v) => v,
            other => panic!("expected an int, got {other:?}"),
        }
    }

    #[test]
    fn wait_event_returns_queued_events_by_mask_and_times_out() {
        let mut e = engine_with_scene();
        // 溜まっているものはすぐ返る。mask に入らないものは溜めたまま。
        e.key(0x28, true, false);
        e.wheel(1, 0);
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: -1,
                mask: 1 << event::kind::WHEEL
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e), Event::new(event::kind::WHEEL, 1, 0));
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: -1,
                mask: ALL
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e), Event::new(event::kind::KEY_DOWN, 0x28, 0));
        // 何も無ければ待つ。来たら返る。
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: -1,
                mask: ALL
            }),
            CallStatus::Pending
        );
        e.key(0x28, false, false);
        assert!(e.take_finished_call());
        assert_eq!(event(&mut e), Event::new(event::kind::KEY_UP, 0x28, 0));
        // 時間切れ (エンジン時計)。timeout 0 はすぐ返る。
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 100,
                mask: ALL
            }),
            CallStatus::Pending
        );
        e.update(60.0);
        assert!(!e.take_finished_call());
        e.update(60.0);
        assert!(e.take_finished_call());
        assert_eq!(event(&mut e), Event::TIMEOUT);
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 0,
                mask: ALL
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e), Event::TIMEOUT);
    }

    #[test]
    fn focus_loss_releases_held_keys_and_events_are_not_queued_outside_a_scene() {
        let mut e = Engine::new();
        e.key(0x04, true, false);
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 0,
                mask: ALL
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e), Event::TIMEOUT, "no scene yet");

        let mut e = engine_with_scene();
        e.key(0x04, true, false);
        e.key(0x16, true, true);
        e.focus_lost();
        let mut kinds = Vec::new();
        while e.begin_call(&Syscall::WaitEvent {
            timeout: 0,
            mask: ALL,
        }) == CallStatus::Done
        {
            let ev = event(&mut e);
            if ev == Event::TIMEOUT {
                break;
            }
            kinds.push((ev.kind, ev.a, ev.b));
        }
        assert_eq!(
            kinds,
            vec![
                (event::kind::KEY_DOWN, 0x04, 0),
                (event::kind::KEY_DOWN, 0x16, 1),
                (event::kind::KEY_UP, 0x04, 0),
                (event::kind::KEY_UP, 0x16, 0),
            ]
        );
    }

    #[test]
    fn skip_mode_draws_only_the_loading_screen() {
        let mut e = engine_with_scene();
        let vp = Viewport::new(1280.0, 720.0, 2.0);
        let normal = e.frame(vp, &mut Mono, &mut Full);
        e.apply(Syscall::SetSkip { on: true }).unwrap();
        let list = e.frame(vp, &mut Mono, &mut Full);
        assert_eq!(list.clear, Color::BLACK);
        assert_eq!(list.items.len(), LOADING_TEXT.chars().count());
        // Mono は幅 100・高さ 20 を返す。物理ピクセル (2560x1440) の中央に置く。
        let DrawItem::Glyph { x, y, color, .. } = list.items[0] else {
            panic!("the loading screen must be only glyphs");
        };
        assert_eq!((x, y, color), (1230.0, 720.0, Color::WHITE));
        e.apply(Syscall::SetSkip { on: false }).unwrap();
        assert_eq!(e.frame(vp, &mut Mono, &mut Full).items.len(), normal.items.len());
    }

    #[test]
    fn skip_mode_does_not_wait() {
        let mut e = engine_with_scene();
        e.apply(Syscall::SetSkip { on: true }).unwrap();
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 1000,
                mask: 1
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e), Event::TIMEOUT);
        e.apply(Syscall::SetSkip { on: false }).unwrap();
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 1000,
                mask: 1
            }),
            CallStatus::Pending
        );
    }

    #[test]
    fn transitions_fired_while_skipping_are_finished_and_nothing_runs_after_skip_ends() {
        let mut e = engine_with_scene();
        create_object(&mut e, 10, "a.png");
        e.apply(Syscall::SetSkip { on: true }).unwrap();
        // 早送りの間の発火 (sync 印でもそうでなくても) は、その場で終端まで進む。
        animate_to(&mut e, 10, 0, 20.0, 0, 1000);
        e.apply(Syscall::StartTransitions { sync: 0 }).unwrap();
        assert!(
            !e.is_animating(),
            "a free transition fired while skipping must be finished at once"
        );
        animate_to(&mut e, 10, 1, 20.0, 500, 1000);
        e.apply(Syscall::StartTransitions { sync: 1 }).unwrap();
        assert_eq!(e.begin_call(&Syscall::HasSynced), CallStatus::Done);
        assert_eq!(
            int(&mut e),
            0,
            "a sync transition fired while skipping must be finished at once"
        );
        // 早送りを終えても、何も動き出さない。
        e.apply(Syscall::SetSkip { on: false }).unwrap();
        assert!(!e.is_animating());
        e.update(16.0);
        assert!(!e.is_animating());
    }

    #[test]
    fn reveal_is_completed_on_request_and_its_end_is_notified() {
        let mut e = engine_with_scene();
        push(&mut e, "abcd", 1.0);
        e.apply(Syscall::MessageFlush { ui: 4 }).unwrap();
        assert_eq!(
            e.begin_call(&Syscall::IsRevealing { ui: 4 }),
            CallStatus::Done
        );
        assert_eq!(int(&mut e), 1);
        assert_eq!(
            e.begin_call(&Syscall::RevealAll { ui: 4 }),
            CallStatus::Done
        );
        assert_eq!(int(&mut e), 1);
        assert_eq!(glyph_count(&mut e), 4);
        assert_eq!(
            e.begin_call(&Syscall::RevealAll { ui: 4 }),
            CallStatus::Done
        );
        assert_eq!(int(&mut e), 0, "nothing left to reveal");
        let mask = 1 << event::kind::NOTIFY;
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent { timeout: 0, mask }),
            CallStatus::Done
        );
        assert_eq!(
            event(&mut e),
            Event::new(event::kind::NOTIFY, event::notify::REVEAL_FINISHED, 4)
        );
    }

    fn create_object(e: &mut Engine, id: u32, path: &str) {
        e.apply(Syscall::CreateObject {
            id,
            canvas: 3,
            path: path.into(),
            z_index: 0,
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            alpha: 255.0,
            theta: 0.0,
            parent: 0,
            units: 0,
            fit: 0,
                reference: 0,
        })
        .unwrap();
    }

    /// `(id, param)` を `duration` かけて `target` へ動かすアニメーションを積む (式は `mix(from, target, progress)`)。
    fn animate_to(e: &mut Engine, id: u32, param: i32, target: f32, after: i32, duration: i32) {
        e.apply(Syscall::CreateExpression { expr: 1 }).unwrap();
        for (op, value) in [(3, 0.0), (0, target), (2, 0.0), (31, 0.0)] {
            e.apply(Syscall::PushExpression { expr: 1, op, value })
                .unwrap();
        }
        e.apply(Syscall::AttachAnimation {
            handle: id * 100 + param as u32,
            id,
            param,
            composite: 0,
            expr: 1,
            after,
            duration,
            flags: 1,
        })
        .unwrap();
    }

    #[test]
    fn requests_each_image_once_and_draws_after_load() {
        let mut e = engine_with_scene();
        create_object(&mut e, 10, "a.png");
        create_object(&mut e, 11, "./a.png");
        let requests = e.take_image_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "a.png");
        let images = |e: &mut Engine| {
            e.frame(Viewport::new(100.0, 100.0, 1.0), &mut Mono, &mut Full)
                .items
                .iter()
                .filter(|i| matches!(i, DrawItem::Image { .. }))
                .count()
        };
        assert_eq!(images(&mut e), 0);
        e.image_loaded(requests[0].image, 4, 4);
        assert_eq!(images(&mut e), 2);
    }

    #[test]
    fn rejects_escaping_asset_paths_and_non_canvas_targets() {
        let mut e = engine_with_scene();
        let mut bad = |canvas: u32, path: &str| {
            e.apply(Syscall::CreateObject {
                id: 99,
                canvas,
                path: path.into(),
                z_index: 0,
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
                alpha: 255.0,
                theta: 0.0,
                parent: 0,
                units: 0,
                fit: 0,
                reference: 0,
            })
            .is_err()
        };
        assert!(bad(3, "../x.png"));
        assert!(bad(4, "x.png"));
    }

    #[test]
    fn sync_is_queried_completed_and_its_end_is_notified() {
        let mut e = engine_with_scene();
        create_object(&mut e, 10, "a.png");
        animate_to(&mut e, 10, 0, 20.0, 0, 1000);
        e.apply(Syscall::StartTransitions { sync: 1 }).unwrap();
        assert_eq!(e.begin_call(&Syscall::HasSynced), CallStatus::Done);
        assert_eq!(int(&mut e), 1);
        let mask = 1 << event::kind::NOTIFY;
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent { timeout: -1, mask }),
            CallStatus::Pending
        );
        e.update(500.0);
        assert!(!e.take_finished_call());
        e.update(600.0);
        assert!(e.take_finished_call());
        assert_eq!(
            event(&mut e),
            Event::new(event::kind::NOTIFY, event::notify::SYNC_FINISHED, 0)
        );

        animate_to(&mut e, 10, 0, 0.0, 0, 1000);
        e.apply(Syscall::StartTransitions { sync: 1 }).unwrap();
        assert_eq!(e.begin_call(&Syscall::CompleteSynced), CallStatus::Done);
        assert_eq!(int(&mut e), 1);
        assert!(!e.is_animating());
        assert_eq!(e.begin_call(&Syscall::HasSynced), CallStatus::Done);
        assert_eq!(int(&mut e), 0);
    }

    /// 画面の右半分を SceneStartButton、ほかを画面全体に置くレイアウト。
    struct ButtonOnRight;

    impl Layouter for ButtonOnRight {
        fn layout(
            &mut self,
            tree: &LayoutTree,
            viewport: Viewport,
            _: &mut dyn TextShaper,
        ) -> Vec<LayoutBox> {
            let full = Rect::new(0.0, 0.0, viewport.width, viewport.height);
            let right = Rect::new(
                viewport.width / 2.0,
                0.0,
                viewport.width / 2.0,
                viewport.height,
            );
            (0..tree.nodes.len())
                .map(|i| {
                    let r = if i == tree.nodes.len() - 1 {
                        right
                    } else {
                        full
                    };
                    LayoutBox {
                        frame: r,
                        content: r,
                        padding_box: r,
                        scroll_range: 0.0,
                    }
                })
                .collect()
        }
    }

    /// 画面の右半分に置いた Box (5) を足す。
    fn with_box_on_right() -> Engine {
        let mut e = engine_with_scene();
        create(&mut e, 5, 2);
        e.apply(Syscall::UiPushChild {
            parent: 2,
            child: 5,
        })
        .unwrap();
        e.frame(
            Viewport::new(100.0, 100.0, 1.0),
            &mut Mono,
            &mut ButtonOnRight,
        );
        e
    }

    fn next_event(e: &mut Engine) -> Event {
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 0,
                mask: ALL
            }),
            CallStatus::Done
        );
        event(e)
    }

    #[test]
    fn hover_is_reported_when_the_element_under_the_pointer_changes() {
        let mut e = with_box_on_right();
        let next_hover_event = |e: &mut Engine| {
            assert_eq!(
                e.begin_call(&Syscall::WaitEvent {
                    timeout: 0,
                    mask: WITH_HOVER
                }),
                CallStatus::Done
            );
            event(e)
        };
        e.pointer_move(75.0, 50.0);
        e.pointer_move(80.0, 50.0);
        e.pointer_move(25.0, 50.0);
        e.pointer_move(76.0, 50.0);
        // 溜まっている Hover は最新のものだけ。
        let ev = next_hover_event(&mut e);
        assert_eq!(
            (ev.kind, ev.a >> 8, ev.b),
            (event::kind::HOVER, event::target::UI, 5)
        );
        assert_eq!(
            e.begin_call(&Syscall::WaitEvent {
                timeout: 0,
                mask: WITH_HOVER
            }),
            CallStatus::Done
        );
        assert_eq!(event(&mut e).kind, event::kind::TIMEOUT);
        // 箱の上で hover の値が効き、押している間は active も付く。
        e.apply(Syscall::UiSetProperty {
            id: 5,
            state: 2,
            kind: 29,
            u1: 0,
            u2: 0,
            u3: 0,
            u4: 0,
            i1: 0,
            i2: 0,
            f: 0.5,
            s: None,
        })
        .unwrap();
        assert_eq!(e.ui.node_view(5).unwrap().opacity, 1.0);
        e.pointer(event::button::LEFT, true, 76.0, 50.0);
        assert_eq!(e.ui.node_view(5).unwrap().opacity, 0.5);
        e.pointer(event::button::LEFT, false, 76.0, 50.0);
        assert_eq!(e.ui.node_view(5).unwrap().opacity, 1.0);
        // 外に出た。
        e.pointer_left();
        let mut last = None;
        while let ev = next_hover_event(&mut e)
            && ev.kind != event::kind::TIMEOUT
        {
            last = Some(ev);
        }
        assert_eq!(
            last.map(|ev| (ev.kind, ev.b)),
            Some((event::kind::HOVER, 0))
        );
    }

    #[test]
    fn delete_removes_the_element_and_its_descendants() {
        let mut e = with_box_on_right();
        create(&mut e, 6, 2);
        e.apply(Syscall::UiPushChild {
            parent: 5,
            child: 6,
        })
        .unwrap();
        e.apply(Syscall::UiDelete { ui: 5 }).unwrap();
        assert!(e.ui.kind(5).is_none());
        assert!(e.ui.kind(6).is_none());
        // 親 (ScenePage) は残る。
        assert!(e.ui.kind(2).is_some());
        // 消したものはもう消せない。
        assert!(e.apply(Syscall::UiDelete { ui: 5 }).is_err());
    }

    #[test]
    fn clicks_report_the_deepest_element_and_coordinates_inside_it() {
        let mut e = with_box_on_right();
        e.pointer(event::button::RIGHT, true, 75.0, 25.0);
        let ev = next_event(&mut e);
        assert_eq!(ev.kind, event::kind::CLICK_DOWN);
        assert_eq!(ev.a & 0xff, event::button::RIGHT);
        assert_eq!(ev.a >> 8, event::target::UI);
        assert_eq!(ev.b, 5);
        assert!(ev.x.abs() < 1e-3 && (ev.y - 25.0).abs() < 1e-3, "{ev:?}");
    }

    #[test]
    fn a_pressed_element_is_captured_until_release() {
        let mut e = with_box_on_right();
        e.pointer(event::button::LEFT, true, 75.0, 50.0);
        assert_eq!(next_event(&mut e).b, 5);
        // 押したまま左へ動かすと、つかんだ Box の外でも Box に対する座標で届く。
        e.pointer_move(25.0, 50.0);
        let ev = next_event(&mut e);
        assert_eq!((ev.kind, ev.b), (event::kind::POINTER_MOVE, 5));
        assert!((ev.x + 100.0).abs() < 1e-3, "{ev:?}");
        e.pointer(event::button::LEFT, false, 25.0, 50.0);
        let ev = next_event(&mut e);
        assert_eq!((ev.kind, ev.b), (event::kind::CLICK_UP, 5));
        // 離した後の動きは届かない。
        e.pointer_move(30.0, 50.0);
        assert_eq!(next_event(&mut e), Event::TIMEOUT);
    }

    #[test]
    fn hidden_elements_are_not_hit_and_close_is_an_event() {
        let mut e = engine_with_scene();
        create(&mut e, 5, 2);
        e.apply(Syscall::UiPushChild {
            parent: 2,
            child: 5,
        })
        .unwrap();
        e.apply(Syscall::UiSetProperty {
            state: 0,
            s: None,
            id: 5,
            kind: 18,
            u1: 1,
            u2: 0,
            u3: 0,
            u4: 0,
            i1: 0,
            i2: 0,
            f: 0.0,
        })
        .unwrap();
        e.frame(
            Viewport::new(100.0, 100.0, 1.0),
            &mut Mono,
            &mut ButtonOnRight,
        );
        e.pointer(event::button::LEFT, true, 75.0, 50.0);
        assert_ne!(next_event(&mut e).b, 5);
        e.close_requested();
        let ev = loop {
            let ev = next_event(&mut e);
            if ev.kind != event::kind::CLICK_DOWN {
                break ev;
            }
        };
        assert_eq!(ev.kind, event::kind::CLOSE);
    }

    /// 画面の右半分のスクロールする Box (5) と、その中の高さ 300 の Box (6)。スクロールできる量は 200。
    /// `container` は木の後ろから数えたスクロールする Box の位置 (それより後ろは中身)。
    struct ScrollOnRight {
        container: usize,
    }

    impl Layouter for ScrollOnRight {
        fn layout(
            &mut self,
            tree: &LayoutTree,
            viewport: Viewport,
            _: &mut dyn TextShaper,
        ) -> Vec<LayoutBox> {
            let full = Rect::new(0.0, 0.0, viewport.width, viewport.height);
            let right = Rect::new(50.0, 0.0, 50.0, 100.0);
            let tall = Rect::new(50.0, 0.0, 50.0, 300.0);
            let n = tree.nodes.len();
            (0..n)
                .map(|i| {
                    let c = n - self.container;
                    let (r, range) = if i > c {
                        (tall, 0.0)
                    } else if i == c {
                        (right, 200.0)
                    } else {
                        (full, 0.0)
                    };
                    LayoutBox {
                        frame: r,
                        content: r,
                        padding_box: r,
                        scroll_range: range,
                    }
                })
                .collect()
        }
    }

    fn set(e: &mut Engine, id: u32, kind: i32, u1: i32) {
        e.apply(Syscall::UiSetProperty {
            state: 0,
            s: None,
            id,
            kind,
            u1,
            u2: 0,
            u3: 0,
            u4: 0,
            i1: 0,
            i2: 0,
            f: 0.0,
        })
        .unwrap();
    }

    fn scroll_engine(anchor: i32) -> Engine {
        let mut e = engine_with_scene();
        create(&mut e, 5, 2);
        create(&mut e, 6, 2);
        e.apply(Syscall::UiPushChild {
            parent: 5,
            child: 6,
        })
        .unwrap();
        e.apply(Syscall::UiPushChild {
            parent: 2,
            child: 5,
        })
        .unwrap();
        set(&mut e, 5, 31, 2);
        set(&mut e, 5, 32, anchor);
        e
    }

    fn draw_scroll(e: &mut Engine) -> DrawList {
        draw_scroll_with(e, 2)
    }

    fn draw_scroll_with(e: &mut Engine, container: usize) -> DrawList {
        e.frame(
            Viewport::new(100.0, 100.0, 1.0),
            &mut Mono,
            &mut ScrollOnRight { container },
        )
    }

    #[test]
    fn a_scroll_box_clips_and_shifts_its_children_and_the_wheel_scrolls_it() {
        let mut e = scroll_engine(0);
        let list = draw_scroll(&mut e);
        assert!(
            list.items
                .contains(&DrawItem::Clip(Some(Rect::new(50.0, 0.0, 50.0, 100.0))))
        );
        assert_eq!(e.scrolls[&5].offset, 0.0);
        // 上端にいる。上へは動かず、std にも渡さない。
        e.pointer_move(75.0, 50.0);
        e.wheel(-1, 0);
        assert_eq!(e.scrolls[&5].offset, 0.0);
        e.wheel(1, 0);
        // 行き先だけが動き、描く位置は時間をかけて近づく。
        assert_eq!(e.scrolls[&5].target, WHEEL_STEP);
        assert_eq!(e.scrolls[&5].offset, 0.0);
        assert!(e.is_animating());
        e.update(SCROLL_EASE_MS);
        let mid = e.scrolls[&5].offset;
        assert!(0.0 < mid && mid < WHEEL_STEP, "{mid}");
        e.update(1000.0);
        assert_eq!(e.scrolls[&5].offset, WHEEL_STEP);
        draw_scroll(&mut e);
        assert!(!e.is_animating());
        // 子は上へずれ、当たり判定は切り取りの中だけ。
        let child = e.hits.iter().find(|(id, _)| *id == 6).unwrap().1;
        assert_eq!(child, Rect::new(50.0, 0.0, 50.0, 100.0));
        // 範囲を超えない。
        e.wheel(10, 0);
        assert_eq!(e.scrolls[&5].target, 200.0);
        // ホイールのイベントは std に渡していない。外で回せば渡す。
        assert!(e.queue.iter().all(|ev| ev.kind != event::kind::WHEEL));
        e.pointer_move(25.0, 50.0);
        e.wheel(1, 0);
        assert!(e.queue.iter().any(|ev| ev.kind == event::kind::WHEEL));
    }

    #[test]
    fn an_end_anchored_scroll_box_starts_at_the_end_and_again_when_shown() {
        let mut e = scroll_engine(1);
        draw_scroll(&mut e);
        assert_eq!(e.scrolls[&5].offset, 200.0);
        e.pointer_move(75.0, 50.0);
        e.wheel(-2, 0);
        e.update(1000.0);
        draw_scroll(&mut e);
        assert_eq!(e.scrolls[&5].offset, 200.0 - 2.0 * WHEEL_STEP);
        // 隠して見せ直すと、いちばん下に戻る。
        set(&mut e, 5, 18, 1);
        draw_scroll(&mut e);
        set(&mut e, 5, 18, 0);
        draw_scroll(&mut e);
        assert_eq!(e.scrolls[&5].offset, 200.0);
    }

    #[test]
    fn pixel_wheel_moves_a_scroll_box_at_once_and_reaches_std_in_notches() {
        let mut e = scroll_engine(0);
        draw_scroll(&mut e);
        e.pointer_move(75.0, 50.0);
        e.wheel_pixels(7.5, 0.0);
        assert_eq!(e.scrolls[&5].offset, 7.5);
        assert_eq!(e.scrolls[&5].target, 7.5);
        // ノッチの途中でピクセルが来ても、行き先から続けて動く。
        e.wheel(1, 0);
        e.wheel_pixels(-2.5, 0.0);
        assert_eq!(e.scrolls[&5].offset, 5.0 + WHEEL_STEP);
        assert!(e.queue.iter().all(|ev| ev.kind != event::kind::WHEEL));
        // 外では PIXELS_PER_NOTCH ごとに 1 ノッチとして std に渡す。
        e.pointer_move(25.0, 50.0);
        e.wheel_pixels(60.0, 0.0);
        assert!(e.queue.iter().all(|ev| ev.kind != event::kind::WHEEL));
        e.wheel_pixels(60.0, 0.0);
        assert_eq!(
            e.queue
                .iter()
                .filter(|ev| ev.kind == event::kind::WHEEL)
                .count(),
            1
        );
    }

    #[test]
    fn nested_clips_restore_the_outer_clip() {
        let mut e = scroll_engine(0);
        // 子に文字を持たせる (文字の葉は自分の箱で切る)。
        e.apply(Syscall::UiSetProperty {
            state: 0,
            s: Some("a".into()),
            id: 6,
            kind: 102,
            u1: 0,
            u2: 0,
            u3: 0,
            u4: 0,
            i1: 0,
            i2: 0,
            f: 0.0,
        })
        .unwrap();
        let list = draw_scroll_with(&mut e, 3);
        let clips: Vec<Option<Rect>> = list
            .items
            .iter()
            .filter_map(|i| match i {
                DrawItem::Clip(c) => Some(*c),
                _ => None,
            })
            .collect();
        // スクロールする箱で切り、中の文字は箱との重なりで切る。文字の切り取りを外したら箱の切り取りに戻り
        // (外れてしまわない)、箱の分を外すと外れる。
        let outer = Some(Rect::new(50.0, 0.0, 50.0, 100.0));
        let i = clips.iter().position(|c| *c == outer).unwrap();
        assert_eq!(clips[i..], [outer, outer, outer, None]);
    }

    #[test]
    fn content_to_non_message_area_is_an_error() {
        let mut e = engine_with_scene();
        assert!(e.apply(Syscall::MessageFlush { ui: 3 }).is_err());
    }

    #[test]
    fn sound_sync_is_awaited_and_skipped_by_a_click() {
        let mut e = Engine::new();
        let calls = [
            Syscall::SoundBusCreate { bus: 1 },
            Syscall::SoundOutputAttach { bus: 1 },
            Syscall::SoundCreate {
                id: 1,
                path: "se/a.mp3".into(),
                bus: 1,
                volume_db: 0.0,
                x: 0.0,
                y: 0.0,
                loop_start_ms: 0,
                loop_end_ms: 0,
                normalize: 0,
            },
            Syscall::SoundPreload {
                path: "./se/a.mp3".into(),
            },
            Syscall::SoundAddStart {
                id: 1,
                after: 0,
                offset_ms: 0,
                repeat: 1,
            },
            Syscall::StartTransitions { sync: 1 },
        ];
        for c in calls {
            e.apply(c).unwrap();
        }
        let requests = e.take_sound_requests();
        assert_eq!(requests.len(), 1, "the same path is loaded once");
        e.sound_loaded(requests[0].sound, Some(1000.0));
        e.update(10.0);
        assert!(
            e.take_audio_commands()
                .iter()
                .any(|c| matches!(c, AudioCommand::Play { object: 1, .. }))
        );
        // 畳むと鳴っている有限の音を止める。
        assert_eq!(e.begin_call(&Syscall::CompleteSynced), CallStatus::Done);
        assert_eq!(int(&mut e), 1);
        assert!(
            e.take_audio_commands()
                .contains(&AudioCommand::Stop { object: 1 })
        );
    }
}
