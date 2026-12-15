// SPDX-License-Identifier: GPL-3.0-or-later
//! FPS meter for `run --window`: once per second, how many guest VSyncs
//! ran (60 = full PS2 speed) and how many distinct frames the game showed.

use std::time::{Duration, Instant};

/// One second's worth of numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FpsReport {
    /// Frames whose picture changed, per second (what the player sees).
    pub game_fps: f64,
    /// Guest VSyncs per second (59.94 = real PS2 speed).
    pub vsyncs_per_s: f64,
}

impl FpsReport {
    /// Emulation speed in percent of a real PS2 (59.94 VSyncs/s).
    pub fn speed_percent(&self) -> f64 {
        100.0 * self.vsyncs_per_s / 59.94
    }

    /// One line for the terminal and the window title.
    pub fn text(&self) -> String {
        format!(
            "{:.0} fps, speed {:.0} % of PS2 ({:.0} VSync/s)",
            self.game_fps,
            self.speed_percent(),
            self.vsyncs_per_s
        )
    }
}

#[derive(Debug, Default)]
pub struct FpsMeter {
    start: Option<Instant>,
    vsyncs: u64,
    changed: u64,
}

impl FpsMeter {
    /// Counts one VSync chunk (`frame_changed`: the picture differs from
    /// the previous chunk's). Returns a report once a second has passed.
    pub fn tick(&mut self, now: Instant, frame_changed: bool) -> Option<FpsReport> {
        let start = *self.start.get_or_insert(now);
        self.vsyncs += 1;
        self.changed += u64::from(frame_changed);
        let dt = now.saturating_duration_since(start);
        if dt < Duration::from_secs(1) {
            return None;
        }
        let s = dt.as_secs_f64();
        let r = FpsReport {
            game_fps: self.changed as f64 / s,
            vsyncs_per_s: self.vsyncs as f64 / s,
        };
        *self = FpsMeter {
            start: Some(now),
            ..Default::default()
        };
        Some(r)
    }

    /// Forget the current second (e.g. after a pause).
    pub fn reset(&mut self) {
        *self = FpsMeter::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_once_per_second_with_known_values() {
        let t0 = Instant::now();
        let mut m = FpsMeter::default();
        // 30 VSyncs in one second, every third picture changes.
        let mut out = None;
        for i in 0..=30u32 {
            let t = t0 + Duration::from_millis(1000 * u64::from(i) / 30);
            let r = m.tick(t, i % 3 == 0);
            if i < 30 {
                assert!(r.is_none(), "early report at {i}");
            } else {
                out = r;
            }
        }
        let r = out.expect("report after 1 s");
        assert!((r.vsyncs_per_s - 31.0).abs() < 1e-9, "{r:?}");
        assert!((r.game_fps - 11.0).abs() < 1e-9, "{r:?}");
        assert!((r.speed_percent() - 100.0 * 31.0 / 59.94).abs() < 1e-9);
        assert!(r.text().starts_with("11 fps, speed 52 %"), "{}", r.text());
        // The next second starts fresh.
        assert!(m.tick(t0 + Duration::from_millis(1500), true).is_none());
    }
}
