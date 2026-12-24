//! Block + inline layout. Positions every box in the tree (absolute
//! coordinates, origin at the viewport top-left).
//!
//! Phase-3 scope: block layout with width/margin/padding/border, height
//! auto, simple greedy line breaking for inline content, text-align,
//! replaced boxes. No margin collapsing, floats, or table layout yet
//! (documented deviations).

use crate::box_tree::{BoxKind, BoxNode, BoxTree, LineHeight, ResolvedProps, TextAlign};
use loom_css::{FontSpec, Length};

/// Text measurement, supplied by the renderer (pango in `loom-render`, a
/// mock in tests) so this crate stays toolkit-independent.
pub trait FontMetrics {
    /// width of `text` in px at the given font
    fn text_width(&self, text: &str, font: &FontSpec) -> f64;
    /// natural line height in px for the font
    fn natural_line_height(&self, font: &FontSpec) -> f64;
}

pub struct Layout<'a> {
    pub metrics: &'a dyn FontMetrics,
    pub root_font_size: f64,
}

impl<'a> Layout<'a> {
    pub fn new(metrics: &'a dyn FontMetrics) -> Self {
        Layout {
            metrics,
            root_font_size: 16.0,
        }
    }

    pub fn run(&self, tree: &mut BoxTree, viewport_width: f64) {
        layout_block(&mut tree.root, 0.0, 0.0, viewport_width, self);
    }

    fn em_base(&self, props: &ResolvedProps) -> f64 {
        props.font.size_px
    }

    fn resolve_len(&self, l: &Length, props: &ResolvedProps, pct_base: Option<f64>) -> f64 {
        l.to_px(self.em_base(props), self.root_font_size, pct_base)
    }

    fn line_height_px(&self, props: &ResolvedProps) -> f64 {
        match props.line_height {
            LineHeight::Normal => self.metrics.natural_line_height(&props.font),
            LineHeight::Number(n) => n * props.font.size_px,
            LineHeight::Length(ref l) => self.resolve_len(l, props, None),
        }
    }
}

/// Layout a block box at border-box origin (x, y); returns its outer height
/// (margin box). Sets width/height/x/y on the box.
fn layout_block(b: &mut BoxNode, x: f64, y: f64, containing_width: f64, l: &Layout) -> f64 {
    let props = b.props.clone();
    let margin = [
        l.resolve_len(&props.margin[0], &props, Some(containing_width)),
        l.resolve_len(&props.margin[1], &props, Some(containing_width)),
        l.resolve_len(&props.margin[2], &props, Some(containing_width)),
        l.resolve_len(&props.margin[3], &props, Some(containing_width)),
    ];
    let padding = [
        l.resolve_len(&props.padding[0], &props, Some(containing_width)),
        l.resolve_len(&props.padding[1], &props, Some(containing_width)),
        l.resolve_len(&props.padding[2], &props, Some(containing_width)),
        l.resolve_len(&props.padding[3], &props, Some(containing_width)),
    ];
    let border = [
        l.resolve_len(&props.border_width[0], &props, None),
        l.resolve_len(&props.border_width[1], &props, None),
        l.resolve_len(&props.border_width[2], &props, None),
        l.resolve_len(&props.border_width[3], &props, None),
    ];

    // width
    let specified_width = props
        .width
        .map(|w| l.resolve_len(&w, &props, Some(containing_width)));
    let (width, ml, _mr) = match specified_width {
        Some(w) => {
            let total = containing_width - w;
            let (ml, mr) = if matches!(props.margin[3], Length::Auto) && matches!(props.margin[1], Length::Auto) {
                (total / 2.0, total / 2.0)
            } else if matches!(props.margin[3], Length::Auto) {
                (total - margin[1], margin[1])
            } else if matches!(props.margin[1], Length::Auto) {
                (margin[3], total - margin[3])
            } else {
                (margin[3], margin[1])
            };
            (w, ml, mr)
        }
        None => (
            containing_width - margin[1] - margin[3] - padding[1] - padding[3] - border[1] - border[3],
            margin[3],
            margin[1],
        ),
    };

    b.x = x + ml;
    b.y = y + margin[0];
    b.width = width;

    let content_x = b.x + border[3] + padding[3];
    let content_y = b.y + border[0] + padding[0];
    let content_width = (width - padding[1] - padding[3] - border[1] - border[3]).max(0.0);

    // lay out children
    let mut cursor_y = content_y;
    let mut i = 0;
    while i < b.children.len() {
        if b.children[i].kind == BoxKind::Block || b.children[i].kind == BoxKind::AnonymousBlock {
            let h = layout_block(&mut b.children[i], content_x, cursor_y, content_width, l);
            cursor_y += h;
            i += 1;
        } else {
            // gather inline run
            let start = i;
            while i < b.children.len()
                && !matches!(b.children[i].kind, BoxKind::Block | BoxKind::AnonymousBlock)
            {
                i += 1;
            }
            let run: Vec<BoxNode> = b.children[start..i].to_vec();
            b.children.splice(start..i, Vec::new());
            let (lines, run_height) = layout_inline_run(
                run,
                content_x,
                cursor_y,
                content_width,
                l,
                b.props.text_align,
            );
            let line_count = lines.len();
            b.children.splice(start..start, lines);
            i = start + line_count;
            cursor_y += run_height;
        }
    }

    let content_height = cursor_y - content_y;
    let specified_height = props
        .height
        .map(|h| l.resolve_len(&h, &props, Some(containing_width)));
    b.height = specified_height.unwrap_or(content_height) + padding[0] + padding[2] + border[0] + border[2];
    margin[0] + b.height + margin[2]
}

/// One inline item: a text run or a replaced box.
struct InlineItem {
    text: Option<String>,
    replaced: Option<(f64, f64)>, // (w, h)
    font: FontSpec,
    color: loom_css::Color,
    line_height: f64,
    force_break: bool, // <br>
}

impl InlineItem {
    fn width(&self, l: &Layout) -> f64 {
        match &self.text {
            Some(t) => l.metrics.text_width(t, &self.font),
            None => self.replaced.map(|(w, _)| w).unwrap_or(0.0),
        }
    }
}

/// Flatten inline-level boxes into measurable items.
fn flatten_inline(boxes: &[BoxNode], l: &Layout, out: &mut Vec<InlineItem>) {
    for b in boxes {
        match b.kind {
            BoxKind::TextRun => {
                if b.text == "\n" {
                    out.push(InlineItem {
                        text: None,
                        replaced: None,
                        font: b.props.font.clone(),
                        color: b.props.color,
                        line_height: l.line_height_px(&b.props),
                        force_break: true,
                    });
                    continue;
                }
                let text = if b.props.white_space_pre {
                    b.text.clone()
                } else {
                    collapse_ws(&b.text)
                };
                if text.is_empty() {
                    continue;
                }
                out.push(InlineItem {
                    text: Some(text),
                    replaced: None,
                    font: b.props.font.clone(),
                    color: b.props.color,
                    line_height: l.line_height_px(&b.props),
                    force_break: false,
                });
            }
            BoxKind::Replaced => {
                let w = b
                    .props
                    .width
                    .map(|w| l.resolve_len(&w, &b.props, None))
                    .unwrap_or(16.0);
                let h = b
                    .props
                    .height
                    .map(|h| l.resolve_len(&h, &b.props, None))
                    .unwrap_or(16.0);
                out.push(InlineItem {
                    text: None,
                    replaced: Some((w, h)),
                    font: b.props.font.clone(),
                    color: b.props.color,
                    line_height: l.line_height_px(&b.props).max(h),
                    force_break: false,
                });
            }
            BoxKind::Inline => {
                flatten_inline(&b.children, l, out);
            }
            _ => {}
        }
    }
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::new();
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_whitespace() {
            in_ws = true;
        } else {
            if in_ws && !out.is_empty() {
                out.push(' ');
            }
            in_ws = false;
            out.push(c);
        }
    }
    out
}

struct LineBuilder {
    lines: Vec<BoxNode>,
    cur: Vec<(InlineItem, f64)>,
    cur_width: f64,
    cur_height: f64,
    line_y: f64,
    x: f64,
    width: f64,
    align: TextAlign,
}

impl LineBuilder {
    fn new(x: f64, y: f64, width: f64, align: TextAlign) -> Self {
        LineBuilder {
            lines: Vec::new(),
            cur: Vec::new(),
            cur_width: 0.0,
            cur_height: 0.0,
            line_y: y,
            x,
            width,
            align,
        }
    }

    fn push(&mut self, item: InlineItem, l: &Layout) {
        let w = item.width(l);
        self.cur.push((item, w));
        self.cur_width += w;
    }

    fn fits(&self, w: f64) -> bool {
        self.cur_width + w <= self.width || self.cur_width == 0.0
    }

    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let h = self.cur_height;
        let mut line = BoxNode::new(BoxKind::Line, None, ResolvedProps::default());
        line.x = self.x;
        line.y = self.line_y;
        line.width = self.width;
        line.height = h;
        let offset = match self.align {
            TextAlign::Center => (self.width - self.cur_width) / 2.0,
            TextAlign::Right => self.width - self.cur_width,
            _ => 0.0,
        };
        let mut cx = self.x + offset.max(0.0);
        for (item, w) in self.cur.drain(..) {
            let kind = if item.replaced.is_some() {
                BoxKind::Replaced
            } else {
                BoxKind::TextRun
            };
            let mut b = BoxNode::new(
                kind,
                None,
                ResolvedProps {
                    font: item.font,
                    color: item.color,
                    ..Default::default()
                },
            );
            b.x = cx;
            b.y = self.line_y;
            b.width = w;
            b.height = h;
            b.text = item.text.unwrap_or_default();
            if let Some((rw, rh)) = item.replaced {
                b.width = rw;
                b.height = rh;
            }
            cx += w;
            line.children.push(b);
        }
        self.lines.push(line);
        self.line_y += h;
        self.cur_width = 0.0;
        self.cur_height = 0.0;
    }

    fn total_height(&self, y0: f64) -> f64 {
        self.line_y - y0
    }
}

/// Greedy line breaking. Returns line boxes (positioned absolutely) and the
/// total height of the run.
pub fn layout_inline_run(
    run: Vec<BoxNode>,
    x: f64,
    y: f64,
    width: f64,
    l: &Layout,
    align: TextAlign,
) -> (Vec<BoxNode>, f64) {
    let mut items = Vec::new();
    flatten_inline(&run, l, &mut items);
    let mut lb = LineBuilder::new(x, y, width, align);

    for item in items {
        if item.force_break {
            lb.flush();
            continue;
        }
        match item.text.clone() {
            Some(t) => {
                // split into word pieces, keeping the leading space on all but
                // the first piece so widths add up naturally
                let mut first = true;
                for word in t.split(' ') {
                    let piece = if first {
                        word.to_string()
                    } else {
                        format!(" {}", word)
                    };
                    first = false;
                    if piece.is_empty() {
                        continue;
                    }
                    let pw = l.metrics.text_width(&piece, &item.font);
                    if !lb.fits(pw) {
                        lb.flush();
                    }
                    if lb.cur_width == 0.0 && pw > width {
                        // single piece wider than the line: hard-break by chars
                        let mut acc = String::new();
                        for c in piece.chars() {
                            let cand = format!("{}{}", acc, c);
                            if l.metrics.text_width(&cand, &item.font) > width && !acc.is_empty() {
                                let w = l.metrics.text_width(&acc, &item.font);
                                lb.cur.push((
                                    InlineItem {
                                        text: Some(acc.clone()),
                                        replaced: None,
                                        font: item.font.clone(),
                                        color: item.color,
                                        line_height: item.line_height,
                                        force_break: false,
                                    },
                                    w,
                                ));
                                lb.cur_width += w;
                                lb.cur_height = lb.cur_height.max(item.line_height);
                                lb.flush();
                                acc.clear();
                            }
                            acc.push(c);
                        }
                        if !acc.is_empty() {
                            lb.push(
                                InlineItem {
                                    text: Some(acc),
                                    replaced: None,
                                    font: item.font.clone(),
                                    color: item.color,
                                    line_height: item.line_height,
                                    force_break: false,
                                },
                                l,
                            );
                            lb.cur_height = lb.cur_height.max(item.line_height);
                        }
                    } else {
                        lb.push(
                            InlineItem {
                                text: Some(piece),
                                replaced: None,
                                font: item.font.clone(),
                                color: item.color,
                                line_height: item.line_height,
                                force_break: false,
                            },
                            l,
                        );
                        lb.cur_height = lb.cur_height.max(item.line_height);
                    }
                }
            }
            None => {
                let w = item.width(l);
                if !lb.fits(w) {
                    lb.flush();
                }
                lb.cur_height = lb.cur_height.max(item.line_height);
                lb.push(item, l);
            }
        }
    }
    lb.flush();
    let total = lb.total_height(y);
    (lb.lines, total)
}
