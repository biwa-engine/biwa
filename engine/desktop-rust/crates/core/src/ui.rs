//! UI Element の木 (`docs/ui-api.md`)。`engine/nodejs/src/engine/ui/UIObjects.ts` の移植。
//!
//! 規則は TypeScript 版と同じである。
//!
//! - `Window` は作った時点で画面に出る (ルートに付く)。他の Element は push_child されるまでどこにも繋がらない。
//! - 親が子をいくつ持てるか: Window / Page / Layers / Box / HorizontalGrid は多数、
//!   Image / Canvas / MessageArea は持てない (積んだ子は消える)。
//! - Box は flex の箱 (CSS の `display: flex` の div)。`direction` で横 (row) か縦 (column) に並べ、
//!   文字を持てば子より前に置く (ABI 8。それまでの Horizontal / Vertical は Box にまとめた)。
//! - エンジンは Page の切り替えも、押したときに何をするかも知らない (ABI 7)。どの Page を見せるかは std が
//!   `visibility` property で決め、押されたことはイベント (`docs/events.md`) として std に返す。
//! - Canvas / MessageArea を 2 か所に置くことはできない。契約違反としてエラーにする。
//! - 文字の書式 (大きさ・太さ・色・フォント・揃え・行の高さ・はみ出し) は親から受け継ぐ (CSS と同じ)。
//! - ランタイムは property の既定の値を持たない (ABI 18)。要素を置く (push_child) 前に、種類ごとに要る property
//!   (`required_properties`) のふつうの状態の値が揃っていなければ誤りにする。std が既定の値を決めて送る。
//!   「受け継ぐ」「auto」「文字の色」はキーワードの値 (`property::KEYWORD`) として送られる。Window は受け継げない。
//!
//! - property の値は状態 (hover・active・focus・disabled・checked。ビットの和) ごとに持てる (ABI 10。`docs/ui-state.md`)。
//!   使う値は、要素の状態をすべて含む指定のうち含むビットが最も多いもの (同じ数なら優先順位の高いもの)。
//!   値が変わったとき、`transition` property があれば補間する (移った先の状態の `transition` を使う。CSS と同じ)。
//!
//! 見た目は DOM の代わりに、レイアウト用の木 ([`UiTree::layout_tree`]) と描画の情報 ([`UiTree::node_view`]) にして渡す。
//! kind の番号は `engine/nodejs/src/engine/api/ui.ts` が正で、std はそれを `.wat` に直書きしている。

use std::collections::HashMap;

use crate::font::{FontStack, SharedFontStack};
use crate::geometry::{Color, Viewport};
use crate::image::ImageHandle;
use crate::layout::{Align, BoxStyle, Flow, Justify, LayoutNode, LayoutText, LayoutTree, Overflow};
use crate::syscall::UiId;
use crate::text::{LineHeight, TextAlign, TextSpan, TextStyle};
use crate::transition::Curve;

/// Window の外 (画面の根) の文字の書式。ランタイムは property の既定の値を持たない (ABI 18)。Window は受け継ぐ
/// property をすべて自分で持たなければ子を置けず (`check_complete`)、受け継ぐこともできないので、画面に出る要素はこれを使わない。
const UNPLACED_TEXT_STYLE: TextStyle = TextStyle {
    size: 0.0,
    weight: 400,
    color: Color::BLACK,
    family: None,
};

/// UI Element の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Window,
    Page,
    Box,
    HorizontalGrid,
    Image,
    Canvas,
    MessageArea,
    Layers,
}

impl ElementKind {
    pub fn from_raw(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Window,
            1 => Self::Page,
            2 => Self::Box,
            // 3 (Link)・11 (ScenePage)・12 (SceneStartButton) は ABI 7 で無くなった (std の部品になった)。
            // 4 (Horizontal)・5 (Vertical) は ABI 8 で Box にまとめた (`direction` property)。
            6 => Self::HorizontalGrid,
            7 => Self::Image,
            8 => Self::Canvas,
            9 => Self::MessageArea,
            10 => Self::Layers,
            _ => return None,
        })
    }

    fn capacity(self) -> Capacity {
        match self {
            Self::Window | Self::Page | Self::Layers | Self::Box | Self::HorizontalGrid => {
                Capacity::Many
            }
            Self::Image | Self::Canvas | Self::MessageArea => Capacity::None,
        }
    }

    fn flow(self) -> Flow {
        match self {
            Self::Box => Flow::Column,
            Self::HorizontalGrid => Flow::Grid { columns: 1 },
            Self::Layers => Flow::Stack,
            _ => Flow::Block,
        }
    }
}

/// 親が子をいくつ持てるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capacity {
    Many,
    None,
}

/// property の番号 (`api/ui.ts` の `PropertyKind`)。
///
/// 範囲で受けるもの (margin・padding) の途中の番号も、表として残しておく。
#[allow(dead_code)]
mod property {
    pub const WIDTH: i32 = 0;
    pub const HEIGHT: i32 = 1;
    pub const MARGIN_LEFT: i32 = 2;
    pub const MARGIN_RIGHT: i32 = 3;
    pub const MARGIN_TOP: i32 = 4;
    pub const MARGIN_BOTTOM: i32 = 5;
    pub const PADDING_LEFT: i32 = 6;
    pub const PADDING_RIGHT: i32 = 7;
    pub const PADDING_TOP: i32 = 8;
    pub const PADDING_BOTTOM: i32 = 9;
    pub const BACKGROUND_COLOR: i32 = 10;
    pub const COLUMN: i32 = 11;
    pub const TEXT_SIZE: i32 = 12;
    pub const TEXT_WEIGHT: i32 = 13;
    pub const TEXT_COLOR: i32 = 14;
    // 15〜17 (Window の ScenePage・ScenePage の出力先) は ABI 7 で無くなった。
    /// 見えるか (`u1`: 0 = visible、1 = hidden、2 = collapsed)。hidden は描かず当たらないが場所は占める。
    /// collapsed は場所も取らない (CSS の `display: none`)。
    pub const VISIBILITY: i32 = 18;
    /// 文字の揃え (`u1`: 0 = left、1 = center、2 = right)。子に受け継ぐ。
    pub const TEXT_ALIGN: i32 = 19;
    /// 子の交差軸の揃え (`u1`: 0 = start、1 = center、2 = end、3 = stretch)。Box。
    pub const ALIGN: i32 = 20;
    /// 子の主軸の並べ方 (`u1`: 0 = start、1 = center、2 = end、3 = space-between、4 = space-around、5 = space-evenly)。
    pub const JUSTIFY: i32 = 21;
    /// 枠線の太さ (大きさ。percent は 0)。
    pub const BORDER_WIDTH: i32 = 22;
    /// 枠線の色 (`u1`..`u4` = r, g, b, a)。キーワードの値なら文字の色。
    pub const BORDER_COLOR: i32 = 23;
    /// 角丸の半径 (大きさ。percent は 0)。`u2` はどの角か (1 = 左上、2 = 右上、4 = 右下、8 = 左下 の和。0 ならすべて)。
    pub const CORNER_RADIUS: i32 = 24;
    /// 行の高さ (`f`: 文字の大きさに対する倍率。0 以下なら normal に戻す)。子に受け継ぐ。
    pub const LINE_HEIGHT: i32 = 25;
    /// Box の並べる向き (`u1`: 0 = column (縦)、1 = row (横))。
    pub const DIRECTION: i32 = 26;
    /// はみ出した文字をどうするか (`u1`: 0 = hidden (切る)、1 = visible)。子に受け継ぐ。
    pub const TEXT_OVERFLOW: i32 = 27;
    /// 遷移 (ABI 10)。`u1` = 対象の property kind、`u2` = 曲線 (`Curve` の一度限りのもの)、`u3` = 時間 [ms]。
    /// 対象ごとに値を持つ。
    pub const TRANSITION: i32 = 28;
    /// 不透明度 (`f`: 0〜1)。子も含めて薄くする (ABI 10)。
    pub const OPACITY: i32 = 29;
    /// 拡大 (`f`: 倍率)。要素の中央を中心に、子も含めて描く大きさを変える。レイアウトは変えない (ABI 10)。
    pub const SCALE: i32 = 30;
    /// 子がはみ出したときの扱い (`u1`: 0 = visible、1 = hidden (切る)、2 = scroll (縦にスクロール))。
    /// Box・HorizontalGrid (ABI 11)。
    pub const OVERFLOW: i32 = 31;
    /// スクロールの寄せ方 (`u1`: 0 = start、1 = end)。end なら、見えるようになったときと、
    /// いちばん下にいる間に中身が変わったときに、いちばん下を見せる (ABI 11)。
    pub const SCROLL_ANCHOR: i32 = 32;

    // 100 (Page の id)・101 (Link の行き先) は ABI 7 で無くなった。
    pub const TEXT: i32 = 102;
    pub const TEXT_FONT: i32 = 103;
    pub const BACKGROUND_IMAGE: i32 = 104;
    pub const IMAGE: i32 = 105;
    pub const ID: i32 = 106;

    /// `i1` がこの値なら、数ではなくキーワードの値 (ABI 18)。width・height は auto、受け継ぐ property
    /// (text_size・text_weight・text_color・text_font・text_align・line_height・text_overflow) は親の値、
    /// border_color は文字の色。ほかの property では誤り。
    pub const KEYWORD: i32 = 1;
}

/// 受け継ぐ property か (キーワードの値が「親の値」になる)。
fn inherited_property(kind: i32) -> bool {
    use property::*;
    matches!(
        kind,
        TEXT_SIZE | TEXT_WEIGHT | TEXT_COLOR | TEXT_FONT | TEXT_ALIGN | LINE_HEIGHT | TEXT_OVERFLOW
    )
}

/// キーワードの値を取れる property か。
fn keyword_property(kind: i32) -> bool {
    use property::*;
    inherited_property(kind) || matches!(kind, WIDTH | HEIGHT | BORDER_COLOR)
}

/// property の名前 (誤りの文に使う)。
fn property_name(kind: i32) -> &'static str {
    use property::*;
    match kind {
        WIDTH => "width",
        HEIGHT => "height",
        MARGIN_LEFT => "margin_left",
        MARGIN_RIGHT => "margin_right",
        MARGIN_TOP => "margin_top",
        MARGIN_BOTTOM => "margin_bottom",
        PADDING_LEFT => "padding_left",
        PADDING_RIGHT => "padding_right",
        PADDING_TOP => "padding_top",
        PADDING_BOTTOM => "padding_bottom",
        BACKGROUND_COLOR | BACKGROUND_IMAGE => "background",
        COLUMN => "column",
        TEXT_SIZE => "text_size",
        TEXT_WEIGHT => "text_weight",
        TEXT_COLOR => "text_color",
        VISIBILITY => "visibility",
        TEXT_ALIGN => "text_align",
        ALIGN => "align",
        JUSTIFY => "justify",
        BORDER_WIDTH => "border_width",
        BORDER_COLOR => "border_color",
        CORNER_RADIUS => "corner_radius",
        LINE_HEIGHT => "line_height",
        DIRECTION => "direction",
        TEXT_OVERFLOW => "text_overflow",
        OPACITY => "opacity",
        SCALE => "scale",
        OVERFLOW => "overflow",
        SCROLL_ANCHOR => "scroll_anchor",
        TEXT_FONT => "text_font",
        _ => "unknown",
    }
}

/// 要素を置く前に (`push_child` で) ふつうの状態の値が揃っていなければならない property (ABI 18)。
///
/// ランタイムは property の既定の値を持たない。値はすべて std が決めて送る
/// (未設定を表すのは、キーワードの値 `property::KEYWORD` である)。角丸は角ごとに見る (`required_corners`)。
fn required_properties(kind: ElementKind) -> Vec<i32> {
    use property::*;
    const BOX: [i32; 16] = [
        WIDTH,
        HEIGHT,
        MARGIN_LEFT,
        MARGIN_RIGHT,
        MARGIN_TOP,
        MARGIN_BOTTOM,
        PADDING_LEFT,
        PADDING_RIGHT,
        PADDING_TOP,
        PADDING_BOTTOM,
        BACKGROUND_COLOR,
        BORDER_WIDTH,
        BORDER_COLOR,
        OPACITY,
        SCALE,
        VISIBILITY,
    ];
    const TEXT: [i32; 7] = [
        TEXT_SIZE,
        TEXT_WEIGHT,
        TEXT_COLOR,
        TEXT_FONT,
        TEXT_ALIGN,
        LINE_HEIGHT,
        TEXT_OVERFLOW,
    ];
    let mut out = Vec::new();
    match kind {
        ElementKind::Window | ElementKind::Layers => out.extend(TEXT),
        ElementKind::Page => {
            out.extend([BACKGROUND_COLOR, VISIBILITY]);
            out.extend(TEXT);
        }
        ElementKind::Box => {
            out.extend(BOX);
            out.extend(TEXT);
            out.extend([ALIGN, JUSTIFY, OVERFLOW, SCROLL_ANCHOR, DIRECTION]);
        }
        ElementKind::HorizontalGrid => {
            out.extend(BOX);
            out.extend(TEXT);
            out.extend([OVERFLOW, SCROLL_ANCHOR, COLUMN]);
        }
        ElementKind::MessageArea => {
            out.extend(BOX);
            out.extend(TEXT);
            out.extend([ALIGN, JUSTIFY, OVERFLOW, SCROLL_ANCHOR]);
        }
        ElementKind::Image => out.extend(BOX.into_iter().filter(|k| *k != BACKGROUND_COLOR)),
        ElementKind::Canvas => out.extend(BOX),
    }
    out
}

/// 角丸を角ごとに持たなければならないか (箱の property を持つ種類)。
fn required_corners(kind: ElementKind) -> bool {
    !matches!(
        kind,
        ElementKind::Window | ElementKind::Layers | ElementKind::Page
    )
}

/// 要素の状態のビット (ABI 10。`api/ui.ts` の `UiState`)。
pub mod state {
    pub const HOVER: u32 = 1;
    pub const ACTIVE: u32 = 2;
    pub const FOCUS: u32 = 4;
    pub const DISABLED: u32 = 8;
    pub const CHECKED: u32 = 16;
    /// すべての状態。
    pub const ALL: u32 = 31;
    /// std が `sys_ui_set_state` で付け外しするもの。hover と active はランタイムが付ける。
    pub const STD_OWNED: u32 = FOCUS | DISABLED | CHECKED;
    /// disabled の要素には付けないもの。
    pub const INTERACTIVE: u32 = HOVER | ACTIVE | FOCUS;
}

/// 文字列を値に取る property か (vm が `u1` / `u2` を文字列として読む)。
pub fn is_string_property(kind: i32) -> bool {
    (property::TEXT..=property::ID).contains(&kind)
}

/// 状態ごとの値を持てる property か。それ以外は `state` が 0 でなければ弾く。
fn stateful_property(kind: i32) -> bool {
    use property::*;
    matches!(
        kind,
        WIDTH
            ..=BACKGROUND_COLOR
                | TEXT_SIZE
                | TEXT_WEIGHT
                | TEXT_COLOR
                | TEXT_ALIGN
                | BORDER_WIDTH
                | BORDER_COLOR
                | CORNER_RADIUS
                | LINE_HEIGHT
                | TRANSITION
                | OPACITY
                | SCALE
                | TEXT
                | TEXT_FONT
                | BACKGROUND_IMAGE
                | IMAGE
    )
}

/// 状態の優先順位 (重なったときに勝つ順)。disabled > active > focus > hover > checked。
fn state_rank(bit: u32) -> u32 {
    match bit {
        state::DISABLED => 5,
        state::ACTIVE => 4,
        state::FOCUS => 3,
        state::HOVER => 2,
        state::CHECKED => 1,
        _ => 0,
    }
}

/// 指定の強さ。含むビットが多いほど強く、同じ数なら優先順位の高いビットを含むほうが強い。
fn specificity(mask: u32) -> (u32, u32) {
    let ranks = (0..5)
        .map(|i| 1u32 << i)
        .filter(|bit| mask & bit != 0)
        .map(|bit| 1u32 << state_rank(bit))
        .sum();
    (mask.count_ones(), ranks)
}

/// syscall で渡された property の値そのもの (画像は番号にしてある)。
#[derive(Debug, Clone, PartialEq)]
struct Raw {
    kind: i32,
    u: [i32; 4],
    i: [i32; 2],
    f: f32,
    s: Option<String>,
    image: Option<ImageHandle>,
}

/// 値の置き場所。同じ置き場所の値は、状態ごとに 1 つ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Kind(i32),
    /// 背景の色と画像 (排他)。
    Background,
    /// 角丸 (どの角か。0 はすべてと同じ 15)。
    Corner(i32),
    /// 遷移 (対象の property kind)。
    Transition(i32),
}

impl Slot {
    fn of(kind: i32, u: [i32; 4]) -> Self {
        match kind {
            property::BACKGROUND_COLOR | property::BACKGROUND_IMAGE => Self::Background,
            property::CORNER_RADIUS => Self::Corner(if u[1] == 0 { 0b1111 } else { u[1] & 0b1111 }),
            property::TRANSITION => Self::Transition(u[0]),
            k => Self::Kind(k),
        }
    }

    /// 遷移の対象としての property kind。
    fn target_kind(self) -> Option<i32> {
        match self {
            Self::Kind(k) => Some(k),
            Self::Background => Some(property::BACKGROUND_COLOR),
            Self::Corner(_) => Some(property::CORNER_RADIUS),
            Self::Transition(_) => None,
        }
    }
}

/// 状態ごとの値 1 つ。
#[derive(Debug, Clone)]
struct Entry {
    slot: Slot,
    mask: u32,
    raw: Raw,
}

/// 補間中の値。
#[derive(Debug, Clone)]
struct Anim {
    from: Raw,
    to: Raw,
    start: f64,
    duration: f64,
    curve: Curve,
    /// 逆向きに戻ったときに時間を縮める比 (CSS の reversing shortening factor)。
    factor: f64,
    /// 逆向きに戻ったかを見る値 (CSS の reversing-adjusted start value)。
    adjusted_start: Raw,
}

impl Anim {
    /// 時間の比 (0〜1)。
    fn progress(&self, now: f64) -> f64 {
        if self.duration <= 0.0 {
            1.0
        } else {
            ((now - self.start) / self.duration).clamp(0.0, 1.0)
        }
    }

    fn value(&self, now: f64) -> Raw {
        let p = self.curve.at(self.progress(now));
        interpolate(&self.from, &self.to, p).unwrap_or_else(|| self.to.clone())
    }
}

fn lerp(a: f32, b: f32, t: f64) -> f32 {
    a + (b - a) * t as f32
}

/// 2 つの値の間 (`t` は 0〜1)。補間できない組なら None (すぐに切り替える)。
fn interpolate(from: &Raw, to: &Raw, t: f64) -> Option<Raw> {
    use property::*;
    // キーワードの値 (auto・親の値・文字の色) とは補間しない。
    if from.kind != to.kind || from.i != to.i {
        return None;
    }
    let mut out = to.clone();
    match to.kind {
        BACKGROUND_COLOR | TEXT_COLOR | BORDER_COLOR => {
            // 不透明度を掛けた色で補間する (CSS と同じ。透明からの補間で黒ずまない)。
            let fa = from.u[3].clamp(0, 255) as f32 / 255.0;
            let ta = to.u[3].clamp(0, 255) as f32 / 255.0;
            let a = lerp(fa, ta, t);
            for c in 0..3 {
                let pm = lerp(from.u[c] as f32 * fa, to.u[c] as f32 * ta, t);
                out.u[c] = if a > 0.0 { (pm / a).round() as i32 } else { 0 };
            }
            out.u[3] = (a * 255.0).round() as i32;
        }
        WIDTH..=PADDING_BOTTOM | TEXT_SIZE | BORDER_WIDTH | CORNER_RADIUS => {
            // 単位が違えば補間しない。
            if from.u[0] != to.u[0] && !(from.f == 0.0 || to.f == 0.0) {
                return None;
            }
            if from.u[0] != to.u[0] {
                // 片方が 0 なら、単位はもう片方に合わせる。
                out.u[0] = if to.f == 0.0 { from.u[0] } else { to.u[0] };
            }
            out.f = lerp(from.f, to.f, t);
        }
        LINE_HEIGHT if from.f > 0.0 && to.f > 0.0 => out.f = lerp(from.f, to.f, t),
        OPACITY | SCALE => out.f = lerp(from.f, to.f, t),
        TEXT_WEIGHT => out.u[0] = lerp(from.u[0] as f32, to.u[0] as f32, t).round() as i32,
        _ => return None,
    }
    Some(out)
}

/// UI の大きさ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UiSize {
    /// 画面の幅の 1/100。
    Vw(f32),
    /// 画面の高さの 1/100。
    Vh(f32),
    /// 親の大きさに対する割合 (100 で 100 %)。どの軸の親かは property が決める。
    Percent(f32),
}

impl UiSize {
    fn from_raw(unit: i32, value: f32) -> Option<Self> {
        match unit {
            0 => Some(Self::Vw(value)),
            1 => Some(Self::Vh(value)),
            2 => Some(Self::Percent(value)),
            _ => None,
        }
    }

    /// 論理ピクセルにする。`parent` は percent の基準になる親の大きさ。
    pub fn resolve(self, viewport: Viewport, parent: f32) -> f32 {
        match self {
            Self::Vw(v) => viewport.width * v / 100.0,
            Self::Vh(v) => viewport.height * v / 100.0,
            Self::Percent(v) => parent * v / 100.0,
        }
    }
}

/// スクロールの寄せ方 (`scroll_anchor` property。ABI 11)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollAnchor {
    /// 上端から。
    #[default]
    Start,
    /// 下端に寄せる (見えるようになったときと、いちばん下にいる間に中身が変わったとき)。
    End,
}

/// 背景。色と画像は排他 (後から設定した方が勝つ。std も排他にしている)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Background {
    Color(Color),
    /// `background-size: cover; background-position: center` で敷く。
    Image(ImageHandle),
}

/// 自分に設定された文字の書式 (設定されていないものは親から受け継ぐ)。
#[derive(Debug, Clone, Default, PartialEq)]
struct TextProps {
    size: Option<UiSize>,
    weight: Option<u16>,
    color: Option<Color>,
    family: Option<SharedFontStack>,
    align: Option<TextAlign>,
    line_height: Option<LineHeight>,
    /// はみ出した文字を切るか (`text_overflow`)。
    clip: Option<bool>,
}

/// property の値から決まる見た目 (状態と遷移を当てた後のもの)。
#[derive(Debug, Clone)]
struct View {
    style: BoxStyle,
    background: Option<Background>,
    /// `Image` Element の画像。
    image: Option<ImageHandle>,
    text: Option<String>,
    text_props: TextProps,
    /// 見えるか (`visibility` property)。
    visibility: Visibility,
    border_color: Option<Color>,
    /// 角丸の半径 (左上・右上・右下・左下)。
    corner_radius: [Option<UiSize>; 4],
    opacity: f32,
    scale: f32,
    scroll_anchor: ScrollAnchor,
}

impl View {
    fn new(kind: ElementKind) -> Self {
        let mut style = BoxStyle::new(kind.flow());
        style.fill_parent = matches!(kind, ElementKind::Window | ElementKind::Page);
        style.border_box = kind == ElementKind::MessageArea;
        Self {
            style,
            background: None,
            image: None,
            text: None,
            text_props: TextProps::default(),
            visibility: Visibility::Visible,
            border_color: None,
            corner_radius: [None; 4],
            opacity: 1.0,
            scale: 1.0,
            scroll_anchor: ScrollAnchor::Start,
        }
    }

    /// レイアウト (と文字の整形) に効く値が同じか。
    fn same_layout(&self, other: &Self) -> bool {
        self.style == other.style
            && self.image == other.image
            && self.text == other.text
            && self.text_props == other.text_props
            && self.visibility == other.visibility
    }
}

#[derive(Debug)]
struct Node {
    kind: ElementKind,
    parent: Option<UiId>,
    children: Vec<UiId>,
    name: Option<String>,
    /// 状態ごとの property の値 (設定した順。同じ置き場所・同じ状態の値は置き換えて末尾に回す)。
    entries: Vec<Entry>,
    /// 付いている状態 (ビットの和)。
    states: u32,
    /// 置き場所ごとの、今使っている値 (遷移の終点)。
    targets: HashMap<Slot, Raw>,
    /// 補間中の値。
    anims: HashMap<Slot, Anim>,
    view: View,
}

impl Node {
    /// 見た目に効く状態 (disabled なら hover・active・focus は付かない)。
    fn effective_states(&self) -> u32 {
        if self.states & state::DISABLED != 0 {
            self.states & !state::INTERACTIVE
        } else {
            self.states
        }
    }

    /// 状態 `states` のときに置き場所 `slot` で使う値。
    fn resolve(&self, slot: Slot, states: u32) -> Option<&Raw> {
        self.entries
            .iter()
            .filter(|e| e.slot == slot && e.mask & !states == 0)
            .max_by_key(|e| specificity(e.mask))
            .map(|e| &e.raw)
    }

    /// 置き場所 (設定した順。最初に設定した位置)。
    fn slots(&self) -> Vec<Slot> {
        let mut out: Vec<Slot> = Vec::new();
        for e in &self.entries {
            if !out.contains(&e.slot) {
                out.push(e.slot);
            }
        }
        out
    }
}

/// 見えるか (`visibility` property)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Visible,
    /// 描かず当たらないが、場所は占める。
    Hidden,
    /// 場所も取らない。
    Collapsed,
}

/// 受け継ぐ段落の書式。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Paragraph {
    align: TextAlign,
    line_height: LineHeight,
    clip: bool,
}

impl Paragraph {
    /// Window の外 (画面の根) の段落の書式。`UNPLACED_TEXT_STYLE` と同じく、画面に出る要素は使わない。
    const UNPLACED: Self = Self {
        align: TextAlign::Left,
        line_height: LineHeight::Normal,
        clip: true,
    };
}

/// 枠線の太さ・角丸は percent を受け付けない (CSS でも枠線の太さに percent は無い)。0 にする。
fn non_percent(size: UiSize) -> UiSize {
    match size {
        UiSize::Percent(_) => UiSize::Vw(0.0),
        s => s,
    }
}

/// UI の契約違反 (std とエンジンの食い違い)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiError(pub String);

impl std::fmt::Display for UiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 描くのに要る、Element 1 つの情報。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeView {
    pub kind: ElementKind,
    pub background: Option<Background>,
    /// `Image` Element の画像。
    pub image: Option<ImageHandle>,
    /// 枠線の太さ・色 (キーワードの値なら文字の色)・角丸の半径。
    pub border: Option<UiSize>,
    pub border_color: Color,
    /// 角丸の半径 (左上・右上・右下・左下)。
    pub corner_radius: [Option<UiSize>; 4],
    /// 不透明度 (0〜1)。子も含めて薄くする。
    pub opacity: f32,
    /// 描く大きさの倍率。要素の中央を中心に、子も含めて拡大する (レイアウトは変えない)。
    pub scale: f32,
    /// 子がはみ出したときの扱い。
    pub overflow: Overflow,
    /// スクロールの寄せ方 (`overflow` が scroll のとき)。
    pub scroll_anchor: ScrollAnchor,
    /// 中身の交差軸の揃え・主軸の並べ方 (None なら stretch・start)。MessageArea は本文の塊をこれで置く。
    pub align: Option<Align>,
    pub justify: Option<Justify>,
}

/// レイアウト用の木の、ノード 1 つが何を表すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSlot {
    /// 画面全体 (根)。
    Root,
    /// Element。
    Element(UiId),
    /// Element の `text` (文字だけの葉)。
    Text(UiId),
}

#[derive(Debug, Default)]
pub struct UiTree {
    nodes: HashMap<UiId, Node>,
    /// 画面に出ている Window (作った順)。
    windows: Vec<UiId>,
    names: HashMap<String, UiId>,
    /// レイアウトに効く変更のたびに増える。レイアウトを使い回す鍵になる。
    generation: u64,
    /// 描くときだけに使う値 (背景の色など) の変更のたびに増える。描き直しが要るかの目印。
    paint_generation: u64,
    destroyed: Vec<UiId>,
    /// 遷移の時計 [ms]。実時間で進む (早送りでは進まない)。
    clock: f64,
    /// focus の付いた要素 (ウィンドウ全体で 1 つ)。
    focused: Option<UiId>,
    /// hover・active の付いた要素 (ポインタの下・つかんだ要素とその祖先)。
    hovered: Vec<UiId>,
    actived: Vec<UiId>,
}

impl UiTree {
    /// Window を 1 つでも出しているか。
    pub fn has_window(&self) -> bool {
        !self.windows.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 描くときだけに使う値の変化の数え。レイアウトに効く変化は [`Self::generation`] が数える。
    pub fn paint_generation(&self) -> u64 {
        self.paint_generation
    }

    pub fn kind(&self, id: UiId) -> Option<ElementKind> {
        self.nodes.get(&id).map(|n| n.kind)
    }

    /// `id` property から ui_id を引く。
    pub fn resolve_name(&self, name: &str) -> Option<UiId> {
        self.names.get(name).copied()
    }

    pub fn create(&mut self, id: UiId, kind: i32) -> Result<(), UiError> {
        if self.nodes.contains_key(&id) {
            return Err(UiError(format!("ui element {id} already exists")));
        }
        let kind = ElementKind::from_raw(kind)
            .ok_or_else(|| UiError(format!("unknown ui element kind {kind}")))?;
        self.nodes.insert(
            id,
            Node {
                kind,
                parent: None,
                children: Vec::new(),
                name: None,
                entries: Vec::new(),
                states: 0,
                targets: HashMap::new(),
                anims: HashMap::new(),
                view: View::new(kind),
            },
        );
        if kind == ElementKind::Window {
            self.windows.push(id);
        }
        self.generation += 1;
        Ok(())
    }

    /// property を設定する (`sys_ui_set_property`)。`state` はその値を使う状態 (0 はふつう)。
    /// 文字列の property の値は `s`。画像のパスは `image` で番号にする (読み込みの依頼はそちらの仕事)。
    #[allow(clippy::too_many_arguments)]
    pub fn set_property(
        &mut self,
        id: UiId,
        state: u32,
        kind: i32,
        u: [i32; 4],
        i: [i32; 2],
        f: f32,
        s: Option<String>,
        image: &mut dyn FnMut(&str) -> Result<ImageHandle, String>,
    ) -> Result<(), UiError> {
        if state & !state::ALL != 0 {
            return Err(UiError(format!(
                "unknown ui state {state} (ui element {id})"
            )));
        }
        if state != 0 && !stateful_property(kind) {
            return Err(UiError(format!(
                "ui property {kind} cannot have a value per state (ui element {id})"
            )));
        }
        if kind == property::ID {
            return self.set_name(id, s.unwrap_or_default());
        }
        let node_kind = self.node(id)?.kind;
        let image = match kind {
            property::BACKGROUND_IMAGE | property::IMAGE => {
                Some(image(s.as_deref().unwrap_or_default()).map_err(UiError)?)
            }
            _ => None,
        };
        let raw = Raw {
            kind,
            u,
            i,
            f,
            s,
            image,
        };
        // 値として正しいかを先に確かめる (状態の値はすぐには当たらないので、ここで叱る)。
        let mut probe = View::new(node_kind);
        apply_raw(&mut probe, node_kind, id, &raw)?;
        let slot = Slot::of(kind, u);
        let node = self.node_mut(id)?;
        node.entries
            .retain(|e| !(e.slot == slot && e.mask == state));
        node.entries.push(Entry {
            slot,
            mask: state,
            raw,
        });
        self.restyle(id);
        Ok(())
    }

    /// std が持つ状態 (focus・disabled・checked) を付け外しする (`sys_ui_set_state`)。
    /// focus はウィンドウ全体で 1 つで、別の要素に付けると前の要素からは外れる。
    pub fn set_state(&mut self, id: UiId, state: u32, on: bool) -> Result<(), UiError> {
        if state & !state::STD_OWNED != 0 {
            return Err(UiError(format!(
                "ui state {state} cannot be set by the game (ui element {id}); only focus, disabled and checked"
            )));
        }
        self.node(id)?;
        if state & state::FOCUS != 0 {
            if on {
                if let Some(old) = self.focused.replace(id)
                    && old != id
                {
                    self.set_bits(old, state::FOCUS, false);
                }
            } else if self.focused == Some(id) {
                self.focused = None;
            }
        }
        self.set_bits(id, state, on);
        Ok(())
    }

    /// ポインタの下の要素 (`hover`) とつかんだ要素 (`active`) を決める。それぞれ祖先にも付く。
    pub fn set_pointer_targets(&mut self, hover: Option<UiId>, active: Option<UiId>) {
        let hovered = self.chain(hover);
        let actived = self.chain(active);
        let old_hovered = std::mem::replace(&mut self.hovered, hovered.clone());
        let old_actived = std::mem::replace(&mut self.actived, actived.clone());
        for (old, new, bit) in [
            (old_hovered, hovered, state::HOVER),
            (old_actived, actived, state::ACTIVE),
        ] {
            for id in old.iter().filter(|id| !new.contains(id)) {
                self.set_bits(*id, bit, false);
            }
            for id in new.iter().filter(|id| !old.contains(id)) {
                self.set_bits(*id, bit, true);
            }
        }
    }

    /// 要素とその祖先 (要素から根へ)。
    fn chain(&self, id: Option<UiId>) -> Vec<UiId> {
        let mut out = Vec::new();
        let mut cur = id;
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            out.push(c);
            cur = n.parent;
        }
        out
    }

    fn set_bits(&mut self, id: UiId, bits: u32, on: bool) {
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        let before = node.states;
        if on {
            node.states |= bits;
        } else {
            node.states &= !bits;
        }
        if node.states != before {
            self.restyle(id);
        }
    }

    /// 遷移の時計を進める (実時間 [ms])。
    pub fn tick(&mut self, delta_ms: f64) {
        self.clock += delta_ms;
        let animating: Vec<UiId> = self
            .nodes
            .iter()
            .filter(|(_, n)| !n.anims.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in animating {
            let now = self.clock;
            if let Some(node) = self.nodes.get_mut(&id) {
                node.anims.retain(|_, a| a.progress(now) < 1.0);
            }
            self.rebuild(id);
        }
    }

    /// 補間中の値があるか。
    pub fn is_animating(&self) -> bool {
        self.nodes.values().any(|n| !n.anims.is_empty())
    }

    /// Window から辿れる (画面に出ている) か。出ていない要素の値の変化は補間しない。
    fn is_displayed(&self, id: UiId) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else {
                return false;
            };
            if n.kind == ElementKind::Window {
                return true;
            }
            cur = n.parent;
        }
        false
    }

    /// 値か状態が変わった。使う値を決め直し、遷移があれば補間を始めて、見た目を作り直す。
    fn restyle(&mut self, id: UiId) {
        let displayed = self.is_displayed(id);
        let now = self.clock;
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        let states = node.effective_states();
        for slot in node.slots() {
            if matches!(slot, Slot::Transition(_)) {
                continue;
            }
            let new = node.resolve(slot, states).cloned();
            let old = node.targets.get(&slot).cloned();
            if new == old {
                continue;
            }
            match &new {
                Some(raw) => node.targets.insert(slot, raw.clone()),
                None => node.targets.remove(&slot),
            };
            // 遷移は移った先の状態のもの。
            let spec = slot
                .target_kind()
                .and_then(|k| node.resolve(Slot::Transition(k), states))
                .and_then(|t| {
                    let curve = Curve::from_raw(t.u[1])
                        .filter(|c| *c != Curve::None && !c.is_periodic())?;
                    (t.u[2] > 0).then_some((curve, f64::from(t.u[2])))
                });
            // ランタイムは既定の値を持たないので、ふつうの状態の値が無い置き場所 (std が送らない) は補間しない。
            let end = new.clone();
            let current = match node.anims.get(&slot) {
                Some(a) => Some(a.value(now)),
                None => old.clone(),
            };
            match (displayed, spec, current, end) {
                (true, Some((curve, duration)), Some(current), Some(end))
                    if interpolate(&current, &end, 0.0).is_some() =>
                {
                    // 逆向きに戻った (前の遷移の始まりの値へ戻る) なら、進んだ分だけ時間を縮める (CSS の規則)。
                    let (factor, adjusted_start) = match node.anims.get(&slot) {
                        Some(prev) if prev.adjusted_start == end => {
                            let progress = prev.curve.at(prev.progress(now));
                            let f = (progress * prev.factor + (1.0 - prev.factor)).clamp(0.0, 1.0);
                            (f, prev.to.clone())
                        }
                        _ => (1.0, current.clone()),
                    };
                    node.anims.insert(
                        slot,
                        Anim {
                            from: current,
                            to: end,
                            start: now,
                            duration: duration * factor,
                            curve,
                            factor,
                            adjusted_start,
                        },
                    );
                }
                _ => {
                    node.anims.remove(&slot);
                }
            }
        }
        self.rebuild(id);
    }

    /// 使う値 (補間中なら途中の値) から見た目を作り直す。
    fn rebuild(&mut self, id: UiId) {
        let now = self.clock;
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        let mut view = View::new(node.kind);
        for slot in node.slots() {
            let raw = match node.anims.get(&slot) {
                Some(a) => Some(a.value(now)),
                None => node.targets.get(&slot).cloned(),
            };
            if let Some(raw) = raw {
                // 値は設定したときに確かめてある。
                let _ = apply_raw(&mut view, node.kind, id, &raw);
            }
        }
        // 描くときだけに使う値 (背景・枠の色・角丸・不透明度・拡大) の変化なら、レイアウトはやり直さない。
        let relayout = !view.same_layout(&node.view);
        node.view = view;
        if relayout {
            self.generation += 1;
        } else {
            self.paint_generation += 1;
        }
    }

    /// 子を親に積む (`docs/ui-api.md` の push_child の規則)。
    pub fn push_child(&mut self, parent: UiId, child: UiId) -> Result<(), UiError> {
        self.check_complete(parent)?;
        self.check_complete(child)?;
        let parent_kind = self.node(parent)?.kind;
        let child_node = self.node(child)?;
        // Canvas / MessageArea は std が `new()` の時点で作るので、同じ値を 2 か所に置くと同じ Element が 2 回積まれる。
        if let Some(placed) = child_node.parent
            && matches!(
                child_node.kind,
                ElementKind::Canvas | ElementKind::MessageArea
            )
        {
            return Err(UiError(format!(
                "ui element {child} is already placed in ui element {placed}; the same element cannot be placed twice"
            )));
        }
        match parent_kind.capacity() {
            Capacity::None => self.destroy(child),
            Capacity::Many => self.attach(parent, child),
        }
        self.generation += 1;
        Ok(())
    }

    /// 置く要素に、種類ごとに要る property (`required_properties`) のふつうの状態の値が揃っているかを確かめる。
    fn check_complete(&self, id: UiId) -> Result<(), UiError> {
        let node = self.node(id)?;
        let base = |slot: Slot| node.entries.iter().any(|e| e.mask == 0 && e.slot == slot);
        let mut missing: Vec<&str> = required_properties(node.kind)
            .into_iter()
            .filter(|k| !base(Slot::of(*k, [0; 4])))
            .map(property_name)
            .collect();
        if required_corners(node.kind) {
            let corners = node
                .entries
                .iter()
                .filter(|e| e.mask == 0)
                .filter_map(|e| match e.slot {
                    Slot::Corner(c) => Some(c),
                    _ => None,
                })
                .fold(0, |a, c| a | c);
            if corners & 0b1111 != 0b1111 {
                missing.push("corner_radius");
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(UiError(format!(
                "ui element {id} ({:?}) is placed without {}; the runtime has no default values, std must set every property",
                node.kind,
                missing.join(", ")
            )))
        }
    }

    /// Element を子孫ごと木から外して捨てる (`sys_ui_delete`)。
    pub fn delete(&mut self, id: UiId) -> Result<(), UiError> {
        self.node(id)?;
        self.destroy(id);
        self.generation += 1;
        Ok(())
    }

    /// 消えた Element を取り出す (エンジンがそれに紐づく状態を捨てる)。
    pub fn take_destroyed(&mut self) -> Vec<UiId> {
        std::mem::take(&mut self.destroyed)
    }

    /// 描くのに要る、Element 1 つの情報。
    /// 親の Element (どこにも付いていなければ None)。
    pub fn parent_of(&self, id: UiId) -> Option<UiId> {
        self.nodes.get(&id).and_then(|n| n.parent)
    }

    pub fn node_view(&self, id: UiId) -> Option<NodeView> {
        let n = self.nodes.get(&id)?;
        Some(NodeView {
            kind: n.kind,
            background: n.view.background,
            image: n.view.image,
            border: n.view.style.border,
            border_color: n.view.border_color.unwrap_or_else(|| self.text_color(id)),
            corner_radius: n.view.corner_radius,
            opacity: n.view.opacity,
            scale: n.view.scale,
            overflow: n.view.style.overflow,
            scroll_anchor: n.view.scroll_anchor,
            align: n.view.style.align,
            justify: n.view.style.justify,
        })
    }

    /// レイアウト用の木にする。返す `Vec` は、木のノードがどの Element (の文字) かの対応 (`tree.nodes` と同じ順)。
    ///
    /// 根は画面全体で、その子が画面に出ている Window (作った順)。`visibility: hidden` の Element は `hidden` になる。
    /// 文字の大きさは論理ピクセルに解いて入れる (書式は親から受け継ぐ)。
    pub fn layout_tree(&self, viewport: Viewport) -> (LayoutTree, Vec<LayoutSlot>) {
        let mut tree = LayoutTree::default();
        let mut slots = Vec::new();
        let root_style = UNPLACED_TEXT_STYLE;
        tree.nodes.push(LayoutNode {
            style: BoxStyle::new(Flow::Block),
            text: None,
            children: Vec::new(),
        });
        slots.push(LayoutSlot::Root);
        for window in &self.windows {
            if let Some(index) = self.push_layout(
                *window,
                false,
                &root_style,
                Paragraph::UNPLACED,
                viewport,
                &mut tree,
                &mut slots,
            ) {
                tree.nodes[0].children.push(index);
            }
        }
        (tree, slots)
    }

    fn push_layout(
        &self,
        id: UiId,
        stacked: bool,
        inherited: &TextStyle,
        inherited_paragraph: Paragraph,
        viewport: Viewport,
        tree: &mut LayoutTree,
        slots: &mut Vec<LayoutSlot>,
    ) -> Option<usize> {
        let node = self.nodes.get(&id)?;
        let text_style = self.text_style(node, inherited, viewport);
        let paragraph = self.paragraph(node, inherited_paragraph);
        let mut style = node.view.style;
        style.stacked = stacked;
        style.hidden = node.view.visibility == Visibility::Collapsed;
        style.invisible = node.view.visibility == Visibility::Hidden;
        let index = tree.nodes.len();
        tree.nodes.push(LayoutNode {
            style,
            text: None,
            children: Vec::new(),
        });
        slots.push(LayoutSlot::Element(id));

        // 文字は、子より前に置いた文字だけの葉にする (Box では子と分けて持つ)。
        if let Some(text) = &node.view.text {
            let leaf = tree.nodes.len();
            // はみ出した文字を切るかは `text_overflow` (切るのは文字だけで、子は切らない)。
            tree.nodes.push(LayoutNode {
                style: BoxStyle {
                    clip: paragraph.clip,
                    ..BoxStyle::new(Flow::Block)
                },
                text: Some(LayoutText {
                    spans: vec![TextSpan {
                        // 末尾の改行 1 つは空の行を作らない (CSS の `white-space: pre-wrap` と同じ。Web 版と揃える)。
                        text: text.strip_suffix('\n').unwrap_or(text).to_string(),
                        style: text_style.clone(),
                    }],
                    line_height: paragraph.line_height,
                    align: paragraph.align,
                }),
                children: Vec::new(),
            });
            slots.push(LayoutSlot::Text(id));
            tree.nodes[index].children.push(leaf);
        }
        let stack_children = node.kind == ElementKind::Layers;
        for child in &node.children {
            if let Some(c) = self.push_layout(
                *child,
                stack_children,
                &text_style,
                paragraph,
                viewport,
                tree,
                slots,
            ) {
                tree.nodes[index].children.push(c);
            }
        }
        Some(index)
    }

    /// 行の高さ (自分か祖先に設定されたもの。Window が必ず持つ)。MessageArea の文章に使う。
    pub fn line_height(&self, id: UiId) -> LineHeight {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(h) = n.view.text_props.line_height {
                return h;
            }
            cur = n.parent;
        }
        Paragraph::UNPLACED.line_height
    }

    /// 文字の揃え (自分か祖先に設定されたもの。Window が必ず持つ)。MessageArea の文章に使う。
    pub fn text_align(&self, id: UiId) -> TextAlign {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(a) = n.view.text_props.align {
                return a;
            }
            cur = n.parent;
        }
        Paragraph::UNPLACED.align
    }

    /// フォントの候補の列 (自分か祖先に設定されたもの。Window が必ず持つ)。
    /// Message Window の断片はフォントを指定しなければこれを受け継ぐ。
    pub fn font(&self, id: UiId) -> Option<SharedFontStack> {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(f) = &n.view.text_props.family {
                return Some(f.clone());
            }
            cur = n.parent;
        }
        None
    }

    /// 文字の色 (自分か祖先に設定されたもの。Window が必ず持つ)。枠線の色をキーワードの値にしたときの色 (CSS の currentColor)。
    fn text_color(&self, id: UiId) -> Color {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(color) = n.view.text_props.color {
                return color;
            }
            cur = n.parent;
        }
        UNPLACED_TEXT_STYLE.color
    }

    /// 自分の段落の書式 (揃えと行の高さ。設定されていないものは親から受け継ぐ)。
    fn paragraph(&self, node: &Node, inherited: Paragraph) -> Paragraph {
        Paragraph {
            align: node.view.text_props.align.unwrap_or(inherited.align),
            line_height: node
                .view
                .text_props
                .line_height
                .unwrap_or(inherited.line_height),
            clip: node.view.text_props.clip.unwrap_or(inherited.clip),
        }
    }

    /// 自分の文字の書式 (設定されていないものは親から受け継ぐ)。大きさは論理ピクセル。
    fn text_style(&self, node: &Node, inherited: &TextStyle, viewport: Viewport) -> TextStyle {
        let p = &node.view.text_props;
        TextStyle {
            // percent は親の文字の大きさに対する割合 (CSS の font-size と同じ)。
            size: p
                .size
                .map_or(inherited.size, |s| s.resolve(viewport, inherited.size)),
            weight: p.weight.unwrap_or(inherited.weight),
            color: p.color.unwrap_or(inherited.color),
            family: p.family.clone().or_else(|| inherited.family.clone()),
        }
    }

    fn attach(&mut self, parent: UiId, child: UiId) {
        self.detach(child);
        if let Some(p) = self.nodes.get_mut(&parent) {
            p.children.push(child);
        }
        if let Some(c) = self.nodes.get_mut(&child) {
            c.parent = Some(parent);
        }
    }

    fn detach(&mut self, id: UiId) {
        let Some(parent) = self.nodes.get(&id).and_then(|n| n.parent) else {
            return;
        };
        if let Some(p) = self.nodes.get_mut(&parent) {
            p.children.retain(|c| *c != id);
        }
        if let Some(n) = self.nodes.get_mut(&id) {
            n.parent = None;
        }
    }

    /// 木から消す。子も道連れにする。
    fn destroy(&mut self, id: UiId) {
        self.detach(id);
        let Some(node) = self.nodes.remove(&id) else {
            return;
        };
        for child in node.children {
            if let Some(c) = self.nodes.get_mut(&child) {
                c.parent = None;
            }
            self.destroy(child);
        }
        if let Some(name) = node.name
            && self.names.get(&name) == Some(&id)
        {
            self.names.remove(&name);
        }
        self.windows.retain(|w| *w != id);
        if self.focused == Some(id) {
            self.focused = None;
        }
        self.hovered.retain(|h| *h != id);
        self.actived.retain(|h| *h != id);
        self.destroyed.push(id);
    }

    fn set_name(&mut self, id: UiId, name: String) -> Result<(), UiError> {
        let node = self.node_mut(id)?;
        if let Some(old) = node.name.replace(name.clone())
            && old != name
            && self.names.get(&old) == Some(&id)
        {
            self.names.remove(&old);
        }
        // 同じ名前が別の Element に使われていても上書きする (TypeScript 版はログを出して上書き)。
        self.names.insert(name, id);
        Ok(())
    }

    fn node(&self, id: UiId) -> Result<&Node, UiError> {
        self.nodes
            .get(&id)
            .ok_or_else(|| UiError(format!("unknown ui element {id}")))
    }

    fn node_mut(&mut self, id: UiId) -> Result<&mut Node, UiError> {
        self.nodes
            .get_mut(&id)
            .ok_or_else(|| UiError(format!("unknown ui element {id}")))
    }
}

/// キーワードの値 (`property::KEYWORD`) を当てる。width・height は auto、受け継ぐ property は親の値、border_color は文字の色。
fn apply_keyword(
    view: &mut View,
    kind: ElementKind,
    id: UiId,
    property: i32,
) -> Result<(), UiError> {
    use property::*;
    if !keyword_property(property) {
        return Err(UiError(format!(
            "\"{}\" cannot take a keyword value (ui element {id})",
            property_name(property)
        )));
    }
    if kind == ElementKind::Window && inherited_property(property) {
        return Err(UiError(format!(
            "Window has no parent to inherit \"{}\" from (ui element {id})",
            property_name(property)
        )));
    }
    let p = &mut view.text_props;
    match property {
        WIDTH => view.style.width = None,
        HEIGHT => view.style.height = None,
        BORDER_COLOR => view.border_color = None,
        TEXT_SIZE => p.size = None,
        TEXT_WEIGHT => p.weight = None,
        TEXT_COLOR => p.color = None,
        TEXT_FONT => p.family = None,
        TEXT_ALIGN => p.align = None,
        LINE_HEIGHT => p.line_height = None,
        _ => p.clip = None,
    }
    Ok(())
}

/// 値を 1 つ見た目に当てる。値が正しくなければエラー。
fn apply_raw(view: &mut View, kind: ElementKind, id: UiId, raw: &Raw) -> Result<(), UiError> {
    if raw.i[0] == property::KEYWORD {
        return apply_keyword(view, kind, id, raw.kind);
    }
    if raw.i[0] != 0 {
        return Err(UiError(format!(
            "unknown value form {} for \"{}\" on ui element {id}",
            raw.i[0],
            property_name(raw.kind)
        )));
    }
    let u = raw.u;
    let f = raw.f;
    let size = || {
        UiSize::from_raw(u[0], f)
            .ok_or_else(|| UiError(format!("unknown size unit {} on ui element {id}", u[0])))
    };
    match raw.kind {
        property::WIDTH => view.style.width = Some(size()?),
        property::HEIGHT => view.style.height = Some(size()?),
        property::MARGIN_LEFT..=property::MARGIN_BOTTOM => {
            view.style.margin[(raw.kind - property::MARGIN_LEFT) as usize] = Some(size()?);
        }
        property::PADDING_LEFT..=property::PADDING_BOTTOM => {
            view.style.padding[(raw.kind - property::PADDING_LEFT) as usize] = Some(size()?);
        }
        property::BACKGROUND_COLOR => {
            view.background = Some(Background::Color(Color::from_channels(
                u[0], u[1], u[2], u[3],
            )));
        }
        property::COLUMN => {
            if kind != ElementKind::HorizontalGrid {
                return Err(UiError(format!(
                    "\"column\" property is only meaningful on HorizontalGrid (ui element {id})"
                )));
            }
            view.style.flow = Flow::Grid {
                columns: u[0].max(1) as u16,
            };
        }
        property::TEXT_SIZE => view.text_props.size = Some(size()?),
        property::TEXT_WEIGHT => view.text_props.weight = Some(u[0].clamp(1, 1000) as u16),
        property::TEXT_COLOR => {
            view.text_props.color = Some(Color::from_channels(u[0], u[1], u[2], u[3]))
        }
        property::VISIBILITY => {
            view.visibility = match u[0] {
                0 => Visibility::Visible,
                1 => Visibility::Hidden,
                2 => Visibility::Collapsed,
                v => {
                    return Err(UiError(format!(
                        "unknown visibility {v} on ui element {id}"
                    )));
                }
            }
        }
        property::DIRECTION => {
            if kind != ElementKind::Box {
                return Err(UiError(format!(
                    "\"direction\" property is only meaningful on Box (ui element {id})"
                )));
            }
            view.style.flow = if u[0] == 1 { Flow::Row } else { Flow::Column };
        }
        property::TEXT_ALIGN => {
            view.text_props.align = Some(match u[0] {
                1 => TextAlign::Center,
                2 => TextAlign::Right,
                _ => TextAlign::Left,
            })
        }
        property::ALIGN => {
            view.style.align = Some(
                Align::from_raw(u[0])
                    .ok_or_else(|| UiError(format!("unknown align {} on ui element {id}", u[0])))?,
            )
        }
        property::JUSTIFY => {
            view.style.justify =
                Some(Justify::from_raw(u[0]).ok_or_else(|| {
                    UiError(format!("unknown justify {} on ui element {id}", u[0]))
                })?)
        }
        property::BORDER_WIDTH => view.style.border = Some(non_percent(size()?)),
        property::BORDER_COLOR => {
            view.border_color = Some(Color::from_channels(u[0], u[1], u[2], u[3]))
        }
        property::CORNER_RADIUS => {
            let r = non_percent(size()?);
            let corners = if u[1] == 0 { 0b1111 } else { u[1] };
            for (i, slot) in view.corner_radius.iter_mut().enumerate() {
                if corners & (1 << i) != 0 {
                    *slot = Some(r);
                }
            }
        }
        property::TEXT_OVERFLOW => view.text_props.clip = Some(u[0] != 1),
        property::LINE_HEIGHT => {
            view.text_props.line_height = Some(if f > 0.0 {
                LineHeight::Relative(f)
            } else {
                LineHeight::Normal
            })
        }
        property::TRANSITION => {
            if !Curve::from_raw(u[1]).is_some_and(|c| !c.is_periodic()) {
                return Err(UiError(format!(
                    "unknown transition curve {} on ui element {id}",
                    u[1]
                )));
            }
        }
        property::OPACITY => view.opacity = f.clamp(0.0, 1.0),
        property::SCALE => view.scale = f.max(0.0),
        property::OVERFLOW | property::SCROLL_ANCHOR => {
            if !matches!(
                kind,
                ElementKind::Box | ElementKind::HorizontalGrid | ElementKind::MessageArea
            ) {
                return Err(UiError(format!(
                    "\"overflow\" and \"scroll_anchor\" are only meaningful on Box, HorizontalGrid and MessageArea (ui element {id})"
                )));
            }
            if raw.kind == property::OVERFLOW {
                view.style.overflow = match u[0] {
                    0 => Overflow::Visible,
                    1 => Overflow::Hidden,
                    2 => Overflow::Scroll,
                    v => return Err(UiError(format!("unknown overflow {v} on ui element {id}"))),
                };
            } else {
                view.scroll_anchor = match u[0] {
                    0 => ScrollAnchor::Start,
                    1 => ScrollAnchor::End,
                    v => {
                        return Err(UiError(format!(
                            "unknown scroll anchor {v} on ui element {id}"
                        )));
                    }
                };
            }
        }
        property::TEXT => {
            if kind != ElementKind::Box {
                return Err(UiError(format!(
                    "\"text\" property is not meaningful on ui element {id}"
                )));
            }
            view.text = raw.s.clone();
        }
        property::TEXT_FONT => {
            view.text_props.family = FontStack::parse(raw.s.as_deref().unwrap_or_default())
                .map_err(UiError)?
                .map(SharedFontStack::new);
        }
        property::BACKGROUND_IMAGE => view.background = raw.image.map(Background::Image),
        property::IMAGE => {
            if kind != ElementKind::Image {
                return Err(UiError(format!(
                    "\"image\" property is only meaningful on Image (ui element {id})"
                )));
            }
            view.image = raw.image;
        }
        k => return Err(UiError(format!("unknown ui property: {k}"))),
    }
    Ok(())
}

#[cfg(test)]
impl UiTree {
    /// テスト用: 要素を作り、種類ごとに要る property (`required_properties`) を std の既定と同じ値で埋める。
    /// 受け継ぐもの・auto・文字の色はキーワードの値、Window の文字の書式は 1.6 vw・400・黒・左・1.2・切る。
    pub(crate) fn create_filled(&mut self, id: UiId, kind: i32) {
        self.create(id, kind).unwrap();
        self.fill_required(id);
    }

    /// テスト用: 作ってある要素の、種類ごとに要る property を埋める (`create_filled`)。
    pub(crate) fn fill_required(&mut self, id: UiId) {
        use property::*;
        let kind = self.node(id).unwrap().kind;
        let mut no_images = |_: &str| Err(String::new());
        for p in required_properties(kind) {
            let keyword =
                keyword_property(p) && !(kind == ElementKind::Window && inherited_property(p));
            let (u, f, s) = if keyword {
                ([0; 4], 0.0, None)
            } else {
                match p {
                    OPACITY | SCALE => ([0; 4], 1.0, None),
                    ALIGN => ([3, 0, 0, 0], 0.0, None),
                    COLUMN => ([1, 0, 0, 0], 0.0, None),
                    TEXT_SIZE => ([0; 4], 1.6, None),
                    TEXT_WEIGHT => ([400, 0, 0, 0], 0.0, None),
                    TEXT_COLOR => ([0, 0, 0, 255], 0.0, None),
                    TEXT_FONT => ([0; 4], 0.0, Some(String::new())),
                    LINE_HEIGHT => ([0; 4], 1.2, None),
                    _ => ([0; 4], 0.0, None),
                }
            };
            let i = if keyword { [KEYWORD, 0] } else { [0, 0] };
            self.set_property(id, 0, p, u, i, f, s, &mut no_images)
                .unwrap();
        }
        if required_corners(kind) {
            self.set_property(
                id,
                0,
                CORNER_RADIUS,
                [0; 4],
                [0, 0],
                0.0,
                None,
                &mut no_images,
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_images(_: &str) -> Result<ImageHandle, String> {
        Ok(ImageHandle(1))
    }

    /// ふつうの状態の値を設定する (テストの略記)。
    trait SetPlain {
        fn set(
            &mut self,
            id: UiId,
            kind: i32,
            u: [i32; 4],
            i: [i32; 2],
            f: f32,
        ) -> Result<(), UiError>;
        fn set_string(
            &mut self,
            id: UiId,
            kind: i32,
            value: String,
            image: &mut dyn FnMut(&str) -> Result<ImageHandle, String>,
        ) -> Result<(), UiError>;
    }

    impl SetPlain for UiTree {
        fn set(
            &mut self,
            id: UiId,
            kind: i32,
            u: [i32; 4],
            i: [i32; 2],
            f: f32,
        ) -> Result<(), UiError> {
            self.set_property(id, 0, kind, u, i, f, None, &mut no_images)
        }
        fn set_string(
            &mut self,
            id: UiId,
            kind: i32,
            value: String,
            image: &mut dyn FnMut(&str) -> Result<ImageHandle, String>,
        ) -> Result<(), UiError> {
            self.set_property(id, 0, kind, [0; 4], [0; 2], 0.0, Some(value), image)
        }
    }

    fn set_str(t: &mut UiTree, id: UiId, kind: i32, value: &str) {
        t.set_string(id, kind, value.into(), &mut no_images)
            .unwrap();
    }

    fn hide(t: &mut UiTree, id: UiId) {
        t.set(id, property::VISIBILITY, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
    }

    /// std が組む形の木: Window → Layers → {Page (scene) → Layers → {Canvas, MessageArea}, Page "title" → Box}。
    fn sample() -> UiTree {
        let mut t = UiTree::default();
        for (id, kind) in [
            (1, 0),
            (2, 10),
            (3, 1),
            (4, 10),
            (5, 8),
            (6, 9),
            (7, 1),
            (8, 2),
        ] {
            t.create_filled(id, kind);
        }
        t.push_child(4, 5).unwrap();
        t.push_child(4, 6).unwrap();
        t.push_child(3, 4).unwrap();
        t.push_child(7, 8).unwrap();
        t.push_child(2, 3).unwrap();
        t.push_child(2, 7).unwrap();
        t.push_child(1, 2).unwrap();
        t
    }

    #[test]
    fn elements_without_every_property_cannot_be_placed() {
        let mut t = UiTree::default();
        t.create_filled(1, 2);
        // 子に property が 1 つも無い。
        t.create(2, 2).unwrap();
        let err = t.push_child(1, 2).unwrap_err().0;
        assert!(
            err.contains("width") && err.contains("text_font") && err.contains("corner_radius"),
            "{err}"
        );
        t.fill_required(2);
        t.push_child(1, 2).unwrap();
        // 角丸は角ごとに見る (左上だけでは足りない)。
        t.create(3, 7).unwrap();
        t.fill_required(3);
        t.set(3, property::CORNER_RADIUS, [0, 1, 0, 0], [0, 0], 0.0)
            .unwrap();
        t.push_child(1, 3).unwrap();
        let mut t = UiTree::default();
        t.create(1, 0).unwrap();
        t.create_filled(2, 10);
        let err = t.push_child(1, 2).unwrap_err().0;
        assert!(err.contains("Window") && err.contains("text_size"), "{err}");
    }

    #[test]
    fn keyword_values_mean_auto_inherit_and_the_text_color() {
        let mut t = sample();
        // Window は受け継げない。受け継がない property はキーワードの値を取れない。
        assert!(
            t.set(1, property::TEXT_SIZE, [0; 4], [property::KEYWORD, 0], 0.0)
                .is_err()
        );
        assert!(
            t.set(8, property::OPACITY, [0; 4], [property::KEYWORD, 0], 0.0)
                .is_err()
        );
        assert!(t.set(8, property::WIDTH, [0; 4], [2, 0], 0.0).is_err());
        // 文字の色は Window から受け継ぐ。枠の色はキーワードなら文字の色。
        t.set(1, property::TEXT_COLOR, [10, 20, 30, 255], [0, 0], 0.0)
            .unwrap();
        assert_eq!(
            t.node_view(8).unwrap().border_color,
            Color::rgba(10, 20, 30, 255)
        );
        t.set(8, property::WIDTH, [1, 0, 0, 0], [0, 0], 30.0)
            .unwrap();
        assert_eq!(t.nodes[&8].view.style.width, Some(UiSize::Vh(30.0)));
        t.set(8, property::WIDTH, [0; 4], [property::KEYWORD, 0], 0.0)
            .unwrap();
        assert_eq!(t.nodes[&8].view.style.width, None);
    }

    #[test]
    fn removed_kinds_are_rejected() {
        let mut t = UiTree::default();
        for kind in [3, 4, 5, 11, 12] {
            assert!(t.create(100 + kind as u32, kind).is_err(), "kind {kind}");
        }
    }

    #[test]
    fn box_holds_children_in_a_direction() {
        let mut t = sample();
        t.create_filled(30, 2);
        t.create_filled(31, 2);
        t.create_filled(32, 2);
        t.push_child(30, 31).unwrap();
        t.push_child(30, 32).unwrap();
        assert_eq!(t.nodes[&30].children, vec![31, 32]);
        assert!(t.take_destroyed().is_empty());
        assert_eq!(t.nodes[&30].view.style.flow, Flow::Column);
        t.set(30, property::DIRECTION, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        assert_eq!(t.nodes[&30].view.style.flow, Flow::Row);
        assert!(
            t.set(5, property::DIRECTION, [1, 0, 0, 0], [0, 0], 0.0)
                .is_err()
        );
    }

    #[test]
    fn leaf_elements_drop_pushed_children() {
        let mut t = sample();
        t.create_filled(30, 7); // Image
        t.create_filled(31, 2);
        t.push_child(30, 31).unwrap();
        assert!(t.nodes[&30].children.is_empty());
        assert!(!t.nodes.contains_key(&31));
    }

    #[test]
    fn canvas_cannot_be_placed_twice() {
        let mut t = sample();
        t.create_filled(30, 2);
        assert!(t.push_child(30, 5).is_err());
    }

    #[test]
    fn text_style_is_inherited_and_resolved() {
        let mut t = sample();
        // "title" の Page に文字の色と大きさ (vh) を付け、その中の Box に文字を置く。
        t.set(7, property::TEXT_COLOR, [255, 255, 255, 255], [0, 0], 0.0)
            .unwrap();
        t.set(7, property::TEXT_SIZE, [1, 0, 0, 0], [0, 0], 5.0)
            .unwrap();
        t.set(8, property::TEXT_WEIGHT, [700, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        set_str(&mut t, 8, property::TEXT, "start");
        let (tree, slots) = t.layout_tree(Viewport::new(1000.0, 400.0, 1.0));
        let leaf = slots
            .iter()
            .position(|s| *s == LayoutSlot::Text(8))
            .unwrap();
        let style = &tree.nodes[leaf].text.as_ref().unwrap().spans[0].style;
        assert_eq!(
            (style.size, style.weight, style.color),
            (20.0, 700, Color::WHITE)
        );
    }

    /// `text_font` は子に受け継ぐ (MessageArea の断片も `font` で引く)。CSS の文字列は受け付けない。
    #[test]
    fn text_font_is_inherited() {
        let mut t = sample();
        set_str(&mut t, 1, property::TEXT_FONT, "generic\tserif");
        let serif = FontStack::parse("generic\tserif").unwrap().unwrap();
        assert_eq!(t.font(6).as_deref(), Some(&serif));
        set_str(&mut t, 8, property::TEXT, "start");
        let (tree, slots) = t.layout_tree(Viewport::new(1000.0, 400.0, 1.0));
        let leaf = slots
            .iter()
            .position(|s| *s == LayoutSlot::Text(8))
            .unwrap();
        assert_eq!(
            tree.nodes[leaf].text.as_ref().unwrap().spans[0]
                .style
                .family
                .as_deref(),
            Some(&serif)
        );
        assert!(
            t.set_string(
                8,
                property::TEXT_FONT,
                "\"Noto Sans JP\", serif".into(),
                &mut no_images
            )
            .is_err()
        );
    }

    #[test]
    fn paragraph_and_box_properties() {
        let mut t = sample();
        // 揃えと行の高さは子に受け継ぐ。
        t.set(7, property::TEXT_ALIGN, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        t.set(7, property::LINE_HEIGHT, [0; 4], [0, 0], 1.2)
            .unwrap();
        set_str(&mut t, 8, property::TEXT, "start");
        t.set(8, property::BORDER_WIDTH, [0, 0, 0, 0], [0, 0], 1.0)
            .unwrap();
        t.set(8, property::CORNER_RADIUS, [2, 0, 0, 0], [0, 0], 50.0)
            .unwrap();
        // 右上と左下だけ vh(3)。
        t.set(8, property::CORNER_RADIUS, [1, 2 | 8, 0, 0], [0, 0], 3.0)
            .unwrap();
        t.set(7, property::TEXT_OVERFLOW, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        t.set(7, property::TEXT_COLOR, [255, 0, 0, 255], [0, 0], 0.0)
            .unwrap();
        let (tree, slots) = t.layout_tree(Viewport::new(1000.0, 400.0, 1.0));
        let leaf = slots
            .iter()
            .position(|s| *s == LayoutSlot::Text(8))
            .unwrap();
        let text = tree.nodes[leaf].text.as_ref().unwrap();
        assert_eq!(
            (text.align, text.line_height),
            (TextAlign::Center, LineHeight::Relative(1.2))
        );
        let view = t.node_view(8).unwrap();
        assert_eq!(view.border, Some(UiSize::Vw(1.0)));
        // 枠線の色はキーワードの値なら文字の色。角丸の percent は 0。
        assert_eq!(view.border_color, Color::rgba(255, 0, 0, 255));
        let zero = Some(UiSize::Vw(0.0));
        let three = Some(UiSize::Vh(3.0));
        assert_eq!(view.corner_radius, [zero, three, zero, three]);
        // text_overflow は受け継ぐ。
        assert!(!tree.nodes[leaf].style.clip);
        assert!(
            t.set(5, property::ALIGN, [9, 0, 0, 0], [0, 0], 0.0)
                .is_err()
        );
        t.set(5, property::JUSTIFY, [3, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
    }

    #[test]
    fn one_trailing_newline_of_box_text_makes_no_empty_line() {
        let mut t = sample();
        let span = |t: &UiTree| {
            let (tree, slots) = t.layout_tree(Viewport::new(100.0, 100.0, 1.0));
            let leaf = slots
                .iter()
                .position(|s| *s == LayoutSlot::Text(8))
                .unwrap();
            tree.nodes[leaf].text.as_ref().unwrap().spans[0]
                .text
                .clone()
        };
        set_str(&mut t, 8, property::TEXT, "a\nb\n");
        assert_eq!(span(&t), "a\nb");
        // 2 つなら 1 行空く。
        set_str(&mut t, 8, property::TEXT, "a\n\n");
        assert_eq!(span(&t), "a\n");
    }

    #[test]
    fn hidden_elements_are_hidden_in_layout_and_layers_children_are_stacked() {
        let mut t = sample();
        hide(&mut t, 3);
        let (tree, slots) = t.layout_tree(Viewport::new(100.0, 100.0, 1.0));
        let at = |id| {
            slots
                .iter()
                .position(|s| *s == LayoutSlot::Element(id))
                .unwrap()
        };
        // hidden は場所を占める (描かないだけ)。
        assert!(tree.nodes[at(3)].style.invisible && !tree.nodes[at(3)].style.hidden);
        assert!(!tree.nodes[at(7)].style.invisible);
        // collapsed は場所も取らない。
        t.set(3, property::VISIBILITY, [2, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        let (tree, slots) = t.layout_tree(Viewport::new(100.0, 100.0, 1.0));
        let at = |id| {
            slots
                .iter()
                .position(|s| *s == LayoutSlot::Element(id))
                .unwrap()
        };
        assert!(tree.nodes[at(3)].style.hidden);
        assert!(tree.nodes[at(3)].style.stacked && tree.nodes[at(7)].style.stacked);
        assert!(tree.nodes[at(5)].style.stacked && tree.nodes[at(6)].style.stacked);
        // 見え方を戻す。
        t.set(3, property::VISIBILITY, [0, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        let (tree, slots) = t.layout_tree(Viewport::new(100.0, 100.0, 1.0));
        let at = |id| {
            slots
                .iter()
                .position(|s| *s == LayoutSlot::Element(id))
                .unwrap()
        };
        assert!(!tree.nodes[at(3)].style.hidden);
    }

    /// 状態つきの値を設定する。
    fn set_in(t: &mut UiTree, id: UiId, state: u32, kind: i32, u: [i32; 4], f: f32) {
        t.set_property(id, state, kind, u, [0, 0], f, None, &mut no_images)
            .unwrap();
    }

    fn background(t: &UiTree, id: UiId) -> Option<Background> {
        t.node_view(id).unwrap().background
    }

    fn gray(v: u8) -> Option<Background> {
        Some(Background::Color(Color::rgba(v, v, v, 255)))
    }

    #[test]
    fn values_per_state_are_chosen_by_the_most_specific_match() {
        let mut t = sample();
        set_in(
            &mut t,
            8,
            0,
            property::BACKGROUND_COLOR,
            [10, 10, 10, 255],
            0.0,
        );
        set_in(
            &mut t,
            8,
            state::HOVER,
            property::BACKGROUND_COLOR,
            [20, 20, 20, 255],
            0.0,
        );
        set_in(
            &mut t,
            8,
            state::CHECKED,
            property::BACKGROUND_COLOR,
            [30, 30, 30, 255],
            0.0,
        );
        set_in(
            &mut t,
            8,
            state::CHECKED | state::HOVER,
            property::BACKGROUND_COLOR,
            [40, 40, 40, 255],
            0.0,
        );
        assert_eq!(background(&t, 8), gray(10));
        // hover は祖先にも付く。
        t.set_pointer_targets(Some(8), None);
        assert_eq!(background(&t, 8), gray(20));
        assert_ne!(t.nodes[&7].states & state::HOVER, 0);
        t.set_state(8, state::CHECKED, true).unwrap();
        assert_eq!(background(&t, 8), gray(40));
        t.set_pointer_targets(None, None);
        assert_eq!(background(&t, 8), gray(30));
        assert_eq!(t.nodes[&7].states & state::HOVER, 0);
        // 同じ数のビットなら優先順位 (hover < focus)。
        set_in(
            &mut t,
            8,
            state::FOCUS,
            property::BACKGROUND_COLOR,
            [50, 50, 50, 255],
            0.0,
        );
        t.set_state(8, state::CHECKED, false).unwrap();
        t.set_state(8, state::FOCUS, true).unwrap();
        t.set_pointer_targets(Some(8), None);
        assert_eq!(background(&t, 8), gray(50));
        // disabled なら hover・active・focus は付かない。
        t.set_state(8, state::DISABLED, true).unwrap();
        assert_eq!(background(&t, 8), gray(10));
    }

    #[test]
    fn state_values_fall_back_to_the_normal_value_and_bad_states_are_rejected() {
        let mut t = sample();
        set_in(
            &mut t,
            8,
            state::HOVER,
            property::BORDER_COLOR,
            [255, 0, 0, 255],
            0.0,
        );
        t.set_pointer_targets(Some(8), None);
        assert_eq!(
            t.node_view(8).unwrap().border_color,
            Color::rgba(255, 0, 0, 255)
        );
        t.set_pointer_targets(None, None);
        // hover の値が外れれば、ふつうの値 (キーワード = 文字の色。Window の黒を受け継ぐ)。
        assert_eq!(t.node_view(8).unwrap().border_color, Color::BLACK);
        // 状態で変えられない property・ランタイムが付ける状態は弾く。
        assert!(
            t.set_property(
                8,
                state::HOVER,
                property::DIRECTION,
                [1, 0, 0, 0],
                [0, 0],
                0.0,
                None,
                &mut no_images
            )
            .is_err()
        );
        assert!(t.set_state(8, state::HOVER, true).is_err());
        assert!(
            t.set_property(
                8,
                64,
                property::WIDTH,
                [0, 0, 0, 0],
                [0, 0],
                1.0,
                None,
                &mut no_images
            )
            .is_err()
        );
    }

    #[test]
    fn focus_is_unique_and_dropped_with_the_element() {
        let mut t = sample();
        t.create_filled(30, 2);
        t.push_child(7, 30).unwrap();
        t.set_state(8, state::FOCUS, true).unwrap();
        t.set_state(30, state::FOCUS, true).unwrap();
        assert_eq!(t.nodes[&8].states & state::FOCUS, 0);
        assert_ne!(t.nodes[&30].states & state::FOCUS, 0);
        t.delete(30).unwrap();
        assert_eq!(t.focused, None);
    }

    #[test]
    fn transitions_interpolate_toward_the_new_state_and_shorten_when_reversed() {
        let mut t = sample();
        set_in(
            &mut t,
            8,
            0,
            property::BACKGROUND_COLOR,
            [0, 0, 0, 255],
            0.0,
        );
        set_in(
            &mut t,
            8,
            state::HOVER,
            property::BACKGROUND_COLOR,
            [200, 200, 200, 255],
            0.0,
        );
        // hover へは 100 ms、ふつうへは 400 ms (線形)。
        set_in(
            &mut t,
            8,
            state::HOVER,
            property::TRANSITION,
            [property::BACKGROUND_COLOR, 1, 100, 0],
            0.0,
        );
        set_in(
            &mut t,
            8,
            0,
            property::TRANSITION,
            [property::BACKGROUND_COLOR, 1, 400, 0],
            0.0,
        );
        t.set_pointer_targets(Some(8), None);
        assert!(t.is_animating());
        assert_eq!(background(&t, 8), gray(0));
        t.tick(50.0);
        assert_eq!(background(&t, 8), gray(100));
        // 途中で離れた。前の遷移の始まりへ戻るので、400 ms を進んだ比 (0.5) だけに縮める。
        t.set_pointer_targets(None, None);
        t.tick(100.0);
        assert_eq!(background(&t, 8), gray(50));
        t.tick(100.0);
        assert_eq!(background(&t, 8), gray(0));
        assert!(!t.is_animating());
    }

    #[test]
    fn opacity_and_scale_animate_from_their_defaults_but_not_before_display() {
        let mut t = sample();
        t.create_filled(30, 2);
        set_in(&mut t, 30, state::HOVER, property::SCALE, [0; 4], 2.0);
        set_in(
            &mut t,
            30,
            0,
            property::TRANSITION,
            [property::SCALE, 1, 100, 0],
            0.0,
        );
        set_in(
            &mut t,
            30,
            state::HOVER,
            property::TRANSITION,
            [property::SCALE, 1, 100, 0],
            0.0,
        );
        // まだ画面に出ていない要素は補間しない。
        t.set_pointer_targets(Some(30), None);
        assert_eq!(t.node_view(30).unwrap().scale, 2.0);
        assert!(!t.is_animating());
        t.set_pointer_targets(None, None);
        t.push_child(7, 30).unwrap();
        t.set_pointer_targets(Some(30), None);
        t.tick(25.0);
        assert_eq!(t.node_view(30).unwrap().scale, 1.25);
    }

    #[test]
    fn paint_only_changes_keep_the_layout() {
        let mut t = sample();
        set_in(
            &mut t,
            8,
            state::HOVER,
            property::BACKGROUND_COLOR,
            [200, 200, 200, 255],
            0.0,
        );
        set_in(&mut t, 8, state::HOVER, property::SCALE, [0; 4], 1.1);
        set_in(
            &mut t,
            8,
            state::ACTIVE,
            property::MARGIN_LEFT,
            [0, 0, 0, 0],
            10.0,
        );
        let (layout, paint) = (t.generation(), t.paint_generation());
        // 背景の色・拡大はレイアウトに効かない。
        t.set_pointer_targets(Some(8), None);
        assert_eq!(t.generation(), layout);
        assert!(t.paint_generation() > paint);
        // 余白は効く。
        t.set_pointer_targets(Some(8), Some(8));
        assert!(t.generation() > layout);
    }
}
