//! Validate joined glyph advances without changing ownership of painted runs.

use donnatella_css::FontSpec;

use crate::PangoMetrics;

/// Restrict advance attribution to a single left-to-right Pango item. In
/// particular, the fragment must independently select the same fallback font.
fn single_item(layout: &pango::Layout) -> Option<(pango::Font, pango::GlyphString)> {
    if layout.line_count() != 1 {
        return None;
    }
    let runs = layout.line_readonly(0)?.runs();
    let [run] = runs.as_slice() else { return None };
    let item = run.item();
    if item.analysis().level() != 0
        || item.offset() != 0
        || item.length() as usize != layout.text().len()
    {
        return None;
    }
    Some((item.analysis().font(), run.glyph_string()))
}

pub(super) fn advances(
    metrics: &PangoMetrics,
    text: &str,
    fragments: &[&str],
    font: &FontSpec,
) -> Option<Vec<f64>> {
    let joined = metrics.layout_for(text, font);
    let (face, glyphs) = single_item(&joined)?;
    let mut result = Vec::with_capacity(fragments.len());
    let mut start = 0_i32;
    let mut joint_x = 0_i64;
    let mut joint = glyphs
        .log_clusters()
        .iter()
        .zip(glyphs.glyph_info())
        .peekable();
    for &fragment in fragments {
        let alone = metrics.layout_for(fragment, font);
        let (alone_face, alone_glyphs) = single_item(&alone)?;
        if alone_face != face || alone.baseline() != joined.baseline() {
            return None;
        }
        let end = start.checked_add(i32::try_from(fragment.len()).ok()?)?;
        let origin = joint_x;
        if fragment.char_indices().any(|(byte, _)| {
            let byte = byte as i32;
            i64::from(joined.index_to_pos(start + byte).x()) - origin
                != i64::from(alone.index_to_pos(byte).x())
        }) {
            return None;
        }
        let mut alone_x = 0_i64;
        for (&cluster, glyph) in alone_glyphs
            .log_clusters()
            .iter()
            .zip(alone_glyphs.glyph_info())
        {
            let (&joined_cluster, joined_glyph) = joint.next()?;
            let (a, b) = (glyph.geometry(), joined_glyph.geometry());
            if joined_cluster >= end
                || joined_cluster - start != cluster
                || joined_glyph.glyph() != glyph.glyph()
                || joint_x - origin != alone_x
                || a.x_offset() != b.x_offset()
                || a.y_offset() != b.y_offset()
            {
                return None;
            }
            joint_x += i64::from(b.width());
            alone_x += i64::from(a.width());
        }
        // The next original fragment must begin at a cluster boundary. Whole
        // device pixels keep placement consistent with existing text_width().
        let advance = joint_x - origin;
        let scale = i64::from(pango::SCALE);
        if advance <= 0
            || advance % scale != 0
            || alone_x != i64::from(alone.pixel_size().0) * scale
            || joint.peek().is_some_and(|(cluster, _)| **cluster < end)
        {
            return None;
        }
        result.push((advance / scale) as f64);
        start = end;
    }
    (joint.next().is_none()
        && joint_x == i64::from(joined.pixel_size().0) * i64::from(pango::SCALE))
        .then_some(result)
}
