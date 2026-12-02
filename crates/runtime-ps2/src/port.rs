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

    /// Copies registers in register-file order (values are masked to their type).
    pub fn set_regs(&mut self, regs: &[u64]) {
        for (i, &v) in regs.iter().enumerate().take(self.m.rf.len()) {
            self.m
                .state
                .set_reg(&self.m.rf, pc_port_ir::RegId(i as u32), v);
        }
    }

    pub fn regs(&self) -> &[u64] {
        &self.m.state.regs
    }

    /// Handles a `SYSCALL` trap returned by lifted code.
    pub fn syscall(&mut self) -> PortAction {
        let mask = self.m.mm.mask();
        match hle::syscall(
            &mut self.m.state,
            &self.m.rf,
            mask,
            &mut self.hs,
            &mut write_stdout,
        ) {
            hle::Action::Exit(s) => PortAction::Exit(s),
            hle::Action::Continue { new_unimplemented } => {
                if let Some(num) = new_unimplemented {
                    let pc = self.hs.unimplemented.last().map_or(0, |u| u.first_pc);
                    eprintln!("[pc-port] unimplemented syscall {num} at pc {pc:#010x}");
                }
                match crate::deliver_iop_packets(
                    &self.m.image,
                    &self.m.mm,
                    &self.m.rf,
                    &mut self.m.state,
                    &mut self.hs,
                    &mut write_stdout,
                ) {
                    // Thread switch (D43): the C dispatcher reloads all
                    // registers and looks the new pc up.
                    Ok(_) => match self.hs.threads.dispatch(&mut self.m.state) {
                        Ok(()) => PortAction::Native,
                        Err(_) => PortAction::Trap {
                            code: crate::TRAP_DEADLOCK,
                            pc: self.m.state.reg(pc_port_arch_mips::PC) as u32,
                        },
                    },
                    Err(Outcome::Exited(s)) => PortAction::Exit(s),
                    Err(Outcome::Trap { code, pc }) => PortAction::Trap { code, pc },
                    Err(Outcome::StepLimit) => unreachable!("handlers have their own budget"),
                }
            }
        }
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
        match end {
            LoopEnd::Stopped => PortAction::Native,
            LoopEnd::Done(Outcome::Exited(s)) => PortAction::Exit(s),
            LoopEnd::Done(Outcome::Trap { code, pc }) => PortAction::Trap { code, pc },
            LoopEnd::Done(Outcome::StepLimit) => unreachable!("u64::MAX steps"),
        }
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
