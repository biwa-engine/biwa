//! UI のレイアウト (taffy)。
//!
//! 外から見えるのは [`TaffyLayouter`] が実装する `core::layout::Layouter` だけで、taffy の型はこの crate の外に出さない。
//!
//! `core` が作った素朴な木 (箱の並べ方・大きさ・余白・文字) を、TypeScript 版の DOM / CSS
//! (`engine/nodejs/src/engine/ui/UIObjects.ts` の `createDom`) と同じ意味の taffy のスタイルに写して計算する。
//!
//! | 並べ方 | CSS | taffy |
//! | --- | --- | --- |
//! | Block | `display: block` | Block |
//! | Row / Column | `display: flex; flex-direction: row / column` | Flex |
//! | Grid { n } | `display: grid; grid-template-columns: repeat(n, 1fr)` | Grid |
//! | Stack (Layers) | 1 マスの grid に子を重ね、子は `grid-area: 1 / 1; align-self: start` | Grid |
//! | Center (Link) | `display: inline-flex; align-items: center; justify-content: center` | Flex |
//!
//! - Page / ScenePage は `position: absolute; inset: 0` (親いっぱい)。
//! - `box-sizing` は CSS の既定の content-box で、MessageArea だけ border-box。
//! - 文字の葉は `core` の整形 (`TextShaper`) で測る。
//! - Link は CSS では inline-flex (行の中に並ぶ) だが、taffy に行の中の配置は無いので、block の中では 1 行を占める。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use biwa_player_core::geometry::{Rect, Viewport};
use biwa_player_core::layout::{
    Align, BoxStyle, Flow, Justify, LayoutBox, LayoutNode, LayoutText, LayoutTree, Layouter, Overflow,
};
use biwa_player_core::text::{DEFAULT_FONT_SIZE, ParagraphStyle, TextAlign, TextShaper, TextSpan, TextStyle};
use biwa_player_core::ui::UiSize;
use taffy::prelude::*;
use taffy::{BoxSizing, compute_leaf_layout};

/// taffy で UI をレイアウトする。木は毎回作り直す (UI が変わったときにしか呼ばれない)。
///
/// 文字の葉を測った結果は次のレイアウトまで取っておく。UI のどこかが変わるたびに全部の文字を整形し直すと、
/// 文字の多い画面では 1 回に数十 ms かかる (説明の文字を hover で変えたときなど)。
#[derive(Debug, Default)]
pub struct TaffyLayouter {
    measured: MeasureCache,
}

impl TaffyLayouter {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 文字の葉を測った結果。鍵は文字と書式・折り返しの幅・拡大率。直前のレイアウトで使ったものだけを残す。
#[derive(Debug, Default)]
struct MeasureCache {
    entries: HashMap<u64, Vec<Measured>>,
}

#[derive(Debug)]
struct Measured {
    text: LayoutText,
    max_width: u32,
    scale: u32,
    size: (f32, f32),
    used: bool,
}

impl MeasureCache {
    fn hash(text: &LayoutText, max_width: f32, scale: f32) -> u64 {
        let mut h = DefaultHasher::new();
        for span in &text.spans {
            span.text.hash(&mut h);
            span.style.size.to_bits().hash(&mut h);
        }
        max_width.to_bits().hash(&mut h);
        scale.to_bits().hash(&mut h);
        h.finish()
    }

    fn get(&mut self, text: &LayoutText, max_width: f32, scale: f32) -> Option<(f32, f32)> {
        let list = self.entries.get_mut(&Self::hash(text, max_width, scale))?;
        let found = list
            .iter_mut()
            .find(|m| m.max_width == max_width.to_bits() && m.scale == scale.to_bits() && m.text == *text)?;
        found.used = true;
        Some(found.size)
    }

    fn insert(&mut self, text: &LayoutText, max_width: f32, scale: f32, size: (f32, f32)) {
        let list = self.entries.entry(Self::hash(text, max_width, scale)).or_default();
        list.push(Measured { text: text.clone(), max_width: max_width.to_bits(), scale: scale.to_bits(), size, used: true });
    }

    /// 今回のレイアウトで使わなかったものを捨て、印を戻す。
    fn sweep(&mut self) {
        self.entries.retain(|_, list| {
            list.retain_mut(|m| std::mem::replace(&mut m.used, false));
            !list.is_empty()
        });
    }
}

impl Layouter for TaffyLayouter {
    fn layout(&mut self, tree: &LayoutTree, viewport: Viewport, shaper: &mut dyn TextShaper) -> Vec<LayoutBox> {
        let mut boxes = vec![LayoutBox::default(); tree.nodes.len()];
        if tree.nodes.is_empty() {
            return boxes;
        }
        // 文字の葉は、木の中の添字を context に持たせて測る。
        let mut taffy: TaffyTree<usize> = TaffyTree::new();
        let mut ids = vec![None; tree.nodes.len()];
        let Some(root) = build(&mut taffy, tree, tree.root, viewport, true, &mut ids) else {
            return boxes;
        };
        let available = Size {
            width: AvailableSpace::Definite(viewport.width),
            height: AvailableSpace::Definite(viewport.height),
        };
        let measured = &mut self.measured;
        let result = taffy.compute_layout_with_measure(root, available, |inputs, _, context, style| {
            compute_leaf_layout(inputs, style, |_, _| 0.0, |known, available| {
                let Some(text) = context.and_then(|index| tree.nodes[*index].text.as_ref()) else {
                    return Size::ZERO;
                };
                let max_width = known.width.unwrap_or(match available.width {
                    AvailableSpace::Definite(w) => w,
                    // 折り返せるところでは全部折り返したときの幅。
                    AvailableSpace::MinContent => 0.0,
                    AvailableSpace::MaxContent => f32::INFINITY,
                });
                // 描くときと同じ大きさ (物理ピクセル) で整形して測る。論理ピクセルの大きさで測ると、
                // 行の高さの丸めや字幅の誤差が拡大率で変わり、描いた文字が箱からずれることがある。
                let scale = viewport.scale.max(f32::MIN_POSITIVE);
                let (width, height) = measured.get(text, max_width, scale).unwrap_or_else(|| {
                    let size = measure(shaper, text, max_width, scale);
                    measured.insert(text, max_width, scale, size);
                    size
                });
                Size { width: known.width.unwrap_or(width), height: known.height.unwrap_or(height) }
            })
        });
        measured.sweep();
        if result.is_err() {
            return boxes;
        }
        place(&taffy, tree, tree.root, (0.0, 0.0), &ids, &mut boxes);
        boxes
    }
}

/// 文字の葉を `max_width` (論理ピクセル) で折り返したときの大きさ (論理ピクセル)。
fn measure(shaper: &mut dyn TextShaper, text: &LayoutText, max_width: f32, scale: f32) -> (f32, f32) {
    let spans: Vec<TextSpan> = text
        .spans
        .iter()
        .map(|span| TextSpan {
            text: span.text.clone(),
            style: TextStyle { size: span.style.size * scale, ..span.style.clone() },
        })
        .collect();
    let shaped = shaper.shape(
        &spans,
        ParagraphStyle {
            max_width: max_width * scale,
            line_height: text.line_height,
            align: TextAlign::Left,
            base_size: DEFAULT_FONT_SIZE * scale,
        },
    );
    ((shaped.width / scale).ceil(), (shaped.height / scale).ceil())
}

/// `index` の部分木を taffy の木にする。
fn build(
    taffy: &mut TaffyTree<usize>,
    tree: &LayoutTree,
    index: usize,
    viewport: Viewport,
    is_root: bool,
    ids: &mut [Option<NodeId>],
) -> Option<NodeId> {
    let node = &tree.nodes[index];
    let mut style = style_of(node, viewport);
    if is_root {
        style.size = Size { width: length(viewport.width), height: length(viewport.height) };
    }
    let id = if node.text.is_some() {
        taffy.new_leaf_with_context(style, index).ok()?
    } else {
        let children: Vec<NodeId> =
            node.children.iter().filter_map(|c| build(taffy, tree, *c, viewport, false, ids)).collect();
        // スクロールする箱の子は縮めない (はみ出した分はスクロールで見せる。Web 版も同じ規則)。
        if node.style.overflow == Overflow::Scroll {
            for child in &children {
                if let Ok(mut s) = taffy.style(*child).cloned() {
                    s.flex_shrink = 0.0;
                    let _ = taffy.set_style(*child, s);
                }
            }
        }
        taffy.new_with_children(style, &children).ok()?
    };
    ids[index] = Some(id);
    Some(id)
}

/// 計算した位置 (親からの相対) を画面の上の位置にして書き込む。
fn place(
    taffy: &TaffyTree<usize>,
    tree: &LayoutTree,
    index: usize,
    origin: (f32, f32),
    ids: &[Option<NodeId>],
    boxes: &mut [LayoutBox],
) {
    let Some(layout) = ids[index].and_then(|id| taffy.layout(id).ok()) else { return };
    let x = origin.0 + layout.location.x;
    let y = origin.1 + layout.location.y;
    let frame = Rect::new(x, y, layout.size.width, layout.size.height);
    let (p, b) = (layout.padding, layout.border);
    let content = frame.inset(p.left + b.left, p.right + b.right, p.top + b.top, p.bottom + b.bottom);
    let padding_box = frame.inset(b.left, b.right, b.top, b.bottom);
    // 中身の下端 (padding box の上端から) が padding box の高さを超えた分だけスクロールできる。
    let scroll_range = (layout.scrollable_overflow_rect.bottom - padding_box.height).max(0.0);
    boxes[index] = LayoutBox { frame, content, padding_box, scroll_range };
    for child in &tree.nodes[index].children {
        place(taffy, tree, *child, (x, y), ids, boxes);
    }
}

/// `core` の書式を taffy のスタイルにする。
fn style_of(node: &LayoutNode, viewport: Viewport) -> Style {
    let s: &BoxStyle = &node.style;
    let mut style = Style {
        box_sizing: if s.border_box { BoxSizing::BorderBox } else { BoxSizing::ContentBox },
        size: Size { width: dimension(s.width, viewport), height: dimension(s.height, viewport) },
        margin: taffy::Rect {
            left: margin(s.margin[0], viewport),
            right: margin(s.margin[1], viewport),
            top: margin(s.margin[2], viewport),
            bottom: margin(s.margin[3], viewport),
        },
        padding: taffy::Rect {
            left: padding(s.padding[0], viewport),
            right: padding(s.padding[1], viewport),
            top: padding(s.padding[2], viewport),
            bottom: padding(s.padding[3], viewport),
        },
        border: {
            let b = padding(s.border, viewport);
            taffy::Rect { left: b, right: b, top: b, bottom: b }
        },
        ..Style::default()
    };

    match s.flow {
        Flow::Block => style.display = Display::Block,
        Flow::Row | Flow::Column => {
            style.display = Display::Flex;
            style.flex_direction = if s.flow == Flow::Row { FlexDirection::Row } else { FlexDirection::Column };
            if let Some(a) = s.align {
                style.align_items = match a {
                    Align::Start => AlignItems::START,
                    Align::Center => AlignItems::CENTER,
                    Align::End => AlignItems::END,
                    Align::Stretch => AlignItems::STRETCH,
                };
            }
            if let Some(j) = s.justify {
                style.justify_content = match j {
                    Justify::Start => JustifyContent::START,
                    Justify::Center => JustifyContent::CENTER,
                    Justify::End => JustifyContent::END,
                    Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
                    Justify::SpaceAround => JustifyContent::SPACE_AROUND,
                    Justify::SpaceEvenly => JustifyContent::SPACE_EVENLY,
                };
            }
        }
        Flow::Grid { columns } => {
            style.display = Display::Grid;
            style.grid_template_columns = vec![repeat(columns.max(1), vec![fr(1.0)])];
        }
        Flow::Stack => {
            style.display = Display::Grid;
            style.grid_template_columns = vec![percent(1.0)];
            style.grid_template_rows = vec![percent(1.0)];
            // TypeScript 版の Layers は自分の大きさを 100 % にしている。
            style.size = Size { width: percent(1.0), height: percent(1.0) };
        }
        Flow::Center => {
            style.display = Display::Flex;
            style.align_items = AlignItems::CENTER;
            style.justify_content = JustifyContent::CENTER;
        }
    }
    if s.fill_parent {
        style.position = Position::Absolute;
        style.inset = taffy::Rect { left: length(0.0), right: length(0.0), top: length(0.0), bottom: length(0.0) };
    }
    if s.stacked {
        style.grid_row = Line { start: line(1), end: auto() };
        style.grid_column = Line { start: line(1), end: auto() };
        // Page (親いっぱいに広がる要素) は縦も伸ばす。
        if !s.fill_parent {
            style.align_self = Some(AlignSelf::START);
        }
    }
    if s.clip {
        style.overflow = taffy::Point { x: taffy::Overflow::Hidden, y: taffy::Overflow::Hidden };
    }
    match s.overflow {
        Overflow::Visible => {}
        Overflow::Hidden => {
            style.overflow = taffy::Point { x: taffy::Overflow::Hidden, y: taffy::Overflow::Hidden };
        }
        Overflow::Scroll => {
            // スクロールバーは中身に重ねて描くので、場所は取らない。
            style.overflow = taffy::Point { x: taffy::Overflow::Hidden, y: taffy::Overflow::Scroll };
            style.scrollbar_width = 0.0;
        }
    }
    if s.hidden {
        style.display = Display::None;
    }
    style
}

/// 画面の単位 (vw / vh) は px に解く。percent は taffy に渡して親に対して解かせる。
fn dimension(size: Option<UiSize>, viewport: Viewport) -> Dimension {
    match size {
        None => Dimension::auto(),
        Some(UiSize::Percent(v)) => Dimension::percent(v / 100.0),
        Some(s) => Dimension::length(s.resolve(viewport, 0.0)),
    }
}

fn margin(size: Option<UiSize>, viewport: Viewport) -> LengthPercentageAuto {
    match size {
        None => LengthPercentageAuto::length(0.0),
        Some(UiSize::Percent(v)) => LengthPercentageAuto::percent(v / 100.0),
        Some(s) => LengthPercentageAuto::length(s.resolve(viewport, 0.0)),
    }
}

fn padding(size: Option<UiSize>, viewport: Viewport) -> LengthPercentage {
    match size {
        None => LengthPercentage::length(0.0),
        Some(UiSize::Percent(v)) => LengthPercentage::percent(v / 100.0),
        Some(s) => LengthPercentage::length(s.resolve(viewport, 0.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use biwa_player_core::geometry::Color;
    use biwa_player_core::layout::LayoutText;
    use biwa_player_core::text::{LineHeight, ShapedText};

    /// 1 文字 10 px の等幅で、幅を超えたら折り返す整形 (行の高さ 20 px)。
    struct Mono;

    impl TextShaper for Mono {
        fn shape(&mut self, spans: &[TextSpan], p: ParagraphStyle) -> ShapedText {
            let chars: usize = spans.iter().map(|s| s.text.chars().count()).sum();
            let per_line = if p.max_width.is_finite() { ((p.max_width / 10.0).floor() as usize).max(1) } else { chars };
            let lines = chars.div_ceil(per_line.max(1)).max(1);
            ShapedText { glyphs: Vec::new(), width: (chars.min(per_line) * 10) as f32, height: (lines * 20) as f32 }
        }
    }

    const VP: Viewport = Viewport::new(1000.0, 500.0, 1.0);

    fn node(style: BoxStyle, children: Vec<usize>) -> LayoutNode {
        LayoutNode { style, text: None, children }
    }

    fn text(s: &str, center: bool) -> LayoutNode {
        LayoutNode {
            style: BoxStyle::new(Flow::Block),
            text: Some(LayoutText {
                spans: vec![TextSpan {
                    text: s.into(),
                    style: TextStyle { size: 16.0, weight: 400, color: Color::BLACK, family: None },
                }],
                line_height: LineHeight::Normal,
                align: if center { TextAlign::Center } else { TextAlign::Left },
            }),
            children: Vec::new(),
        }
    }

    fn sized(flow: Flow, w: Option<UiSize>, h: Option<UiSize>) -> BoxStyle {
        BoxStyle { width: w, height: h, ..BoxStyle::new(flow) }
    }

    fn layout(nodes: Vec<LayoutNode>) -> Vec<LayoutBox> {
        TaffyLayouter::new().layout(&LayoutTree { nodes, root: 0 }, VP, &mut Mono)
    }

    #[test]
    fn measured_text_is_reused_until_it_changes() {
        /// 整形した回数を数える [`Mono`]。
        struct Counting(usize);
        impl TextShaper for Counting {
            fn shape(&mut self, spans: &[TextSpan], p: ParagraphStyle) -> ShapedText {
                self.0 += 1;
                Mono.shape(spans, p)
            }
        }
        let tree = |second: &str| LayoutTree {
            nodes: vec![
                node(sized(Flow::Column, Some(UiSize::Vw(3.0)), None), vec![1, 2]),
                text("abc", false),
                text(second, false),
            ],
            root: 0,
        };
        let mut layouter = TaffyLayouter::new();
        let mut shaper = Counting(0);
        let first = layouter.layout(&tree("de"), VP, &mut shaper);
        let once = shaper.0;
        assert!(once > 0);
        // 同じ木なら整形しない。
        assert_eq!(layouter.layout(&tree("de"), VP, &mut shaper), first);
        assert_eq!(shaper.0, once);
        // 変わった文字だけ整形し直す。
        let changed = layouter.layout(&tree("defgh"), VP, &mut shaper);
        assert!(shaper.0 > once && shaper.0 - once < once);
        // 使い回さずに測ったものと同じ。
        assert_eq!(changed, TaffyLayouter::new().layout(&tree("defgh"), VP, &mut Mono));
    }

    #[test]
    fn a_scroll_box_keeps_its_height_and_reports_how_far_it_scrolls() {
        let mut list = sized(Flow::Column, Some(UiSize::Vw(40.0)), Some(UiSize::Vh(20.0)));
        list.overflow = Overflow::Scroll;
        list.padding[3] = Some(UiSize::Vh(2.0));
        let row = || node(sized(Flow::Block, None, Some(UiSize::Vh(20.0))), vec![]);
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Column), vec![1]),
            node(list, vec![2, 3, 4]),
            row(),
            row(),
            row(),
        ]);
        // 中身 (100 px の行が 3 つと下の padding 10 px) より小さいまま。はみ出した分だけスクロールできる。
        assert_eq!(boxes[1].frame.height, 110.0);
        assert_eq!(boxes[1].padding_box, boxes[1].frame);
        assert_eq!(boxes[4].frame.y, 200.0);
        assert_eq!(boxes[1].scroll_range, 200.0);
        // はみ出さなければ 0。
        let boxes = layout(vec![node(BoxStyle::new(Flow::Column), vec![1]), node(sized(Flow::Column, None, None), vec![2]), row()]);
        assert_eq!(boxes[1].scroll_range, 0.0);
    }

    #[test]
    fn page_fills_the_screen_and_vertical_stacks_children_with_margins() {
        let page = BoxStyle { fill_parent: true, ..BoxStyle::new(Flow::Block) };
        let mut vertical = sized(Flow::Column, Some(UiSize::Vw(40.0)), None);
        vertical.margin[0] = Some(UiSize::Vw(5.0));
        vertical.margin[2] = Some(UiSize::Vh(10.0));
        let a = sized(Flow::Block, None, Some(UiSize::Vh(10.0)));
        let mut b = sized(Flow::Block, Some(UiSize::Vw(30.0)), Some(UiSize::Vh(8.0)));
        b.margin[2] = Some(UiSize::Vh(2.0));
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Block), vec![1]),
            node(page, vec![2]),
            node(vertical, vec![3, 4]),
            node(a, vec![]),
            node(b, vec![]),
        ]);
        assert_eq!(boxes[1].frame, Rect::new(0.0, 0.0, 1000.0, 500.0));
        assert_eq!(boxes[2].frame, Rect::new(50.0, 50.0, 400.0, 100.0));
        // flex の column の子は幅いっぱいに伸びる。
        assert_eq!(boxes[3].frame, Rect::new(50.0, 50.0, 400.0, 50.0));
        assert_eq!(boxes[4].frame, Rect::new(50.0, 110.0, 300.0, 40.0));
    }

    #[test]
    fn layers_stack_children_in_one_cell() {
        let layers = BoxStyle::new(Flow::Stack);
        let canvas = BoxStyle {
            stacked: true,
            ..sized(Flow::Block, Some(UiSize::Percent(100.0)), Some(UiSize::Percent(100.0)))
        };
        let mut message = BoxStyle {
            stacked: true,
            border_box: true,
            ..sized(Flow::Block, Some(UiSize::Percent(100.0)), Some(UiSize::Percent(36.0)))
        };
        message.margin[2] = Some(UiSize::Vh(64.0));
        message.padding[0] = Some(UiSize::Percent(2.5));
        let page = BoxStyle { fill_parent: true, ..BoxStyle::new(Flow::Block) };
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Block), vec![1]),
            node(page, vec![2]),
            node(layers, vec![3, 4]),
            node(canvas, vec![]),
            node(message, vec![]),
        ]);
        assert_eq!(boxes[3].frame, Rect::new(0.0, 0.0, 1000.0, 500.0));
        assert_eq!(boxes[4].frame, Rect::new(0.0, 320.0, 1000.0, 180.0));
        // border-box なので padding は枠の内側に取る (percent は親の幅に対して)。
        assert_eq!(boxes[4].content, Rect::new(25.0, 320.0, 975.0, 180.0));
    }

    #[test]
    fn row_aligns_and_justifies_children_and_borders_add_outside() {
        // 幅 vw(80)・高さ vh(20) の Horizontal の真ん中に、vw(10)・vh(10) の子を 1 つ置く。
        let mut row = sized(Flow::Row, Some(UiSize::Vw(80.0)), Some(UiSize::Vh(20.0)));
        row.align = Some(Align::Center);
        row.justify = Some(Justify::Center);
        let mut child = sized(Flow::Block, Some(UiSize::Vw(10.0)), Some(UiSize::Vh(10.0)));
        child.border = Some(UiSize::Vw(1.0));
        let boxes = layout(vec![node(BoxStyle::new(Flow::Block), vec![1]), node(row, vec![2]), node(child, vec![])]);
        let row_frame = boxes[1].frame;
        let c = boxes[2].frame;
        // 枠線は外側に足す (content-box)。
        assert_eq!((c.width, c.height), (VP.width * 0.12, VP.height * 0.1 + VP.width * 0.02));
        assert!((c.x + c.width / 2.0 - (row_frame.x + row_frame.width / 2.0)).abs() < 1.0);
        assert!((c.y + c.height / 2.0 - (row_frame.y + row_frame.height / 2.0)).abs() < 1.0);
        assert_eq!(boxes[2].content.width, VP.width * 0.1);
    }

    #[test]
    fn grid_splits_columns_evenly() {
        let grid = sized(Flow::Grid { columns: 4 }, Some(UiSize::Vw(80.0)), None);
        let cell = sized(Flow::Block, None, Some(UiSize::Vh(10.0)));
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Block), vec![1]),
            node(grid, vec![2, 3, 4, 5, 6]),
            node(cell, vec![]),
            node(cell, vec![]),
            node(cell, vec![]),
            node(cell, vec![]),
            node(cell, vec![]),
        ]);
        assert_eq!(boxes[2].frame, Rect::new(0.0, 0.0, 200.0, 50.0));
        assert_eq!(boxes[5].frame, Rect::new(600.0, 0.0, 200.0, 50.0));
        // 5 つ目は次の行。
        assert_eq!(boxes[6].frame, Rect::new(0.0, 50.0, 200.0, 50.0));
    }

    #[test]
    fn link_centers_its_text_and_box_text_wraps() {
        let link = sized(Flow::Center, Some(UiSize::Vw(30.0)), Some(UiSize::Vh(10.0)));
        let bx = sized(Flow::Block, Some(UiSize::Vw(5.0)), None);
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Block), vec![1, 3]),
            node(link, vec![2]),
            text("abcd", true),
            node(bx, vec![4]),
            text("abcdefghij", false),
        ]);
        // 300 x 50 の Link の中央に、幅 40 高さ 20 の文字。
        assert_eq!(boxes[2].frame, Rect::new(130.0, 15.0, 40.0, 20.0));
        // 幅 50 の Box の文字は 5 文字ずつ 2 行に折り返し、Box はその高さになる。
        assert_eq!(boxes[4].frame.height, 40.0);
        assert_eq!(boxes[3].frame.height, 40.0);
    }

    #[test]
    fn hidden_nodes_take_no_space() {
        let hidden = BoxStyle { hidden: true, ..sized(Flow::Block, None, Some(UiSize::Vh(50.0))) };
        let after = sized(Flow::Block, None, Some(UiSize::Vh(10.0)));
        let boxes = layout(vec![
            node(BoxStyle::new(Flow::Block), vec![1, 2]),
            node(hidden, vec![]),
            node(after, vec![]),
        ]);
        assert_eq!(boxes[2].frame.y, 0.0);
    }
}
