//! Foreground color for the first formatted line in ordinary block flow.

use crate::box_tree::{BoxKind, BoxNode};
use donnatella_css::ComputedStyle;

pub(crate) fn apply_color(container: &mut BoxNode, style: &ComputedStyle) {
    if !crate::first_letter::supports_initial_line(container) {
        return;
    }
    let Some(color) = crate::first_letter::resolved_color(style) else {
        return;
    };
    let Some(run) = crate::first_letter::initial_inline_run(container) else {
        return;
    };
    if run.first_line_color.is_none() {
        run.first_line_color = Some(Box::new(color));
        preserve_explicit_colors(&mut run.children, false);
    }
}

fn preserve_explicit_colors(boxes: &mut [BoxNode], inherited: bool) {
    for child in boxes {
        let own_color = inherited || child.own_inline_color;
        match child.kind {
            BoxKind::Inline | BoxKind::AnonymousBlock => {
                preserve_explicit_colors(&mut child.children, own_color);
            }
            BoxKind::TextRun => child.own_inline_color = own_color,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_css::Color;

    fn runs(node: &BoxNode, out: &mut Vec<(String, f64, f64, Color)>) {
        if node.kind == BoxKind::TextRun && !node.text.trim().is_empty() {
            out.push((node.text.clone(), node.y, node.width, node.props.color));
        }
        for child in &node.children {
            runs(child, out);
        }
    }

    #[test]
    fn colors_only_first_line_runs_that_inherit_foreground() {
        let doc = donnatella_html::parse(
            "<!doctype html><p>AA <span style='color:green'>BB</span> <q lang=en>CC</q> DD</p>",
        );
        let css = "body,p { margin:0; color:green } q::before { color:green }";
        let metrics = crate::MockMetrics;
        let baseline = crate::build_and_layout(&doc, css, 84.0, &metrics);
        let candidate = crate::build_and_layout(
            &doc,
            &format!("{css} p::first-line {{ color:red }}"),
            84.0,
            &metrics,
        );
        let (mut old_runs, mut new_runs) = (Vec::new(), Vec::new());
        runs(&baseline.root, &mut old_runs);
        runs(&candidate.root, &mut new_runs);
        assert_eq!(old_runs.len(), new_runs.len());
        let green = Color {
            r: 0,
            g: 128,
            b: 0,
            a: 1.0,
        };
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 1.0,
        };
        let first_y = new_runs[0].1;
        let mut saw_later_line = false;
        for ((old_text, old_y, old_width, _), (text, y, width, ink)) in
            old_runs.iter().zip(new_runs)
        {
            assert_eq!((&text, y, width), (old_text, *old_y, *old_width));
            saw_later_line |= y > first_y;
            let expected = match text.as_str() {
                "AA" | "CC" | "”" => red,
                "BB" | "“" | "DD" => green,
                _ => panic!("unexpected text run {text}"),
            };
            assert_eq!(ink, expected, "{text}");
        }
        assert!(saw_later_line);
    }
}
