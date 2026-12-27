//! Geometry shared by the native media toolbar's painting and pointer handling.

use gtk4::{gdk, graphene, prelude::*};

use super::captions::Rect;

const BUTTON_WIDTH: f32 = 32.0;
const END_MARGIN: f32 = 12.0;
const TIME_WIDTH: f32 = 86.0;

pub(super) struct Toolbar {
    pub(super) bounds: Rect,
    pub(super) timeline: Option<Timeline>,
    show_time: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Timeline {
    bounds: Rect,
    range: (f64, f64),
}

impl Toolbar {
    pub(super) fn new(
        [x, y, width, height]: [f32; 4],
        audio: bool,
        range: Option<(f64, f64)>,
    ) -> Self {
        let bar = if audio { height } else { height.min(28.0) };
        let bounds = Rect {
            x,
            y: y + height - bar,
            width,
            height: bar,
        };
        let show_time = width >= 218.0;
        let track_width =
            width - BUTTON_WIDTH - END_MARGIN - if show_time { TIME_WIDTH } else { 0.0 };
        let timeline = range
            .filter(|(start, end)| {
                start.is_finite()
                    && end.is_finite()
                    && end > start
                    && track_width >= 28.0
                    && bar >= 12.0
            })
            .map(|range| Timeline {
                bounds: Rect {
                    x: x + BUTTON_WIDTH,
                    width: track_width,
                    ..bounds
                },
                range,
            });
        Self {
            bounds,
            timeline,
            show_time,
        }
    }

    pub(super) fn paint(
        &self,
        snapshot: &gtk4::Snapshot,
        widget: &impl IsA<gtk4::Widget>,
        playing: bool,
        seconds: f64,
        focused: bool,
    ) {
        let Rect {
            x,
            y,
            width,
            height,
        } = self.bounds;
        snapshot.append_color(
            &gdk::RGBA::new(0.12, 0.12, 0.12, 0.82),
            &graphene::Rect::new(x, y, width, height),
        );
        label(
            snapshot,
            widget,
            if playing { "Ⅱ" } else { "▶" },
            x + 8.0,
            y,
            height,
        );
        let Some(timeline) = self.timeline else {
            return;
        };
        timeline.paint(snapshot, seconds, focused);
        if self.show_time {
            let time = format!("{} / {}", timestamp(seconds), timestamp(timeline.range.1));
            label(
                snapshot,
                widget,
                &time,
                x + width - TIME_WIDTH - 3.0,
                y,
                height,
            );
        }
    }
}

impl Timeline {
    pub(super) fn contains(self, [x, y]: [f64; 2]) -> bool {
        let r = self.bounds;
        x >= f64::from(r.x - 4.0)
            && x <= f64::from(r.x + r.width + 4.0)
            && y >= f64::from(r.y)
            && y < f64::from(r.y + r.height)
    }

    pub(super) fn time_at(self, x: f64) -> f64 {
        let fraction =
            ((x - f64::from(self.bounds.x)) / f64::from(self.bounds.width)).clamp(0.0, 1.0);
        self.range.0 + fraction * (self.range.1 - self.range.0)
    }

    pub(super) fn key_time(self, key: gdk::Key, seconds: f64) -> Option<f64> {
        let seconds = match key {
            gdk::Key::Home => self.range.0,
            gdk::Key::End => self.range.1,
            gdk::Key::Left => seconds - 5.0,
            gdk::Key::Right => seconds + 5.0,
            _ => return None,
        };
        Some(seconds.clamp(self.range.0, self.range.1))
    }

    fn paint(self, snapshot: &gtk4::Snapshot, seconds: f64, focused: bool) {
        let r = self.bounds;
        let center = r.y + r.height / 2.0;
        let fraction =
            ((seconds - self.range.0) / (self.range.1 - self.range.0)).clamp(0.0, 1.0) as f32;
        let progress = r.width * fraction;
        let accent = gdk::RGBA::new(0.35, 0.70, 1.0, 1.0);
        let base = gdk::RGBA::new(0.52, 0.55, 0.60, 1.0);
        snapshot.append_color(&base, &graphene::Rect::new(r.x, center - 2.0, r.width, 4.0));
        if progress > 0.0 {
            snapshot.append_color(
                &accent,
                &graphene::Rect::new(r.x, center - 2.0, progress, 4.0),
            );
        }
        let radius = if focused { 6.0 } else { 4.0 };
        let knob = graphene::Rect::new(
            r.x + progress - radius,
            center - radius,
            radius * 2.0,
            radius * 2.0,
        );
        snapshot.push_rounded_clip(&gtk4::gsk::RoundedRect::from_rect(knob, radius));
        snapshot.append_color(if focused { &gdk::RGBA::WHITE } else { &accent }, &knob);
        snapshot.pop();
    }
}

fn label(
    snapshot: &gtk4::Snapshot,
    widget: &impl IsA<gtk4::Widget>,
    text: &str,
    x: f32,
    y: f32,
    height: f32,
) {
    let layout = widget.create_pango_layout(Some(text));
    let (_, label_height) = layout.pixel_size();
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        x,
        y + (height - label_height as f32) / 2.0,
    ));
    snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
    snapshot.restore();
}

fn timestamp(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_uses_seekable_range_and_toolbar_bounds() {
        let bar = Toolbar::new([10.0, 25.0, 192.0, 120.0], false, Some((2.0, 12.0)));
        let track = bar.timeline.unwrap();
        assert!(track.contains([42.0, 130.0]));
        assert!(!track.contains([28.0, 130.0]));
        assert!(!track.contains([42.0, 115.0]));
        assert_eq!(track.time_at(0.0), 2.0);
        assert_eq!(track.time_at(116.0), 7.0);
        assert_eq!(track.time_at(250.0), 12.0);
        assert_eq!(track.key_time(gdk::Key::Left, 4.0), Some(2.0));
        assert_eq!(track.key_time(gdk::Key::End, 4.0), Some(12.0));
        assert!(
            Toolbar::new([0.0, 0.0, 48.0, 100.0], false, Some((0.0, 8.0)))
                .timeline
                .is_none()
        );
    }
}
