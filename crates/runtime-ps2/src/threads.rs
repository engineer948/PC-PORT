// SPDX-License-Identifier: GPL-3.0-or-later
//! EE kernel threads and semaphores (DECISIONS D43; replaces the D33
//! placeholders).
//!
//! Clean-room from public facts in ps2sdk's headers (AFL-2.0, facts only):
//! syscall numbers (`syscallnr.h`), `ee_thread_t` / `ee_thread_status_t` /
//! `ee_sema_t` layouts, `THS_*` values, `TH_SELF = 0`, limits (`kernel.h`).
//!
//! Model: priority scheduling without time slices, like the EE kernel. Lower
//! number = higher priority; equal priorities never preempt each other.
//! Syscalls only change thread *states*; the register swap happens in
//! [`Threads::dispatch`], which the run loop calls after a syscall and its
//! IOP deliveries, never inside a nested (interrupt-like) handler call. So a
//! handler's `iSignalSema` that readies a higher-priority thread switches
//! once the handler has returned, as on hardware.
//!
//! The main thread (id 1, priority 0) is created on the first thread or
//! semaphore call; programs that never use threads run exactly as before.

use std::collections::VecDeque;

use pc_port_arch_mips::{gpr, DS, NPC, PC};
use pc_port_ir::{GuestState, RegFile};

pub const SYS_CREATE_THREAD: i32 = 0x20;
pub const SYS_DELETE_THREAD: i32 = 0x21;
pub const SYS_START_THREAD: i32 = 0x22;
pub const SYS_EXIT_THREAD: i32 = 0x23;
pub const SYS_EXIT_DELETE_THREAD: i32 = 0x24;
pub const SYS_TERMINATE_THREAD: i32 = 0x25;
pub const SYS_I_TERMINATE_THREAD: i32 = -0x26;
pub const SYS_CHANGE_THREAD_PRIORITY: i32 = 0x29;
pub const SYS_I_CHANGE_THREAD_PRIORITY: i32 = -0x2a;
pub const SYS_ROTATE_THREAD_READY_QUEUE: i32 = 0x2b;
pub const SYS_I_ROTATE_THREAD_READY_QUEUE: i32 = -0x2c;
pub const SYS_RELEASE_WAIT_THREAD: i32 = 0x2d;
pub const SYS_I_RELEASE_WAIT_THREAD: i32 = -0x2e;
pub const SYS_GET_THREAD_ID: i32 = 0x2f;
pub const SYS_I_GET_THREAD_ID: i32 = -0x2f;
pub const SYS_REFER_THREAD_STATUS: i32 = 0x30;
pub const SYS_I_REFER_THREAD_STATUS: i32 = -0x31;
pub const SYS_SUSPEND_THREAD: i32 = 0x37;
pub const SYS_I_SUSPEND_THREAD: i32 = -0x38;
pub const SYS_RESUME_THREAD: i32 = 0x39;
pub const SYS_I_RESUME_THREAD: i32 = -0x3a;
pub const SYS_SLEEP_THREAD: i32 = 0x32;
pub const SYS_WAKEUP_THREAD: i32 = 0x33;
pub const SYS_I_WAKEUP_THREAD: i32 = -0x34;
pub const SYS_CANCEL_WAKEUP_THREAD: i32 = 0x35;
pub const SYS_I_CANCEL_WAKEUP_THREAD: i32 = -0x36;
pub const SYS_CREATE_SEMA: i32 = 0x40;
pub const SYS_DELETE_SEMA: i32 = 0x41;
pub const SYS_SIGNAL_SEMA: i32 = 0x42;
pub const SYS_I_SIGNAL_SEMA: i32 = -0x43;
pub const SYS_WAIT_SEMA: i32 = 0x44;
pub const SYS_POLL_SEMA: i32 = 0x45;
pub const SYS_I_POLL_SEMA: i32 = -0x46;
pub const SYS_REFER_SEMA_STATUS: i32 = 0x47;
pub const SYS_I_REFER_SEMA_STATUS: i32 = -0x48;
pub const SYS_I_DELETE_SEMA: i32 = -0x49;

pub const THS_RUN: u32 = 0x01;
pub const THS_READY: u32 = 0x02;
pub const THS_WAIT: u32 = 0x04;
/// Reported with [`THS_WAIT`] (0x0C) when a waiting thread is suspended too.
pub const THS_SUSPEND: u32 = 0x08;
pub const THS_DORMANT: u32 = 0x10;
/// `ee_thread_status_t.waitType`: 1 = sleeping, 2 = semaphore.
const WAIT_SLEEP: u32 = 1;
const WAIT_SEMA: u32 = 2;

/// Kernel limits (`kernel.h`); id 0 is the idle thread, never handed out.
pub const MAX_THREADS: usize = 256;
pub const MAX_SEMAS: usize = 256;
pub const MAX_PRIORITY: u32 = 128;
pub const MAIN_THREAD: u32 = 1;
/// A thread function returning jumps here; the run loop turns it into
/// `ExitThread` (never a valid code address).
pub const THREAD_EXIT: u32 = 0xFFFF_FFE0;

const ERR: u32 = u32::MAX; // -1

/// Every syscall number handled here (others fall through to the HLE).
pub const THREAD_CALLS: [i32; 36] = [
    SYS_CREATE_THREAD,
    SYS_DELETE_THREAD,
    SYS_START_THREAD,
    SYS_EXIT_THREAD,
    SYS_EXIT_DELETE_THREAD,
    SYS_TERMINATE_THREAD,
    SYS_I_TERMINATE_THREAD,
    SYS_CHANGE_THREAD_PRIORITY,
    SYS_I_CHANGE_THREAD_PRIORITY,
    SYS_ROTATE_THREAD_READY_QUEUE,
    SYS_I_ROTATE_THREAD_READY_QUEUE,
    SYS_RELEASE_WAIT_THREAD,
    SYS_I_RELEASE_WAIT_THREAD,
    SYS_GET_THREAD_ID,
    SYS_I_GET_THREAD_ID,
    SYS_REFER_THREAD_STATUS,
    SYS_I_REFER_THREAD_STATUS,
    SYS_SUSPEND_THREAD,
    SYS_I_SUSPEND_THREAD,
    SYS_RESUME_THREAD,
    SYS_I_RESUME_THREAD,
    SYS_SLEEP_THREAD,
    SYS_WAKEUP_THREAD,
    SYS_I_WAKEUP_THREAD,
    SYS_CANCEL_WAKEUP_THREAD,
    SYS_I_CANCEL_WAKEUP_THREAD,
    SYS_CREATE_SEMA,
    SYS_DELETE_SEMA,
    SYS_I_DELETE_SEMA,
    SYS_SIGNAL_SEMA,
    SYS_I_SIGNAL_SEMA,
    SYS_WAIT_SEMA,
    SYS_POLL_SEMA,
    SYS_I_POLL_SEMA,
    SYS_REFER_SEMA_STATUS,
    SYS_I_REFER_SEMA_STATUS,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    None,
    Sleep,
    Sema(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Thread {
    status: u32,
    entry: u32,
    stack: u32,
    stack_size: u32,
    gp: u32,
    init_prio: u32,
    prio: u32,
    attr: u32,
    option: u32,
    wait: Wait,
    wakeups: u32,
    /// SuspendThread flag: orthogonal to run/ready/wait (reported as 0x08 or 0x0C).
    suspended: bool,
    /// Ready-queue order: lower = earlier.
    seq: u64,
    /// Saved registers; empty while the thread's registers are live.
    regs: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Sema {
    count: u32,
    max: u32,
    init: u32,
    attr: u32,
    option: u32,
    waiters: VecDeque<u32>,
}

/// Thread and semaphore tables of one run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Threads {
    threads: Vec<Option<Thread>>,
    semas: Vec<Option<Sema>>,
    /// Thread whose registers are in the guest state (0 = threads not used).
    live: u32,
    seq: u64,
    /// The live thread yielded (RotateThreadReadyQueue): equal priorities go first.
    yielded: bool,
    /// Register swaps done (run report).
    pub switches: u64,
}

/// One thread as the run report shows it (NEXT 1a: why a program stalls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: u32,
    /// `THS_*` value.
    pub status: u32,
    pub prio: u32,
    pub entry: u32,
    /// "sleep", "sema" or "" (not waiting).
    pub wait: &'static str,
    /// Semaphore id when `wait == "sema"`.
    pub wait_sema: u32,
    pub wakeups: u32,
    /// Saved pc and ra (`None` for the thread whose registers are live).
    pub pc: Option<u32>,
    pub ra: Option<u32>,
}

/// One semaphore as the run report shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemaInfo {
    pub id: u32,
    pub count: u32,
    pub max: u32,
    /// Waiting thread ids, in wake-up order.
    pub waiters: Vec<u32>,
}

/// Every thread is waiting or dormant: nothing can run (no interrupts yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadlock;

struct Mem<'a> {
    st: &'a mut GuestState,
    mask: u64,
    /// Scratchpad (0x7000_0000..), kept outside guest RAM.
    spr: &'a mut [u8],
}

const SPR_BASE: u32 = 0x7000_0000;

impl Mem<'_> {
    fn r32(&self, a: u32) -> u32 {
        u32::from_le_bytes(
            [0, 1, 2, 3].map(|i| self.st.mem[(a.wrapping_add(i) as u64 & self.mask) as usize]),
        )
    }
    fn w32(&mut self, a: u32, v: u32) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            let a = a.wrapping_add(i as u32);
            let off = a.wrapping_sub(SPR_BASE) as usize;
            if off < self.spr.len() {
                self.spr[off] = b;
            } else {
                self.st.mem[(a as u64 & self.mask) as usize] = b;
            }
        }
    }
}

/// Names of [`THREAD_CALLS`], same order (our own static strings).
const NAMES: [&str; 36] = [
    "CreateThread",
    "DeleteThread",
    "StartThread",
    "ExitThread",
    "ExitDeleteThread",
    "TerminateThread",
    "iTerminateThread",
    "ChangeThreadPriority",
    "iChangeThreadPriority",
    "RotateThreadReadyQueue",
    "iRotateThreadReadyQueue",
    "ReleaseWaitThread",
    "iReleaseWaitThread",
    "GetThreadId",
    "iGetThreadId",
    "ReferThreadStatus",
    "iReferThreadStatus",
    "SuspendThread",
    "iSuspendThread",
    "ResumeThread",
    "iResumeThread",
    "SleepThread",
    "WakeupThread",
    "iWakeupThread",
    "CancelWakeupThread",
    "iCancelWakeupThread",
    "CreateSema",
    "DeleteSema",
    "iDeleteSema",
    "SignalSema",
    "iSignalSema",
    "WaitSema",
    "PollSema",
    "iPollSema",
    "ReferSemaStatus",
    "iReferSemaStatus",
];

/// `PCPORT_TRACE_SEMA` set (non-empty): log every EE semaphore call with
/// the calling thread, `pc` and `ra` to stderr (debugging aid, D124).
fn sema_trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PCPORT_TRACE_SEMA").is_some_and(|v| !v.is_empty()))
}

/// Name of a thread/semaphore syscall number.
pub fn name(num: i32) -> Option<&'static str> {
    THREAD_CALLS
        .iter()
        .position(|&n| n == num)
        .map(|i| NAMES[i])
}

impl Thread {
    /// The status the kernel reports: suspension adds 0x08 to a waiting
    /// thread (0x0C) and replaces run/ready (0x08).
    fn reported(&self) -> u32 {
        match (self.suspended, self.status) {
            (true, THS_WAIT) => THS_WAIT | THS_SUSPEND,
            (true, THS_DORMANT) | (false, _) => self.status,
            (true, _) => THS_SUSPEND,
        }
    }
}

impl Threads {
    /// Back to dormant (exit, terminate): initial priority, no wait, no
    /// suspension, no wakeups.
    fn make_dormant(&mut self, tid: u32) {
        if let Some(t) = self.get(tid) {
            t.status = THS_DORMANT;
            t.wait = Wait::None;
            t.suspended = false;
            t.wakeups = 0;
            t.prio = t.init_prio;
        }
    }

    /// A syscall other than a status query is starting. A thread that
    /// suspended itself with nothing else able to run keeps running; the
    /// suspension is only visible to the status queries right after it
    /// (observed on hardware, ps2autotests thread/suspend) and lapses here.
    pub fn note_syscall(&mut self, num: i32) {
        if self.live == 0 || matches!(num.abs(), 0x2f..=0x31) {
            return;
        }
        let live = self.live;
        if let Some(t) = self.get(live) {
            t.suspended = false;
        }
    }

    /// Every existing thread, by id (empty if the program used no threads).
    pub fn snapshot(&self) -> Vec<ThreadInfo> {
        self.threads
            .iter()
            .enumerate()
            .filter_map(|(id, t)| {
                let t = t.as_ref()?;
                let saved = |r: pc_port_ir::RegId| t.regs.get(r.0 as usize).map(|&v| v as u32);
                let (wait, wait_sema) = match t.wait {
                    Wait::None => ("", 0),
                    Wait::Sleep => ("sleep", 0),
                    Wait::Sema(s) => ("sema", s),
                };
                Some(ThreadInfo {
                    id: id as u32,
                    status: t.reported(),
                    prio: t.prio,
                    entry: t.entry,
                    wait,
                    wait_sema,
                    wakeups: t.wakeups,
                    pc: saved(PC),
                    ra: saved(gpr(31)),
                })
            })
            .collect()
    }

    /// Every existing semaphore, by id.
    pub fn sema_snapshot(&self) -> Vec<SemaInfo> {
        self.semas
            .iter()
            .enumerate()
            .filter_map(|(id, s)| {
                let s = s.as_ref()?;
                Some(SemaInfo {
                    id: id as u32,
                    count: s.count,
                    max: s.max,
                    waiters: s.waiters.iter().copied().collect(),
                })
            })
            .collect()
    }

    pub fn live(&self) -> u32 {
        self.live
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn ensure_init(&mut self) {
        if self.live != 0 {
            return;
        }
        self.threads = vec![None, None];
        self.threads[MAIN_THREAD as usize] = Some(Thread {
            status: THS_RUN,
            entry: 0,
            stack: 0,
            stack_size: 0,
            gp: 0,
            init_prio: 0,
            prio: 0,
            attr: 0,
            option: 0,
            wait: Wait::None,
            wakeups: 0,
            suspended: false,
            seq: 0,
            regs: Vec::new(),
        });
        self.live = MAIN_THREAD;
        self.semas = vec![None]; // ids start at 1
    }

    fn get(&mut self, id: u32) -> Option<&mut Thread> {
        self.threads.get_mut(id as usize).and_then(Option::as_mut)
    }

    /// `TH_SELF` (0) = the running thread.
    fn resolve(&self, id: u32) -> u32 {
        if id == 0 {
            self.live
        } else {
            id
        }
    }

    /// Sets the return value of `tid`: live registers or its saved copy.
    fn set_v0(&mut self, st: &mut GuestState, rf: &RegFile, tid: u32, v: u32) {
        let v = v as i32 as i64 as u64;
        if tid == self.live {
            st.set_reg(rf, gpr(2), v);
        } else if let Some(t) = self.get(tid) {
            if let Some(r) = t.regs.get_mut(gpr(2).0 as usize) {
                *r = v & rf.get(gpr(2)).ty.mask();
            }
        }
    }

    fn make_ready(&mut self, tid: u32) {
        let seq = self.next_seq();
        if let Some(t) = self.get(tid) {
            t.status = THS_READY;
            t.wait = Wait::None;
            t.seq = seq;
        }
    }

    /// Ends `tid`'s wait with result `v` (taking it off a semaphore queue).
    fn release(&mut self, st: &mut GuestState, rf: &RegFile, tid: u32, v: u32) {
        if let Some(Wait::Sema(s)) = self.get(tid).map(|t| t.wait) {
            if let Some(Some(sema)) = self.semas.get_mut(s as usize) {
                sema.waiters.retain(|&w| w != tid);
            }
        }
        self.make_ready(tid);
        self.set_v0(st, rf, tid, v);
    }

    /// Handles thread/semaphore syscall `num`; `None` = not a thread call.
    /// Sets `v0` itself. The caller must run [`Threads::dispatch`] later.
    pub fn syscall(
        &mut self,
        num: i32,
        st: &mut GuestState,
        rf: &RegFile,
        mask: u64,
        spr: &mut [u8],
    ) -> Option<()> {
        let arg = |st: &GuestState, n: u8| st.reg(gpr(4 + n)) as u32;
        let (a0, a1) = (arg(st, 0), arg(st, 1));
        let is_thread_call = THREAD_CALLS.contains(&num);
        if !is_thread_call {
            return None;
        }
        self.ensure_init();
        let me = self.live;
        if sema_trace_enabled() && (0x40..=0x49).contains(&num.unsigned_abs()) {
            eprintln!(
                "ee-sema: {}({a0:#x}) thread {me} pc {:#010x} ra {:#010x}",
                name(num).unwrap_or("?"),
                st.reg(PC) as u32,
                st.reg(gpr(31)) as u32
            );
        }
        let v0 = match num {
            SYS_CREATE_THREAD => self.create_thread(&Mem { st, mask, spr }, a0),
            SYS_DELETE_THREAD => match self.get(a0) {
                Some(t) if t.status == THS_DORMANT && a0 != me => {
                    self.threads[a0 as usize] = None;
                    a0
                }
                _ => ERR,
            },
            SYS_START_THREAD => self.start_thread(a0, a1, rf),
            SYS_EXIT_THREAD | SYS_EXIT_DELETE_THREAD => {
                self.make_dormant(me);
                if num == SYS_EXIT_DELETE_THREAD && me != MAIN_THREAD {
                    self.threads[me as usize] = None;
                    self.live = u32::MAX; // registers belong to nobody now
                }
                0
            }
            SYS_TERMINATE_THREAD | SYS_I_TERMINATE_THREAD => {
                let id = self.resolve(a0);
                match self.get(id).map(|t| t.status) {
                    Some(s) if id != me && s != THS_DORMANT => {
                        self.release(st, rf, id, ERR);
                        self.make_dormant(id);
                        id
                    }
                    _ => ERR,
                }
            }
            SYS_CHANGE_THREAD_PRIORITY | SYS_I_CHANGE_THREAD_PRIORITY => {
                let id = self.resolve(a0);
                let seq = self.next_seq();
                match self.get(id) {
                    Some(t) if a1 < MAX_PRIORITY && t.status != THS_DORMANT => {
                        let old = t.prio;
                        t.prio = a1;
                        if t.status == THS_READY {
                            t.seq = seq; // tail of the new priority's queue
                        }
                        old
                    }
                    _ => ERR,
                }
            }
            SYS_ROTATE_THREAD_READY_QUEUE | SYS_I_ROTATE_THREAD_READY_QUEUE => {
                if a0 >= MAX_PRIORITY {
                    ERR
                } else {
                    let seq = self.next_seq();
                    let live_prio = self.get(me).map(|t| t.prio);
                    if live_prio == Some(a0) {
                        self.yielded = true;
                        if let Some(t) = self.get(me) {
                            t.seq = seq;
                        }
                    } else if let Some(t) = self
                        .threads
                        .iter_mut()
                        .flatten()
                        .filter(|t| t.status == THS_READY && t.prio == a0)
                        .min_by_key(|t| t.seq)
                    {
                        t.seq = seq;
                    }
                    a0
                }
            }
            SYS_RELEASE_WAIT_THREAD | SYS_I_RELEASE_WAIT_THREAD => {
                match self.get(a0).map(|t| t.status) {
                    Some(THS_WAIT) => {
                        self.release(st, rf, a0, ERR);
                        a0
                    }
                    _ => ERR,
                }
            }
            SYS_GET_THREAD_ID | SYS_I_GET_THREAD_ID => me,
            SYS_REFER_THREAD_STATUS | SYS_I_REFER_THREAD_STATUS => {
                let id = self.resolve(a0);
                match self.get(id).cloned() {
                    Some(t) => {
                        if a1 != 0 {
                            let (wt, wid) = match t.wait {
                                Wait::None => (0, 0),
                                Wait::Sleep => (WAIT_SLEEP, 0),
                                Wait::Sema(s) => (WAIT_SEMA, s),
                            };
                            let mut m = Mem { st, mask, spr };
                            let f = [
                                t.reported(),
                                t.entry,
                                t.stack,
                                t.stack_size,
                                t.gp,
                                t.init_prio,
                                t.prio,
                                t.attr,
                                t.option,
                                wt,
                                wid,
                                t.wakeups,
                            ];
                            for (i, v) in f.into_iter().enumerate() {
                                m.w32(a1.wrapping_add(4 * i as u32), v);
                            }
                        }
                        t.reported()
                    }
                    None => ERR,
                }
            }
            SYS_SLEEP_THREAD => {
                let t = self.get(me).expect("live thread exists");
                if t.wakeups > 0 {
                    t.wakeups -= 1;
                } else {
                    t.status = THS_WAIT;
                    t.wait = Wait::Sleep;
                }
                me
            }
            SYS_WAKEUP_THREAD | SYS_I_WAKEUP_THREAD => {
                let id = self.resolve(a0);
                let state = self.get(id).map(|t| (t.status, t.wait));
                match state {
                    // Self and dormant threads cannot be woken (hardware).
                    None | Some((THS_DORMANT, _)) => ERR,
                    Some(_) if id == me && num == SYS_WAKEUP_THREAD => ERR,
                    Some((_, Wait::Sleep)) => {
                        self.make_ready(id);
                        self.set_v0(st, rf, id, id);
                        id
                    }
                    Some(_) => {
                        if let Some(t) = self.get(id) {
                            t.wakeups = t.wakeups.saturating_add(1);
                        }
                        id
                    }
                }
            }
            SYS_SUSPEND_THREAD | SYS_I_SUSPEND_THREAD => {
                let id = self.resolve(a0);
                match self.get(id) {
                    Some(t) if t.status != THS_DORMANT && !t.suspended => {
                        t.suspended = true;
                        id
                    }
                    _ => ERR,
                }
            }
            SYS_RESUME_THREAD | SYS_I_RESUME_THREAD => match self.get(a0) {
                Some(t) if t.suspended && t.status != THS_DORMANT => {
                    t.suspended = false;
                    a0
                }
                _ => ERR,
            },
            SYS_CANCEL_WAKEUP_THREAD | SYS_I_CANCEL_WAKEUP_THREAD => {
                match self.get(self.resolve(a0)) {
                    Some(t) => std::mem::take(&mut t.wakeups),
                    None => ERR,
                }
            }
            SYS_CREATE_SEMA => {
                let m = Mem { st, mask, spr };
                let (max, init) = (m.r32(a0 + 4), m.r32(a0 + 8));
                let (attr, option) = (m.r32(a0 + 16), m.r32(a0 + 20));
                let sema = Sema {
                    count: init,
                    max,
                    init,
                    attr,
                    option,
                    waiters: VecDeque::new(),
                };
                match self.semas.iter().skip(1).position(Option::is_none) {
                    Some(i) => {
                        self.semas[i + 1] = Some(sema);
                        i as u32 + 1
                    }
                    None if self.semas.len() < MAX_SEMAS => {
                        self.semas.push(Some(sema));
                        self.semas.len() as u32 - 1
                    }
                    None => ERR,
                }
            }
            SYS_DELETE_SEMA | SYS_I_DELETE_SEMA => match self.sema(a0).map(|s| s.waiters.clone()) {
                Some(waiters) => {
                    for w in waiters {
                        self.release(st, rf, w, ERR);
                    }
                    self.semas[a0 as usize] = None;
                    a0
                }
                None => ERR,
            },
            SYS_SIGNAL_SEMA | SYS_I_SIGNAL_SEMA => {
                let waiter = match self.sema(a0) {
                    Some(s) => match s.waiters.pop_front() {
                        Some(w) => Some(w),
                        None => {
                            s.count = s.count.saturating_add(1);
                            None
                        }
                    },
                    None => return self.finish(st, rf, me, ERR),
                };
                if let Some(w) = waiter {
                    self.make_ready(w);
                    self.set_v0(st, rf, w, a0);
                }
                a0
            }
            SYS_WAIT_SEMA => {
                let blocked = match self.sema(a0) {
                    Some(s) if s.count > 0 => {
                        s.count -= 1;
                        false
                    }
                    Some(s) => {
                        s.waiters.push_back(me);
                        true
                    }
                    None => return self.finish(st, rf, me, ERR),
                };
                if blocked {
                    let t = self.get(me).expect("live thread exists");
                    t.status = THS_WAIT;
                    t.wait = Wait::Sema(a0);
                }
                a0 // also the value a blocked thread gets when signalled
            }
            SYS_POLL_SEMA | SYS_I_POLL_SEMA => match self.sema(a0) {
                Some(s) if s.count > 0 => {
                    s.count -= 1;
                    a0
                }
                _ => ERR,
            },
            SYS_REFER_SEMA_STATUS | SYS_I_REFER_SEMA_STATUS => match self.sema(a0).cloned() {
                Some(s) => {
                    let mut m = Mem { st, mask, spr };
                    let f = [
                        s.count,
                        s.max,
                        s.init,
                        s.waiters.len() as u32,
                        s.attr,
                        s.option,
                    ];
                    for (i, v) in f.into_iter().enumerate() {
                        m.w32(a1.wrapping_add(4 * i as u32), v);
                    }
                    a0
                }
                None => ERR,
            },
            _ => unreachable!("filtered above"),
        };
        self.finish(st, rf, me, v0)
    }

    fn finish(&mut self, st: &mut GuestState, rf: &RegFile, me: u32, v0: u32) -> Option<()> {
        if self.live == me {
            st.set_reg(rf, gpr(2), v0 as i32 as i64 as u64);
        }
        Some(())
    }

    fn sema(&mut self, id: u32) -> Option<&mut Sema> {
        self.semas.get_mut(id as usize).and_then(Option::as_mut)
    }

    /// `CreateThread(ee_thread_t *)` → id (dormant thread) or -1.
    fn create_thread(&mut self, m: &Mem, p: u32) -> u32 {
        let prio = m.r32(p + 0x14);
        if prio >= MAX_PRIORITY {
            return ERR;
        }
        let t = Thread {
            status: THS_DORMANT,
            entry: m.r32(p + 4),
            stack: m.r32(p + 8),
            stack_size: m.r32(p + 0xC),
            gp: m.r32(p + 0x10),
            init_prio: prio,
            prio,
            attr: m.r32(p + 0x1C),
            option: m.r32(p + 0x20),
            wait: Wait::None,
            wakeups: 0,
            suspended: false,
            seq: 0,
            regs: Vec::new(),
        };
        let free = self.threads.iter().skip(2).position(Option::is_none);
        match free {
            Some(i) => {
                self.threads[i + 2] = Some(t);
                i as u32 + 2
            }
            None if self.threads.len() < MAX_THREADS => {
                self.threads.push(Some(t));
                self.threads.len() as u32 - 1
            }
            None => ERR,
        }
    }

    /// `StartThread(id, arg)`: fresh registers, `a0 = arg`, `ra` =
    /// [`THREAD_EXIT`], `sp` = 16-byte aligned stack top, COP0 Status =
    /// [`crate::INITIAL_STATUS`].
    fn start_thread(&mut self, id: u32, arg: u32, rf: &RegFile) -> u32 {
        let seq = self.next_seq();
        let Some(t) = self.get(id) else { return ERR };
        if t.status != THS_DORMANT {
            return ERR;
        }
        let mut s = GuestState {
            regs: vec![0; rf.len()],
            mem: Vec::new(),
        };
        let sx = |v: u32| v as i32 as i64 as u64;
        let sp = t.stack.wrapping_add(t.stack_size) & !15;
        s.set_reg(rf, PC, t.entry as u64);
        s.set_reg(rf, NPC, t.entry.wrapping_add(4) as u64);
        s.set_reg(rf, DS, 0);
        s.set_reg(rf, gpr(4), sx(arg));
        s.set_reg(rf, gpr(28), sx(t.gp));
        s.set_reg(rf, gpr(29), sx(sp));
        s.set_reg(rf, gpr(31), sx(THREAD_EXIT));
        // A new thread runs in user mode with interrupts enabled (D119).
        s.set_reg(
            rf,
            pc_port_arch_mips::cop0(pc_port_arch_mips::COP0_STATUS),
            crate::INITIAL_STATUS as u64,
        );
        t.regs = s.regs;
        t.status = THS_READY;
        t.prio = t.init_prio;
        t.wakeups = 0;
        t.seq = seq;
        id
    }

    /// `ExitThread` for a thread function that returned to [`THREAD_EXIT`].
    pub fn exit_live(&mut self) {
        let me = self.live;
        self.make_dormant(me);
    }

    /// Runs the highest-priority runnable thread: swaps registers if it is
    /// not the live one. No-op while threads are unused.
    pub fn dispatch(&mut self, st: &mut GuestState) -> Result<(), Deadlock> {
        if self.live == 0 {
            return Ok(());
        }
        let runnable = |t: &Thread| (t.status == THS_RUN || t.status == THS_READY) && !t.suspended;
        let Some(best_prio) = self
            .threads
            .iter()
            .flatten()
            .filter(|t| runnable(t))
            .map(|t| t.prio)
            .min()
        else {
            // The running thread suspended itself and nothing else can run:
            // it keeps the CPU (see `note_syscall`).
            let live = self.live;
            if self
                .get(live)
                .is_some_and(|t| t.suspended && t.status == THS_RUN)
            {
                return Ok(());
            }
            return Err(Deadlock);
        };
        let live = self.live;
        let live_ok = self
            .get(live)
            .is_some_and(|t| runnable(t) && t.prio == best_prio);
        let next = if live_ok && !self.yielded {
            live
        } else {
            (0..self.threads.len() as u32)
                .filter(|&i| {
                    self.threads[i as usize]
                        .as_ref()
                        .is_some_and(|t| runnable(t) && t.prio == best_prio)
                })
                .min_by_key(|&i| self.threads[i as usize].as_ref().map_or(0, |t| t.seq))
                .expect("a runnable thread exists")
        };
        self.yielded = false;
        if next != live {
            let regs =
                std::mem::take(&mut self.threads[next as usize].as_mut().expect("exists").regs);
            let old = std::mem::replace(&mut st.regs, regs);
            if let Some(t) = self.get(live) {
                t.regs = old;
                if t.status == THS_RUN {
                    t.status = THS_READY;
                }
            }
            self.live = next;
            self.switches += 1;
        }
        if let Some(t) = self.get(next) {
            t.status = THS_RUN;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_arch_mips::MipsArch;
    use pc_port_core::Arch;
    use pc_port_ir::{Endian, MemModel};

    struct T {
        th: Threads,
        st: GuestState,
        rf: RegFile,
        mask: u64,
        spr: Vec<u8>,
    }

    impl T {
        fn new() -> T {
            let rf = MipsArch::new().reg_file().clone();
            let mm = MemModel::new(1 << 16, Endian::Little);
            let st = GuestState::new(&rf, &mm);
            T {
                th: Threads::default(),
                st,
                rf,
                mask: mm.mask(),
                spr: vec![0; 0x4000],
            }
        }
        /// Calls `num(a0, a1)`, dispatches, returns the live thread's v0.
        fn call(&mut self, num: i32, a0: u32, a1: u32) -> i32 {
            self.st.set_reg(&self.rf, gpr(4), a0 as u64);
            self.st.set_reg(&self.rf, gpr(5), a1 as u64);
            self.th.note_syscall(num);
            assert!(self
                .th
                .syscall(num, &mut self.st, &self.rf, self.mask, &mut self.spr)
                .is_some());
            let v0 = self.st.reg(gpr(2)) as u32 as i32;
            self.th.dispatch(&mut self.st).expect("no deadlock");
            v0
        }
        fn w32(&mut self, a: u32, v: u32) {
            self.st.mem[a as usize..a as usize + 4].copy_from_slice(&v.to_le_bytes());
        }
        /// A dormant thread with priority `prio` (entry = 0x1000 * n).
        fn thread(&mut self, prio: u32) -> u32 {
            self.w32(0x100 + 4, 0x1000 * (self.th.threads.len() as u32 + 1));
            self.w32(0x100 + 0x14, prio);
            self.call(SYS_CREATE_THREAD, 0x100, 0) as u32
        }
    }

    #[test]
    fn equal_priority_never_preempts_but_rotate_yields() {
        let mut t = T::new();
        let a = t.thread(0);
        let b = t.thread(0);
        // Main yields first (its queue position moves behind nobody yet).
        assert_eq!(t.call(SYS_ROTATE_THREAD_READY_QUEUE, 0, 0), 0);
        assert_eq!(t.th.live(), MAIN_THREAD);
        t.call(SYS_START_THREAD, a, 0);
        t.call(SYS_START_THREAD, b, 0);
        assert_eq!(t.th.live(), MAIN_THREAD, "equal priority must not preempt");
        t.call(SYS_ROTATE_THREAD_READY_QUEUE, 0, 0);
        assert_eq!(t.th.live(), a);
        t.call(SYS_ROTATE_THREAD_READY_QUEUE, 0, 0);
        assert_eq!(t.th.live(), b);
        t.call(SYS_ROTATE_THREAD_READY_QUEUE, 0, 0);
        assert_eq!(t.th.live(), MAIN_THREAD);
        assert_eq!(t.th.switches, 3);
    }

    #[test]
    fn sleep_wakeup_counts_and_higher_priority_preempts() {
        let mut t = T::new();
        t.call(SYS_CHANGE_THREAD_PRIORITY, 0, 5);
        let a = t.thread(1);
        assert_eq!(t.call(SYS_WAKEUP_THREAD, a, 0), -1); // dormant: refused
        t.call(SYS_START_THREAD, a, 0); // StartThread clears the count
        assert_eq!(t.th.live(), a, "priority 1 preempts priority 5");
        t.call(SYS_SLEEP_THREAD, 0, 0);
        assert_eq!(t.th.live(), MAIN_THREAD);
        assert_eq!(t.call(SYS_WAKEUP_THREAD, a, 0), a as i32);
        assert_eq!(t.th.live(), a);
        assert_eq!(t.st.reg(gpr(2)) as u32, a, "SleepThread returns the id");
        // A wakeup while running is remembered: the next sleep returns at once.
        t.call(SYS_I_WAKEUP_THREAD, a, 0);
        t.call(SYS_SLEEP_THREAD, 0, 0);
        assert_eq!(t.th.live(), a);
        assert_eq!(t.call(SYS_GET_THREAD_ID, 0, 0), a as i32);
        assert_eq!(t.call(SYS_CHANGE_THREAD_PRIORITY, 0, 9), 1);
        assert_eq!(t.th.live(), MAIN_THREAD);
    }

    #[test]
    fn delete_sema_releases_waiters_with_an_error() {
        let mut t = T::new();
        t.w32(0x80 + 4, 1); // max 1, init 0
        let s = t.call(SYS_CREATE_SEMA, 0x80, 0) as u32;
        assert_eq!(t.call(SYS_POLL_SEMA, s, 0), -1);
        let a = t.thread(0);
        t.call(SYS_START_THREAD, a, 0);
        t.call(SYS_CHANGE_THREAD_PRIORITY, 0, 3); // → a runs
        assert_eq!(t.th.live(), a);
        t.call(SYS_WAIT_SEMA, s, 0); // a blocks → main
        assert_eq!(t.th.live(), MAIN_THREAD);
        assert_eq!(t.call(SYS_REFER_SEMA_STATUS, s, 0x200), s as i32);
        assert_eq!(t.st.mem[0x20C], 1, "one waiter");
        assert_eq!(t.call(SYS_DELETE_SEMA, s, 0), s as i32); // a preempts
        assert_eq!(t.th.live(), a);
        assert_eq!(t.st.reg(gpr(2)) as u32 as i32, -1, "WaitSema failed");
        assert_eq!(t.call(SYS_SIGNAL_SEMA, s, 0), -1, "deleted");
        assert_eq!(name(SYS_I_SIGNAL_SEMA), Some("iSignalSema"));
        assert_eq!(name(0x43), None);
    }

    #[test]
    fn snapshot_shows_states_waits_and_saved_pcs() {
        let mut t = T::new();
        assert!(t.th.snapshot().is_empty());
        t.w32(0x80 + 4, 2); // max 2, init 0
        let s = t.call(SYS_CREATE_SEMA, 0x80, 0) as u32;
        let a = t.thread(0);
        let b = t.thread(7);
        t.call(SYS_START_THREAD, a, 0);
        t.call(SYS_CHANGE_THREAD_PRIORITY, 0, 3); // → a runs
        t.call(SYS_WAIT_SEMA, s, 0); // a blocks → main
        let snap = t.th.snapshot();
        let by = |id: u32| snap.iter().find(|i| i.id == id).unwrap().clone();
        let m = by(MAIN_THREAD);
        assert_eq!((m.status, m.prio, m.wait, m.pc), (THS_RUN, 3, "", None));
        let ia = by(a);
        assert_eq!(
            (ia.status, ia.prio, ia.wait, ia.wait_sema),
            (THS_WAIT, 0, "sema", s)
        );
        // Saved registers: a never ran an instruction, so pc = entry,
        // ra = the thread-exit address.
        assert_eq!(ia.entry % 0x1000, 0);
        assert_eq!((ia.pc, ia.ra), (Some(ia.entry), Some(THREAD_EXIT)));
        let ib = by(b);
        assert_eq!((ib.status, ib.prio, ib.wait), (THS_DORMANT, 7, ""));
        assert_eq!(
            t.th.sema_snapshot(),
            [SemaInfo {
                id: s,
                count: 0,
                max: 2,
                waiters: vec![a],
            }]
        );
    }
    /// Status as ReferThreadStatus reports it (return value and struct).
    fn status(t: &mut T, id: u32) -> u32 {
        let r = t.call(SYS_REFER_THREAD_STATUS, id, 0x300) as u32;
        assert_eq!(t.st.mem[0x300] as u32, r & 0xFF);
        r
    }

    /// Suspend adds 0x08 (0x0C when waiting, 0x08 alone for ready), only
    /// non-dormant, not-yet-suspended threads can be suspended, and only
    /// suspended ones resumed.
    #[test]
    fn suspend_and_resume_rules_and_status_bits() {
        let mut t = T::new();
        let a = t.thread(5);
        assert_eq!(t.call(SYS_SUSPEND_THREAD, a, 0), -1, "dormant");
        assert_eq!(t.call(SYS_RESUME_THREAD, a, 0), -1, "not suspended");
        t.call(SYS_START_THREAD, a, 0);
        assert_eq!(status(&mut t, a), THS_READY);
        assert_eq!(t.call(SYS_SUSPEND_THREAD, a, 0), a as i32);
        assert_eq!(status(&mut t, a), THS_SUSPEND);
        assert_eq!(t.call(SYS_I_SUSPEND_THREAD, a, 0), -1, "already suspended");
        assert_eq!(t.call(SYS_RESUME_THREAD, a, 0), a as i32);
        assert_eq!(status(&mut t, a), THS_READY);
        assert_eq!(t.call(SYS_RESUME_THREAD, a, 0), -1);
        assert_eq!(t.call(SYS_SUSPEND_THREAD, 0xFFFF_FFFF, 0), -1, "bad id");
        // A suspended thread never runs, even when it is the best priority.
        t.call(SYS_SUSPEND_THREAD, a, 0);
        t.call(SYS_CHANGE_THREAD_PRIORITY, 0, 9);
        assert_eq!(t.th.live(), MAIN_THREAD);
        t.call(SYS_RESUME_THREAD, a, 0);
        assert_eq!(t.th.live(), a);
        // Waiting + suspended = 0x0C; releasing the wait leaves 0x08.
        t.call(SYS_SLEEP_THREAD, 0, 0);
        assert_eq!(t.th.live(), MAIN_THREAD);
        assert_eq!(status(&mut t, a), THS_WAIT);
        t.call(SYS_SUSPEND_THREAD, a, 0);
        assert_eq!(status(&mut t, a), THS_WAIT | THS_SUSPEND);
        t.call(SYS_WAKEUP_THREAD, a, 0);
        assert_eq!(status(&mut t, a), THS_SUSPEND);
        assert_eq!(t.st.mem[0x300 + 36], 0, "wakeup count stays 0");
    }

    /// A lone thread that suspends itself keeps running; the suspension
    /// shows in status queries until the next other syscall.
    #[test]
    fn self_suspend_is_visible_until_the_next_call() {
        let mut t = T::new();
        assert_eq!(t.call(SYS_SUSPEND_THREAD, 0, 0), MAIN_THREAD as i32);
        assert_eq!(status(&mut t, 0), THS_SUSPEND);
        t.call(SYS_GET_THREAD_ID, 0, 0);
        assert_eq!(status(&mut t, 0), THS_SUSPEND);
        t.call(SYS_CANCEL_WAKEUP_THREAD, 0, 0);
        assert_eq!(status(&mut t, 0), THS_RUN);
    }

    /// Terminate and exit return to the initial priority and clear wait,
    /// suspension and wakeups; terminating self or a dormant thread fails;
    /// waking a dormant thread fails.
    #[test]
    fn terminate_and_exit_reset_the_thread() {
        let mut t = T::new();
        let a = t.thread(5);
        assert_eq!(t.call(SYS_TERMINATE_THREAD, a, 0), -1, "dormant");
        assert_eq!(t.call(SYS_TERMINATE_THREAD, 0, 0), -1, "self");
        t.call(SYS_START_THREAD, a, 0);
        t.call(SYS_CHANGE_THREAD_PRIORITY, a, 60);
        t.call(SYS_WAKEUP_THREAD, a, 0);
        t.call(SYS_SUSPEND_THREAD, a, 0);
        assert_eq!(t.call(SYS_TERMINATE_THREAD, a, 0), a as i32);
        assert_eq!(status(&mut t, a), THS_DORMANT);
        assert_eq!(
            t.call(SYS_REFER_THREAD_STATUS, a, 0x300),
            THS_DORMANT as i32
        );
        let word = |t: &T, i: usize| t.st.mem[0x300 + 4 * i];
        assert_eq!((word(&t, 5), word(&t, 6)), (5, 5), "initial priority");
        assert_eq!(word(&t, 11), 0, "wakeups cleared");
        assert_eq!(t.call(SYS_WAKEUP_THREAD, a, 0), -1);
        assert_eq!(t.call(SYS_RESUME_THREAD, a, 0), -1, "suspension cleared");
        // ExitThread of a thread whose priority was changed.
        t.call(SYS_START_THREAD, a, 0);
        t.call(SYS_CHANGE_THREAD_PRIORITY, a, 60);
        t.th.live = a;
        t.th.exit_live();
        t.th.live = MAIN_THREAD;
        t.call(SYS_REFER_THREAD_STATUS, a, 0x300);
        assert_eq!(word(&t, 6), 5);
    }

    /// ReferThreadStatus may write into the scratchpad and take a null
    /// pointer.
    #[test]
    fn refer_status_writes_scratchpad_and_accepts_null() {
        let mut t = T::new();
        assert_eq!(t.call(SYS_REFER_THREAD_STATUS, 0, 0), THS_RUN as i32);
        assert_eq!(t.call(SYS_REFER_THREAD_STATUS, 0, SPR_BASE + 0x10), 1);
        assert_eq!(t.spr[0x10], THS_RUN as u8);
        assert_eq!(t.st.mem[0x10], 0, "not RAM");
    }
}
