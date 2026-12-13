// SPDX-License-Identifier: GPL-3.0-or-later
//! EE hardware timers T0..T3 (DECISIONS D64), clocked by the deterministic
//! instruction clock of the run loop (D44) — no host time.
//!
//! Register layout and MODE bits are from memory of public PS2 hardware
//! descriptions, UNVERIFIED (LESSONS "Unverified assumptions"):
//! timer n at 0x1000_0000 + n × 0x800: COUNT +0x00, MODE +0x10, COMP +0x20,
//! HOLD +0x30 (T0/T1 only; stored, never latched). MODE: bits 0..1 CLKS
//! (0 BUSCLK, 1 BUSCLK/16, 2 BUSCLK/256, 3 H-BLANK), 2 GATE, 3 GATS, 4..5 GATM
//! (gating is not modelled: the timer counts as if ungated), 6 ZRET, 7 CUE,
//! 8 CMPE, 9 OVFE, 10 EQUF, 11 OVFF (flags: write 1 to clear). INTC cause of
//! timer n = 9 + n.
//!
//! Model: COUNT is 16 bits. When a tick makes COUNT equal COMP, EQUF is set
//! and, with ZRET, COUNT returns to 0 at that tick (period = COMP ticks). When
//! COUNT wraps from 0xFFFF to 0, OVFF is set. An interrupt is raised when a
//! flag goes from 0 to 1 while its enable bit (CMPE / OVFE) is set; the guest
//! clears the flag in its handler. One instruction = one EE cycle, BUSCLK =
//! EE / 2, H-BLANK = 262 lines per [`crate::intc::VSYNC_INTERVAL`].

use crate::intc::VSYNC_INTERVAL;

pub const TIMER_BASE: u32 = 0x1000_0000;
pub const TIMER_STRIDE: u32 = 0x800;
pub const TIMER_COUNT: u32 = 0x00;
pub const TIMER_MODE: u32 = 0x10;
pub const TIMER_COMP: u32 = 0x20;
pub const TIMER_HOLD: u32 = 0x30;
/// INTC cause of timer 0 (timer n raises `INTC_TIM0 + n`).
pub const INTC_TIM0: u32 = 9;

pub const MODE_CLKS: u32 = 3;
pub const MODE_ZRET: u32 = 1 << 6;
pub const MODE_CUE: u32 = 1 << 7;
pub const MODE_CMPE: u32 = 1 << 8;
pub const MODE_OVFE: u32 = 1 << 9;
pub const MODE_EQUF: u32 = 1 << 10;
pub const MODE_OVFF: u32 = 1 << 11;
/// H-BLANK lines per field (as `VBLANK_E_OFFSET` in `intc`).
pub const LINES_PER_FIELD: u64 = 262;
const WRAP: u64 = 0x1_0000;

/// Source ticks elapsed at instruction clock `clock` for clock select `clks`.
pub fn ticks(clks: u32, clock: u64) -> u64 {
    match clks & MODE_CLKS {
        0 => clock / 2,
        1 => clock / 32,
        2 => clock / 512,
        _ => (clock as u128 * LINES_PER_FIELD as u128 / VSYNC_INTERVAL as u128) as u64,
    }
}

/// The first instruction clock at which `ticks(clks, clock) >= t`.
pub fn clock_of_tick(clks: u32, t: u64) -> u64 {
    match clks & MODE_CLKS {
        0 => t.saturating_mul(2),
        1 => t.saturating_mul(32),
        2 => t.saturating_mul(512),
        _ => {
            let c = (t as u128 * VSYNC_INTERVAL as u128).div_ceil(LINES_PER_FIELD as u128);
            c.min(u64::MAX as u128) as u64
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timer {
    pub count: u16,
    pub mode: u32,
    pub comp: u16,
    pub hold: u16,
    /// Source ticks (`ticks(mode, clock)`) at which `count` was valid.
    at: u64,
}

impl Timer {
    /// Ticks until COUNT next equals COMP (a full wrap if it equals it now).
    fn ticks_to_compare(&self) -> u64 {
        let d = (self.comp as u64 + WRAP - self.count as u64) % WRAP;
        if d == 0 {
            WRAP
        } else {
            d
        }
    }

    fn ticks_to_overflow(&self) -> u64 {
        WRAP - self.count as u64
    }

    /// Advances COUNT by `d` ticks; returns true if an interrupt is raised.
    fn advance(&mut self, mut d: u64) -> bool {
        let mut irq = false;
        // Four event steps cover more than a full wrap, so every flag that
        // can be set in the interval has been set; the rest only moves COUNT.
        for _ in 0..4 {
            let (tc, to) = (self.ticks_to_compare(), self.ticks_to_overflow());
            let step = tc.min(to);
            if d < step {
                self.count = (self.count as u64 + d) as u16;
                return irq;
            }
            d -= step;
            self.count = (self.count as u64 + step) as u16; // == comp or 0
            if step == to {
                irq |= self.set_flag(MODE_OVFF, MODE_OVFE);
            }
            if step == tc {
                irq |= self.set_flag(MODE_EQUF, MODE_CMPE);
                if self.mode & MODE_ZRET != 0 {
                    self.count = 0;
                }
            }
        }
        let period = if self.mode & MODE_ZRET != 0 && self.comp != 0 && self.count < self.comp {
            self.comp as u64
        } else {
            WRAP
        };
        self.count = ((self.count as u64 + d) % period) as u16;
        irq
    }

    fn set_flag(&mut self, flag: u32, enable: u32) -> bool {
        let rising = self.mode & flag == 0;
        self.mode |= flag;
        rising && self.mode & enable != 0
    }

    /// Instruction clock of this timer's next interrupt, if one can come.
    fn next_irq(&self) -> Option<u64> {
        if self.mode & MODE_CUE == 0 {
            return None;
        }
        let mut best: Option<u64> = None;
        if self.mode & MODE_CMPE != 0 && self.mode & MODE_EQUF == 0 {
            best = Some(self.ticks_to_compare());
        }
        if self.mode & MODE_OVFE != 0 && self.mode & MODE_OVFF == 0 {
            // With ZRET (COMP > COUNT) COUNT never reaches 0xFFFF.
            let zret_blocks = self.mode & MODE_ZRET != 0 && self.comp > self.count;
            if !zret_blocks {
                let o = self.ticks_to_overflow();
                best = Some(best.map_or(o, |b| b.min(o)));
            }
        }
        best.map(|d| clock_of_tick(self.mode, self.at.saturating_add(d)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timers {
    pub t: [Timer; 4],
    /// Instruction clock up to which the timers have been advanced.
    pub clock: u64,
    /// INTC causes raised since the run loop last looked (bit n = cause n).
    pub irq: u32,
    /// Cached clock of the next timer interrupt (`u64::MAX` = none).
    pub next: u64,
}

impl Default for Timers {
    fn default() -> Self {
        Timers {
            t: [Timer::default(); 4],
            clock: 0,
            irq: 0,
            next: u64::MAX,
        }
    }
}

/// MODE of Timer 3 at boot (D80): the PS2 kernel owns T3 (its alarm timer)
/// and keeps it counting H-BLANKs from boot, without interrupts until an
/// alarm sets CMPE. Programs read T3 COUNT as a free-running clock (e.g. a
/// frame-rate counter: ~262 ticks per NTSC frame); our HLE kernel must do the
/// same or such a clock stands still.
pub const T3_BOOT_MODE: u32 = MODE_CUE | 3;

impl Timers {
    /// Timers as the EE kernel leaves them at program start: T0..T2 off,
    /// T3 counting H-BLANKs ([`T3_BOOT_MODE`], D80).
    pub fn at_boot() -> Self {
        let mut ts = Timers::default();
        ts.t[3].mode = T3_BOOT_MODE;
        ts
    }
}

/// (timer index, register offset) of a timer register address.
pub fn decode(addr: u32) -> Option<(usize, u32)> {
    let off = addr.checked_sub(TIMER_BASE)?;
    let n = (off / TIMER_STRIDE) as usize;
    let reg = off % TIMER_STRIDE;
    let valid =
        matches!(reg, TIMER_COUNT | TIMER_MODE | TIMER_COMP) || (reg == TIMER_HOLD && n < 2);
    (n < 4 && valid).then_some((n, reg))
}

impl Timers {
    /// Advances every counting timer to instruction clock `now` (never
    /// backwards), raising the interrupts of flags that became set.
    pub fn sync(&mut self, now: u64) {
        let now = now.max(self.clock);
        self.clock = now;
        for (i, t) in self.t.iter_mut().enumerate() {
            let cur = ticks(t.mode, now);
            if t.mode & MODE_CUE != 0 && cur > t.at && t.advance(cur - t.at) {
                self.irq |= 1 << (INTC_TIM0 + i as u32);
            }
            t.at = cur;
        }
        self.recompute();
    }

    fn recompute(&mut self) {
        self.next = self
            .t
            .iter()
            .filter_map(Timer::next_irq)
            .min()
            .unwrap_or(u64::MAX);
    }

    /// Reads register `reg` of timer `n` at clock `now`.
    pub fn read(&mut self, n: usize, reg: u32, now: u64) -> u32 {
        self.sync(now);
        let t = &self.t[n];
        match reg {
            TIMER_COUNT => t.count as u32,
            TIMER_MODE => t.mode,
            TIMER_COMP => t.comp as u32,
            _ => t.hold as u32,
        }
    }

    /// Writes register `reg` of timer `n` at clock `now`.
    pub fn write(&mut self, n: usize, reg: u32, v: u32, now: u64) {
        self.sync(now);
        let t = &mut self.t[n];
        match reg {
            TIMER_COUNT => t.count = v as u16,
            TIMER_MODE => {
                let flags = t.mode & (MODE_EQUF | MODE_OVFF) & !v;
                t.mode = (v & 0x3FF) | flags;
                // A new clock select starts counting from the current clock.
                t.at = ticks(t.mode, self.clock);
            }
            TIMER_COMP => t.comp = v as u16,
            _ => t.hold = v as u16,
        }
        self.recompute();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUS256: u32 = 2 | MODE_CUE;

    #[test]
    fn counts_busclk_over_256() {
        let mut ts = Timers::default();
        ts.write(2, TIMER_MODE, BUS256, 0);
        assert_eq!(ts.read(2, TIMER_COUNT, 512 * 100 + 511), 100);
        assert_eq!(ts.read(2, TIMER_COUNT, 512 * 101), 101);
    }

    #[test]
    fn overflow_interrupt_is_edge_triggered_and_scheduled() {
        let mut ts = Timers::default();
        ts.write(2, TIMER_MODE, BUS256 | MODE_OVFE, 0);
        assert_eq!(ts.next, 512 * 0x1_0000);
        ts.sync(512 * 0x1_0000 - 1);
        assert_eq!(ts.irq, 0);
        ts.sync(512 * 0x1_0000);
        assert_eq!(ts.irq, 1 << 11);
        assert_eq!(ts.t[2].count, 0);
        assert_ne!(ts.t[2].mode & MODE_OVFF, 0);
        assert_eq!(
            ts.next,
            u64::MAX,
            "flag set: no further interrupt until cleared"
        );
        ts.irq = 0;
        ts.sync(512 * 0x3_0000);
        assert_eq!(ts.irq, 0, "no second edge while OVFF stays set");
        // Clearing OVFF (write 1) re-arms the next overflow.
        ts.write(
            2,
            TIMER_MODE,
            BUS256 | MODE_OVFE | MODE_OVFF,
            512 * 0x3_0000,
        );
        assert_eq!(ts.t[2].mode & MODE_OVFF, 0);
        assert_eq!(ts.next, 512 * 0x4_0000);
    }

    #[test]
    fn compare_with_zret_has_period_comp() {
        let mut ts = Timers::default();
        ts.write(1, TIMER_COMP, 10, 0);
        ts.write(1, TIMER_MODE, MODE_CUE | MODE_CMPE | MODE_ZRET, 0); // BUSCLK
        assert_eq!(ts.next, 20);
        ts.sync(20);
        assert_eq!((ts.irq, ts.t[1].count), (1 << 10, 0));
        ts.sync(2 * 1_000_003);
        assert_eq!(ts.t[1].count, (1_000_003 % 10) as u16);
    }

    #[test]
    fn hblank_clock_and_inverse() {
        for t in [0u64, 1, 261, 262, 263, 100_000] {
            let c = clock_of_tick(3, t);
            assert!(ticks(3, c) >= t);
            assert!(c == 0 || ticks(3, c - 1) < t);
        }
        assert_eq!(ticks(3, VSYNC_INTERVAL), 262);
    }

    #[test]
    fn register_decode() {
        assert_eq!(decode(0x1000_1010), Some((2, TIMER_MODE)));
        assert_eq!(decode(0x1000_0830), Some((1, TIMER_HOLD)));
        assert_eq!(decode(0x1000_1030), None);
        assert_eq!(decode(0x1000_2000), None);
    }
}
