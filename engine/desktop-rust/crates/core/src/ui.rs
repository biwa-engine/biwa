//! UI Element の木 (`docs/ui-api.md`)。`engine/nodejs/src/engine/ui/UIObjects.ts` の移植。
//!
//! 規則は TypeScript 版と同じである。
//!
//! - `Window` は作った時点で画面に出る (ルートに付く)。他の Element は push_child されるまでどこにも繋がらない。
//! - 親が子をいくつ持てるか: Window / Page / Layers / Box / HorizontalGrid は多数、
//!   Image / Canvas / MessageArea は持てない (積んだ子は消える)。
//! - Box は flex の箱 (CSS の `display: flex` の div)。`direction` で横 (row) か縦 (column。既定) に並べ、
//!   文字を持てば子より前に置く (ABI 8。それまでの Horizontal / Vertical は Box にまとめた)。
//! - エンジンは Page の切り替えも、押したときに何をするかも知らない (ABI 7)。どの Page を見せるかは std が
//!   `visibility` property で決め、押されたことはイベント (`docs/events.md`) として std に返す。
//! - Canvas / MessageArea を 2 か所に置くことはできない。契約違反としてエラーにする。
//! - 文字の書式 (大きさ・太さ・色・フォント) は親から受け継ぐ (CSS と同じ)。既定は 16 px・400・黒・sans-serif。
//!
//! 見た目は DOM の代わりに、レイアウト用の木 ([`UiTree::layout_tree`]) と描画の情報 ([`UiTree::node_view`]) にして渡す。
//! kind の番号は `engine/nodejs/src/engine/api/ui.ts` が正で、std はそれを `.wat` に直書きしている。

use std::collections::HashMap;

use crate::font::{FontStack, SharedFontStack};
use crate::geometry::{Color, Viewport};
use crate::image::ImageHandle;
use crate::layout::{Align, BoxStyle, Flow, Justify, LayoutNode, LayoutText, LayoutTree};
use crate::syscall::UiId;
use crate::text::{LineHeight, TextAlign, TextSpan, TextStyle};

/// 文字の大きさの既定 (論理ピクセル。ブラウザの既定と同じ)。
const DEFAULT_TEXT_SIZE: f32 = 16.0;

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
    /// 枠線の色 (`u1`..`u4` = r, g, b, a)。無ければ文字の色。
    pub const BORDER_COLOR: i32 = 23;
    /// 角丸の半径 (大きさ。percent は 0)。`u2` はどの角か (1 = 左上、2 = 右上、4 = 右下、8 = 左下 の和。0 ならすべて)。
    pub const CORNER_RADIUS: i32 = 24;
    /// 行の高さ (`f`: 文字の大きさに対する倍率。0 以下なら normal に戻す)。子に受け継ぐ。
    pub const LINE_HEIGHT: i32 = 25;
    /// Box の並べる向き (`u1`: 0 = column (縦。既定)、1 = row (横))。
    pub const DIRECTION: i32 = 26;
    /// はみ出した文字をどうするか (`u1`: 0 = hidden (切る。既定)、1 = visible)。子に受け継ぐ。
    pub const TEXT_OVERFLOW: i32 = 27;

    // 100 (Page の id)・101 (Link の行き先) は ABI 7 で無くなった。
    pub const TEXT: i32 = 102;
    pub const TEXT_FONT: i32 = 103;
    pub const BACKGROUND_IMAGE: i32 = 104;
    pub const IMAGE: i32 = 105;
    pub const ID: i32 = 106;
}

/// ハンドラの種類 (`api/ui.ts` の `HandlerKind`)。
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

#[derive(Debug)]
struct Node {
    kind: ElementKind,
    parent: Option<UiId>,
    children: Vec<UiId>,
    style: BoxStyle,
    background: Option<Background>,
    /// `Image` Element の画像。
    image: Option<ImageHandle>,
    text: Option<String>,
    text_props: TextProps,
    name: Option<String>,
    /// 見えるか (`visibility` property)。
    visibility: Visibility,
    border_color: Option<Color>,
    /// 角丸の半径 (左上・右上・右下・左下)。
    corner_radius: [Option<UiSize>; 4],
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

/// 行の高さの既定。両エンジンとも、どのフォントでも同じ高さになるよう固定の倍率にしている (CSS の既定の normal ではない)。
pub const DEFAULT_LINE_HEIGHT: LineHeight = LineHeight::Relative(1.2);

/// 受け継ぐ段落の書式。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Paragraph {
    align: TextAlign,
    line_height: LineHeight,
    clip: bool,
}

impl Default for Paragraph {
    fn default() -> Self {
        Self {
            align: TextAlign::Left,
            line_height: DEFAULT_LINE_HEIGHT,
            clip: true,
        }
    }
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
    /// 枠線の太さ・色 (色の既定は文字の色)・角丸の半径。
    pub border: Option<UiSize>,
    pub border_color: Color,
    /// 角丸の半径 (左上・右上・右下・左下)。
    pub corner_radius: [Option<UiSize>; 4],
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
    /// 見た目に効く変更のたびに増える。レイアウトと文字の整形を使い回す鍵になる。
    generation: u64,
    destroyed: Vec<UiId>,
}

impl UiTree {
    /// Window を 1 つでも出しているか。
    pub fn has_window(&self) -> bool {
        !self.windows.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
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
        let mut style = BoxStyle::new(kind.flow());
        style.fill_parent = matches!(kind, ElementKind::Window | ElementKind::Page);
        style.border_box = kind == ElementKind::MessageArea;
        self.nodes.insert(
            id,
            Node {
                kind,
                parent: None,
                children: Vec::new(),
                style,
                background: None,
                image: None,
                text: None,
                text_props: TextProps::default(),
                name: None,
                visibility: Visibility::Visible,
                border_color: None,
                corner_radius: [None; 4],
            },
        );
        if kind == ElementKind::Window {
            self.windows.push(id);
        }
        self.generation += 1;
        Ok(())
    }

    pub fn set_property(
        &mut self,
        id: UiId,
        kind: i32,
        u: [i32; 4],
        _i: [i32; 2],
        f: f32,
    ) -> Result<(), UiError> {
        let node = self.node_mut(id)?;
        let size = || {
            UiSize::from_raw(u[0], f)
                .ok_or_else(|| UiError(format!("unknown size unit {} on ui element {id}", u[0])))
        };
        match kind {
            property::WIDTH => node.style.width = Some(size()?),
            property::HEIGHT => node.style.height = Some(size()?),
            property::MARGIN_LEFT..=property::MARGIN_BOTTOM => {
                node.style.margin[(kind - property::MARGIN_LEFT) as usize] = Some(size()?);
            }
            property::PADDING_LEFT..=property::PADDING_BOTTOM => {
                node.style.padding[(kind - property::PADDING_LEFT) as usize] = Some(size()?);
            }
            property::BACKGROUND_COLOR => {
                node.background = Some(Background::Color(Color::from_channels(
                    u[0], u[1], u[2], u[3],
                )));
            }
            property::COLUMN => {
                if node.kind != ElementKind::HorizontalGrid {
                    return Err(UiError(format!(
                        "\"column\" property is only meaningful on HorizontalGrid (ui element {id})"
                    )));
                }
                node.style.flow = Flow::Grid {
                    columns: u[0].max(1) as u16,
                };
            }
            property::TEXT_SIZE => node.text_props.size = Some(size()?),
            property::TEXT_WEIGHT => node.text_props.weight = Some(u[0].clamp(1, 1000) as u16),
            property::TEXT_COLOR => {
                node.text_props.color = Some(Color::from_channels(u[0], u[1], u[2], u[3]))
            }
            property::VISIBILITY => {
                node.visibility = match u[0] {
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
                if node.kind != ElementKind::Box {
                    return Err(UiError(format!(
                        "\"direction\" property is only meaningful on Box (ui element {id})"
                    )));
                }
                node.style.flow = if u[0] == 1 { Flow::Row } else { Flow::Column };
            }
            property::TEXT_ALIGN => {
                node.text_props.align = Some(match u[0] {
                    1 => TextAlign::Center,
                    2 => TextAlign::Right,
                    _ => TextAlign::Left,
                })
            }
            property::ALIGN => {
                node.style.align =
                    Some(Align::from_raw(u[0]).ok_or_else(|| {
                        UiError(format!("unknown align {} on ui element {id}", u[0]))
                    })?)
            }
            property::JUSTIFY => {
                node.style.justify = Some(Justify::from_raw(u[0]).ok_or_else(|| {
                    UiError(format!("unknown justify {} on ui element {id}", u[0]))
                })?)
            }
            property::BORDER_WIDTH => node.style.border = Some(non_percent(size()?)),
            property::BORDER_COLOR => {
                node.border_color = Some(Color::from_channels(u[0], u[1], u[2], u[3]))
            }
            property::CORNER_RADIUS => {
                let r = non_percent(size()?);
                let corners = if u[1] == 0 { 0b1111 } else { u[1] };
                for (i, slot) in node.corner_radius.iter_mut().enumerate() {
                    if corners & (1 << i) != 0 {
                        *slot = Some(r);
                    }
                }
            }
            property::TEXT_OVERFLOW => node.text_props.clip = Some(u[0] != 1),
            property::LINE_HEIGHT => {
                node.text_props.line_height = Some(if f > 0.0 {
                    LineHeight::Relative(f)
                } else {
                    LineHeight::Normal
                })
            }
            _ => {
                return Err(UiError(format!(
                    "unknown or non-numeric ui property: {kind}"
                )));
            }
        }
        self.generation += 1;
        Ok(())
    }

    /// 文字列を伴う property を設定する。画像のパスは `image` で番号にする (読み込みの依頼はそちらの仕事)。
    pub fn set_string_property(
        &mut self,
        id: UiId,
        kind: i32,
        value: String,
        image: &mut dyn FnMut(&str) -> Result<ImageHandle, String>,
    ) -> Result<(), UiError> {
        if kind == property::ID {
            return self.set_name(id, value);
        }
        let node = self.node_mut(id)?;
        match kind {
            property::TEXT => {
                if node.kind != ElementKind::Box {
                    return Err(UiError(format!(
                        "\"text\" property is not meaningful on ui element {id}"
                    )));
                }
                node.text = Some(value);
            }
            property::TEXT_FONT => {
                node.text_props.family = FontStack::parse(&value)
                    .map_err(UiError)?
                    .map(SharedFontStack::new);
            }
            property::BACKGROUND_IMAGE => {
                node.background = Some(Background::Image(image(&value).map_err(UiError)?))
            }
            property::IMAGE => {
                if node.kind != ElementKind::Image {
                    return Err(UiError(format!(
                        "\"image\" property is only meaningful on Image (ui element {id})"
                    )));
                }
                node.image = Some(image(&value).map_err(UiError)?);
            }
            _ => {
                return Err(UiError(format!(
                    "unknown or non-string ui property: {kind}"
                )));
            }
        }
        self.generation += 1;
        Ok(())
    }

    /// 子を親に積む (`docs/ui-api.md` の push_child の規則)。
    pub fn push_child(&mut self, parent: UiId, child: UiId) -> Result<(), UiError> {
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
    pub fn node_view(&self, id: UiId) -> Option<NodeView> {
        let n = self.nodes.get(&id)?;
        Some(NodeView {
            kind: n.kind,
            background: n.background,
            image: n.image,
            border: n.style.border,
            border_color: n.border_color.unwrap_or_else(|| self.text_color(id)),
            corner_radius: n.corner_radius,
        })
    }

    /// レイアウト用の木にする。返す `Vec` は、木のノードがどの Element (の文字) かの対応 (`tree.nodes` と同じ順)。
    ///
    /// 根は画面全体で、その子が画面に出ている Window (作った順)。`visibility: hidden` の Element は `hidden` になる。
    /// 文字の大きさは論理ピクセルに解いて入れる (書式は親から受け継ぐ)。
    pub fn layout_tree(&self, viewport: Viewport) -> (LayoutTree, Vec<LayoutSlot>) {
        let mut tree = LayoutTree::default();
        let mut slots = Vec::new();
        let root_style = TextStyle {
            size: DEFAULT_TEXT_SIZE,
            weight: 400,
            color: Color::BLACK,
            family: None,
        };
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
                Paragraph::default(),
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
        let mut style = node.style;
        style.stacked = stacked;
        style.hidden = node.visibility == Visibility::Collapsed;
        style.invisible = node.visibility == Visibility::Hidden;
        let index = tree.nodes.len();
        tree.nodes.push(LayoutNode {
            style,
            text: None,
            children: Vec::new(),
        });
        slots.push(LayoutSlot::Element(id));

        // 文字は、子より前に置いた文字だけの葉にする (Box では子と分けて持つ)。
        if let Some(text) = &node.text {
            let leaf = tree.nodes.len();
            // はみ出した文字は既定で切る (`text_overflow: hidden`。切るのは文字だけで、子は切らない)。
            tree.nodes.push(LayoutNode {
                style: BoxStyle {
                    clip: paragraph.clip,
                    ..BoxStyle::new(Flow::Block)
                },
                text: Some(LayoutText {
                    spans: vec![TextSpan {
                        text: text.clone(),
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

    /// 行の高さ (自分か祖先に設定されたもの。無ければ既定)。MessageArea の文章に使う。
    pub fn line_height(&self, id: UiId) -> LineHeight {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(h) = n.text_props.line_height {
                return h;
            }
            cur = n.parent;
        }
        DEFAULT_LINE_HEIGHT
    }

    /// フォントの候補の列 (自分か祖先に設定されたもの。無ければ `None` = エンジンの既定)。
    /// Message Window の断片はフォントを指定しなければこれを受け継ぐ。
    pub fn font(&self, id: UiId) -> Option<SharedFontStack> {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(f) = &n.text_props.family {
                return Some(f.clone());
            }
            cur = n.parent;
        }
        None
    }

    /// 文字の色 (自分か祖先に設定されたもの。無ければ黒)。枠線の色の既定 (CSS の currentColor)。
    fn text_color(&self, id: UiId) -> Color {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.nodes.get(&c) else { break };
            if let Some(color) = n.text_props.color {
                return color;
            }
            cur = n.parent;
        }
        Color::BLACK
    }

    /// 自分の段落の書式 (揃えと行の高さ。設定されていないものは親から受け継ぐ)。
    fn paragraph(&self, node: &Node, inherited: Paragraph) -> Paragraph {
        Paragraph {
            align: node.text_props.align.unwrap_or(inherited.align),
            line_height: node.text_props.line_height.unwrap_or(inherited.line_height),
            clip: node.text_props.clip.unwrap_or(inherited.clip),
        }
    }

    /// 自分の文字の書式 (設定されていないものは親から受け継ぐ)。大きさは論理ピクセル。
    fn text_style(&self, node: &Node, inherited: &TextStyle, viewport: Viewport) -> TextStyle {
        let p = &node.text_props;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn no_images(_: &str) -> Result<ImageHandle, String> {
        Ok(ImageHandle(1))
    }

    fn set_str(t: &mut UiTree, id: UiId, kind: i32, value: &str) {
        t.set_string_property(id, kind, value.into(), &mut no_images)
            .unwrap();
    }

    fn hide(t: &mut UiTree, id: UiId) {
        t.set_property(id, property::VISIBILITY, [1, 0, 0, 0], [0, 0], 0.0)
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
            t.create(id, kind).unwrap();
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
    fn removed_kinds_are_rejected() {
        let mut t = UiTree::default();
        for kind in [3, 4, 5, 11, 12] {
            assert!(t.create(100 + kind as u32, kind).is_err(), "kind {kind}");
        }
    }

    #[test]
    fn box_holds_children_in_a_direction() {
        let mut t = sample();
        t.create(30, 2).unwrap();
        t.create(31, 2).unwrap();
        t.create(32, 2).unwrap();
        t.push_child(30, 31).unwrap();
        t.push_child(30, 32).unwrap();
        assert_eq!(t.nodes[&30].children, vec![31, 32]);
        assert!(t.take_destroyed().is_empty());
        assert_eq!(t.nodes[&30].style.flow, Flow::Column);
        t.set_property(30, property::DIRECTION, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        assert_eq!(t.nodes[&30].style.flow, Flow::Row);
        assert!(
            t.set_property(5, property::DIRECTION, [1, 0, 0, 0], [0, 0], 0.0)
                .is_err()
        );
    }

    #[test]
    fn leaf_elements_drop_pushed_children() {
        let mut t = sample();
        t.create(30, 7).unwrap(); // Image
        t.create(31, 2).unwrap();
        t.push_child(30, 31).unwrap();
        assert!(t.nodes[&30].children.is_empty());
        assert!(!t.nodes.contains_key(&31));
    }

    #[test]
    fn canvas_cannot_be_placed_twice() {
        let mut t = sample();
        t.create(30, 2).unwrap();
        assert!(t.push_child(30, 5).is_err());
    }

    #[test]
    fn text_style_is_inherited_and_resolved() {
        let mut t = sample();
        // "title" の Page に文字の色と大きさ (vh) を付け、その中の Box に文字を置く。
        t.set_property(7, property::TEXT_COLOR, [255, 255, 255, 255], [0, 0], 0.0)
            .unwrap();
        t.set_property(7, property::TEXT_SIZE, [1, 0, 0, 0], [0, 0], 5.0)
            .unwrap();
        t.set_property(8, property::TEXT_WEIGHT, [700, 0, 0, 0], [0, 0], 0.0)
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
            t.set_string_property(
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
        t.set_property(7, property::TEXT_ALIGN, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        t.set_property(7, property::LINE_HEIGHT, [0; 4], [0, 0], 1.2)
            .unwrap();
        set_str(&mut t, 8, property::TEXT, "start");
        t.set_property(8, property::BORDER_WIDTH, [0, 0, 0, 0], [0, 0], 1.0)
            .unwrap();
        t.set_property(8, property::CORNER_RADIUS, [2, 0, 0, 0], [0, 0], 50.0)
            .unwrap();
        // 右上と左下だけ vh(3)。
        t.set_property(8, property::CORNER_RADIUS, [1, 2 | 8, 0, 0], [0, 0], 3.0)
            .unwrap();
        t.set_property(7, property::TEXT_OVERFLOW, [1, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
        t.set_property(7, property::TEXT_COLOR, [255, 0, 0, 255], [0, 0], 0.0)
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
        // 枠線の色の既定は文字の色。角丸の percent は 0。
        assert_eq!(view.border_color, Color::rgba(255, 0, 0, 255));
        let zero = Some(UiSize::Vw(0.0));
        let three = Some(UiSize::Vh(3.0));
        assert_eq!(view.corner_radius, [zero, three, zero, three]);
        // text_overflow は受け継ぐ。
        assert!(!tree.nodes[leaf].style.clip);
        assert!(
            t.set_property(5, property::ALIGN, [9, 0, 0, 0], [0, 0], 0.0)
                .is_err()
        );
        t.set_property(5, property::JUSTIFY, [3, 0, 0, 0], [0, 0], 0.0)
            .unwrap();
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
        t.set_property(3, property::VISIBILITY, [2, 0, 0, 0], [0, 0], 0.0)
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
        t.set_property(3, property::VISIBILITY, [0, 0, 0, 0], [0, 0], 0.0)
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
}
