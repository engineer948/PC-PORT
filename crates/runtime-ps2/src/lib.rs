// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2-compatible hybrid runtime — skeleton (Phase 1, NEXT ORDER step 1).
//!
//! What exists now:
//! * [`Machine::new`] copies every segment of a loaded ELF ([`CodeImage`]) into
//!   32 MiB of guest RAM (addresses are masked like the EE's main-RAM mirrors)
//!   and sets up `pc`/`npc`/`sp`;
//! * [`Machine::run_interp`] executes the program with the reference
//!   interpreter (`pc_port_arch_mips::interp`) under a step budget;
//! * `SYSCALL` traps go to the HLE hook ([`hle`]): `Exit`, a PC-PORT debug
//!   print, the crt0 calls `SetupThread`/`SetupHeap`/`EndOfHeap`/`FlushCache`,
//!   and an "unimplemented syscall" log for everything else.
//!
//! * [`native`] lifts every function to C with a dispatcher `main` (part 2).
//!
//! Not yet: interpreter fallback inside the native program (part 3).
//!
//! Known limitation: the interpreter fetches instructions from the immutable
//! [`CodeImage`], not from guest RAM, so self-modifying / runtime-loaded code
//! is not executed correctly yet (stores to code only change data reads).

pub mod hle;
pub mod native;
pub mod port;

use pc_port_arch_mips::{gpr, interp, MipsArch, DS, NPC, PC, TRAP_SYSCALL};
use pc_port_core::{Arch, CodeImage, StepResult};
use pc_port_ir::{Endian, GuestState, MemModel, RegFile};

/// EE main RAM size.
pub const RAM_SIZE: u64 = 32 << 20;
/// Initial stack pointer (top of RAM minus a small red zone). Real ps2sdk
/// programs set their own stack through the kernel; this is only a default.
pub const INITIAL_SP: u64 = RAM_SIZE - 0x100;
pub use hle::{MAX_STDOUT, MAX_UNIMPLEMENTED};

const SP: u8 = 29;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("not a MIPS R5900 image (arch {0:?})")]
    WrongArch(String),
    #[error("segment at {addr:#x} ({len} bytes) does not fit into guest RAM")]
    SegmentTooLarge { addr: u64, len: usize },
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The program called `Exit(status)`.
    Exited(i32),
    /// The interpreter stopped on a trap it cannot continue from.
    Trap { code: u32, pc: u32 },
    /// The step budget ran out.
    StepLimit,
}

pub use hle::UnimplementedSyscall;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub outcome: Outcome,
    /// Instructions executed (syscalls count as one).
    pub steps: u64,
    /// Bytes written with the debug print syscall (capped at [`MAX_STDOUT`]).
    pub stdout: Vec<u8>,
    /// Sorted by first occurrence; capped at [`MAX_UNIMPLEMENTED`] entries.
    pub unimplemented: Vec<UnimplementedSyscall>,
}

pub struct Machine {
    rf: RegFile,
    mm: MemModel,
    image: CodeImage,
    pub state: GuestState,
}

impl Machine {
    /// Loads `image` into fresh guest RAM. Bytes beyond a segment's file data
    /// (`.bss`) are zero because RAM starts zeroed.
    pub fn new(image: CodeImage) -> Result<Self, RuntimeError> {
        if image.arch != pc_port_arch_mips::ARCH_NAME {
            return Err(RuntimeError::WrongArch(image.arch.clone()));
        }
        let rf = MipsArch::new().reg_file().clone();
        let mm = MemModel::new(RAM_SIZE, Endian::Little);
        let mut state = GuestState::new(&rf, &mm);
        for seg in &image.segments {
            if seg.bytes.len() as u64 > RAM_SIZE {
                return Err(RuntimeError::SegmentTooLarge {
                    addr: seg.addr,
                    len: seg.bytes.len(),
                });
            }
            for (i, b) in seg.bytes.iter().enumerate() {
                let a = (seg.addr.wrapping_add(i as u64) & mm.mask()) as usize;
                state.mem[a] = *b;
            }
        }
        let entry = image.entry as u32;
        state.set_reg(&rf, PC, entry as u64);
        state.set_reg(&rf, NPC, entry.wrapping_add(4) as u64);
        state.set_reg(&rf, DS, 0);
        state.set_reg(&rf, gpr(SP), INITIAL_SP);
        Ok(Machine {
            rf,
            mm,
            image,
            state,
        })
    }

    pub fn image(&self) -> &CodeImage {
        &self.image
    }

    /// Runs with the reference interpreter until exit, a fatal trap, or
    /// `max_steps` instructions.
    pub fn run_interp(&mut self, max_steps: u64) -> RunReport {
        let mut hs = hle::HleState::default();
        let mut stdout = Vec::new();
        let (end, steps) = interp_loop(
            &self.image,
            &self.mm,
            &self.rf,
            &mut self.state,
            &mut hs,
            &mut |b| stdout.extend_from_slice(b),
            max_steps,
            &mut |_| false,
        );
        RunReport {
            outcome: match end {
                LoopEnd::Done(o) => o,
                LoopEnd::Stopped => unreachable!("stop predicate is always false"),
            },
            steps,
            stdout,
            unimplemented: hs.unimplemented,
        }
    }
}

/// Why [`interp_loop`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopEnd {
    Done(Outcome),
    /// `stop(state)` returned true after a completed step.
    Stopped,
}

/// The interpreter run loop shared by [`Machine::run_interp`] and the native
/// port runtime: steps the reference interpreter, routes `SYSCALL` to
/// [`hle::syscall`], and after every completed step asks `stop` whether to
/// hand control back (the port uses it to return to native code).
/// Returns the end reason and the number of instructions executed.
#[allow(clippy::too_many_arguments)]
pub fn interp_loop(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
    max_steps: u64,
    stop: &mut dyn FnMut(&GuestState) -> bool,
) -> (LoopEnd, u64) {
    let mut steps = 0;
    while steps < max_steps {
        steps += 1;
        match interp::step(mm, image, st) {
            StepResult::Continue => {}
            StepResult::Halt => {
                // The MIPS oracle never halts; treat it like a trap.
                let pc = st.reg(PC) as u32;
                return (LoopEnd::Done(Outcome::Trap { code: u32::MAX, pc }), steps);
            }
            StepResult::Trap(TRAP_SYSCALL) => {
                if let hle::Action::Exit(s) = hle::syscall(st, rf, mm.mask(), hs, out) {
                    return (LoopEnd::Done(Outcome::Exited(s)), steps);
                }
            }
            StepResult::Trap(code) => {
                let pc = st.reg(PC) as u32;
                return (LoopEnd::Done(Outcome::Trap { code, pc }), steps);
            }
        }
        if stop(st) {
            return (LoopEnd::Stopped, steps);
        }
    }
    (LoopEnd::Done(Outcome::StepLimit), steps)
}
