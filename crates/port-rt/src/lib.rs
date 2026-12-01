// SPDX-License-Identifier: GPL-3.0-or-later
//! `pcport_rt`: the runtime library linked into every native port
//! (`pc-port build`). A thin C ABI over `pc_port_runtime_ps2::port::PortRt`:
//! guest RAM, the single syscall HLE and the interpreter fallback.
//!
//! Built as a `staticlib` (`libpcport_rt.a` / `pcport_rt.lib`) and shipped
//! next to the `pc-port` binary; the generated C declares these functions.
//! Contract: one runtime per process, used from one thread; `regs` points to
//! `nregs` `u64` values in register-file order (`PCP_NREGS` in the C file).

use pc_port_core::Segment;
use pc_port_runtime_ps2::port::{PortAction, PortRt};

/// Mirrors `pcp_seg` in the generated C.
#[repr(C)]
pub struct PcpSeg {
    pub addr: u32,
    pub len: u32,
    pub data: *const u8,
    pub executable: u32,
}

/// Return codes shared with the generated C.
pub const PCP_RT_NATIVE: u32 = 0;
pub const PCP_RT_EXIT: u32 = 1;
pub const PCP_RT_TRAP: u32 = 2;

/// Creates the runtime and loads the segments into guest RAM.
///
/// # Safety
/// `segs` points to `nsegs` valid `PcpSeg`s whose `data` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn pcp_rt_new(segs: *const PcpSeg, nsegs: u32, entry: u32) -> *mut PortRt {
    let mut v = Vec::new();
    for i in 0..nsegs as usize {
        // SAFETY: guaranteed by the caller.
        let s = unsafe { &*segs.add(i) };
        let bytes = if s.len == 0 {
            Vec::new()
        } else {
            // SAFETY: guaranteed by the caller.
            unsafe { std::slice::from_raw_parts(s.data, s.len as usize) }.to_vec()
        };
        v.push(Segment {
            name: String::new(),
            addr: s.addr as u64,
            bytes,
            executable: s.executable != 0,
        });
    }
    Box::into_raw(Box::new(PortRt::new(v, entry)))
}

/// Guest RAM base (valid while the runtime lives).
///
/// # Safety
/// `rt` comes from [`pcp_rt_new`].
#[no_mangle]
pub unsafe extern "C" fn pcp_rt_ram(rt: *mut PortRt) -> *mut u8 {
    // SAFETY: guaranteed by the caller.
    unsafe { &mut *rt }.ram_ptr()
}

/// # Safety
/// `rt` from [`pcp_rt_new`]; `regs` valid for `nregs` reads and writes;
/// `a`, `b` valid for writes.
unsafe fn run(
    rt: *mut PortRt,
    regs: *mut u64,
    nregs: u32,
    a: *mut u32,
    b: *mut u32,
    f: impl FnOnce(&mut PortRt) -> PortAction,
) -> u32 {
    // SAFETY: guaranteed by the caller.
    let (rt, regs) = unsafe {
        (
            &mut *rt,
            std::slice::from_raw_parts_mut(regs, nregs as usize),
        )
    };
    rt.set_regs(regs);
    let action = f(rt);
    let n = regs.len().min(rt.regs().len());
    regs[..n].copy_from_slice(&rt.regs()[..n]);
    let (code, x, y) = match action {
        PortAction::Native => (PCP_RT_NATIVE, 0, 0),
        PortAction::Exit(s) => (PCP_RT_EXIT, s as u32, 0),
        PortAction::Trap { code, pc } => (PCP_RT_TRAP, code, pc),
    };
    if code != PCP_RT_NATIVE {
        PortRt::flush();
    }
    // SAFETY: guaranteed by the caller.
    unsafe {
        *a = x;
        *b = y;
    }
    code
}

/// Handles a `SYSCALL` trap from lifted code. Returns `PCP_RT_NATIVE`
/// (continue) or `PCP_RT_EXIT` (`*a` = status).
///
/// # Safety
/// See [`pcp_rt_ram`]; `regs` valid for `nregs` reads/writes; `a`, `b` writable.
#[no_mangle]
pub unsafe extern "C" fn pcp_rt_syscall(
    rt: *mut PortRt,
    regs: *mut u64,
    nregs: u32,
    a: *mut u32,
    b: *mut u32,
) -> u32 {
    // SAFETY: forwarded caller guarantees.
    unsafe { run(rt, regs, nregs, a, b, |rt| rt.syscall()) }
}

/// Interpreter fallback until the pc is a lifted entry (`is_entry(pc) != 0`).
/// Returns `PCP_RT_NATIVE`, `PCP_RT_EXIT` (`*a` = status) or `PCP_RT_TRAP`
/// (`*a` = trap code, `*b` = pc).
///
/// # Safety
/// As [`pcp_rt_syscall`]; `is_entry` is a valid function.
#[no_mangle]
pub unsafe extern "C" fn pcp_rt_interp(
    rt: *mut PortRt,
    regs: *mut u64,
    nregs: u32,
    is_entry: extern "C" fn(u32) -> u32,
    a: *mut u32,
    b: *mut u32,
) -> u32 {
    // SAFETY: forwarded caller guarantees.
    unsafe {
        run(rt, regs, nregs, a, b, |rt| {
            rt.interp(&mut |pc| is_entry(pc) != 0)
        })
    }
}

/// Flushes guest output.
#[no_mangle]
pub extern "C" fn pcp_rt_flush() {
    PortRt::flush();
}
