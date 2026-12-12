// SPDX-License-Identifier: GPL-3.0-or-later
//! Real-time pacing for `run --window` (D71): pure logic over durations, no
//! clock inside, so it is testable with a fake clock.

use std::time::Duration;

/// NTSC frame period = `NTSC_PERIOD_NUM_NS / NTSC_PERIOD_DEN` ns
/// (1001/60 ms, 59.94 Hz). Frame n's deadline is computed as
/// `anchor + n * NUM / DEN` in integers, so nothing accumulates.
pub const NTSC_PERIOD_NUM_NS: u128 = 1_001_000_000;
pub const NTSC_PERIOD_DEN: u128 = 60;
/// Running later than this many periods re-anchors instead of catching up.
pub const MAX_LATE_PERIODS: u32 = 4;

pub struct Pacer {
    anchor: Duration,
    n: u64,
}

fn offset(n: u64) -> Duration {
    Duration::from_nanos((n as u128 * NTSC_PERIOD_NUM_NS / NTSC_PERIOD_DEN) as u64)
}

impl Pacer {
    pub fn new(start: Duration) -> Self {
        Pacer {
            anchor: start,
            n: 0,
        }
    }

    /// Called after each chunk finished at time `now`; returns the time the
    /// next chunk may start (the deadline of the chunk just run).
    pub fn next_deadline(&mut self, now: Duration) -> Duration {
        self.n += 1;
        let d = self.anchor + offset(self.n);
        if now > d + offset(1) * MAX_LATE_PERIODS {
            self.anchor = now;
            self.n = 1;
            return now + offset(1);
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: u64 = 16_683_333;

    fn ns(n: u64) -> Duration {
        Duration::from_nanos(n)
    }

    #[test]
    fn first_deadlines_exact() {
        let mut p = Pacer::new(ns(0));
        assert_eq!(p.next_deadline(ns(0)), ns(P1));
        assert_eq!(p.next_deadline(ns(P1)), ns(33_366_666));
        // 3 * 1001/60 ms = 50.05 ms
        assert_eq!(p.next_deadline(ns(2 * P1)), ns(50_050_000));
    }

    #[test]
    fn no_drift() {
        let mut p = Pacer::new(ns(5));
        let mut d = Duration::ZERO;
        for _ in 0..60_000 {
            d = p.next_deadline(d);
        }
        assert_eq!(d, ns(5) + Duration::from_secs(1001));
    }

    #[test]
    fn early_same_sequence() {
        let mut a = Pacer::new(ns(0));
        let mut b = Pacer::new(ns(0));
        for i in 0..10 {
            let late = b.next_deadline(ns(1));
            let early = a.next_deadline(ns(i));
            assert_eq!(early, late);
        }
    }

    #[test]
    fn slightly_late_keeps_schedule() {
        let mut p = Pacer::new(ns(0));
        assert_eq!(p.next_deadline(ns(3 * P1)), ns(P1)); // 2 periods late
        assert_eq!(p.next_deadline(ns(3 * P1)), ns(33_366_666));
        assert_eq!(p.next_deadline(ns(3 * P1)), ns(50_050_000));
    }

    #[test]
    fn very_late_reanchors() {
        let mut p = Pacer::new(ns(0));
        let now = ns(10 * P1);
        assert_eq!(p.next_deadline(now), now + ns(P1));
        assert_eq!(p.next_deadline(now), now + ns(33_366_666));
        // exactly 4 periods late is still on schedule
        let mut q = Pacer::new(ns(0));
        assert_eq!(q.next_deadline(ns(P1 + 4 * P1)), ns(P1));
    }
}
