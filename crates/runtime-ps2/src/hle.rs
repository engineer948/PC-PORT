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

/// Human-readable name of a known syscall number (our own static strings).
pub fn syscall_name(num: i32) -> Option<&'static str> {
    match num.checked_abs()? {
        SYS_EXIT => Some("Exit"),
        SYS_PCPORT_DEBUG_PRINT => Some("pcport_debug_print"),
        _ => None,
    }
}
