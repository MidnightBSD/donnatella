use super::{border_px, radius_px, rounded_rect, set_color};
use cairo::{Context, FillRule, Format, ImageSurface, Operator};
use donnatella_css::{BoxShadow, Length};
use donnatella_layout::{BoxNode, Display};

fn border_box(b: &BoxNode) -> [f64; 4] {
    b.table_grid_rect.map_or([b.x, b.y, b.width, b.height], |[x, y, w, h]| {
        [b.x + x, b.y + y, w, h]
    })
}

fn pixels(b: &BoxNode, length: Length) -> f64 {
    length.to_px(b.props.font.size_px, 16.0, None)
}

pub(super) fn paint_outer(cr: &Context, b: &BoxNode) {
    let Some(shadows) = &b.props.box_shadows else { return };
    if b.suppress_empty_cell_paint || (b.props.border_collapse && matches!(b.props.display,
        Display::TableCell | Display::TableRow | Display::TableRowGroup
        | Display::TableColumn | Display::TableColumnGroup))
    {
        return;
    }
    let rect = border_box(b);
    let radii = radii_for_rect(radius_px(&b.props), rect);
    for shadow in shadows.iter().rev().filter(|shadow| !shadow.inset) {
        paint(cr, b, *shadow, rect, radii);
    }
}

pub(super) fn paint_inner(cr: &Context, b: &BoxNode, rect: [f64; 4], radii: [f64; 4]) {
    let Some(shadows) = &b.props.box_shadows else { return };
    if b.suppress_empty_cell_paint { return; }
    let [top, right, bottom, left] = border_px(&b.props);
    let [x, y, width, height] = rect;
    let radii = radii_for_rect(radii, rect);
    let padding = [x + left, y + top, width - left - right, height - top - bottom];
    let padding_radii = [
        (radii[0] - top.max(left)).max(0.0), (radii[1] - top.max(right)).max(0.0),
        (radii[2] - bottom.max(right)).max(0.0), (radii[3] - bottom.max(left)).max(0.0),
    ];
    for shadow in shadows.iter().rev().filter(|shadow| shadow.inset) {
        paint(cr, b, *shadow, padding, padding_radii);
    }
}

pub(super) fn outer_vertical_extent(b: &BoxNode) -> Option<[f64; 2]> {
    let shadows = b.props.box_shadows.as_ref()?;
    let [_, y, _, height] = border_box(b);
    let mut edges: Option<[f64; 2]> = None;
    for shadow in shadows.iter().filter(|shadow| !shadow.inset) {
        let spread = pixels(b, shadow.spread);
        let offset = pixels(b, shadow.offset_y);
        let blur = pixels(b, shadow.blur).max(0.0);
        let top = y + offset - spread - 2.0 * blur;
        let bottom = y + height + offset + spread + 2.0 * blur;
        if top.is_finite() && bottom.is_finite() {
            edges = Some(edges.map_or([top, bottom], |[a, b]| [a.min(top), b.max(bottom)]));
        }
    }
    edges
}

fn radii_for_rect(radii: [f64; 4], [_, _, w, h]: [f64; 4]) -> [f64; 4] {
    radii.map(|r| r.max(0.0).min(w / 2.0).min(h / 2.0))
}

fn trace(cr: &Context, rect: [f64; 4], radii: [f64; 4]) {
    let [x, y, w, h] = rect;
    rounded_rect(cr, x, y, w, h, radii);
}

fn paint(cr: &Context, b: &BoxNode, shadow: BoxShadow, rect: [f64; 4], radii: [f64; 4]) {
    let color = shadow.color.unwrap_or(b.props.color);
    let [x, y, w, h] = rect;
    let dx = pixels(b, shadow.offset_x);
    let dy = pixels(b, shadow.offset_y);
    let spread = pixels(b, shadow.spread) * if shadow.inset { -1.0 } else { 1.0 };
    let blur = pixels(b, shadow.blur).max(0.0);
    let shape = [x + dx - spread, y + dy - spread, w + 2.0 * spread, h + 2.0 * spread];
    if !rect.iter().chain(&shape).chain(&[blur]).all(|v| v.is_finite())
        || (shadow.inset && (w <= 0.0 || h <= 0.0)) || color.a == 0.0
    {
        return;
    }
    let has_shape = shape[2] > 0.0 && shape[3] > 0.0;
    if !has_shape && !shadow.inset { return; }
    let shape_radii = radii.map(|radius| {
        let increase = if spread > radius {
            spread * (1.0 + (radius / spread - 1.0).powi(3))
        } else {
            spread
        };
        (radius + increase).max(0.0)
    });

    cr.save().unwrap();
    trace(cr, rect, radii);
    if !shadow.inset {
        // Knock out the border box even when its background is transparent.
        let (left, top, right, bottom) = cr.clip_extents().unwrap();
        cr.rectangle(left, top, right - left, bottom - top);
        cr.set_fill_rule(FillRule::EvenOdd);
    }
    cr.clip();
    cr.set_fill_rule(FillRule::Winding);
    set_color(cr, color);
    if !has_shape {
        cr.paint().unwrap();
    } else if blur == 0.0 {
        trace(cr, shape, shape_radii);
        if shadow.inset {
            cr.rectangle(x, y, w, h);
            cr.set_fill_rule(FillRule::EvenOdd);
        }
        cr.fill().unwrap();
    } else {
        paint_blurred(cr, shape, shape_radii, blur, shadow.inset);
    }
    cr.restore().unwrap();
}

fn paint_blurred(cr: &Context, shape: [f64; 4], radii: [f64; 4], blur: f64, inset: bool) {
    let [x, y, w, h] = shape;
    let support = 2.0 * blur + 2.0;
    let (mut left, mut top, mut right, mut bottom) = cr.clip_extents().unwrap();
    if !inset {
        left = left.max(x - support);
        top = top.max(y - support);
        right = right.min(x + w + support);
        bottom = bottom.min(y + h + support);
    }
    if right <= left || bottom <= top { return; }
    // Leave the filter's full support around the visible mask, including
    // samples outside the target clip. Subsample oversized masks to bound
    // allocation and work for very large boxes, transforms, or blur radii.
    left = (left - support).floor();
    top = (top - support).floor();
    let width = (right + support).ceil() - left;
    let height = (bottom + support).ceil() - top;
    if !width.is_finite() || !height.is_finite() { return; }
    let scale = (2048.0 / width.max(height)).min(1.0);
    if scale <= 0.0 { return; }
    let width = (width * scale).ceil().max(1.0) as i32;
    let height = (height * scale).ceil().max(1.0) as i32;
    let Ok(mut mask) = ImageSurface::create(Format::A8, width, height) else { return };
    {
        let Ok(mask_cr) = Context::new(&mask) else { return };
        mask_cr.scale(scale, scale);
        mask_cr.translate(-left, -top);
        mask_cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        if inset {
            mask_cr.paint().unwrap();
            mask_cr.set_operator(Operator::Clear);
        }
        trace(&mask_cr, shape, radii);
        mask_cr.fill().unwrap();
    }
    let stride = mask.stride() as usize;
    {
        let Ok(mut data) = mask.data() else { return };
        // Three box passes approximate a Gaussian with sigma = blur / 2.
        // Use adjacent odd widths to approximate the target variance.
        let variance = (0.5 * blur * scale).powi(2);
        let small = (((4.0 * variance + 1.0).sqrt().floor() as usize).saturating_sub(1)) / 2;
        let side = (2 * small + 1) as f64;
        let wide = (3.0 * (4.0 * variance + 1.0 - side * side) / (4.0 * (side + 1.0)))
            .round().clamp(0.0, 3.0) as usize;
        let mut scratch = vec![0; data.len()];
        let exterior = if inset { 255 } else { 0 };
        for pass in 0..3 {
            let radius = small + usize::from(pass < wide);
            if radius == 0 { continue; }
            blur_axis(&data, &mut scratch, (width as usize, height as usize), (1, stride), radius, exterior);
            blur_axis(&scratch, &mut data, (height as usize, width as usize), (stride, 1), radius, exterior);
        }
    }
    mask.set_device_scale(scale, scale);
    cr.mask_surface(&mask, left, top).unwrap();
}

fn blur_axis(
    src: &[u8], dst: &mut [u8], (length, lines): (usize, usize), (step, pitch): (usize, usize),
    radius: usize, exterior: u32,
) {
    let window = (2 * radius + 1) as u32;
    for line in 0..lines {
        let start = line * pitch;
        let sample = |pos| u32::from(src[start + pos * step]);
        let present = (radius + 1).min(length);
        let mut sum = (window - present as u32) * exterior + (0..present).map(sample).sum::<u32>();
        for pos in 0..length {
            dst[start + pos * step] = ((sum + window / 2) / window) as u8;
            sum -= pos.checked_sub(radius).map_or(exterior, sample);
            let next = pos + radius + 1;
            sum += if next < length { sample(next) } else { exterior };
        }
    }
}
