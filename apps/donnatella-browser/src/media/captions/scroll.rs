//! Animation of the measured caption stack inside a clipped WebVTT region.

use std::time::{Duration, Instant};

use super::placement::Rect;

const DURATION: Duration = Duration::from_millis(433);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Row {
    pub(super) key: u64,
    pub(super) height: f32,
}

struct Transition {
    start: Instant,
    distance: f32,
}

impl Transition {
    fn offset(&self, now: Instant) -> Option<f32> {
        let progress =
            now.saturating_duration_since(self.start).as_secs_f32() / DURATION.as_secs_f32();
        (progress < 1.0).then(|| self.distance * (1.0 - ease(progress)))
    }
}

/// Evaluate the CSS default timing function, cubic-bezier(.25, .1, .25, 1).
fn ease(progress: f32) -> f32 {
    if progress <= 0.0 {
        return 0.0;
    }
    let bezier = |t: f32, a: f32, b: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..14 {
        let t = (low + high) / 2.0;
        if bezier(t, 0.25, 0.25) < progress {
            low = t;
        } else {
            high = t;
        }
    }
    bezier((low + high) / 2.0, 0.1, 1.0)
}

#[derive(Default)]
pub(super) struct RegionMotion {
    bounds: Option<Rect>,
    rows: Vec<Row>,
    transition: Option<Transition>,
}

impl RegionMotion {
    /// Positive offsets move the bottom-aligned stack down; the region clips
    /// it while the transition brings new rows up into view.
    pub(super) fn offset(&mut self, bounds: Rect, rows: Vec<Row>, now: Instant) -> f32 {
        if self.bounds != Some(bounds) {
            self.bounds = Some(bounds);
            self.rows = rows;
            self.transition = None;
            return 0.0;
        }
        let current = self
            .transition
            .as_ref()
            .and_then(|transition| transition.offset(now));
        if current.is_none() {
            self.transition = None;
        }

        if self.rows != rows {
            // The last retained cue anchors the previously visible stack. When
            // new rows are appended, keep that cue at its current position,
            // then animate to the new bottom alignment.
            if let Some((new, old)) = rows.iter().enumerate().rev().find_map(|(new, row)| {
                self.rows
                    .iter()
                    .position(|prior| prior.key == row.key)
                    .map(|old| (new, old))
            }) {
                let descent = rows[new..].iter().map(|row| row.height).sum::<f32>()
                    - self.rows[old..].iter().map(|row| row.height).sum::<f32>();
                if descent > 0.0
                    && new + 1 < rows.len()
                    && rows[new].height == self.rows[old].height
                {
                    self.transition = Some(Transition {
                        start: now,
                        distance: current.unwrap_or(0.0) + descent,
                    });
                } else if descent != 0.0 {
                    self.transition = None;
                }
            } else {
                self.transition = None;
            }
            self.rows = rows;
        }
        self.transition
            .as_ref()
            .and_then(|transition| transition.offset(now))
            .unwrap_or(0.0)
    }

    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let Some(transition) = &self.transition else {
            return false;
        };
        if now.saturating_duration_since(transition.start) >= DURATION {
            self.transition = None;
        }
        // The tick that ends the animation still requests the final repaint.
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: u64, height: f32) -> Row {
        Row { key, height }
    }

    fn bounds() -> Rect {
        Rect {
            x: 0.0,
            y: 70.0,
            width: 200.0,
            height: 30.0,
        }
    }

    #[test]
    fn appended_rows_move_up_and_rebase_if_more_arrive_during_the_transition() {
        let mut motion = RegionMotion::default();
        let start = Instant::now();
        let first = vec![row(1, 14.0)];
        let next = vec![row(1, 14.0), row(2, 12.0), row(3, 16.0)];
        let last = vec![row(2, 12.0), row(3, 16.0), row(4, 10.0)];
        assert_eq!(motion.offset(bounds(), first, start), 0.0);
        assert_eq!(motion.offset(bounds(), next.clone(), start), 28.0);
        assert!(motion.tick(start));
        let midway = start + Duration::from_millis(120);
        let in_flight = motion.offset(bounds(), next, midway);
        assert!(in_flight > 0.0 && in_flight < 28.0);
        assert!((motion.offset(bounds(), last.clone(), midway) - (in_flight + 10.0)).abs() < 0.001);
        assert_eq!(motion.offset(bounds(), last, midway + DURATION), 0.0);
        assert!(!motion.tick(midway + DURATION));
    }

    #[test]
    fn expiry_and_viewport_changes_do_not_create_transitions() {
        let mut motion = RegionMotion::default();
        let start = Instant::now();
        let first = vec![row(1, 14.0), row(2, 12.0)];
        let last = vec![row(2, 12.0), row(3, 16.0)];
        assert_eq!(motion.offset(bounds(), first, start), 0.0);
        assert_eq!(motion.offset(bounds(), vec![row(2, 12.0)], start), 0.0);
        assert_eq!(motion.offset(bounds(), last.clone(), start), 16.0);
        assert_eq!(
            motion.offset(
                Rect {
                    width: 250.0,
                    ..bounds()
                },
                last,
                start
            ),
            0.0
        );
        assert!(!motion.tick(start));
    }
    #[test]
    fn an_elapsed_transition_requests_one_final_repaint() {
        let mut motion = RegionMotion::default();
        let start = Instant::now();
        motion.offset(bounds(), vec![row(1, 14.0)], start);
        let final_rows = vec![row(1, 14.0), row(2, 12.0)];
        motion.offset(bounds(), final_rows.clone(), start);
        assert!(motion.tick(start + DURATION));
        assert!(!motion.tick(start + DURATION));
        assert_eq!(motion.offset(bounds(), final_rows, start + DURATION), 0.0);
    }
}
