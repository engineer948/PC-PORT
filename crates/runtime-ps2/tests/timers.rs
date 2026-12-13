// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent tests of the EE hardware timer model (DECISIONS D64):
//! hand-checked known values, a property test against a naive per-tick
//! reference, MMIO through `Devices`, and an end-to-end guest program.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::Devices;
use pc_port_runtime_ps2::intc::VSYNC_INTERVAL;
use pc_port_runtime_ps2::timers::*;

const CUE: u32 = MODE_CUE;
const BUS: u32 = 0; // CLKS: BUSCLK (instruction clock / 2)
const BUS16: u32 = 1; // BUSCLK / 16 (instruction clock / 32)
const BUS256: u32 = 2; // BUSCLK / 256 (instruction clock / 512)
const HBLANK: u32 = 3;

fn count(ts: &mut Timers, n: usize, now: u64) -> u32 {
    ts.read(n, TIMER_COUNT, now)
}

fn mode(ts: &mut Timers, n: usize, now: u64) -> u32 {
    ts.read(n, TIMER_MODE, now)
}

/// Takes the raised INTC cause bits.
fn take_irq(ts: &mut Timers) -> u32 {
    std::mem::take(&mut ts.irq)
}

// ---------------------------------------------------------------- clocks

#[test]
fn busclk_counts_one_per_two_instructions() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    assert_eq!(count(&mut ts, 0, 0), 0);
    assert_eq!(count(&mut ts, 0, 1), 0);
    assert_eq!(count(&mut ts, 0, 2), 1);
    assert_eq!(count(&mut ts, 0, 1000), 500);
    assert_eq!(count(&mut ts, 0, 1001), 500);
    assert_eq!(count(&mut ts, 0, 1003), 501);
}

#[test]
fn busclk_over_16_counts_one_per_32_instructions() {
    let mut ts = Timers::default();
    ts.write(1, TIMER_MODE, CUE | BUS16, 0);
    assert_eq!(count(&mut ts, 1, 31), 0);
    assert_eq!(count(&mut ts, 1, 32), 1);
    assert_eq!(count(&mut ts, 1, 351), 10); // 351 / 32 = 10
    assert_eq!(count(&mut ts, 1, 352), 11);
}

#[test]
fn busclk_over_256_counts_one_per_512_instructions() {
    let mut ts = Timers::default();
    ts.write(2, TIMER_MODE, CUE | BUS256, 0);
    assert_eq!(count(&mut ts, 2, 511), 0);
    assert_eq!(count(&mut ts, 2, 512), 1);
    assert_eq!(count(&mut ts, 2, 512 * 3 + 511), 3);
    assert_eq!(count(&mut ts, 2, 512 * 4), 4);
}

#[test]
fn hblank_counts_262_lines_per_field() {
    let mut ts = Timers::default();
    ts.write(3, TIMER_MODE, CUE | HBLANK, 0);
    // One line is 4_920_000 / 262 = 18778.6 instructions:
    // 18778 * 262 = 4_919_836 < 4_920_000 <= 18779 * 262 = 4_920_098.
    assert_eq!(count(&mut ts, 3, 18_778), 0);
    assert_eq!(count(&mut ts, 3, 18_779), 1);
    assert_eq!(count(&mut ts, 3, VSYNC_INTERVAL - 1), 261);
    assert_eq!(count(&mut ts, 3, VSYNC_INTERVAL), 262);
    assert_eq!(count(&mut ts, 3, 2 * VSYNC_INTERVAL), 524);
}

#[test]
fn timers_are_independent() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    ts.write(1, TIMER_MODE, CUE | BUS16, 0);
    ts.write(2, TIMER_MODE, CUE | BUS256, 0);
    // T3 stays stopped.
    assert_eq!(count(&mut ts, 0, 1024), 512);
    assert_eq!(count(&mut ts, 1, 1024), 32);
    assert_eq!(count(&mut ts, 2, 1024), 2);
    assert_eq!(count(&mut ts, 3, 1024), 0);
}

#[test]
fn count_write_then_counting_continues() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    assert_eq!(count(&mut ts, 0, 40), 20);
    ts.write(0, TIMER_COUNT, 100, 40);
    assert_eq!(count(&mut ts, 0, 40), 100);
    assert_eq!(count(&mut ts, 0, 60), 110);
    // Only the low 16 bits of COUNT exist.
    ts.write(0, TIMER_COUNT, 0x1_0005, 60);
    assert_eq!(count(&mut ts, 0, 60), 5);
}

#[test]
fn cue_clear_stops_and_resumes_from_same_value() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    assert_eq!(count(&mut ts, 0, 100), 50);
    ts.write(0, TIMER_MODE, BUS, 100); // CUE = 0
    assert_eq!(count(&mut ts, 0, 1000), 50);
    ts.write(0, TIMER_MODE, CUE | BUS, 1000);
    assert_eq!(count(&mut ts, 0, 1000), 50);
    assert_eq!(count(&mut ts, 0, 1100), 100);
}

#[test]
fn mode_write_keeps_count() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    assert_eq!(count(&mut ts, 0, 200), 100);
    ts.write(0, TIMER_MODE, CUE | BUS256 | MODE_ZRET, 200);
    assert_eq!(count(&mut ts, 0, 200), 100);
}

#[test]
fn changing_clock_select_counts_at_the_new_rate_from_now() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_MODE, CUE | BUS, 0);
    assert_eq!(count(&mut ts, 0, 1000), 500);
    ts.write(0, TIMER_MODE, CUE | BUS256, 1000);
    // Second 512-instruction period boundary after the switch: 1024 and
    // 1536 are absolute multiples; the model counts absolute source ticks.
    assert_eq!(count(&mut ts, 0, 1000), 500);
    assert_eq!(count(&mut ts, 0, 1023), 500);
    assert_eq!(count(&mut ts, 0, 1024), 501);
    assert_eq!(count(&mut ts, 0, 1536), 502);
}

#[test]
fn comp_and_hold_registers_read_back_16_bits() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 0xABCD_1234, 0);
    assert_eq!(ts.read(0, TIMER_COMP, 0), 0x1234);
    ts.write(1, TIMER_HOLD, 0xFFFF_BEEF, 0);
    assert_eq!(ts.read(1, TIMER_HOLD, 0), 0xBEEF);
    assert_eq!(ts.read(0, TIMER_HOLD, 0), 0);
    // MODE keeps only bits 0..9 from the write (flags are write-1-clear).
    ts.write(0, TIMER_MODE, 0xFFFF_FFFF, 0);
    assert_eq!(ts.read(0, TIMER_MODE, 0), 0x3FF);
}

// -------------------------------------------------------------- compare

#[test]
fn compare_without_zret_continues_past_comp_and_flag_stays() {
    let mut ts = Timers::default();
    ts.write(1, TIMER_COMP, 10, 0);
    ts.write(1, TIMER_MODE, CUE | MODE_CMPE, 0);
    ts.sync(19);
    assert_eq!(take_irq(&mut ts), 0);
    assert_eq!(mode(&mut ts, 1, 19) & MODE_EQUF, 0);
    ts.sync(20); // tick 10 == COMP
    assert_eq!(take_irq(&mut ts), 1 << 10);
    assert_eq!(count(&mut ts, 1, 20), 10);
    assert_ne!(mode(&mut ts, 1, 20) & MODE_EQUF, 0);
    ts.sync(100); // tick 50: counting continues
    assert_eq!(count(&mut ts, 1, 100), 50);
    assert_ne!(mode(&mut ts, 1, 100) & MODE_EQUF, 0);
    assert_eq!(take_irq(&mut ts), 0);
    // Wrap at tick 65536 (no OVFE: flag set, no irq), then COMP again at
    // tick 65546: EQUF is still set, so no second edge.
    ts.sync(2 * 65_546);
    assert_eq!(count(&mut ts, 1, 2 * 65_546), 10);
    assert_eq!(take_irq(&mut ts), 0);
    assert_ne!(mode(&mut ts, 1, 2 * 65_546) & MODE_OVFF, 0);
}

#[test]
fn compare_with_zret_has_period_comp() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 10, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE | MODE_ZRET, 0);
    ts.sync(19);
    assert_eq!((take_irq(&mut ts), count(&mut ts, 0, 19)), (0, 9));
    ts.sync(20);
    assert_eq!((take_irq(&mut ts), count(&mut ts, 0, 20)), (1 << 9, 0));
    // Guest acknowledges (writes EQUF), the next one comes 10 ticks later.
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE | MODE_ZRET | MODE_EQUF, 20);
    assert_eq!(mode(&mut ts, 0, 20) & MODE_EQUF, 0);
    ts.sync(39);
    assert_eq!(take_irq(&mut ts), 0);
    ts.sync(40);
    assert_eq!((take_irq(&mut ts), count(&mut ts, 0, 40)), (1 << 9, 0));
    // A big jump lands at the right phase: 1_000_003 ticks = 3 mod 10.
    ts.sync(40 + 2 * 1_000_003);
    assert_eq!(count(&mut ts, 0, 40 + 2 * 1_000_003), 3);
    // COUNT never reached 0xFFFF: no overflow.
    assert_eq!(mode(&mut ts, 0, 40 + 2 * 1_000_003) & MODE_OVFF, 0);
}

#[test]
fn zret_with_count_above_comp_wraps_first() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 100, 0);
    ts.write(0, TIMER_COUNT, 500, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_ZRET, 0);
    // 65536 - 500 = 65036 ticks to the wrap, then 250 more: COUNT reaches
    // COMP at +100 (reset to 0), then 150 more ticks = 1 period + 50.
    let now = 2 * (65_036 + 250);
    assert_eq!(count(&mut ts, 0, now), 50);
    let m = mode(&mut ts, 0, now);
    assert_ne!(m & MODE_OVFF, 0);
    assert_ne!(m & MODE_EQUF, 0);
}

#[test]
fn comp_zero_matches_only_on_wrap() {
    let mut ts = Timers::default();
    // COMP = 0, COUNT = 0 now: the first match is the wrap, 65536 ticks on.
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE, 0);
    assert_eq!(ts.next, 2 * 65_536);
    ts.sync(2 * 65_536 - 1);
    assert_eq!(take_irq(&mut ts), 0);
    ts.sync(2 * 65_536);
    assert_eq!(take_irq(&mut ts), 1 << 9);
    let m = mode(&mut ts, 0, 2 * 65_536);
    assert_ne!(m & MODE_EQUF, 0);
    assert_ne!(m & MODE_OVFF, 0, "the wrap also sets OVFF");
    assert_eq!(count(&mut ts, 0, 2 * 65_536), 0);
}

#[test]
fn comp_zero_with_zret_is_a_full_period() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COUNT, 5, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_ZRET, 0);
    let t = 65_536 - 5;
    assert_eq!(count(&mut ts, 0, 2 * (t - 1)), 65_535);
    assert_eq!(count(&mut ts, 0, 2 * t), 0);
    assert_eq!(count(&mut ts, 0, 2 * (t + 7)), 7);
}

#[test]
fn comp_equal_to_count_waits_a_full_wrap() {
    let mut ts = Timers::default();
    ts.write(1, TIMER_COMP, 7, 0);
    ts.write(1, TIMER_COUNT, 7, 0);
    ts.write(1, TIMER_MODE, CUE | MODE_CMPE, 0);
    assert_eq!(ts.next, 2 * 65_536);
    ts.sync(2 * 65_535);
    assert_eq!(take_irq(&mut ts), 0);
    ts.sync(2 * 65_536);
    assert_eq!(take_irq(&mut ts), 1 << 10);
}

#[test]
fn comp_one_with_zret_fires_every_tick() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 1, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE | MODE_ZRET, 0);
    ts.sync(2);
    assert_eq!(take_irq(&mut ts), 1 << 9);
    // Flag still set: no further edge until it is cleared.
    ts.sync(200);
    assert_eq!(take_irq(&mut ts), 0);
    assert_eq!(count(&mut ts, 0, 200), 0);
}

// ------------------------------------------------------------- overflow

#[test]
fn overflow_sets_ovff_and_interrupts_with_ovfe() {
    let mut ts = Timers::default();
    ts.write(2, TIMER_COUNT, 0xFFF0, 0);
    ts.write(2, TIMER_MODE, CUE | MODE_OVFE, 0);
    assert_eq!(ts.next, 2 * 16);
    ts.sync(2 * 15);
    assert_eq!((take_irq(&mut ts), count(&mut ts, 2, 30)), (0, 0xFFFF));
    ts.sync(2 * 16);
    assert_eq!((take_irq(&mut ts), count(&mut ts, 2, 32)), (1 << 11, 0));
    assert_ne!(mode(&mut ts, 2, 32) & MODE_OVFF, 0);
    // COMP is 0 and COUNT wrapped to 0: that is a compare match too.
    assert_ne!(mode(&mut ts, 2, 32) & MODE_EQUF, 0);
}

#[test]
fn overflow_without_ovfe_sets_flag_but_no_irq() {
    let mut ts = Timers::default();
    ts.write(2, TIMER_COMP, 5, 0);
    ts.write(2, TIMER_COUNT, 0xFFFF, 0);
    ts.write(2, TIMER_MODE, CUE | MODE_CMPE, 0); // CMPE is not OVFE
    ts.sync(2);
    assert_eq!(take_irq(&mut ts), 0);
    assert_ne!(mode(&mut ts, 2, 2) & MODE_OVFF, 0);
    assert_eq!(ts.next, 2 * 6, "COUNT = 0 at tick 1, COMP 5 ticks later");
}

#[test]
fn enabling_after_flag_set_gives_no_irq_until_cleared() {
    let mut ts = Timers::default();
    ts.write(3, TIMER_COMP, 4, 0);
    ts.write(3, TIMER_MODE, CUE, 0); // no enables
    ts.sync(8);
    assert_ne!(mode(&mut ts, 3, 8) & MODE_EQUF, 0);
    assert_eq!(take_irq(&mut ts), 0);
    assert_eq!(ts.next, u64::MAX);
    // Enabling with the flag already set: level is not edge, nothing raised.
    ts.write(3, TIMER_MODE, CUE | MODE_CMPE, 8);
    assert_ne!(mode(&mut ts, 3, 8) & MODE_EQUF, 0);
    assert_eq!(take_irq(&mut ts), 0);
    assert_eq!(ts.next, u64::MAX);
    // Clear the flag (write 1): re-armed for the next COMP match, tick
    // 4 + 65536 (COUNT is 4 now, wrapping first).
    ts.write(3, TIMER_MODE, CUE | MODE_CMPE | MODE_EQUF, 8);
    assert_eq!(mode(&mut ts, 3, 8) & MODE_EQUF, 0);
    assert_eq!(ts.next, 2 * (4 + 65_536));
    ts.sync(2 * (4 + 65_536));
    assert_eq!(take_irq(&mut ts), 1 << 12);
}

#[test]
fn both_events_in_one_long_sync() {
    let mut ts = Timers::default();
    ts.write(1, TIMER_COMP, 100, 0);
    ts.write(1, TIMER_MODE, CUE | MODE_CMPE | MODE_OVFE, 0);
    // Three full wraps and 7 ticks: both flags set, one edge each but a
    // single cause bit, COUNT = 7.
    let now = 2 * (3 * 65_536 + 7);
    ts.sync(now);
    assert_eq!(take_irq(&mut ts), 1 << 10);
    assert_eq!(count(&mut ts, 1, now), 7);
    let m = mode(&mut ts, 1, now);
    assert_ne!(m & MODE_EQUF, 0);
    assert_ne!(m & MODE_OVFF, 0);
    assert_eq!(ts.next, u64::MAX);
}

#[test]
fn long_sync_with_only_one_flag_enabled() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 100, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_OVFE, 0);
    ts.sync(2 * 70_000);
    assert_eq!(take_irq(&mut ts), 1 << 9);
    let m = mode(&mut ts, 0, 2 * 70_000);
    assert_ne!(m & MODE_EQUF, 0, "COMP matched too, silently");
    assert_ne!(m & MODE_OVFF, 0);
    assert_eq!(count(&mut ts, 0, 2 * 70_000), 70_000 - 65_536);
}

// ----------------------------------------------------------- flag writes

#[test]
fn flags_clear_by_writing_one_and_only_those() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 2, 0);
    ts.write(0, TIMER_COUNT, 0xFFFF, 0);
    ts.write(0, TIMER_MODE, CUE, 0);
    // wrap at tick 1 (OVFF), COUNT hits 2 at tick 3 (EQUF).
    ts.sync(6);
    let m = mode(&mut ts, 0, 6);
    assert_eq!(m & (MODE_EQUF | MODE_OVFF), MODE_EQUF | MODE_OVFF);
    // Writing a MODE without flag bits keeps both flags while other bits
    // change.
    ts.write(0, TIMER_MODE, CUE | MODE_ZRET | MODE_CMPE, 6);
    let m = mode(&mut ts, 0, 6);
    assert_eq!(m, CUE | MODE_ZRET | MODE_CMPE | MODE_EQUF | MODE_OVFF);
    // Clear EQUF only, drop CMPE and add OVFE at the same time.
    ts.write(0, TIMER_MODE, CUE | MODE_ZRET | MODE_OVFE | MODE_EQUF, 6);
    let m = mode(&mut ts, 0, 6);
    assert_eq!(m, CUE | MODE_ZRET | MODE_OVFE | MODE_OVFF);
    // Clear OVFF.
    ts.write(0, TIMER_MODE, CUE | MODE_ZRET | MODE_OVFE | MODE_OVFF, 6);
    assert_eq!(mode(&mut ts, 0, 6), CUE | MODE_ZRET | MODE_OVFE);
    // Writing 1 to a clear flag does not set it.
    ts.write(0, TIMER_MODE, CUE | MODE_EQUF | MODE_OVFF, 6);
    assert_eq!(mode(&mut ts, 0, 6), CUE);
    assert_eq!(take_irq(&mut ts), 0);
}

#[test]
fn flags_set_while_stopped_are_not_possible_and_survive_stop() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 3, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE, 0);
    ts.sync(6);
    assert_eq!(take_irq(&mut ts), 1 << 9);
    // Stopping the timer leaves EQUF alone.
    ts.write(0, TIMER_MODE, MODE_CMPE, 6);
    assert_ne!(mode(&mut ts, 0, 6) & MODE_EQUF, 0);
    assert_eq!(ts.next, u64::MAX);
    ts.sync(1_000_000);
    assert_eq!(take_irq(&mut ts), 0);
}

#[test]
fn rearm_after_clear_fires_again_with_zret() {
    let mut ts = Timers::default();
    ts.write(2, TIMER_COMP, 50, 0);
    ts.write(2, TIMER_MODE, CUE | BUS256 | MODE_CMPE | MODE_ZRET, 0);
    let period = 50 * 512;
    for k in 1..=3u64 {
        ts.sync(k * period - 1);
        assert_eq!(take_irq(&mut ts), 0, "period {k}");
        ts.sync(k * period);
        assert_eq!(take_irq(&mut ts), 1 << 11, "period {k}");
        // Not acknowledged: nothing more until cleared.
        ts.write(
            2,
            TIMER_MODE,
            CUE | BUS256 | MODE_CMPE | MODE_ZRET | MODE_EQUF,
            k * period,
        );
        assert_eq!(mode(&mut ts, 2, k * period) & MODE_EQUF, 0);
    }
}

// ------------------------------------------------------------ next event

#[test]
fn next_is_none_when_nothing_is_armed() {
    let mut ts = Timers::default();
    assert_eq!(ts.next, u64::MAX);
    ts.write(0, TIMER_MODE, CUE, 0); // counting but no enables
    assert_eq!(ts.next, u64::MAX);
    ts.write(0, TIMER_MODE, MODE_CMPE | MODE_OVFE, 0); // enables but CUE = 0
    assert_eq!(ts.next, u64::MAX);
}

#[test]
fn next_is_the_exact_clock_of_the_interrupt() {
    // (clks, comp, mode start clock, first irq clock)
    let cases: [(u32, u32, u64, u64); 4] = [
        (BUS, 10, 0, 20),
        // Started mid-way through a /16 period: the phase is absolute,
        // tick 1 at clock 32, COMP tick = 1 + 10 = 11 -> clock 352.
        (BUS16, 10, 40, 352),
        (BUS256, 3, 0, 3 * 512),
        // H-BLANK: ceil(3 * 4_920_000 / 262) = 56_336 (56_335 * 262 =
        // 14_759_770 < 14_760_000 <= 56_336 * 262 = 14_760_032).
        (HBLANK, 3, 0, 56_336),
    ];
    for (clks, comp, start, at) in cases {
        let mut ts = Timers::default();
        ts.write(1, TIMER_COMP, comp, 0);
        ts.write(1, TIMER_MODE, CUE | MODE_CMPE | clks, start);
        assert_eq!(ts.next, at, "clks {clks}");
        ts.sync(at - 1);
        assert_eq!(take_irq(&mut ts), 0, "clks {clks}: before");
        ts.sync(at);
        assert_eq!(take_irq(&mut ts), 1 << 10, "clks {clks}: at");
        assert_eq!(ts.next, u64::MAX, "clks {clks}: flag set");
    }
}

#[test]
fn next_takes_the_earliest_timer() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 100, 0);
    ts.write(0, TIMER_MODE, CUE | MODE_CMPE, 0); // clock 200
    ts.write(3, TIMER_COMP, 5, 0);
    ts.write(3, TIMER_MODE, CUE | MODE_CMPE, 0); // clock 10
    assert_eq!(ts.next, 10);
    ts.sync(10);
    assert_eq!(take_irq(&mut ts), 1 << 12);
    assert_eq!(ts.next, 200);
    ts.sync(200);
    assert_eq!(take_irq(&mut ts), 1 << 9);
}

#[test]
fn next_overflow_vs_zret_compare() {
    let mut ts = Timers::default();
    ts.write(0, TIMER_COMP, 100, 0);
    // ZRET with COMP above COUNT: COUNT never overflows, OVFE is moot.
    ts.write(0, TIMER_MODE, CUE | MODE_OVFE | MODE_ZRET, 0);
    assert_eq!(ts.next, u64::MAX);
    ts.sync(2 * 1_000_000);
    assert_eq!(take_irq(&mut ts), 0);
    // COUNT above COMP: the wrap comes first.
    ts.write(0, TIMER_COUNT, 0xFF00, 2 * 1_000_000);
    assert_eq!(ts.next, 2 * (1_000_000 + 0x100));
}

// ------------------------------------------------------ property tests

/// xorshift64* — no external dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The spec as a dumb per-tick machine, written independently of the model.
#[derive(Clone, Debug)]
struct Naive {
    count: u16,
    comp: u16,
    mode: u32,
}

impl Naive {
    /// One source tick; true if it raises an interrupt.
    fn tick(&mut self) -> bool {
        if self.mode & MODE_CUE == 0 {
            return false;
        }
        let mut irq = false;
        self.count = self.count.wrapping_add(1);
        if self.count == 0 {
            irq |= self.flag(MODE_OVFF, MODE_OVFE);
        }
        if self.count == self.comp {
            irq |= self.flag(MODE_EQUF, MODE_CMPE);
            if self.mode & MODE_ZRET != 0 {
                self.count = 0;
            }
        }
        irq
    }

    fn flag(&mut self, f: u32, en: u32) -> bool {
        let was_clear = self.mode & f == 0;
        self.mode |= f;
        was_clear && self.mode & en != 0
    }

    fn write_mode(&mut self, v: u32) {
        let mut m = self.mode;
        for f in [MODE_EQUF, MODE_OVFF] {
            if v & f != 0 {
                m &= !f;
            }
        }
        // Everything but the two flags comes from the written value.
        let keep = m & (MODE_EQUF | MODE_OVFF);
        self.mode = (v & !(MODE_EQUF | MODE_OVFF) & 0x3FF) | keep;
    }
}

fn rand_comp(r: &mut Rng) -> u32 {
    match r.below(5) {
        0 => 0,
        1 => 1,
        2 => r.below(8) as u32,
        3 => 0xFFFF,
        _ => r.below(0x1_0000) as u32,
    }
}

fn rand_count(r: &mut Rng, comp: u32) -> u32 {
    match r.below(5) {
        0 => 0,
        1 => 0xFFFF - r.below(6) as u32,
        2 => (comp + 0x1_0000 - r.below(6) as u32) & 0xFFFF,
        3 => (comp + r.below(6) as u32) & 0xFFFF,
        _ => r.below(0x1_0000) as u32,
    }
}

fn rand_mode_bits(r: &mut Rng) -> u32 {
    // CUE (mostly on), ZRET, CMPE, OVFE and the two flag-clear bits.
    let mut m = 0;
    if r.below(5) != 0 {
        m |= MODE_CUE;
    }
    for b in [MODE_ZRET, MODE_CMPE, MODE_OVFE] {
        if r.below(2) == 0 {
            m |= b;
        }
    }
    if r.below(3) == 0 {
        m |= MODE_EQUF;
    }
    if r.below(3) == 0 {
        m |= MODE_OVFF;
    }
    m
}

const DIV: [u64; 3] = [2, 32, 512];

/// Random operation sequences: `Timers` jumping in random-sized steps (and
/// MODE/COUNT/COMP writes in between) against the per-tick reference.
#[test]
fn matches_naive_per_tick_reference() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..400 {
        let clks = r.below(3) as u32;
        let div = DIV[clks as usize];
        let n = r.below(4) as usize;
        let mut ts = Timers::default();
        let mut nv = Naive {
            count: 0,
            comp: 0,
            mode: 0,
        };
        let comp = rand_comp(&mut r);
        let cnt = rand_count(&mut r, comp);
        ts.write(n, TIMER_COMP, comp, 0);
        ts.write(n, TIMER_COUNT, cnt, 0);
        nv.comp = comp as u16;
        nv.count = cnt as u16;
        let m0 = (rand_mode_bits(&mut r) & !(MODE_EQUF | MODE_OVFF)) | clks;
        ts.write(n, TIMER_MODE, m0, 0);
        nv.write_mode(m0);

        let (mut ticks_done, mut total_ticks) = (0u64, 0u64);
        let mut want_irq = false;
        for op in 0..14 {
            let ctx = format!("case {case} op {op}");
            let step = match r.below(4) {
                0 => r.below(4),
                1 => r.below(40),
                2 => r.below(3_000),
                _ => r.below(120_000),
            };
            total_ticks += step;
            let now = total_ticks * div + r.below(div);
            let target = now / div;
            // The reference sees `target - ticks_done` ticks under the
            // MODE in force before the next write.
            for _ in ticks_done..target {
                want_irq |= nv.tick();
            }
            ticks_done = target;
            match r.below(4) {
                0 => {
                    let v = rand_mode_bits(&mut r) | clks;
                    ts.write(n, TIMER_MODE, v, now);
                    nv.write_mode(v);
                }
                1 => {
                    let v = rand_count(&mut r, nv.comp as u32);
                    ts.write(n, TIMER_COUNT, v, now);
                    nv.count = v as u16;
                }
                2 => {
                    let v = rand_comp(&mut r);
                    ts.write(n, TIMER_COMP, v, now);
                    nv.comp = v as u16;
                }
                _ => ts.sync(now),
            }
            let got = take_irq(&mut ts);
            let bit = 1u32 << (INTC_TIM0 + n as u32);
            assert_eq!(got, if want_irq { bit } else { 0 }, "{ctx}: irq");
            want_irq = false;
            assert_eq!(ts.t[n].count, nv.count, "{ctx}: count");
            assert_eq!(ts.t[n].mode, nv.mode, "{ctx}: mode");
            assert_eq!(ts.t[n].comp, nv.comp, "{ctx}: comp");
            // No other timer ever does anything.
            for (i, t) in ts.t.iter().enumerate().filter(|&(i, _)| i != n) {
                assert_eq!(t.mode, 0, "{ctx}: timer {i}");
            }
        }
    }
}

/// `next` is the exact clock of the first interrupt the reference raises,
/// and syncing to `next - 1` / `next` brackets it.
#[test]
fn next_matches_naive_first_interrupt() {
    let mut r = Rng(0xD1B5_4A32_D192_ED03);
    let (mut armed, mut idle) = (0, 0);
    for case in 0..600 {
        let clks = r.below(3) as u32;
        let div = DIV[clks as usize];
        let n = r.below(4) as usize;
        let mut ts = Timers::default();
        let comp = rand_comp(&mut r);
        let cnt = rand_count(&mut r, comp);
        let now = r.below(2_000) * div; // phase 0: tick clocks are exact
        ts.write(n, TIMER_COMP, comp, now);
        ts.write(n, TIMER_COUNT, cnt, now);
        let m = rand_mode_bits(&mut r) | clks;
        ts.write(n, TIMER_MODE, m, now);
        // The write above may have cleared flags; sync so the reference
        // can start from the model's own flags (they are inputs here).
        let mut nv = Naive {
            count: ts.t[n].count,
            comp: ts.t[n].comp,
            mode: ts.t[n].mode,
        };
        assert_eq!(nv.mode & 0x3FF & !(MODE_EQUF | MODE_OVFF), m & 0x3FF);
        let mut first = None;
        for t in 1..=3 * 65_536 + 8 {
            if nv.tick() {
                first = Some(t);
                break;
            }
        }
        match first {
            Some(t) => {
                armed += 1;
                let at = now + t * div;
                assert_eq!(
                    ts.next, at,
                    "case {case}: next ({m:#x} comp {comp} cnt {cnt})"
                );
                ts.sync(at - 1);
                assert_eq!(take_irq(&mut ts), 0, "case {case}: before");
                ts.sync(at);
                assert_eq!(
                    take_irq(&mut ts),
                    1 << (INTC_TIM0 + n as u32),
                    "case {case}: at"
                );
            }
            None => {
                idle += 1;
                assert_eq!(ts.next, u64::MAX, "case {case}: idle ({m:#x} comp {comp})");
            }
        }
    }
    assert!(armed > 100 && idle > 20, "armed {armed}, idle {idle}");
}

// ------------------------------------------------------------------ MMIO

fn rd(d: &mut Devices, addr: u32) -> u32 {
    d.read(&mut [], addr, 4).expect("device read") as u32
}

fn wr(d: &mut Devices, addr: u32, v: u32) {
    assert!(
        d.write(&mut [], addr, 4, v as u64),
        "device write {addr:#x}"
    );
}

#[test]
fn mmio_registers_physical_and_kseg1() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_1020, 0x1234); // T2 COMP
    wr(&mut d, 0x1000_1010, CUE | BUS); // T2 MODE
    d.clock = 100;
    assert_eq!(rd(&mut d, 0x1000_1000), 50); // COUNT
    assert_eq!(rd(&mut d, 0x1000_1010), CUE | BUS);
    assert_eq!(rd(&mut d, 0x1000_1020), 0x1234);
    // kseg1 aliases (the game uses 0xB000_xxxx).
    d.clock = 200;
    assert_eq!(rd(&mut d, 0xB000_1000), 100);
    assert_eq!(rd(&mut d, 0xB000_1010), CUE | BUS);
    assert_eq!(rd(&mut d, 0xB000_1020), 0x1234);
    wr(&mut d, 0xB000_1000, 7);
    d.clock = 210;
    assert_eq!(rd(&mut d, 0x1000_1000), 12);
    // Other timers did not move.
    for (n, base) in [(0, 0x1000_0000u32), (1, 0x1000_0800)] {
        assert_eq!(rd(&mut d, base + 0x10), 0, "T{n} mode");
        assert_eq!(rd(&mut d, base), 0, "T{n} count");
    }
    // T3 is the kernel's H-BLANK clock (D80): counting, but 210 cycles are
    // less than one line.
    assert_eq!(rd(&mut d, 0x1000_1810), CUE | 3, "T3 mode");
    assert_eq!(rd(&mut d, 0x1000_1800), 0, "T3 count");
}

/// D80: from boot, T3 counts H-BLANKs (262 per VSync interval) without any
/// guest setup and raises no interrupt; a frame-rate counter reading it sees
/// ~262 ticks per frame and 16-bit wrap-around.
#[test]
fn t3_counts_hblanks_from_boot() {
    use pc_port_runtime_ps2::intc::VSYNC_INTERVAL;
    let mut d = Devices::default();
    d.clock = VSYNC_INTERVAL;
    assert_eq!(rd(&mut d, 0x1000_1800), 262);
    d.clock = 10 * VSYNC_INTERVAL + VSYNC_INTERVAL / 2;
    assert_eq!(rd(&mut d, 0x1000_1800), 2751); // 10.5 × 262
                                               // 0x10000 ticks = 250.14 VSyncs: wraps.
    d.clock = 251 * VSYNC_INTERVAL;
    assert_eq!(rd(&mut d, 0x1000_1800), (251 * 262 - 0x1_0000) as u32);
    d.sync_timers(d.clock);
    assert_eq!(d.irq_causes, 0, "no interrupt without CMPE/OVFE");
}

#[test]
fn mmio_hold_only_exists_on_t0_and_t1() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_0030, 0x1111);
    wr(&mut d, 0x1000_0830, 0x2222);
    assert_eq!(rd(&mut d, 0x1000_0030), 0x1111);
    assert_eq!(rd(&mut d, 0x1000_0830), 0x2222);
    assert_eq!((d.timers.t[0].hold, d.timers.t[1].hold), (0x1111, 0x2222));
    // 0x1000_1030 / 0x1000_1830 are not timer registers: they must not
    // touch T2 / T3 at all.
    let before = d.timers.clone();
    let _ = d.write(&mut [], 0x1000_1030, 4, 0xDEAD);
    let _ = d.write(&mut [], 0x1000_1830, 4, 0xBEEF);
    assert_eq!(d.timers, before);
    assert_eq!((d.timers.t[2].hold, d.timers.t[3].hold), (0, 0));
    assert_eq!(decode(0x1000_1030), None);
    assert_eq!(decode(0x1000_1830), None);
}

#[test]
fn mmio_flag_write_one_clears_and_other_writes_keep() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_0820, 4); // T1 COMP
    wr(&mut d, 0x1000_0810, CUE | MODE_CMPE);
    d.sync_timers(8);
    assert_ne!(rd(&mut d, 0x1000_0810) & MODE_EQUF, 0);
    wr(&mut d, 0x1000_0810, CUE | MODE_CMPE | MODE_ZRET); // keeps EQUF
    assert_eq!(
        rd(&mut d, 0x1000_0810),
        CUE | MODE_CMPE | MODE_ZRET | MODE_EQUF
    );
    wr(&mut d, 0x1000_0810, CUE | MODE_CMPE | MODE_EQUF);
    assert_eq!(rd(&mut d, 0x1000_0810), CUE | MODE_CMPE);
}

#[test]
fn sync_timers_moves_causes_into_irq_causes() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_0820, 10); // T1 COMP
    wr(&mut d, 0x1000_0810, CUE | MODE_CMPE);
    wr(&mut d, 0x1000_1020, 3); // T2 COMP
    wr(&mut d, 0x1000_1010, CUE | MODE_CMPE);
    assert_eq!(d.timers.next, 6, "T2 first");
    d.sync_timers(19);
    assert_eq!(d.irq_causes, 1 << 11);
    assert_eq!(d.timers.irq, 0, "taken out of the timers");
    d.irq_causes = 0;
    d.sync_timers(20);
    assert_eq!(d.irq_causes, 1 << 10);
    assert_eq!(d.timers.irq, 0);
    assert_eq!(d.timers.next, u64::MAX);
    // The clock only moves forward.
    d.sync_timers(5);
    assert_eq!(d.clock, 20);
}

#[test]
fn mmio_access_syncs_and_collects_irqs() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_0020, 5); // T0 COMP
    wr(&mut d, 0x1000_0010, CUE | MODE_CMPE | MODE_ZRET);
    d.clock = 11; // tick 5 happened at clock 10
    assert_eq!(rd(&mut d, 0x1000_0000), 0, "ZRET reset at the compare");
    assert_eq!(d.irq_causes, 1 << 9);
    assert_eq!(d.timers.irq, 0);
}

#[test]
fn mmio_byte_read_sees_count_byte() {
    let mut d = Devices::default();
    wr(&mut d, 0x1000_0000, 0xA1B2);
    assert_eq!(d.read(&mut [], 0x1000_0000, 1), Some(0xB2));
    assert_eq!(d.read(&mut [], 0x1000_0001, 1), Some(0xA1));
}

// ------------------------------------------------------------ end to end

mod guest {
    use pc_port_arch_mips::isa::{encode, AluImm, Mem, Op};
    use pc_port_core::Loader;
    use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
    use pc_port_platform_ps2::Elf32Loader;
    use pc_port_runtime_ps2::hle::SYS_EXIT;
    use pc_port_runtime_ps2::intc::*;
    use pc_port_runtime_ps2::threads::*;
    use pc_port_runtime_ps2::timers::*;
    use pc_port_runtime_ps2::{Machine, Outcome, TRAP_DEADLOCK};

    const CODE: u32 = 0x0010_0000;
    const WORKER: u32 = CODE + 0x1000;
    const DATA: u32 = 0x0020_0000;
    const V1: u8 = 3;
    const A0: u8 = 4;
    const A1: u8 = 5;
    const T0: u8 = 8;
    const T1: u8 = 9;
    const T2: u8 = 10;
    const RA: u8 = 31;
    const NOP: Op = Op::Shift {
        op: pc_port_arch_mips::isa::Shift::Sll,
        rd: 0,
        rt: 0,
        sa: 0,
    };

    #[derive(Default)]
    struct Asm(Vec<Op>);

    impl Asm {
        fn li(&mut self, rt: u8, v: u32) -> &mut Self {
            self.0.push(Op::Lui {
                rt,
                imm: (v >> 16) as u16,
            });
            self.0.push(Op::AluImm {
                op: AluImm::Ori,
                rt,
                rs: rt,
                imm: v as u16,
            });
            self
        }
        fn sys(&mut self, num: i32) -> &mut Self {
            self.li(V1, num as u32);
            self.0.push(Op::Syscall { code: 0 });
            self
        }
        /// `*(u32*)addr = v` (clobbers t1, t2).
        fn store(&mut self, addr: u32, v: u32) -> &mut Self {
            self.li(T1, addr).li(T2, v);
            self.0.push(Op::Mem {
                op: Mem::Sw,
                rt: T2,
                base: T1,
                imm: 0,
            });
            self
        }
        /// `rt = *(u32*)(DATA + off)` (clobbers at).
        fn load(&mut self, rt: u8, off: u32) -> &mut Self {
            self.li(1, DATA);
            self.0.push(Op::Mem {
                op: Mem::Lw,
                rt,
                base: 1,
                imm: off as i16,
            });
            self
        }
        fn save(&mut self, rt: u8, off: u32) -> &mut Self {
            self.li(1, DATA);
            self.0.push(Op::Mem {
                op: Mem::Sw,
                rt,
                base: 1,
                imm: off as i16,
            });
            self
        }
    }

    fn machine(main: &Asm, worker: &Asm) -> Machine {
        let mut ops = main.0.clone();
        assert!(ops.len() * 4 <= (WORKER - CODE) as usize);
        ops.resize(((WORKER - CODE) / 4) as usize, NOP);
        ops.extend(worker.0.iter().copied());
        let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
        let mut data = vec![0u8; 0x1000];
        data[4..8].copy_from_slice(&1u32.to_le_bytes()); // sema max_count
        let elf = build_elf32(
            CODE,
            &[(CODE, &code, PF_R | PF_X), (DATA, &data, PF_R | PF_W)],
            &[],
        );
        Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
    }

    /// Handler: acknowledges Timer 1's compare flag (writes EQUF), bumps the
    /// counter at DATA+0x108, `iSignalSema(sema at DATA+0x100)`.
    fn handler(mode_ack: u32) -> Asm {
        let mut h = Asm::default();
        h.store(0x1000_0810, mode_ack).load(T0, 0x108);
        h.0.push(Op::AluImm {
            op: AluImm::Addiu,
            rt: T0,
            rs: T0,
            imm: 1,
        });
        h.save(T0, 0x108)
            .load(A0, 0x100)
            .sys(SYS_I_SIGNAL_SEMA)
            .0
            .extend([Op::Jr { rs: RA }, NOP]);
        h
    }

    /// Main: create a semaphore, register + enable an INTC handler for
    /// cause 10 (Timer 1), program Timer 1 (COMP 1000 BUSCLK ticks, ZRET,
    /// CMPE, CUE) through kseg1, and wait `waits` times for the handler's
    /// signal. Exit status = number of handler runs.
    fn program(waits: u32) -> Machine {
        let t1_mode = MODE_CUE | MODE_CMPE | MODE_ZRET;
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .save(V1 - 1, 0x100) // v0 = sema id
            .li(A0, INTC_TIM0 + 1)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_TIM0 + 1)
            .sys(SYS_ENABLE_INTC)
            .store(0xB000_0820, 1000) // T1 COMP (kseg1)
            .store(0xB000_0810, t1_mode);
        for _ in 0..waits {
            main.load(A0, 0x100).sys(SYS_WAIT_SEMA);
        }
        main.load(A0, 0x108).sys(SYS_EXIT);
        machine(&main, &handler(t1_mode | MODE_EQUF))
    }

    /// The guest sleeps on a semaphore that only the Timer 1 compare
    /// interrupt signals; the idle skip jumps straight to the timer's next
    /// event, so no instructions are burnt and no VSync happens.
    #[test]
    fn timer_compare_interrupt_wakes_a_waiting_thread() {
        let mut m = program(3);
        let r = m.run_interp(100_000);
        assert_eq!(r.outcome, Outcome::Exited(3), "{r:?}");
        assert_eq!(r.vblanks, 0, "3 x 2000 instructions < one field");
        assert!(r.steps < 1_000, "wait must be skipped: {}", r.steps);
        assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    }

    /// The handler acknowledges the flag, so the interrupt repeats with
    /// period COMP (1000 BUSCLK ticks = 2000 instructions): 40 waits take
    /// 80_000 instructions of guest time, i.e. well under 20 fields.
    #[test]
    fn timer_interrupt_repeats_once_acknowledged() {
        let mut m = program(40);
        let r = m.run_interp(100_000);
        assert_eq!(r.outcome, Outcome::Exited(40), "{r:?}");
        assert_eq!(r.vblanks, 0, "80_000 instructions of guest time");
        assert!(r.steps < 5_000, "{}", r.steps);
    }

    /// Without CMPE the flag is set but no interrupt: the wait deadlocks.
    #[test]
    fn disabled_compare_enable_deadlocks() {
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .save(V1 - 1, 0x100)
            .li(A0, INTC_TIM0 + 1)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_TIM0 + 1)
            .sys(SYS_ENABLE_INTC)
            .store(0x1000_0820, 1000)
            .store(0x1000_0810, MODE_CUE | MODE_ZRET) // no CMPE
            .load(A0, 0x100)
            .sys(SYS_WAIT_SEMA)
            .sys(SYS_EXIT);
        let mut m = machine(&main, &handler(MODE_CUE));
        let r = m.run_interp(100_000);
        assert!(
            matches!(
                r.outcome,
                Outcome::Trap {
                    code: TRAP_DEADLOCK,
                    ..
                }
            ),
            "{r:?}"
        );
    }

    /// A busy-waiting guest sees a timer advance: it polls T2 COUNT
    /// (BUSCLK/16 -> one tick per 32 instructions) until it reaches 5 and
    /// exits with the value.
    #[test]
    fn guest_polls_timer_count() {
        let mut main = Asm::default();
        main.store(0x1000_1010, MODE_CUE | 1).li(T0, 0x1000_1000);
        let top = main.0.len() as i16;
        main.0.extend([
            Op::Mem {
                op: Mem::Lw,
                rt: A0,
                base: T0,
                imm: 0,
            },
            Op::AluImm {
                op: AluImm::Sltiu,
                rt: T1,
                rs: A0,
                imm: 5,
            },
        ]);
        let here = main.0.len() as i16;
        main.0.extend([
            Op::Br2 {
                op: pc_port_arch_mips::isa::Br2::Bne,
                rs: T1,
                rt: 0,
                off: top - here - 1,
            },
            NOP,
        ]);
        main.sys(SYS_EXIT);
        let mut m = machine(&main, &Asm::default());
        let r = m.run_interp(10_000);
        assert_eq!(r.outcome, Outcome::Exited(5), "{r:?}");
        // 5 ticks = 160 instructions of guest time; the loop is 4 per pass.
        assert!(r.steps >= 160 && r.steps < 260, "{}", r.steps);
    }
}
