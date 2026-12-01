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
//!   print, and an "unimplemented syscall" log for everything else.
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

use pc_port_arch_mips::{gpr, interp, MipsArch, DS, NPC, PC, TRAP_SYSCALL};
use pc_port_core::{Arch, CodeImage, StepResult};
use pc_port_ir::{Endian, GuestState, MemModel, RegFile};

/// EE main RAM size.
pub const RAM_SIZE: u64 = 32 << 20;
/// Initial stack pointer (top of RAM minus a small red zone). Real ps2sdk
/// programs set their own stack through the kernel; this is only a default.
pub const INITIAL_SP: u64 = RAM_SIZE - 0x100;
/// Maximum total debug output kept per run.
pub const MAX_STDOUT: usize = 1 << 20;
/// Maximum distinct unimplemented-syscall entries kept per run.
pub const MAX_UNIMPLEMENTED: usize = 256;

const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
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

/// One syscall number that has no HLE implementation yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnimplementedSyscall {
    pub num: i32,
    /// pc of the first call.
    pub first_pc: u32,
    pub count: u64,
}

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
        let mut report = RunReport {
            outcome: Outcome::StepLimit,
            steps: 0,
            stdout: Vec::new(),
            unimplemented: Vec::new(),
        };
        while report.steps < max_steps {
            report.steps += 1;
            match interp::step(&self.mm, &self.image, &mut self.state) {
                StepResult::Continue => {}
                StepResult::Halt => {
                    // The MIPS oracle never halts; treat it like a trap.
                    report.outcome = Outcome::Trap {
                        code: u32::MAX,
                        pc: self.pc(),
                    };
                    return report;
                }
                StepResult::Trap(TRAP_SYSCALL) => {
                    if let Some(outcome) = self.syscall(&mut report) {
                        report.outcome = outcome;
                        return report;
                    }
                }
                StepResult::Trap(code) => {
                    report.outcome = Outcome::Trap {
                        code,
                        pc: self.pc(),
                    };
                    return report;
                }
            }
        }
        report
    }

    fn pc(&self) -> u32 {
        self.state.reg(PC) as u32
    }

    fn gpr(&self, i: u8) -> u64 {
        self.state.reg(gpr(i))
    }

    fn set_gpr(&mut self, i: u8, v: u64) {
        self.state.set_reg(&self.rf, gpr(i), v);
    }

    /// Handles the `SYSCALL` at `pc` (state untouched by the trapping step).
    /// Returns `Some` when the run ends.
    fn syscall(&mut self, report: &mut RunReport) -> Option<Outcome> {
        let pc = self.pc();
        let num = self.gpr(V1) as u32 as i32;
        match num {
            hle::SYS_EXIT => return Some(Outcome::Exited(self.gpr(A0) as u32 as i32)),
            hle::SYS_PCPORT_DEBUG_PRINT => {
                let addr = self.gpr(A0);
                let len = self.gpr(A1).min(hle::MAX_PRINT_LEN);
                for i in 0..len {
                    if report.stdout.len() >= MAX_STDOUT {
                        break;
                    }
                    let a = (addr.wrapping_add(i) & self.mm.mask()) as usize;
                    report.stdout.push(self.state.mem[a]);
                }
                self.set_gpr(V0, len);
            }
            _ => {
                if let Some(e) = report.unimplemented.iter_mut().find(|e| e.num == num) {
                    e.count += 1;
                } else if report.unimplemented.len() < MAX_UNIMPLEMENTED {
                    report.unimplemented.push(UnimplementedSyscall {
                        num,
                        first_pc: pc,
                        count: 1,
                    });
                }
                self.set_gpr(V0, 0);
            }
        }
        // Resume after the syscall exactly like a normal sequential step
        // (also correct for a syscall in a branch delay slot: npc already
        // holds the branch target).
        let npc = self.state.reg(NPC) as u32;
        self.state.set_reg(&self.rf, PC, npc as u64);
        self.state
            .set_reg(&self.rf, NPC, npc.wrapping_add(4) as u64);
        self.state.set_reg(&self.rf, DS, 0);
        None
    }
}
