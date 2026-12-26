// SPDX-License-Identifier: GPL-3.0-or-later
//! Lifted code inside a normal [`crate::Session`] run (DECISIONS D84).
//!
//! A [`NativeCode`] (in practice the shared library of
//! [`crate::nativelib`]) runs lifted functions on the session's registers and
//! RAM; this module alternates between it, the HLE and the interpreter with
//! the same rules as [`crate::interp_loop`]:
//!
//! * events due at the current clock are serviced before native code runs
//!   (the interpreter services them between two instructions);
//! * native code gets `clk = intc.clock` and `clk_limit = min(next event,
//!   end of the chunk)` and stops at the next function or loop exit past it
//!   (D83), or at a SYSCALL, an unlifted pc or a trap;
//! * a SYSCALL counts as one step and is handled like in `interp_loop`;
//! * an unlifted pc runs in the interpreter until the pc is a lifted entry.

use crate::{hle, interp_loop, next_event, schedule, LoopEnd, Outcome};
use pc_port_arch_mips::interp::Bus;
use pc_port_arch_mips::{CLK, CLK_LIMIT, DS, PC};
use pc_port_core::CodeImage;
use pc_port_ir::{GuestState, MemModel, RegFile};

/// Why lifted code handed control back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeStop {
    /// `clk >= clk_limit` at a function exit or loop exit.
    Service,
    /// A `SYSCALL` at `pc` (not executed yet, not counted in `clk`).
    Syscall,
    /// `pc` is not a lifted entry (or `ds = 1`): the interpreter continues.
    NeedInterp,
    /// Any other trap at `pc` (code).
    Trap(u32),
}

/// Device bus seen by lifted code (D83 contract).
pub trait NativeHost {
    /// A device read at instruction count `clk` (steps completed before
    /// the access); `None` = not a device, use RAM. Always sets `limit`.
    fn bus_read(
        &mut self,
        mem: &mut [u8],
        addr: u32,
        n: u32,
        clk: u64,
        limit: &mut u64,
    ) -> Option<u64>;
    /// A device write; `false` = not a device, use RAM. Always sets `limit`.
    fn bus_write(
        &mut self,
        mem: &mut [u8],
        addr: u32,
        n: u32,
        v: u64,
        clk: u64,
        limit: &mut u64,
    ) -> bool;
}

/// Lifted code for one ELF.
pub trait NativeCode {
    /// `pc` starts a lifted function.
    fn is_entry(&self, pc: u32) -> bool;
    /// Runs from `regs` (register-file order; `pc` is an entry, `ds = 0`)
    /// until it stops. Registers are updated in place; `mem` is guest RAM.
    fn run(&mut self, regs: &mut [u64], mem: &mut [u8], host: &mut dyn NativeHost) -> NativeStop;
}

/// The host side of a native run: the session's devices and INTC.
struct Host<'a> {
    hs: &'a mut hle::HleState,
    /// `clk_limit` never goes past the end of the current chunk.
    chunk_end: u64,
}

impl Host<'_> {
    fn limit(&self) -> u64 {
        limit(self.hs, self.chunk_end)
    }
    /// The access belongs to the instruction after `clk` completed steps
    /// (`interp_loop` counts an instruction before executing it).
    fn at(&mut self, clk: u64) {
        let hs = &mut *self.hs;
        hs.intc.clock = hs.intc.clock.max(clk + 1);
        hs.devices.clock = hs.intc.clock;
    }
    /// Interrupt causes raised by the access go to the INTC; their handlers
    /// run at the next service (registers live in native code).
    fn collect(&mut self) {
        let hs = &mut *self.hs;
        let ev = std::mem::take(&mut hs.devices.gs_irq);
        if ev != 0 {
            hs.intc.gs_event(ev);
        }
        let causes = std::mem::take(&mut hs.devices.irq_causes);
        for c in (0..32).filter(|c| causes & 1 << c != 0) {
            hs.intc.raise(c);
        }
    }
}

fn limit(hs: &hle::HleState, chunk_end: u64) -> u64 {
    if hs.devices.dma_irq != 0 || hs.irq_deferred {
        0
    } else {
        next_event(hs).min(chunk_end)
    }
}

impl NativeHost for Host<'_> {
    fn bus_read(
        &mut self,
        mem: &mut [u8],
        addr: u32,
        n: u32,
        clk: u64,
        limit: &mut u64,
    ) -> Option<u64> {
        self.at(clk);
        if let Some(p) = self.hs.devices.profile.as_mut() {
            p.native_stats.bus_reads += 1;
        }
        let v = Bus::read(&mut self.hs.devices, mem, addr, n);
        self.collect();
        *limit = self.limit();
        v
    }
    fn bus_write(
        &mut self,
        mem: &mut [u8],
        addr: u32,
        n: u32,
        v: u64,
        clk: u64,
        limit: &mut u64,
    ) -> bool {
        self.at(clk);
        if let Some(p) = self.hs.devices.profile.as_mut() {
            p.native_stats.bus_writes += 1;
        }
        let claimed = Bus::write(&mut self.hs.devices, mem, addr, n, v);
        self.collect();
        *limit = self.limit();
        claimed
    }
}

/// Services everything due at the current clock: DMA-end handlers, then
/// interrupts (with the thread switch). Returns handler instructions.
fn service_due(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    hs.devices.clock = hs.intc.clock;
    if hs.irq_deferred || hs.devices.dma_irq != 0 || hs.intc.clock >= next_event(hs) {
        return crate::service_enabled(image, mm, rf, st, hs, out);
    }
    Ok(0)
}

/// [`crate::interp_loop`] with lifted code: runs at most about `max_steps`
/// instructions. Same return values.
#[allow(clippy::too_many_arguments)]
pub fn native_loop(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    native: &mut dyn NativeCode,
    out: &mut dyn FnMut(&[u8]),
    max_steps: u64,
) -> (LoopEnd, u64) {
    let count = pc_port_arch_mips::cop0(pc_port_arch_mips::COP0_COUNT);
    let mut steps: u64 = 0;
    while steps < max_steps {
        let pc = st.reg(PC) as u32;
        if st.reg(DS) != 0 || !native.is_entry(pc) {
            // Interpreter until a lifted entry (it checks events itself).
            let from = pc;
            let in_delay_slot = st.reg(DS) != 0;
            let (end, n) = interp_loop(image, mm, rf, st, hs, out, max_steps - steps, &mut |s| {
                s.reg(DS) == 0 && native.is_entry(s.reg(PC) as u32)
            });
            steps += n;
            if let Some(p) = hs.devices.profile.as_mut() {
                p.native_stats.interp(from, n);
            }
            if !in_delay_slot {
                let len = hs.native_fallbacks.len();
                match hs.native_fallbacks.get_mut(&from) {
                    Some(v) => *v += n,
                    None if len < crate::native::MAX_KNOWN_ENTRIES => {
                        hs.native_fallbacks.insert(from, n);
                    }
                    None => {}
                }
            }
            match end {
                LoopEnd::Stopped => continue,
                LoopEnd::Done(o) => return (LoopEnd::Done(o), steps),
            }
        }
        // Events due now run first, as between two interpreted steps.
        if hs.devices.dma_irq != 0 || hs.intc.clock >= next_event(hs) {
            match service_due(image, mm, rf, st, hs, out) {
                Ok(n) => steps += n,
                Err(o) => return (LoopEnd::Done(o), steps),
            }
            // With interrupts disabled the service only held the handlers
            // back (DMA-end bit still set): run guest code now, or nothing
            // would ever reach the EI (D126).
            if crate::interrupts_enabled(st) {
                continue;
            }
        }
        let start = hs.intc.clock;
        let chunk_end = start + (max_steps - steps);
        st.regs[CLK.0 as usize] = start;
        st.regs[CLK_LIMIT.0 as usize] = limit(hs, chunk_end);
        st.regs[count.0 as usize] = start & 0xFFFF_FFFF;
        let prof = hs.devices.prof_in(crate::profile::Cat::Native);
        let stop = {
            let mut host = Host { hs, chunk_end };
            let GuestState { regs, mem } = st;
            native.run(regs, mem, &mut host)
        };
        hs.devices.prof_out(prof);
        let clk = st.reg(CLK);
        // Lifted code never changes PCCR or touches the counters (such
        // functions are not lifted, D95), so one add per chunk is exact.
        crate::perf::count(st, clk.saturating_sub(start));
        if let Some(p) = hs.devices.profile.as_mut() {
            let ns = &mut p.native_stats;
            ns.runs += 1;
            ns.native_insns += clk.saturating_sub(start);
            match stop {
                NativeStop::Service => ns.stop_service += 1,
                NativeStop::Syscall => ns.stop_syscall += 1,
                NativeStop::NeedInterp => ns.stop_need_interp += 1,
                NativeStop::Trap(_) => {}
            }
        }
        hs.intc.clock = hs.intc.clock.max(clk);
        hs.devices.clock = hs.intc.clock;
        steps += clk.saturating_sub(start);
        match stop {
            NativeStop::Service | NativeStop::NeedInterp => {}
            NativeStop::Trap(code) => {
                let pc = st.reg(PC) as u32;
                return (LoopEnd::Done(Outcome::Trap { code, pc }), steps);
            }
            NativeStop::Syscall => {
                // Counted like interp_loop counts the SYSCALL step.
                steps += 1;
                hs.intc.clock += 1;
                hs.devices.clock = hs.intc.clock;
                st.regs[count.0 as usize] = hs.intc.clock & 0xFFFF_FFFF;
                crate::perf::count(st, 1);
                match crate::syscall(image, mm, rf, st, hs, out) {
                    Ok((hle::Action::Exit(s), _)) => {
                        return (LoopEnd::Done(Outcome::Exited(s)), steps)
                    }
                    Ok((_, n)) => steps += n,
                    Err(o) => return (LoopEnd::Done(o), steps),
                }
                match crate::deliver_if_enabled(image, mm, rf, st, hs, out)
                    .and_then(|n| Ok(n + schedule(image, mm, rf, st, hs, out)?))
                {
                    Ok(n) => steps += n,
                    Err(o) => return (LoopEnd::Done(o), steps),
                }
            }
        }
    }
    (LoopEnd::Done(Outcome::StepLimit), steps)
}
