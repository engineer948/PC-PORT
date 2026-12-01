// SPDX-License-Identifier: GPL-3.0-or-later
//! EE kernel syscall HLE (high-level emulation) hook.
//!
//! Syscall and SIF register numbers are facts from ps2sdk's public headers
//! (AFL-2.0; numbers only, no code copied — see CREDITS.md).
//!
//! Calling convention (EE kernel, public ps2sdk ABI): the syscall number is in
//! `v1` (r3), arguments in `a0..a3` (r4..r7), the result goes to `v0` (r2).
//! Negative numbers are the interrupt-context variants of the same call.
//!
//! Only a handful of calls exist yet. Every other number is reported as
//! "unimplemented" and returns 0 in `v0`, so a program keeps running and the
//! missing call shows up in the run report (input for `missing_report`).

/// `Exit(int status)`. Number from the public ps2sdk kernel syscall list;
/// UNVERIFIED until the generated syscall table (NEXT accelerator C) exists.
pub const SYS_EXIT: i32 = 4;

/// `SetupThread(gp, stack, stack_size, args, root)` → initial stack pointer.
/// Called by ps2sdk's crt0 (`RFU060` in the public list). `stack == -1` puts
/// the stack at the top of RAM. Sets `gp` and records the stack bottom (for
/// `SetupHeap(.., -1)`); `args` is left untouched (argc stays 0 in `.bss`).
pub const SYS_SETUP_THREAD: i32 = 60;
/// `SetupHeap(heap_start, heap_size)` → heap end; `heap_size == -1` means
/// "up to the stack bottom" (`RFU061`).
pub const SYS_SETUP_HEAP: i32 = 61;
/// `EndOfHeap()` → heap end recorded by `SetupHeap`.
pub const SYS_END_OF_HEAP: i32 = 62;
/// `FlushCache(op)`: no caches are modelled → no-op, returns 0.
pub const SYS_FLUSH_CACHE: i32 = 100;
/// `sceSifSetDChain()`: no SIF DMA is modelled yet → no-op.
pub const SYS_SIF_SET_DCHAIN: i32 = 120;
/// `sceSifSetReg(reg, value)`.
pub const SYS_SIF_SET_REG: i32 = 121;
/// `sceSifGetReg(reg)`.
pub const SYS_SIF_GET_REG: i32 = 122;
// Numbers verified 2026-12-01 against ps2sdk's public `syscallnr.h` (facts
// only; 60/61 are listed as RFU060/RFU061 there). Argument conventions of
// SetupThread/SetupHeap are still from memory (UNVERIFIED).

/// SIF registers (facts from ps2sdk's public `sifdma.h`): hardware registers
/// 1..=4 (MAINADDR, SUBADDR, MSFLAG, SMFLAG) and software "system" registers
/// `0x8000_0000 | n`. No IOP runs yet, so the HLE answers as if the IOP had
/// finished booting: SMFLAG reports SIFINIT | CMDINIT | BOOTEND, SUBADDR a
/// placeholder IOP command-buffer address (DECISIONS D32).
pub const SIF_REG_SUBADDR: u32 = 2;
pub const SIF_REG_SMFLAG: u32 = 4;
pub const SIF_REG_SYSTEM: u32 = 0x8000_0000;
pub const SIF_STAT_SIFINIT: u32 = 0x1_0000;
pub const SIF_STAT_CMDINIT: u32 = 0x2_0000;
pub const SIF_STAT_BOOTEND: u32 = 0x4_0000;
/// Placeholder IOP-side command buffer address (IOP RAM is not modelled).
pub const HLE_IOP_CMD_BUFFER: u32 = 0x0001_F000;
/// Number of hardware / system SIF registers kept (indices beyond are ignored).
const SIF_REGS: usize = 32;

/// PC-PORT private debug print: `a0` = guest address, `a1` = byte length.
/// Deliberately far outside the kernel's syscall number range, so it can never
/// collide with a real call. Used by our own test programs only.
pub const SYS_PCPORT_DEBUG_PRINT: i32 = 0x5043_5054; // "PCPT"

/// Maximum bytes one debug print may write (longer requests are truncated).
pub const MAX_PRINT_LEN: u64 = 4096;

/// Maximum total debug output per run.
pub const MAX_STDOUT: usize = 1 << 20;
/// Maximum distinct unimplemented-syscall entries kept per run.
pub const MAX_UNIMPLEMENTED: usize = 256;

use pc_port_arch_mips::{gpr, DS, NPC, PC};
use pc_port_ir::{GuestState, RegFile};

/// One syscall number that has no HLE implementation yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnimplementedSyscall {
    pub num: i32,
    /// pc of the first call.
    pub first_pc: u32,
    pub count: u64,
}

/// Per-run HLE bookkeeping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HleState {
    /// Debug output bytes written so far (capped at [`MAX_STDOUT`]).
    pub stdout_total: usize,
    /// Sorted by first occurrence; capped at [`MAX_UNIMPLEMENTED`] entries.
    pub unimplemented: Vec<UnimplementedSyscall>,
    /// Lowest address of the main thread's stack (set by `SetupThread`).
    pub stack_bottom: Option<u32>,
    /// Heap end (set by `SetupHeap`, read by `EndOfHeap`).
    pub heap_end: u32,
    /// SIF registers written by the program (`None` = never written).
    pub sif_hw: [Option<u32>; SIF_REGS],
    pub sif_sys: [Option<u32>; SIF_REGS],
}

impl HleState {
    fn sif_slot(&mut self, reg: u32) -> Option<&mut Option<u32>> {
        let (bank, i) = if reg & SIF_REG_SYSTEM != 0 {
            (&mut self.sif_sys, reg & !SIF_REG_SYSTEM)
        } else {
            (&mut self.sif_hw, reg)
        };
        bank.get_mut(i as usize)
    }

    /// `sceSifGetReg`: a written value, else the "IOP booted" defaults.
    pub fn sif_get(&mut self, reg: u32) -> u32 {
        if let Some(Some(v)) = self.sif_slot(reg).map(|s| *s) {
            return v;
        }
        match reg {
            SIF_REG_SMFLAG => SIF_STAT_SIFINIT | SIF_STAT_CMDINIT | SIF_STAT_BOOTEND,
            SIF_REG_SUBADDR => HLE_IOP_CMD_BUFFER,
            _ => 0,
        }
    }

    /// `sceSifSetReg`: stores the value (unknown registers are ignored).
    pub fn sif_set(&mut self, reg: u32, v: u32) {
        if let Some(s) = self.sif_slot(reg) {
            *s = Some(v);
        }
    }
}

/// What the caller must do after [`syscall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The program called `Exit(status)`; state is left at the syscall.
    Exit(i32),
    /// Continue at the instruction after the syscall (`pc` already advanced).
    /// `new_unimplemented` is set the first time an unknown number is seen.
    Continue { new_unimplemented: Option<i32> },
}

const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const GP: u8 = 28;

/// Sign-extends a 32-bit kernel result into a 64-bit GPR value.
fn sx(v: u32) -> u64 {
    v as i32 as i64 as u64
}

/// Handles the `SYSCALL` at `pc` (the interpreter/lifted code left the state
/// exactly as before the instruction). Debug output goes to `out`.
/// The single HLE implementation, used by the interpreter runner and by
/// native ports (through the `port-rt` library).
pub fn syscall(
    st: &mut GuestState,
    rf: &RegFile,
    mem_mask: u64,
    hs: &mut HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Action {
    let pc = st.reg(PC) as u32;
    let num = st.reg(gpr(V1)) as u32 as i32;
    let mut new_unimplemented = None;
    match num {
        SYS_EXIT => return Action::Exit(st.reg(gpr(A0)) as u32 as i32),
        SYS_SETUP_THREAD => {
            let ram_top = (mem_mask as u32).wrapping_add(1);
            let (stack, size) = (st.reg(gpr(A1)) as u32, st.reg(gpr(A2)) as u32);
            let (bottom, top) = if stack == u32::MAX {
                (ram_top.wrapping_sub(size), ram_top)
            } else {
                (stack, stack.wrapping_add(size))
            };
            hs.stack_bottom = Some(bottom);
            let gp = st.reg(gpr(A0));
            st.set_reg(rf, gpr(GP), gp);
            st.set_reg(rf, gpr(V0), sx(top & !15));
        }
        SYS_SETUP_HEAP => {
            let (start, size) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)) as u32);
            hs.heap_end = if size == u32::MAX {
                hs.stack_bottom
                    .unwrap_or_else(|| (mem_mask as u32).wrapping_add(1))
            } else {
                start.wrapping_add(size)
            };
            st.set_reg(rf, gpr(V0), sx(hs.heap_end));
        }
        SYS_END_OF_HEAP => st.set_reg(rf, gpr(V0), sx(hs.heap_end)),
        SYS_FLUSH_CACHE | SYS_SIF_SET_DCHAIN => st.set_reg(rf, gpr(V0), 0),
        SYS_SIF_SET_REG => {
            let (reg, v) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)) as u32);
            hs.sif_set(reg, v);
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_SIF_GET_REG => {
            let v = hs.sif_get(st.reg(gpr(A0)) as u32);
            st.set_reg(rf, gpr(V0), sx(v));
        }
        SYS_PCPORT_DEBUG_PRINT => {
            let addr = st.reg(gpr(A0));
            let len = st.reg(gpr(A1)).min(MAX_PRINT_LEN);
            let room = MAX_STDOUT.saturating_sub(hs.stdout_total) as u64;
            let bytes: Vec<u8> = (0..len.min(room))
                .map(|i| st.mem[(addr.wrapping_add(i) & mem_mask) as usize])
                .collect();
            hs.stdout_total += bytes.len();
            if !bytes.is_empty() {
                out(&bytes);
            }
            st.set_reg(rf, gpr(V0), len);
        }
        _ => {
            if let Some(e) = hs.unimplemented.iter_mut().find(|e| e.num == num) {
                e.count += 1;
            } else if hs.unimplemented.len() < MAX_UNIMPLEMENTED {
                hs.unimplemented.push(UnimplementedSyscall {
                    num,
                    first_pc: pc,
                    count: 1,
                });
                new_unimplemented = Some(num);
            }
            st.set_reg(rf, gpr(V0), 0);
        }
    }
    // Resume after the syscall exactly like a normal sequential step (also
    // correct in a branch delay slot: npc already holds the branch target).
    let npc = st.reg(NPC) as u32;
    st.set_reg(rf, PC, npc as u64);
    st.set_reg(rf, NPC, npc.wrapping_add(4) as u64);
    st.set_reg(rf, DS, 0);
    Action::Continue { new_unimplemented }
}

/// Human-readable name of a known syscall number (our own static strings).
pub fn syscall_name(num: i32) -> Option<&'static str> {
    match num.checked_abs()? {
        SYS_EXIT => Some("Exit"),
        SYS_SETUP_THREAD => Some("SetupThread"),
        SYS_SETUP_HEAP => Some("SetupHeap"),
        SYS_END_OF_HEAP => Some("EndOfHeap"),
        SYS_FLUSH_CACHE => Some("FlushCache"),
        SYS_SIF_SET_DCHAIN => Some("sceSifSetDChain"),
        SYS_SIF_SET_REG => Some("sceSifSetReg"),
        SYS_SIF_GET_REG => Some("sceSifGetReg"),
        SYS_PCPORT_DEBUG_PRINT => Some("pcport_debug_print"),
        _ => None,
    }
}
