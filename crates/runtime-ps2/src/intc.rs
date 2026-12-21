// SPDX-License-Identifier: GPL-3.0-or-later
//! EE interrupt controller HLE and a deterministic VSync clock (D44).
//!
//! Facts from ps2sdk's public headers (AFL-2.0, facts only): syscall numbers
//! (`syscallnr.h`), INTC cause numbers and handler signatures (`kernel.h`).
//!
//! Time is the number of guest instructions executed (`clock`); one frame is
//! [`VSYNC_INTERVAL`] instructions (EE clock / NTSC field rate). No host time
//! is used, so runs stay reproducible. Interrupt handlers run as nested guest
//! calls between instructions of the interpreter loop (`crate::interp_loop`).

use pc_port_arch_mips::gpr;
use pc_port_ir::{GuestState, RegFile};

pub const SYS_ADD_INTC_HANDLER: i32 = 0x10;
pub const SYS_REMOVE_INTC_HANDLER: i32 = 0x11;
pub const SYS_ENABLE_INTC: i32 = 0x14;
pub const SYS_DISABLE_INTC: i32 = 0x15;
pub const SYS_I_ENABLE_INTC: i32 = -0x1a;
pub const SYS_I_DISABLE_INTC: i32 = -0x1b;
pub const SYS_ENABLE_INTC_HANDLER: i32 = 0x5C;
pub const SYS_I_ENABLE_INTC_HANDLER: i32 = -0x5C;
pub const SYS_DISABLE_INTC_HANDLER: i32 = 0x5D;
pub const SYS_I_DISABLE_INTC_HANDLER: i32 = -0x5D;
pub const SYS_GS_GET_IMR: i32 = 0x70;
pub const SYS_I_GS_GET_IMR: i32 = -0x70;
pub const SYS_GS_PUT_IMR: i32 = 0x71;
pub const SYS_I_GS_PUT_IMR: i32 = -0x71;

pub const INTC_GS: u32 = 0;
pub const INTC_VBLANK_S: u32 = 2;
pub const INTC_VBLANK_E: u32 = 3;
/// VIF1 i-bit interrupt (D63, UNVERIFIED).
pub const INTC_VIF1: u32 = 5;
const MAX_CAUSE: u32 = 15;

/// Instructions per field: 294.912 MHz / 59.94 Hz (one instruction is
/// counted as one cycle).
pub const VSYNC_INTERVAL: u64 = 4_920_000;
/// VBLANK_E follows VBLANK_S after about 22 of 262 lines.
pub const VBLANK_E_OFFSET: u64 = VSYNC_INTERVAL * 22 / 262;
/// GS IMR bit that masks the VSync interrupt on the GS cause (VSMSK).
pub const GS_IMR_VSMSK: u64 = 1 << 11;
/// GS IMR bits that mask the SIGNAL / FINISH interrupts (SIGMSK, FINISHMSK;
/// from memory, UNVERIFIED, D48).
pub const GS_IMR_SIGMSK: u64 = 1 << 8;
pub const GS_IMR_FINISHMSK: u64 = 1 << 9;
/// GS IMR after reset: everything masked (bits 8..=14).
pub const GS_IMR_RESET: u64 = 0x7F00;
const MAX_HANDLERS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handler {
    pub id: u32,
    pub cause: u32,
    pub addr: u32,
    pub arg: u32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intc {
    handlers: Vec<Handler>,
    next_id: u32,
    /// Bit n = cause n enabled (`_EnableIntc`).
    pub mask: u32,
    pub gs_imr: u64,
    /// Guest instructions executed so far (the machine's time base).
    pub clock: u64,
    next_start: u64,
    next_end: u64,
    /// VBLANK_S events so far.
    pub vblanks: u64,
    /// Causes raised outside the VSync clock (GS SIGNAL/FINISH), due now.
    pending: u32,
}

impl Default for Intc {
    fn default() -> Self {
        Intc {
            handlers: Vec::new(),
            next_id: 0,
            mask: 0,
            gs_imr: GS_IMR_RESET,
            clock: 0,
            next_start: VSYNC_INTERVAL,
            next_end: VSYNC_INTERVAL + VBLANK_E_OFFSET,
            vblanks: 0,
            pending: 0,
        }
    }
}

impl Intc {
    /// Clock value of the next interrupt event.
    pub fn next_event(&self) -> u64 {
        if self.pending != 0 {
            return self.clock;
        }
        self.next_start.min(self.next_end)
    }

    /// GS SIGNAL/FINISH events (CSR bits 0/1): raise the GS cause at the
    /// next poll unless GS IMR masks them (D48).
    pub fn gs_event(&mut self, csr_bits: u64) {
        let sig = csr_bits & 1 != 0 && self.gs_imr & GS_IMR_SIGMSK == 0;
        let fin = csr_bits & 2 != 0 && self.gs_imr & GS_IMR_FINISHMSK == 0;
        if sig || fin {
            self.pending |= 1 << INTC_GS;
        }
    }

    /// Queues cause `cause` (a device event such as the VIF1 i-bit, D63)
    /// for the next poll.
    pub fn raise(&mut self, cause: u32) {
        if cause <= MAX_CAUSE {
            self.pending |= 1 << cause;
        }
    }

    /// Idles until the next event (all threads wait).
    pub fn skip_to_next_event(&mut self) {
        self.clock = self.clock.max(self.next_event());
    }

    /// Causes raised at the current clock (empty if none is due). VBLANK_S
    /// also raises the GS cause when the GS VSync interrupt is not masked.
    pub fn poll(&mut self) -> Vec<u32> {
        let mut causes = Vec::new();
        let pending = std::mem::take(&mut self.pending);
        causes.extend((0..=MAX_CAUSE).filter(|c| pending & 1 << c != 0));
        // Missed fields (clock jumped past them) are skipped, not replayed.
        let skip = |next: &mut u64, clock: u64| {
            *next += VSYNC_INTERVAL * ((clock - *next) / VSYNC_INTERVAL + 1);
        };
        if self.clock >= self.next_start {
            skip(&mut self.next_start, self.clock);
            self.vblanks += 1;
            causes.push(INTC_VBLANK_S);
            if self.gs_imr & GS_IMR_VSMSK == 0 && !causes.contains(&INTC_GS) {
                causes.push(INTC_GS);
            }
        }
        if self.clock >= self.next_end {
            skip(&mut self.next_end, self.clock);
            causes.push(INTC_VBLANK_E);
        }
        causes
    }

    /// Enabled handlers of an enabled cause: (address, argument).
    pub fn handlers_for(&self, cause: u32) -> Vec<(u32, u32)> {
        if self.mask & (1 << cause) == 0 {
            return Vec::new();
        }
        self.handlers
            .iter()
            .filter(|h| h.cause == cause && h.enabled)
            .map(|h| (h.addr, h.arg))
            .collect()
    }

    /// Handles an interrupt-controller syscall (sets `v0`); `None` = not one.
    pub fn syscall(&mut self, num: i32, st: &mut GuestState, rf: &RegFile) -> Option<()> {
        let a = |n: u8| st.reg(gpr(4 + n)) as u32;
        let (a0, a1, a3) = (a(0), a(1), a(3));
        let bit = |c: u32| if c <= MAX_CAUSE { 1u32 << c } else { 0 };
        let v0: u64 = match num {
            // AddIntcHandler(cause, handler, next) and AddIntcHandler2(..., arg):
            // `next` (a2): 0 = front, -1 = back, a handler id = before it.
            SYS_ADD_INTC_HANDLER => {
                if a0 > MAX_CAUSE || self.handlers.len() >= MAX_HANDLERS {
                    u32::MAX as i32 as i64 as u64
                } else {
                    self.next_id += 1;
                    let next = st.reg(gpr(6)) as u32;
                    let at = crate::hle::insert_position(self.handlers.len(), next, |id| {
                        self.handlers.iter().position(|h| h.id == id)
                    });
                    self.handlers.insert(
                        at,
                        Handler {
                            id: self.next_id,
                            cause: a0,
                            addr: a1,
                            arg: a3,
                            enabled: true,
                        },
                    );
                    self.next_id as u64
                }
            }
            SYS_REMOVE_INTC_HANDLER => {
                self.handlers.retain(|h| !(h.cause == a0 && h.id == a1));
                0
            }
            // Returns 1 if the state changed, else 0.
            SYS_ENABLE_INTC | SYS_I_ENABLE_INTC => {
                let was = self.mask & bit(a0);
                self.mask |= bit(a0);
                (was == 0 && bit(a0) != 0) as u64
            }
            SYS_DISABLE_INTC | SYS_I_DISABLE_INTC => {
                let was = self.mask & bit(a0);
                self.mask &= !bit(a0);
                (was != 0) as u64
            }
            SYS_ENABLE_INTC_HANDLER
            | SYS_I_ENABLE_INTC_HANDLER
            | SYS_DISABLE_INTC_HANDLER
            | SYS_I_DISABLE_INTC_HANDLER => {
                let on = num.abs() == SYS_ENABLE_INTC_HANDLER;
                match self
                    .handlers
                    .iter_mut()
                    .find(|h| h.cause == a0 && h.id == a1)
                {
                    Some(h) => {
                        h.enabled = on;
                        0
                    }
                    None => u32::MAX as i32 as i64 as u64,
                }
            }
            SYS_GS_GET_IMR | SYS_I_GS_GET_IMR => self.gs_imr,
            SYS_GS_PUT_IMR | SYS_I_GS_PUT_IMR => {
                std::mem::replace(&mut self.gs_imr, st.reg(gpr(4)) & 0xFFFF)
            }
            _ => return None,
        };
        st.set_reg(rf, gpr(2), v0);
        Some(())
    }
}

/// Name of an interrupt-controller syscall (our own static strings).
pub fn name(num: i32) -> Option<&'static str> {
    Some(match num {
        SYS_ADD_INTC_HANDLER => "AddIntcHandler",
        SYS_REMOVE_INTC_HANDLER => "RemoveIntcHandler",
        SYS_ENABLE_INTC => "_EnableIntc",
        SYS_DISABLE_INTC => "_DisableIntc",
        SYS_I_ENABLE_INTC => "_iEnableIntc",
        SYS_I_DISABLE_INTC => "_iDisableIntc",
        SYS_ENABLE_INTC_HANDLER => "EnableIntcHandler",
        SYS_I_ENABLE_INTC_HANDLER => "iEnableIntcHandler",
        SYS_DISABLE_INTC_HANDLER => "DisableIntcHandler",
        SYS_I_DISABLE_INTC_HANDLER => "iDisableIntcHandler",
        SYS_GS_GET_IMR => "GsGetIMR",
        SYS_I_GS_GET_IMR => "iGsGetIMR",
        SYS_GS_PUT_IMR => "GsPutIMR",
        SYS_I_GS_PUT_IMR => "iGsPutIMR",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Device causes (VIF1 i-bit, D63) are due at once, reported once, in
    /// cause order; out-of-range causes are ignored.
    #[test]
    fn raised_device_causes_are_polled_once() {
        let mut i = Intc::default();
        i.raise(INTC_VIF1);
        i.raise(99);
        assert_eq!(i.next_event(), i.clock);
        i.gs_imr = 0;
        i.gs_event(1);
        assert_eq!(i.poll(), [INTC_GS, INTC_VIF1]);
        assert!(i.poll().is_empty());
        assert!(i.next_event() > i.clock);
    }

    #[test]
    fn vsync_schedule_is_deterministic() {
        let mut i = Intc::default();
        assert!(i.poll().is_empty());
        i.skip_to_next_event();
        assert_eq!(i.clock, VSYNC_INTERVAL);
        assert_eq!(i.poll(), [INTC_VBLANK_S]); // GS VSync masked after reset
        i.skip_to_next_event();
        assert_eq!(i.poll(), [INTC_VBLANK_E]);
        i.gs_imr &= !GS_IMR_VSMSK;
        i.clock += 10 * VSYNC_INTERVAL; // late: one event per poll, no burst
        assert_eq!(i.poll(), [INTC_VBLANK_S, INTC_GS, INTC_VBLANK_E]);
        assert!(i.poll().is_empty());
        assert_eq!(i.vblanks, 2);
        assert!(i.next_event() > i.clock);
    }

    /// GS SIGNAL/FINISH raise the GS cause at once, only when GS IMR lets
    /// them through, and only once per event (D48).
    #[test]
    fn gs_signal_and_finish_follow_the_imr() {
        let mut i = Intc::default();
        i.gs_event(1 | 2); // reset IMR masks both
        assert!(i.poll().is_empty());
        i.gs_imr &= !GS_IMR_FINISHMSK;
        i.gs_event(1); // SIGNAL still masked
        assert!(i.poll().is_empty());
        i.gs_event(2);
        assert_eq!(i.next_event(), i.clock); // due now
        assert_eq!(i.poll(), [INTC_GS]);
        assert!(i.poll().is_empty());
        assert!(i.next_event() > i.clock);
        // Together with VSync (VSMSK clear) the cause is reported once.
        i.gs_imr = 0;
        i.gs_event(1);
        i.clock = VSYNC_INTERVAL;
        assert_eq!(i.poll(), [INTC_GS, INTC_VBLANK_S]);
    }
}
