// SPDX-License-Identifier: GPL-3.0-or-later
//! Opt-in wall-clock profile of a run (`run --profile`, DECISIONS D77).
//!
//! Time is attributed to ONE category at a time ("current category"), so
//! nested sections never double count: entering a section charges the time
//! since the last mark to the category that was current, and leaving
//! restores it. A GS draw inside a DMA transfer therefore counts as
//! `gs_draw` only, and `dma_other` is the transfer minus its draws. GS times
//! are measured inside `pc-port-gpu-ps2` ([`pc_port_gpu_ps2::GsTiming`]) and
//! credited here after each GIF qword ([`Profile::credit`]), which also
//! subtracts them from the section being timed. The base category (EE
//! interpreter and everything untimed) is derived: `total - sum(others)`.
//! Timers sit at subsystem entry points, never per guest instruction.

use std::time::{Duration, Instant};

/// A timed category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    /// Base: EE interpreter and untimed work (derived, never accumulated).
    Ee,
    GsDraw,
    GsTransfer,
    VifVu1,
    DmaOther,
    IopVsync,
    Syscall,
    /// Lifted code (`run --native`, D84), excluding device work it causes.
    Native,
}

/// Where instructions ran in a `run --native` profile (`--profile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeStats {
    /// Instructions executed by lifted code / by the interpreter (handlers
    /// and thread switches included in the latter).
    pub native_insns: u64,
    pub interp_insns: u64,
    /// Calls into lifted code and how they ended.
    pub runs: u64,
    pub stop_service: u64,
    pub stop_syscall: u64,
    pub stop_need_interp: u64,
    /// Device-range accesses lifted code handed to the host (D111).
    pub bus_reads: u64,
    pub bus_writes: u64,
    /// pc where the interpreter took over → (times, instructions it ran
    /// until the next lifted entry). Capped at [`MAX_FALLBACK_PCS`] pcs.
    pub fallback: std::collections::HashMap<u32, (u64, u64)>,
}

/// Distinct fallback pcs kept in [`NativeStats::fallback`].
pub const MAX_FALLBACK_PCS: usize = 4096;

impl NativeStats {
    /// Records an interpreter stretch that started at `pc`.
    pub fn interp(&mut self, pc: u32, insns: u64) {
        self.interp_insns += insns;
        let n = self.fallback.len();
        if let Some(e) = self.fallback.get_mut(&pc) {
            e.0 += 1;
            e.1 += insns;
        } else if n < MAX_FALLBACK_PCS {
            self.fallback.insert(pc, (1, insns));
        }
    }

    /// The `n` fallback pcs with the most interpreted instructions.
    pub fn top_fallbacks(&self, n: usize) -> Vec<(u32, u64, u64)> {
        let mut v: Vec<_> = self
            .fallback
            .iter()
            .map(|(&pc, &(c, i))| (pc, c, i))
            .collect();
        v.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }
}

/// Time and entry count of one category.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stat {
    pub time: Duration,
    pub calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Wall time inside `Session::run`.
    pub total: Duration,
    pub gs_draw: Stat,
    pub gs_transfer: Stat,
    pub vif_vu1: Stat,
    pub dma_other: Stat,
    pub iop_vsync: Stat,
    pub syscall: Stat,
    /// GPU replay of the recorded draws at the end of each chunk (D82,
    /// `--renderer vulkan`; includes waiting for the GPU).
    pub gs_vulkan: Stat,
    /// Time inside lifted code (`run --native`).
    pub native: Stat,
    /// Native vs interpreter instruction split (`run --native`).
    pub native_stats: NativeStats,
    /// The GS ran on its own thread (D110): `gs_draw` / `gs_transfer` /
    /// `gs_vulkan` are that thread's busy time, parallel to the rest and not
    /// part of [`Profile::sum`].
    pub gs_thread: bool,
    cur: Cat,
    last: Option<Instant>,
    /// Time credited to other categories during the current section.
    sub: Duration,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            total: Duration::ZERO,
            gs_draw: Stat::default(),
            gs_transfer: Stat::default(),
            vif_vu1: Stat::default(),
            dma_other: Stat::default(),
            iop_vsync: Stat::default(),
            syscall: Stat::default(),
            gs_vulkan: Stat::default(),
            native: Stat::default(),
            native_stats: NativeStats::default(),
            gs_thread: false,
            cur: Cat::Ee,
            last: None,
            sub: Duration::ZERO,
        }
    }
}

impl Profile {
    fn stat(&mut self, c: Cat) -> Option<&mut Stat> {
        match c {
            Cat::Ee => None,
            Cat::GsDraw => Some(&mut self.gs_draw),
            Cat::GsTransfer => Some(&mut self.gs_transfer),
            Cat::VifVu1 => Some(&mut self.vif_vu1),
            Cat::DmaOther => Some(&mut self.dma_other),
            Cat::IopVsync => Some(&mut self.iop_vsync),
            Cat::Syscall => Some(&mut self.syscall),
            Cat::Native => Some(&mut self.native),
        }
    }

    /// Charges the time since the last mark to the current category.
    fn charge(&mut self, now: Instant) {
        if let Some(last) = self.last {
            let d = now.saturating_duration_since(last).saturating_sub(self.sub);
            let cur = self.cur;
            if let Some(s) = self.stat(cur) {
                s.time += d;
            }
        }
        self.sub = Duration::ZERO;
        self.last = Some(now);
    }

    /// Starts a section of category `c`; returns the category to restore
    /// with [`Profile::leave`].
    pub fn enter(&mut self, c: Cat) -> Cat {
        self.charge(Instant::now());
        let prev = std::mem::replace(&mut self.cur, c);
        if let Some(s) = self.stat(c) {
            s.calls += 1;
        }
        prev
    }

    /// Ends the section started by the matching [`Profile::enter`].
    pub fn leave(&mut self, prev: Cat) {
        self.charge(Instant::now());
        self.cur = prev;
    }

    /// Adds already measured time to `c` and removes it from the section
    /// being timed (it must not be counted twice).
    pub fn credit(&mut self, c: Cat, time: Duration, calls: u64) {
        if let Some(s) = self.stat(c) {
            s.time += time;
            s.calls += calls;
        }
        if self.cur != Cat::Ee {
            self.sub += time;
        }
    }

    /// Sum of all categories except the derived base (and the parallel GS
    /// thread rows, D110).
    pub fn sum(&self) -> Duration {
        let par = if self.gs_thread {
            self.gs_draw.time + self.gs_transfer.time + self.gs_vulkan.time
        } else {
            Duration::ZERO
        };
        self.rows().iter().map(|r| r.1.time).sum::<Duration>() - par
    }

    /// `total - sum()`, saturating at zero: the EE interpreter and
    /// everything not timed separately.
    pub fn ee_and_rest(&self) -> Duration {
        self.total.saturating_sub(self.sum())
    }

    /// The timed categories in report order.
    /// With the GS thread (D110) the GS rows are named `gs_thr_draw` /
    /// `gs_thr_xfer` / `gs_thr_vk`: time on that thread, overlapping the
    /// other rows.
    pub fn rows(&self) -> [(&'static str, Stat); 8] {
        let (d, x, v) = if self.gs_thread {
            ("gs_thr_draw", "gs_thr_xfer", "gs_thr_vk")
        } else {
            ("gs_draw", "gs_transfer", "gs_vulkan")
        };
        [
            (d, self.gs_draw),
            (x, self.gs_transfer),
            ("vif_vu1", self.vif_vu1),
            ("dma_other", self.dma_other),
            ("iop_vsync", self.iop_vsync),
            ("syscall", self.syscall),
            (v, self.gs_vulkan),
            ("native_code", self.native),
        ]
    }

    /// Share of `total` in percent (0 when nothing ran).
    pub fn percent(&self, d: Duration) -> f64 {
        if self.total.is_zero() {
            0.0
        } else {
            100.0 * d.as_secs_f64() / self.total.as_secs_f64()
        }
    }

    /// Report lines: `(name, ms, calls, percent of total)` with the derived
    /// `ee_and_rest` and `total` last.
    pub fn lines(&self) -> Vec<(&'static str, f64, u64, f64)> {
        let mut v: Vec<_> = self
            .rows()
            .iter()
            .map(|(n, s)| (*n, ms(s.time), s.calls, self.percent(s.time)))
            .collect();
        let e = self.ee_and_rest();
        v.push(("ee_and_rest", ms(e), 0, self.percent(e)));
        v.push(("total", ms(self.total), 0, self.percent(self.total)));
        v
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms_(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn ee_and_rest_is_total_minus_sum() {
        let st = |n| Stat {
            time: ms_(n),
            calls: 1,
        };
        let p = Profile {
            total: ms_(100),
            gs_draw: st(10),
            vif_vu1: st(20),
            syscall: st(5),
            ..Profile::default()
        };
        assert_eq!(p.sum(), ms_(35));
        assert_eq!(p.ee_and_rest(), ms_(65));
        assert!((p.percent(p.gs_draw.time) - 10.0).abs() < 1e-9);
        let l = p.lines();
        assert_eq!(l[l.len() - 2].0, "ee_and_rest");
        assert!((l[l.len() - 2].3 - 65.0).abs() < 1e-9);
    }

    #[test]
    fn ee_and_rest_saturates() {
        let p = Profile {
            total: ms_(10),
            dma_other: Stat {
                time: ms_(30),
                calls: 1,
            },
            ..Profile::default()
        };
        assert_eq!(p.ee_and_rest(), Duration::ZERO);
        assert_eq!(Profile::default().percent(ms_(5)), 0.0);
    }

    #[test]
    fn nested_sections_do_not_double_count() {
        let mut p = Profile::default();
        let t0 = Instant::now();
        let a = p.enter(Cat::DmaOther);
        std::thread::sleep(ms_(5));
        // 3 ms of draw measured elsewhere inside the section
        p.credit(Cat::GsDraw, ms_(3), 1);
        let b = p.enter(Cat::VifVu1);
        std::thread::sleep(ms_(5));
        p.leave(b);
        p.leave(a);
        assert_eq!(
            (p.dma_other.calls, p.vif_vu1.calls, p.gs_draw.calls),
            (1, 1, 1)
        );
        assert_eq!(p.gs_draw.time, ms_(3));
        // Disjoint: the parts never add up to more than the wall time (the
        // credited 3 ms came out of dma_other, not on top of it).
        assert!(p.sum() <= t0.elapsed(), "{:?}", p.sum());
        assert!(p.vif_vu1.time >= ms_(5));
    }
}
