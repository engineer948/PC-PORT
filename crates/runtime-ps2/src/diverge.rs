// SPDX-License-Identifier: GPL-3.0-or-later
//! Divergence finder (DECISIONS D85): lifted code checked against the
//! reference interpreter on the states of a real run.
//!
//! [`Checked`] wraps a [`NativeCode`]. For a checked native run it copies the
//! registers and RAM, runs the lifted code on the live state while recording
//! every device access (address, size, value, clock), then replays the same
//! number of instructions in the reference interpreter on the copy, serving
//! device reads from the recording and comparing device writes. Afterwards
//! registers (except `clk_limit`) and all of RAM must be identical, and both
//! sides must stop the same way. The first difference ends the run with
//! [`TRAP_DIVERGED`] and is kept as a [`Divergence`].
//!
//! Each check starts from the same state on both sides, so interrupt latency
//! (D83: native code takes interrupts later) never shows up as a difference:
//! a divergence is always a lifter/codegen/ABI bug in that one native run.

use crate::native_run::{NativeCode, NativeHost, NativeStop};
use crate::{Machine, Outcome, Session};
use pc_port_arch_mips::interp::{step_bus, Bus, NoBus};
use pc_port_arch_mips::{CLK, CLK_LIMIT, PC, TRAP_SYSCALL};
use pc_port_core::{CodeImage, StepResult};
use pc_port_ir::{GuestState, MemModel, RegFile};
use std::cell::RefCell;
use std::rc::Rc;

/// Trap code of a run stopped by a divergence (ASCII "DIVE").
pub const TRAP_DIVERGED: u32 = 0x4449_5645;
/// Differing bytes listed in a [`Divergence`] (the total is counted).
pub const MAX_MEM_DIFFS: usize = 64;

/// Same address filter as the native library's `PCP_IS_DEV` (D83): top
/// nibble 1, 7, 9 or 0xB goes to the host bus, everything else to RAM.
pub fn is_device_addr(addr: u32) -> bool {
    (0xA82u32 >> (addr >> 28)) & 1 != 0
}

/// One device access made through the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub write: bool,
    pub addr: u32,
    pub bytes: u32,
    /// Value written, or value read (0 when the read was not claimed).
    pub value: u64,
    /// The device claimed the access (`false` = it went to RAM).
    pub claimed: bool,
    /// Instructions completed before the access (`clk`, D83).
    pub clk: u64,
}

/// What differed first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivergeKind {
    /// The two sides stopped differently (reference trapped early, or a
    /// native trap/syscall stop the reference does not reproduce).
    Stop,
    /// A device access differs (or one side made more accesses).
    Device,
    /// Registers differ.
    Registers,
    /// Guest RAM differs.
    Memory,
}

/// One register that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegDiff {
    /// Our own register name (never binary-derived).
    pub name: String,
    pub native: u64,
    pub reference: u64,
}

/// One RAM byte that differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemDiff {
    pub addr: u32,
    pub native: u8,
    pub reference: u8,
}

/// The first native run whose result differs from the interpreter's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    pub kind: DivergeKind,
    /// Index of the check (0 = first checked native run).
    pub check: u64,
    /// Instruction clock when the native run started.
    pub clk: u64,
    /// Lifted entry the native run started at.
    pub entry: u32,
    /// Instructions the native run executed (its `clk` delta).
    pub native_steps: u64,
    /// Instructions the reference completed (≤ `native_steps`).
    pub reference_steps: u64,
    /// How native code stopped / how the reference stopped (our own text).
    pub native_stop: String,
    pub reference_stop: String,
    pub native_pc: u32,
    pub reference_pc: u32,
    /// Differing registers in register-file order (`clk_limit` excluded).
    pub registers: Vec<RegDiff>,
    /// First [`MAX_MEM_DIFFS`] differing bytes, ascending; total below.
    pub memory: Vec<MemDiff>,
    pub memory_diff_bytes: u64,
    /// First differing device access: index in the recording, native side,
    /// reference side (`None` = that side made no such access).
    pub device: Option<(usize, Option<Access>, Option<Access>)>,
}

/// Which native runs are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckConfig {
    /// Runs starting at a clock below this are not checked.
    pub check_from: u64,
    /// Check every n-th eligible run (1 = all).
    pub every: u64,
    /// Stop checking after this many checks (0 = no limit).
    pub max_checks: u64,
}

impl Default for CheckConfig {
    fn default() -> Self {
        CheckConfig {
            check_from: 0,
            every: 1,
            max_checks: 0,
        }
    }
}

/// Counters and result shared between [`Checked`] and its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DivergeState {
    /// Native runs seen (checked or not).
    pub native_runs: u64,
    /// Native runs compared against the interpreter.
    pub checks: u64,
    /// Instructions covered by checks.
    pub checked_steps: u64,
    pub divergence: Option<Divergence>,
}

/// A [`NativeCode`] whose runs are checked against the interpreter.
pub struct Checked {
    inner: Box<dyn NativeCode>,
    image: CodeImage,
    mm: MemModel,
    rf: RegFile,
    cfg: CheckConfig,
    state: Rc<RefCell<DivergeState>>,
    eligible: u64,
    shadow: GuestState,
    log: Vec<Access>,
}

impl Checked {
    /// Wraps `inner` (lifted code of `machine`'s image). The returned state
    /// handle shows progress and the divergence.
    pub fn new(
        machine: &Machine,
        inner: Box<dyn NativeCode>,
        cfg: CheckConfig,
    ) -> (Self, Rc<RefCell<DivergeState>>) {
        let state = Rc::new(RefCell::new(DivergeState::default()));
        let c = Checked {
            inner,
            image: machine.image().clone(),
            mm: *machine.mem_model(),
            rf: machine.reg_file().clone(),
            cfg: CheckConfig {
                every: cfg.every.max(1),
                ..cfg
            },
            state: state.clone(),
            eligible: 0,
            shadow: GuestState::new(machine.reg_file(), machine.mem_model()),
            log: Vec::new(),
        };
        (c, state)
    }

    fn due(&mut self, clk: u64) -> bool {
        let st = self.state.borrow();
        if st.divergence.is_some()
            || clk < self.cfg.check_from
            || (self.cfg.max_checks != 0 && st.checks >= self.cfg.max_checks)
        {
            return false;
        }
        drop(st);
        let n = self.eligible;
        self.eligible += 1;
        n.is_multiple_of(self.cfg.every)
    }

    /// Replays the native run on the shadow copy; `None` = identical.
    fn compare(
        &mut self,
        clk0: u64,
        regs: &[u64],
        mem: &[u8],
        stop: NativeStop,
    ) -> Option<Divergence> {
        let entry = self.shadow.regs[PC.0 as usize] as u32;
        let native_steps = regs[CLK.0 as usize].wrapping_sub(clk0);
        let mut replay = Replay {
            log: &self.log,
            pos: 0,
            clk: clk0,
            mismatch: None,
        };
        let mut done = 0u64;
        let mut ref_stop: Option<StepResult> = None;
        // A clock that went backwards is reported as a stop difference.
        let target = if regs[CLK.0 as usize] < clk0 {
            0
        } else {
            native_steps
        };
        while done < target {
            replay.clk = self.shadow.regs[CLK.0 as usize];
            let r = step_bus(&self.mm, &self.image, &mut self.shadow, &mut replay);
            if replay.mismatch.is_some() {
                break;
            }
            match r {
                StepResult::Continue => done += 1,
                other => {
                    ref_stop = Some(other);
                    break;
                }
            }
        }
        let mut d = Divergence {
            kind: DivergeKind::Stop,
            check: self.state.borrow().checks,
            clk: clk0,
            entry,
            native_steps,
            reference_steps: done,
            native_stop: stop_text(stop),
            reference_stop: String::new(),
            native_pc: regs[PC.0 as usize] as u32,
            reference_pc: self.shadow.regs[PC.0 as usize] as u32,
            registers: Vec::new(),
            memory: Vec::new(),
            memory_diff_bytes: 0,
            device: None,
        };
        if let Some(m) = replay.mismatch {
            d.kind = DivergeKind::Device;
            d.reference_stop = format!("device access #{} differs", m.0);
            d.device = Some(m);
        } else if let Some(r) = ref_stop {
            d.reference_stop = format!("{} after {done} instructions", step_text(r));
        } else if regs[CLK.0 as usize] < clk0 {
            d.reference_stop = "native clk went backwards".into();
        } else {
            // Trap / syscall stops: the next reference step must trap the
            // same way without changing anything.
            let expect = match stop {
                NativeStop::Syscall => Some(TRAP_SYSCALL),
                NativeStop::Trap(c) => Some(c),
                NativeStop::Service | NativeStop::NeedInterp => None,
            };
            if let Some(code) = expect {
                let r = step_bus(&self.mm, &self.image, &mut self.shadow, &mut NoBus);
                if r != StepResult::Trap(code) {
                    d.reference_stop = format!("next step: {}", step_text(r));
                    d.reference_pc = self.shadow.regs[PC.0 as usize] as u32;
                    return Some(d);
                }
            }
            if replay.pos < self.log.len() {
                d.kind = DivergeKind::Device;
                d.reference_stop = "reference made fewer device accesses".into();
                d.device = Some((replay.pos, Some(self.log[replay.pos]), None));
                return Some(d);
            }
            d.reference_stop = "same stop".into();
            d.registers = self
                .rf
                .regs
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != CLK_LIMIT.0 as usize && regs[i] != self.shadow.regs[i])
                .map(|(i, r)| RegDiff {
                    name: r.name.clone(),
                    native: regs[i],
                    reference: self.shadow.regs[i],
                })
                .collect();
            if mem != self.shadow.mem.as_slice() {
                let (list, total) = mem_diffs(mem, &self.shadow.mem);
                d.memory = list;
                d.memory_diff_bytes = total;
            }
            if !d.registers.is_empty() {
                d.kind = DivergeKind::Registers;
            } else if d.memory_diff_bytes != 0 {
                d.kind = DivergeKind::Memory;
            } else {
                return None;
            }
        }
        Some(d)
    }
}

fn mem_diffs(a: &[u8], b: &[u8]) -> (Vec<MemDiff>, u64) {
    let mut list = Vec::new();
    let mut total = 0u64;
    for (ci, (x, y)) in a.chunks(4096).zip(b.chunks(4096)).enumerate() {
        if x == y {
            continue;
        }
        for (i, (&p, &q)) in x.iter().zip(y).enumerate() {
            if p != q {
                total += 1;
                if list.len() < MAX_MEM_DIFFS {
                    list.push(MemDiff {
                        addr: (ci * 4096 + i) as u32,
                        native: p,
                        reference: q,
                    });
                }
            }
        }
    }
    (list, total)
}

fn stop_text(s: NativeStop) -> String {
    match s {
        NativeStop::Service => "service (clk >= clk_limit)".into(),
        NativeStop::Syscall => "syscall".into(),
        NativeStop::NeedInterp => "need interpreter (pc not lifted)".into(),
        NativeStop::Trap(c) => format!("trap {c:#x}"),
    }
}

fn step_text(r: StepResult) -> String {
    match r {
        StepResult::Continue => "continues".into(),
        StepResult::Halt => "halt".into(),
        StepResult::Trap(c) => format!("trap {c:#x}"),
    }
}

impl NativeCode for Checked {
    fn is_entry(&self, pc: u32) -> bool {
        self.inner.is_entry(pc)
    }

    fn run(&mut self, regs: &mut [u64], mem: &mut [u8], host: &mut dyn NativeHost) -> NativeStop {
        self.state.borrow_mut().native_runs += 1;
        let clk0 = regs[CLK.0 as usize];
        if !self.due(clk0) {
            return self.inner.run(regs, mem, host);
        }
        self.shadow.regs.copy_from_slice(regs);
        self.shadow.mem.copy_from_slice(mem);
        self.log.clear();
        let stop = {
            let mut rec = Recorder {
                host,
                log: &mut self.log,
            };
            self.inner.run(regs, mem, &mut rec)
        };
        let found = self.compare(clk0, regs, mem, stop);
        let mut st = self.state.borrow_mut();
        match found {
            None => {
                st.checks += 1;
                st.checked_steps += regs[CLK.0 as usize] - clk0;
                stop
            }
            Some(d) => {
                st.divergence = Some(d);
                NativeStop::Trap(TRAP_DIVERGED)
            }
        }
    }
}

/// Forwards to the session's host and records every access.
struct Recorder<'a> {
    host: &'a mut dyn NativeHost,
    log: &'a mut Vec<Access>,
}

impl NativeHost for Recorder<'_> {
    fn bus_read(
        &mut self,
        mem: &mut [u8],
        addr: u32,
        n: u32,
        clk: u64,
        limit: &mut u64,
    ) -> Option<u64> {
        let v = self.host.bus_read(mem, addr, n, clk, limit);
        self.log.push(Access {
            write: false,
            addr,
            bytes: n,
            value: v.unwrap_or(0),
            claimed: v.is_some(),
            clk,
        });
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
        let claimed = self.host.bus_write(mem, addr, n, v, clk, limit);
        self.log.push(Access {
            write: true,
            addr,
            bytes: n,
            value: v,
            claimed,
            clk,
        });
        claimed
    }
}

/// The reference interpreter's bus during a check: device-range accesses
/// must match the recording in order; reads return the recorded values.
/// Devices themselves are never touched (they already saw the native run).
struct Replay<'a> {
    log: &'a [Access],
    pos: usize,
    /// Instructions completed before the current reference step.
    clk: u64,
    mismatch: Option<(usize, Option<Access>, Option<Access>)>,
}

impl Replay<'_> {
    fn take(&mut self, want: Access) -> Option<Access> {
        if self.mismatch.is_some() {
            return None;
        }
        let got = self.log.get(self.pos).copied();
        let same = got.is_some_and(|g| {
            g.write == want.write
                && g.addr == want.addr
                && g.bytes == want.bytes
                && g.clk == want.clk
                && (!want.write || g.value == want.value)
        });
        if !same {
            self.mismatch = Some((self.pos, got, Some(want)));
            return None;
        }
        self.pos += 1;
        got
    }
}

impl Bus for Replay<'_> {
    fn read(&mut self, _mem: &mut [u8], addr: u32, bytes: u32) -> Option<u64> {
        if !is_device_addr(addr) {
            return None;
        }
        let want = Access {
            write: false,
            addr,
            bytes,
            value: 0,
            claimed: false,
            clk: self.clk,
        };
        match self.take(want) {
            Some(g) if g.claimed => Some(g.value),
            Some(_) => None,
            // Mismatch: the step's result is discarded; any value will do.
            None => Some(0),
        }
    }
    fn write(&mut self, _mem: &mut [u8], addr: u32, bytes: u32, v: u64) -> bool {
        if !is_device_addr(addr) {
            return false;
        }
        let want = Access {
            write: true,
            addr,
            bytes,
            value: v,
            claimed: false,
            clk: self.clk,
        };
        match self.take(want) {
            Some(g) => g.claimed,
            None => true,
        }
    }
}

/// How native runs before checking starts are executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastForward {
    /// Interpreter only until `check_from` (every checked state is a
    /// reference state).
    Interp,
    /// Unchecked native code until `check_from` (faster).
    Native,
}

/// Options of [`run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DivergeOptions {
    /// Instruction budget of the whole run (like `run --max-steps`).
    pub max_steps: u64,
    pub check: CheckConfig,
    pub fast_forward: FastForward,
}

/// Result of [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DivergeReport {
    /// How the run ended (`Trap { code: TRAP_DIVERGED, .. }` on a divergence).
    pub outcome: Option<Outcome>,
    pub steps: u64,
    /// Instruction clock at the end.
    pub clk: u64,
    pub state: DivergeState,
    /// `max_checks` was reached before a divergence or the end.
    pub checks_exhausted: bool,
}

/// Chunk size of [`run`] (progress checks between chunks).
const CHUNK: u64 = 1 << 20;

/// Runs `session` on `machine` with `native` checked against the
/// interpreter (see the module docs) until a divergence, the end of the
/// program, `max_steps`, or `max_checks` checks.
pub fn run(
    machine: &mut Machine,
    session: &mut Session,
    native: Box<dyn NativeCode>,
    opt: &DivergeOptions,
) -> DivergeReport {
    let mut cfg = opt.check;
    if opt.fast_forward == FastForward::Interp {
        session.set_native(None);
        while session.hs.intc.clock < cfg.check_from && session.steps() < opt.max_steps {
            let left = (cfg.check_from - session.hs.intc.clock)
                .min(opt.max_steps - session.steps())
                .min(CHUNK);
            if session.run(machine, left).is_some() {
                break;
            }
        }
        cfg.check_from = 0;
    }
    let (checked, state) = Checked::new(machine, native, cfg);
    session.set_native(Some(Box::new(checked)));
    let mut exhausted = false;
    while session.outcome().is_none() && session.steps() < opt.max_steps {
        let left = (opt.max_steps - session.steps()).min(CHUNK);
        session.run(machine, left);
        let st = state.borrow();
        if cfg.max_checks != 0 && st.checks >= cfg.max_checks && st.divergence.is_none() {
            exhausted = true;
            break;
        }
    }
    session.set_native(None);
    let st = state.borrow().clone();
    DivergeReport {
        outcome: session.outcome(),
        steps: session.steps(),
        clk: session.hs.intc.clock,
        state: st,
        checks_exhausted: exhausted,
    }
}
