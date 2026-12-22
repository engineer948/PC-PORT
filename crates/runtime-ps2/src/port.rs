// SPDX-License-Identifier: GPL-3.0-or-later
//! The Rust side of a native port (hybrid runtime part 3, DECISIONS D25).
//!
//! A native port is generated C (lifted functions + dispatcher `main`) linked
//! with the `port-rt` static library, which wraps [`PortRt`] in a C ABI. The
//! port's guest RAM is owned here ([`PortRt::ram_ptr`]) so the interpreter
//! and the lifted code share it without copying; registers are exchanged as a
//! `u64` array in register-file order on every switch.
//!
//! [`PortRt::interp`] is the **interpreter fallback**: it steps the reference
//! interpreter (same loop and HLE as [`crate::Machine::run_interp`]) until
//! the pc is the entry of a lifted function again. Every pc where the
//! fallback starts is logged once on stderr, as input for recompilation.

use crate::{hle, interp_loop, LoopEnd, Machine, Outcome};
use pc_port_arch_mips::interp::Bus;
use pc_port_core::{CodeImage, Segment};
use pc_port_ir::GuestState;
use std::collections::BTreeSet;
use std::io::Write as _;

/// Maximum distinct fallback pcs logged per run.
pub const MAX_FALLBACK_LOG: usize = 256;

/// What the dispatcher does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortAction {
    /// Continue in native code at the current pc.
    Native,
    /// The program called `Exit(status)`.
    Exit(i32),
    /// A trap the runtime cannot continue from.
    Trap { code: u32, pc: u32 },
}

pub struct PortRt {
    m: Machine,
    hs: hle::HleState,
    fallback_seen: BTreeSet<u32>,
    /// `<exe stem>.fallback.txt` next to the port (input for the next build).
    fallback_log: Option<std::path::PathBuf>,
    /// How the run ended, once it has.
    end: Option<Outcome>,
}

fn write_stdout(b: &[u8]) {
    // Errors (closed pipe, console encoding) are ignored: guest output is
    // best-effort and must never abort the port.
    let _ = std::io::stdout().lock().write_all(b);
}

impl PortRt {
    /// `segments`: the guest segments embedded in the port; loaded into RAM.
    pub fn new(segments: Vec<Segment>, entry: u32) -> Self {
        let image = CodeImage {
            arch: pc_port_arch_mips::ARCH_NAME.into(),
            format: "port".into(),
            entry: entry as u64,
            segments,
            symbols: Vec::new(),
            strings: Vec::new(),
        };
        let m = Machine::new(image).expect("MIPS image whose segments fit into RAM");
        PortRt {
            m,
            hs: hle::HleState::default(),
            end: None,
            fallback_seen: BTreeSet::new(),
            fallback_log: std::env::current_exe().ok().and_then(|e| {
                let stem = e.file_stem()?.to_string_lossy().into_owned();
                Some(e.with_file_name(crate::native::fallback_log_name(&stem)))
            }),
        }
    }

    /// Guest RAM (`RAM_SIZE` bytes). Stable for the lifetime of `self`.
    pub fn ram_ptr(&mut self) -> *mut u8 {
        self.m.state.mem.as_mut_ptr()
    }

    pub fn state(&self) -> &GuestState {
        &self.m.state
    }

    /// Copies registers in register-file order (values are masked to their
    /// type) and takes over the native code's instruction clock (D83).
    pub fn set_regs(&mut self, regs: &[u64]) {
        // `state` still holds the clock the C side last got back.
        let before = self.m.state.reg(pc_port_arch_mips::CLK);
        for (i, &v) in regs.iter().enumerate().take(self.m.rf.len()) {
            self.m
                .state
                .set_reg(&self.m.rf, pc_port_ir::RegId(i as u32), v);
        }
        let clk = self.m.state.reg(pc_port_arch_mips::CLK);
        self.hs.intc.clock = self.hs.intc.clock.max(clk);
        // Instructions native code retired since then (D95).
        crate::perf::count(&mut self.m.state, clk.saturating_sub(before));
    }

    /// Instruction count at which native code must call the runtime again:
    /// 0 while a DMA-end interrupt is pending, else the next event.
    pub fn clk_limit(&self) -> u64 {
        if self.hs.devices.dma_irq != 0 {
            0
        } else {
            crate::next_event(&self.hs)
        }
    }

    /// Writes the authoritative clock and limit into the register file.
    fn sync_out(&mut self) {
        let (clk, limit) = (self.hs.intc.clock, self.clk_limit());
        let rf = &self.m.rf;
        self.m.state.set_reg(rf, pc_port_arch_mips::CLK, clk);
        self.m
            .state
            .set_reg(rf, pc_port_arch_mips::CLK_LIMIT, limit);
    }

    /// Records the end of the run, writes `$PCPORT_REPORT` and syncs the clock.
    fn conclude(&mut self, a: PortAction) -> PortAction {
        self.sync_out();
        let end = match a {
            PortAction::Native => return a,
            PortAction::Exit(s) => Outcome::Exited(s),
            PortAction::Trap { code, pc } => Outcome::Trap { code, pc },
        };
        self.end = Some(end);
        if let Some(path) = std::env::var_os("PCPORT_REPORT") {
            let _ = std::fs::write(path, crate::report_lines(&self.report()));
        }
        a
    }

    /// Report of the run so far (guest output went straight to stdout, so
    /// `stdout` is empty); `steps` = the instruction clock.
    pub fn report(&self) -> crate::RunReport {
        crate::make_report(&self.hs, self.end, self.hs.intc.clock, Vec::new())
    }

    fn map_outcome(&self, r: Result<u64, Outcome>) -> PortAction {
        match r {
            Ok(_) => PortAction::Native,
            Err(Outcome::Exited(s)) => PortAction::Exit(s),
            Err(Outcome::Trap { code, pc }) => PortAction::Trap { code, pc },
            Err(Outcome::StepLimit) => unreachable!("handlers have their own budget"),
        }
    }

    /// Moves interrupt causes raised by a device access into the INTC (the
    /// handlers run later, in [`PortRt::service`]: registers live in C).
    fn collect_device_irqs(&mut self) {
        let ev = std::mem::take(&mut self.hs.devices.gs_irq);
        if ev != 0 {
            self.hs.intc.gs_event(ev);
        }
        let causes = std::mem::take(&mut self.hs.devices.irq_causes);
        for c in (0..32).filter(|c| causes & 1 << c != 0) {
            self.hs.intc.raise(c);
        }
    }

    /// Device read of native code at instruction count `clk` (steps completed
    /// before the access). `None` = not a device address, use RAM.
    pub fn bus_read(&mut self, addr: u32, n: u32, clk: u64) -> Option<u64> {
        // interp_loop counts the current instruction before the step.
        self.hs.intc.clock = self.hs.intc.clock.max(clk + 1);
        self.hs.devices.clock = self.hs.intc.clock;
        let v = Bus::read(&mut self.hs.devices, &mut self.m.state.mem, addr, n);
        self.collect_device_irqs();
        v
    }

    /// Device write; `false` = not a device address, use RAM. See [`PortRt::bus_read`].
    pub fn bus_write(&mut self, addr: u32, n: u32, v: u64, clk: u64) -> bool {
        self.hs.intc.clock = self.hs.intc.clock.max(clk + 1);
        self.hs.devices.clock = self.hs.intc.clock;
        let claimed = Bus::write(&mut self.hs.devices, &mut self.m.state.mem, addr, n, v);
        self.collect_device_irqs();
        claimed
    }

    /// Runtime service call (D83): interrupts, DMA-end handlers and thread
    /// switches that became due while native code ran.
    pub fn service(&mut self) -> PortAction {
        self.hs.devices.clock = self.hs.intc.clock;
        let mut stdout = write_stdout;
        let image = &self.m.image;
        let (mm, rf) = (&self.m.mm, &self.m.rf);
        let (st, hs) = (&mut self.m.state, &mut self.hs);
        let mut r = Ok(0);
        if hs.devices.dma_irq != 0 {
            r = crate::dma_end_interrupts(image, mm, rf, st, hs, &mut stdout)
                .and_then(|n| Ok(n + crate::schedule(image, mm, rf, st, hs, &mut stdout)?));
        }
        if r.is_ok() && hs.intc.clock >= crate::next_event(hs) {
            r = crate::service_interrupts(image, mm, rf, st, hs, &mut stdout)
                .and_then(|n| Ok(n + crate::schedule(image, mm, rf, st, hs, &mut stdout)?));
        }
        if r.is_ok() && !hs.iop.pending.is_empty() {
            r = crate::deliver_iop_packets(image, mm, rf, st, hs, &mut stdout)
                .and_then(|n| Ok(n + crate::schedule(image, mm, rf, st, hs, &mut stdout)?));
        }
        let a = self.map_outcome(r);
        self.conclude(a)
    }

    pub fn regs(&self) -> &[u64] {
        &self.m.state.regs
    }

    /// Handles a `SYSCALL` trap returned by lifted code.
    pub fn syscall(&mut self) -> PortAction {
        // Lifted code does not count the trapping SYSCALL; interp_loop does.
        crate::perf::count(&mut self.m.state, 1);
        self.hs.intc.clock += 1;
        self.hs.devices.clock = self.hs.intc.clock;
        let r = crate::syscall(
            &self.m.image,
            &self.m.mm,
            &self.m.rf,
            &mut self.m.state,
            &mut self.hs,
            &mut write_stdout,
        );
        let a = match r {
            Err(o) => self.map_outcome(Err(o)),
            Ok((hle::Action::Exit(s), _)) => PortAction::Exit(s),
            Ok((hle::Action::Continue { new_unimplemented }, _)) => {
                if let Some(num) = new_unimplemented {
                    let pc = self.hs.unimplemented.last().map_or(0, |u| u.first_pc);
                    eprintln!("[pc-port] unimplemented syscall {num} at pc {pc:#010x}");
                }
                let mut out = write_stdout;
                let (image, mm, rf) = (&self.m.image, &self.m.mm, &self.m.rf);
                let (st, hs) = (&mut self.m.state, &mut self.hs);
                // Thread switch (D43; idles to the next event while every
                // thread waits, D44): the C dispatcher reloads all registers
                // and looks the new pc up.
                let r = crate::deliver_iop_packets(image, mm, rf, st, hs, &mut out)
                    .and_then(|n| Ok(n + crate::schedule(image, mm, rf, st, hs, &mut out)?));
                self.map_outcome(r)
            }
        };
        self.conclude(a)
    }

    /// Interpreter fallback: runs until the pc is a lifted entry (`ds = 0`),
    /// exit, or a fatal trap.
    pub fn interp(&mut self, is_entry: &mut dyn FnMut(u32) -> bool) -> PortAction {
        let pc = self.m.state.reg(pc_port_arch_mips::PC) as u32;
        if self.fallback_seen.len() < MAX_FALLBACK_LOG && self.fallback_seen.insert(pc) {
            eprintln!("[pc-port] interpreter fallback at pc {pc:#010x}");
            self.log_fallback(pc);
        }
        let unimpl_before = self.hs.unimplemented.len();
        let (end, _) = interp_loop(
            &self.m.image,
            &self.m.mm,
            &self.m.rf,
            &mut self.m.state,
            &mut self.hs,
            &mut write_stdout,
            u64::MAX,
            &mut |st| {
                st.reg(pc_port_arch_mips::DS) == 0 && is_entry(st.reg(pc_port_arch_mips::PC) as u32)
            },
        );
        for u in &self.hs.unimplemented[unimpl_before..] {
            eprintln!(
                "[pc-port] unimplemented syscall {} at pc {:#010x}",
                u.num, u.first_pc
            );
        }
        let a = match end {
            LoopEnd::Stopped => PortAction::Native,
            LoopEnd::Done(Outcome::Exited(s)) => PortAction::Exit(s),
            LoopEnd::Done(Outcome::Trap { code, pc }) => PortAction::Trap { code, pc },
            LoopEnd::Done(Outcome::StepLimit) => unreachable!("u64::MAX steps"),
        };
        self.conclude(a)
    }

    /// Appends `pc` to the fallback log unless it is already listed (the
    /// log accumulates across runs). Errors are ignored: logging must never
    /// stop the port.
    fn log_fallback(&self, pc: u32) {
        let Some(path) = &self.fallback_log else {
            return;
        };
        let known = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| crate::native::parse_entry_list(&t).ok())
            .unwrap_or_default();
        if known.contains(&(pc as u64)) {
            return;
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{pc:#010x}");
        }
    }

    /// Flushes guest output (call before the port exits).
    pub fn flush() {
        let _ = std::io::stdout().lock().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_arch_mips::{CLK, PCCR, PCR0};

    /// A port's native code only advances `clk`; the performance counters
    /// (D95) get the difference when the registers come back.
    #[test]
    fn set_regs_counts_native_instructions() {
        let mut rt = PortRt::new(Vec::new(), 0x10_0000);
        let mut regs = rt.regs().to_vec();
        regs[PCCR.0 as usize] = 0x8000_0000 | 0x1E | 1 << 5;
        regs[CLK.0 as usize] = 100;
        rt.set_regs(&regs);
        let before = rt.state().reg(PCR0);
        let mut regs = rt.regs().to_vec();
        regs[CLK.0 as usize] = 107;
        rt.set_regs(&regs);
        assert_eq!(rt.state().reg(PCR0) - before, 7);
    }
}
