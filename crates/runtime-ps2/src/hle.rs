// SPDX-License-Identifier: GPL-3.0-or-later
//! EE kernel syscall HLE (high-level emulation) hook.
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
        SYS_PCPORT_DEBUG_PRINT => Some("pcport_debug_print"),
        _ => None,
    }
}
