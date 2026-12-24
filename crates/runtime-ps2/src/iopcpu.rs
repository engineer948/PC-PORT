// SPDX-License-Identifier: GPL-3.0-or-later
//! IOP CPU (DECISIONS D104): runs IRX modules the program loads itself on
//! the reference MIPS interpreter, with the IOP kernel libraries in Rust.
//!
//! - **CPU**: the R5900 interpreter (a superset of the IOP's MIPS I; 32-bit
//!   results stay sign-extended in the 64-bit registers, which keeps compares
//!   consistent). Its own [`GuestState`] and a 2 MiB memory model (kseg0/kseg1
//!   addresses wrap with `& 0x1FFFFF`); IOP RAM is [`crate::iop::HleIop`]'s
//!   RAM, moved into the CPU state for the length of a session
//!   ([`HleIop::with_cpu`]). Instructions are fetched from a [`CodeImage`]
//!   with one segment per loaded module's text, never from RAM. Hardware
//!   registers (anything above the RAM mirrors) read 0 and ignore writes,
//!   except the 1 KiB scratchpad. UNVERIFIED: no load-delay slots (iop-gcc
//!   fills them), no interrupts, no `RFE`.
//! - **Imports**: a module's import stubs (`jr ra` + `addiu $0,$0,N`) are
//!   recorded at load time; when the pc reaches one, the library function
//!   runs: another module's export (`RegisterLibraryEntries`) if one is
//!   registered under that name, else the Rust HLE ([`crate::ioplibs`]).
//!   Unknown functions are counted and return 0.
//! - **Threads**: priority scheduling (lower number = higher priority),
//!   switches only at library calls (a call that wakes a higher-priority
//!   thread preempts the caller) or when a thread blocks; no time slicing.
//!   IOP time = executed instructions, pulled up to EE clock / 8 at every
//!   session (36.864 MHz vs 294.912 MHz).
//! - **RPC**: `sceSifRegisterRpc` servers are found by the HLE's bind; a call
//!   queues a request on the server's queue and wakes the thread in
//!   `sceSifRpcLoop`, which runs `func(fno, buf, size)` as a nested frame on
//!   that thread; on return the reply bytes go to the EE and RPC_END is sent.
//! - **Modules**: `start(argc, argv)` runs on a loader thread (priority 88,
//!   like the LOADFILE server thread); `NO_RESIDENT_END` frees the module.
//!
//! Structure layouts and function numbers are facts from ps2sdk's public
//! headers (`irx.h`, `loadcore.h`, `thbase.h`, `sifrpc-common.h`, …, AFL-2.0:
//! facts only, no code copied; CREDITS.md).

use std::collections::{BTreeMap, VecDeque};

use pc_port_arch_mips::{gpr, interp, MipsArch, DS, NPC, PC};
use pc_port_core::{image::Segment, Arch, CodeImage, StepResult};
use pc_port_ir::{Endian, GuestState, MemModel, RegFile};

use crate::iop::{HleIop, IOP_RAM_SIZE};
use crate::irx;

/// IOP instructions per EE VSync (36.864 MHz / 60 Hz).
pub const IOP_VSYNC_BUDGET: u64 = 614_400;
/// Instruction budget of a session started by an EE command (an RPC call
/// to a module server, a module load).
pub const IOP_CALL_BUDGET: u64 = 4 * IOP_VSYNC_BUDGET;
/// EE clocks per IOP clock.
pub const EE_PER_IOP_CLOCK: u64 = 8;
/// IOP clocks per millisecond (36.864 MHz).
pub const IOP_CLOCKS_PER_MS: u64 = 36_864;

/// Return addresses the HLE recognises (never code: no segment there).
pub const THREAD_EXIT: u32 = 0xFFFF_FF00;
pub const LOADER_EXIT: u32 = 0xFFFF_FF10;
pub const FRAME_RETURN: u32 = 0xFFFF_FF20;
pub const ISR_EXIT: u32 = 0xFFFF_FF30;
const MAGIC_BASE: u32 = 0xFFFF_FF00;

/// Priority of the thread that runs a module's `start` (ps2sdk's
/// LOADFILE server thread uses 88).
pub const LOADER_PRIORITY: u32 = 88;
const LOADER_STACK: u32 = 0x4000;
const ISR_STACK: u32 = 0x2000;
const ISR_PRIORITY: u32 = 0;
pub const MAX_THREADS: usize = 256;
pub const MAX_SEMAS: usize = 256;
pub const MAX_EVENTS: usize = 256;
const MAX_SERVERS: usize = 64;
const MAX_QUEUES: usize = 64;
const MAX_REQUESTS: usize = 64;
const MAX_FRAMES: usize = 8;
const MAX_LIBS: usize = 64;
pub const MAX_CMD_HANDLERS: usize = 64;
const MAX_PENDING_ISR: usize = 64;
pub const MAX_RUN_MODULES: usize = 64;
const SCRATCH_SIZE: usize = 0x400;
const RAM_MASK: u32 = IOP_RAM_SIZE as u32 - 1;

pub const V0: u8 = 2;
pub const A0: u8 = 4;
pub const GP: u8 = 28;
pub const SP: u8 = 29;
pub const RA: u8 = 31;

/// Kernel error codes (ps2sdk `kerr.h`, facts only).
pub const KE_OK: i32 = 0;
pub const KE_ERROR: i32 = -1;
pub const KE_ILLEGAL_CONTEXT: i32 = -100;
/// timrman errors (ps2sdk `kerr.h`, facts only; D109).
pub const KE_NO_TIMER: i32 = -150;
pub const KE_ILLEGAL_TIMERID: i32 = -151;
pub const KE_ILLEGAL_OBJECT: i32 = -201;
pub const KE_LIBRARY_FOUND: i32 = -212;
pub const KE_LIBRARY_NOTFOUND: i32 = -213;
pub const KE_NO_MEMORY: i32 = -400;
pub const KE_ILLEGAL_ENTRY: i32 = -402;
pub const KE_ILLEGAL_PRIORITY: i32 = -403;
pub const KE_ILLEGAL_STACK_SIZE: i32 = -404;
pub const KE_ILLEGAL_THID: i32 = -406;
pub const KE_UNKNOWN_THID: i32 = -407;
pub const KE_UNKNOWN_SEMID: i32 = -408;
pub const KE_UNKNOWN_EVFID: i32 = -409;
pub const KE_DORMANT: i32 = -413;
pub const KE_NOT_DORMANT: i32 = -414;
pub const KE_NOT_WAIT: i32 = -416;
pub const KE_RELEASE_WAIT: i32 = -418;
pub const KE_SEMA_ZERO: i32 = -419;
pub const KE_SEMA_OVF: i32 = -420;
pub const KE_EVF_COND: i32 = -421;
pub const KE_EVF_MULTI: i32 = -422;
pub const KE_EVF_ILPAT: i32 = -423;
pub const KE_WAIT_DELETE: i32 = -425;

/// `start` return values (low two bits).
pub const RESIDENT_END: u32 = 0;
pub const NO_RESIDENT_END: u32 = 1;

/// Why a thread waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Sleep,
    /// Until IOP time reaches this clock.
    Delay(u64),
    Sema(u32),
    Event {
        id: u32,
        bits: u32,
        mode: u32,
        res: u32,
    },
    /// In `sceSifRpcLoop(qd)` with no request: woken (to run the stub again)
    /// when one arrives.
    RpcLoop(u32),
    /// `WaitVblankStart` & co.: until the next guest VSync.
    Vblank,
    /// `sceSifGetOtherData`: until the runtime copied the EE data (D113).
    EeRead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThState {
    Dormant,
    Ready,
    Wait(Wait),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThKind {
    Normal,
    /// Runs a module's `start` (index into [`IopCpu::modules`]).
    Loader(usize),
    /// A handler run in interrupt context (SIF command handler, CD callback).
    Isr,
}

/// One RPC call waiting for (or being served by) a module server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub sd: u32,
    pub fno: u32,
    pub size: u32,
    pub recvbuf: u32,
    pub rsize: u32,
    /// The EE's call packet (for the RPC_END answer).
    pub packet: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameKind {
    /// `sceSifExecRequest`: returns to the caller.
    Exec(Request),
    /// `sceSifRpcLoop`: returns to the loop stub (which runs again).
    Loop(Request),
    /// `StartModule` / `LoadStartModule` from IOP code: `result` is the
    /// caller's result pointer (0 = none).
    Start { module: usize, result: u32 },
}

/// A nested guest call on a thread: registers to restore when it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub saved: Vec<u64>,
    pub kind: FrameKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: u32,
    pub attr: u32,
    pub option: u32,
    pub entry: u32,
    pub stack: u32,
    pub stack_size: u32,
    pub gp: u32,
    pub init_prio: u32,
    pub prio: u32,
    pub state: ThState,
    /// Saved registers (the running thread's live in [`IopCpu::st`]).
    pub regs: Vec<u64>,
    pub wakeups: u32,
    pub frames: Vec<Frame>,
    /// Ready-queue order among equal priorities.
    pub seq: u64,
    pub kind: ThKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sema {
    pub attr: u32,
    pub option: u32,
    pub init: i32,
    pub max: i32,
    pub count: i32,
    /// Waiting thread ids in arrival order.
    pub waiters: VecDeque<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFlag {
    pub attr: u32,
    pub option: u32,
    pub init: u32,
    pub bits: u32,
    pub waiters: Vec<u32>,
}

/// A `sceSifRegisterRpc` server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub sd: u32,
    pub sid: u32,
    pub func: u32,
    pub buf: u32,
    pub cfunc: u32,
    pub cbuf: u32,
    pub qd: u32,
    /// Request taken by `sceSifGetNextRequest`, run by `sceSifExecRequest`.
    pub current: Option<Request>,
}

/// A `sceSifSetRpcQueue` queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queue {
    pub qd: u32,
    pub thread: u32,
    pub active: bool,
    pub pending: VecDeque<Request>,
}

/// A library registered by a module (`RegisterLibraryEntries`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportLib {
    pub name: [u8; 8],
    /// IOP address of the export table (magic word).
    pub table: u32,
}

/// A module loaded on the IOP CPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunModule {
    /// LOADFILE/module id (index into the report list is `id - 1`).
    pub id: u32,
    pub base: u32,
    pub size: u32,
    pub text_size: u32,
    pub entry: u32,
    pub gp: u32,
    pub alive: bool,
}

/// The IOP CPU and kernel state. Lives in `HleIop::cpu`; dropped by an IOP
/// reboot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IopCpu {
    pub rf: RegFile,
    pub mm: MemModel,
    /// Live registers of the current thread; `mem` holds IOP RAM only during
    /// a session.
    pub st: GuestState,
    pub image: CodeImage,
    pub modules: Vec<RunModule>,
    /// Import stub address → (library, function number).
    pub stubs: BTreeMap<u32, ([u8; 8], u16)>,
    pub libs: Vec<ExportLib>,
    /// Thread slots (never shifted, so indices stay valid).
    pub threads: Vec<Option<Thread>>,
    pub cur: Option<usize>,
    next_tid: u32,
    seq: u64,
    pub semas: Vec<Option<Sema>>,
    pub events: Vec<Option<EventFlag>>,
    pub servers: Vec<Server>,
    pub queues: Vec<Queue>,
    /// `sceSifAddCmdHandler`: (cid, handler, harg).
    pub cmd_handlers: Vec<(u32, u32, u32)>,
    /// `RegisterIntrHandler`: (irq, mode, handler, arg); never invoked.
    pub intr_handlers: Vec<(u32, u32, u32, u32)>,
    /// `sceCdCallback` function (0 = none).
    pub cd_callback: u32,
    /// `RegisterVblankHandler`: (handler, arg), run every VSync.
    pub vblank_handlers: Vec<(u32, u32)>,
    /// timrman hardware timers (D109).
    pub hard_timers: Vec<HardTimer>,
    /// sysclib `strtok` position (0 = none).
    pub strtok_next: u32,
    /// libsd transfer interrupt handlers per DMA channel: (handler, arg).
    pub sd_trans: [(u32, u32); 2],
    /// sio2man transfer-lock semaphore id (0 = not created yet, D114).
    pub sio2_lock: u32,
    /// Handlers to run in interrupt context: (entry, a0..a3).
    pub pending_isr: VecDeque<(u32, [u32; 4])>,
    isr_stack: u32,
    /// IOP RAM buffer for SIF command packets handed to command handlers.
    cmd_buf: u32,
    /// IOP clock (instructions).
    pub time: u64,
    pub scratch: Vec<u8>,
    pub hw_accesses: u64,
    pub dma_id: u32,
}

impl Default for IopCpu {
    fn default() -> Self {
        let rf = MipsArch::new().reg_file().clone();
        let mm = MemModel::new(IOP_RAM_SIZE as u64, Endian::Little);
        let st = GuestState {
            regs: vec![0; rf.len()],
            mem: Vec::new(),
        };
        IopCpu {
            rf,
            mm,
            st,
            image: CodeImage {
                arch: pc_port_arch_mips::ARCH_NAME.into(),
                format: "irx".into(),
                entry: 0,
                segments: Vec::new(),
                symbols: Vec::new(),
                strings: Vec::new(),
            },
            modules: Vec::new(),
            stubs: BTreeMap::new(),
            libs: Vec::new(),
            threads: Vec::new(),
            cur: None,
            next_tid: 0,
            seq: 0,
            semas: Vec::new(),
            events: Vec::new(),
            servers: Vec::new(),
            queues: Vec::new(),
            cmd_handlers: Vec::new(),
            intr_handlers: Vec::new(),
            cd_callback: 0,
            vblank_handlers: Vec::new(),
            hard_timers: Vec::new(),
            sd_trans: [(0, 0); 2],
            strtok_next: 0,
            sio2_lock: 0,
            pending_isr: VecDeque::new(),
            isr_stack: 0,
            cmd_buf: 0,
            time: 0,
            scratch: vec![0; SCRATCH_SIZE],
            hw_accesses: 0,
            dma_id: 0,
        }
    }
}

fn sx(v: u32) -> u64 {
    v as i32 as i64 as u64
}

/// The IOP's view of memory-mapped hardware: the scratchpad is RAM, every
/// other register reads 0 and ignores writes (counted).
struct IopBus<'a> {
    scratch: &'a mut [u8],
    hw: u64,
}

impl IopBus<'_> {
    fn claims(addr: u32) -> bool {
        addr & 0x1FFF_FFFF >= 0x0080_0000
    }
    fn scratch_off(addr: u32) -> Option<usize> {
        let phys = addr & 0x1FFF_FFFF;
        (0x1F80_0000..0x1F80_0000 + SCRATCH_SIZE as u32)
            .contains(&phys)
            .then_some((phys & 0x3FF) as usize)
    }
}

impl interp::Bus for IopBus<'_> {
    fn read(&mut self, _: &mut [u8], addr: u32, bytes: u32) -> Option<u64> {
        if !Self::claims(addr) {
            return None;
        }
        if let Some(o) = Self::scratch_off(addr) {
            let mut v = 0u64;
            for i in 0..bytes as usize {
                v |= (self.scratch[(o + i) & 0x3FF] as u64) << (8 * i);
            }
            return Some(v);
        }
        self.hw += 1;
        Some(0)
    }
    fn write(&mut self, _: &mut [u8], addr: u32, bytes: u32, v: u64) -> bool {
        if !Self::claims(addr) {
            return false;
        }
        if let Some(o) = Self::scratch_off(addr) {
            for i in 0..bytes as usize {
                self.scratch[(o + i) & 0x3FF] = (v >> (8 * i)) as u8;
            }
        } else {
            self.hw += 1;
        }
        true
    }
}

impl IopCpu {
    // ---- memory (valid during a session) ----

    pub fn r8(&self, a: u32) -> u8 {
        self.st
            .mem
            .get((a & RAM_MASK) as usize)
            .copied()
            .unwrap_or(0)
    }
    pub fn r16(&self, a: u32) -> u16 {
        u16::from_le_bytes([self.r8(a), self.r8(a.wrapping_add(1))])
    }
    pub fn r32(&self, a: u32) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|i| self.r8(a.wrapping_add(i))))
    }
    pub fn w8(&mut self, a: u32, v: u8) {
        if let Some(b) = self.st.mem.get_mut((a & RAM_MASK) as usize) {
            *b = v;
        }
    }
    pub fn w32(&mut self, a: u32, v: u32) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.w8(a.wrapping_add(i as u32), b);
        }
    }
    pub fn read_bytes(&self, a: u32, n: u32) -> Vec<u8> {
        let n = n.min(IOP_RAM_SIZE as u32);
        (0..n).map(|i| self.r8(a.wrapping_add(i))).collect()
    }
    pub fn write_bytes(&mut self, a: u32, data: &[u8]) {
        for (i, &b) in data.iter().take(IOP_RAM_SIZE).enumerate() {
            self.w8(a.wrapping_add(i as u32), b);
        }
    }
    /// NUL-terminated string at `a`, at most `max` bytes.
    pub fn cstr(&self, a: u32, max: usize) -> Vec<u8> {
        (0..max.min(IOP_RAM_SIZE) as u32)
            .map(|i| self.r8(a.wrapping_add(i)))
            .take_while(|&b| b != 0)
            .collect()
    }

    // ---- registers ----

    pub fn reg(&self, r: u8) -> u32 {
        self.st.reg(gpr(r)) as u32
    }
    pub fn set(&mut self, r: u8, v: u32) {
        self.st.set_reg(&self.rf, gpr(r), sx(v));
    }
    /// Argument `i` of the current call (o32: a0..a3, then the stack at
    /// `sp + 16`).
    pub fn arg(&self, i: u32) -> u32 {
        if i < 4 {
            self.reg(A0 + i as u8)
        } else {
            self.r32(self.reg(SP).wrapping_add(4 * i))
        }
    }
    fn jump(&mut self, pc: u32) {
        self.st.set_reg(&self.rf, PC, pc as u64);
        self.st.set_reg(&self.rf, NPC, pc.wrapping_add(4) as u64);
        self.st.set_reg(&self.rf, DS, 0);
    }
    /// Returns from a library call: `v0`, continue at `ra`.
    pub fn ret(&mut self, v0: u32) {
        self.set(V0, v0);
        let ra = self.reg(RA);
        self.jump(ra);
    }

    // ---- threads ----

    pub fn thread(&self, slot: usize) -> &Thread {
        self.threads[slot].as_ref().expect("live thread slot")
    }
    pub fn thread_mut(&mut self, slot: usize) -> &mut Thread {
        self.threads[slot].as_mut().expect("live thread slot")
    }
    /// Slot of thread `id` (0 = the current thread).
    pub fn slot_of(&self, id: u32) -> Option<usize> {
        if id == 0 {
            return self.cur;
        }
        self.threads
            .iter()
            .position(|t| t.as_ref().is_some_and(|t| t.id == id))
    }
    pub fn cur_id(&self) -> u32 {
        self.cur.map_or(0, |s| self.thread(s).id)
    }
    pub fn in_isr(&self) -> bool {
        self.cur.is_some_and(|s| self.thread(s).kind == ThKind::Isr)
    }
    pub fn live_threads(&self) -> usize {
        self.threads.iter().flatten().count()
    }

    /// Creates a dormant thread; `None` when the table is full.
    pub fn create_thread(
        &mut self,
        entry: u32,
        prio: u32,
        stack: u32,
        stack_size: u32,
        gp: u32,
        kind: ThKind,
    ) -> Option<u32> {
        let slot = match self.threads.iter().position(Option::is_none) {
            Some(s) => s,
            None if self.threads.len() < MAX_THREADS => {
                self.threads.push(None);
                self.threads.len() - 1
            }
            None => return None,
        };
        self.next_tid += 1;
        let id = self.next_tid;
        self.threads[slot] = Some(Thread {
            id,
            attr: 0,
            option: 0,
            entry,
            stack,
            stack_size,
            gp,
            init_prio: prio,
            prio,
            state: ThState::Dormant,
            regs: vec![0; self.rf.len()],
            wakeups: 0,
            frames: Vec::new(),
            seq: 0,
            kind,
        });
        Some(id)
    }

    /// Starts a dormant thread: fresh registers, `a0 = arg0`, `a1 = arg1`,
    /// 16-byte aligned stack top, `ra` = `exit`.
    pub fn start_thread(&mut self, slot: usize, arg0: u32, arg1: u32, exit: u32) {
        let rf = self.rf.clone();
        let t = self.thread_mut(slot);
        t.regs = vec![0; rf.len()];
        let top = t.stack.wrapping_add(t.stack_size) & !15;
        let mut st = GuestState {
            regs: std::mem::take(&mut t.regs),
            mem: Vec::new(),
        };
        st.set_reg(&rf, gpr(SP), sx(top.wrapping_sub(16)));
        st.set_reg(&rf, gpr(GP), sx(t.gp));
        st.set_reg(&rf, gpr(A0), sx(arg0));
        st.set_reg(&rf, gpr(A0 + 1), sx(arg1));
        st.set_reg(&rf, gpr(RA), sx(exit));
        st.set_reg(&rf, PC, t.entry as u64);
        st.set_reg(&rf, NPC, t.entry.wrapping_add(4) as u64);
        st.set_reg(&rf, pc_port_arch_mips::CLK_LIMIT, u64::MAX);
        t.regs = st.regs;
        t.prio = t.init_prio;
        t.wakeups = 0;
        t.frames.clear();
        self.make_ready(slot);
    }

    pub fn make_ready(&mut self, slot: usize) {
        self.seq += 1;
        let seq = self.seq;
        let t = self.thread_mut(slot);
        t.state = ThState::Ready;
        t.seq = seq;
    }

    /// Saves the current thread's registers and makes `new` current.
    pub fn switch_to(&mut self, new: Option<usize>) {
        if let Some(old) = self.cur {
            let mut regs = std::mem::take(&mut self.thread_mut(old).regs);
            std::mem::swap(&mut regs, &mut self.st.regs);
            self.thread_mut(old).regs = regs;
        }
        if let Some(n) = new {
            let mut regs = std::mem::take(&mut self.thread_mut(n).regs);
            std::mem::swap(&mut regs, &mut self.st.regs);
            self.thread_mut(n).regs = regs;
        }
        self.cur = new;
    }

    /// Blocks the current thread (its pc stays on the library stub).
    pub fn block(&mut self, w: Wait) {
        if let Some(s) = self.cur {
            self.thread_mut(s).state = ThState::Wait(w);
            self.switch_to(None);
        }
    }

    /// Ends the wait of a (not current) thread: `v0`, continue at its `ra`.
    pub fn finish_wait(&mut self, slot: usize, v0: u32) {
        let rf = self.rf.clone();
        let t = self.thread_mut(slot);
        let mut st = GuestState {
            regs: std::mem::take(&mut t.regs),
            mem: Vec::new(),
        };
        st.set_reg(&rf, gpr(V0), sx(v0));
        let ra = st.reg(gpr(RA)) as u32;
        st.set_reg(&rf, PC, ra as u64);
        st.set_reg(&rf, NPC, ra.wrapping_add(4) as u64);
        st.set_reg(&rf, DS, 0);
        t.regs = st.regs;
        self.make_ready(slot);
    }

    /// Highest-priority ready thread (FIFO among equals).
    fn best_ready(&self) -> Option<usize> {
        self.threads
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.as_ref().map(|t| (i, t)))
            .filter(|(_, t)| t.state == ThState::Ready)
            .min_by_key(|(_, t)| (t.prio, t.seq))
            .map(|(i, _)| i)
    }

    /// After a call that may have readied threads: a strictly higher
    /// priority one preempts the current thread.
    pub fn preempt(&mut self) {
        let (Some(cur), Some(best)) = (self.cur, self.best_ready()) else {
            return;
        };
        if best != cur && self.thread(best).prio < self.thread(cur).prio {
            self.switch_to(None);
        }
    }

    /// Wakes delayed threads whose time has come.
    pub fn wake_delays(&mut self) {
        let now = self.time;
        let due: Vec<usize> = self
            .threads
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.as_ref()
                    .is_some_and(|t| matches!(t.state, ThState::Wait(Wait::Delay(d)) if d <= now))
            })
            .map(|(i, _)| i)
            .collect();
        for s in due {
            self.finish_wait(s, 0);
        }
    }

    /// Picks the thread to run when none is current.
    fn pick(&mut self) {
        if self.cur.is_none() {
            self.wake_delays();
            let best = self.best_ready();
            self.switch_to(best);
        }
    }

    pub fn has_ready(&self) -> bool {
        self.best_ready().is_some() || !self.pending_isr.is_empty()
    }

    /// Removes a thread (its stack block is returned for freeing).
    pub fn delete_thread(&mut self, slot: usize) -> u32 {
        if self.cur == Some(slot) {
            self.switch_to(None);
        }
        let t = self.threads[slot].take().expect("live thread slot");
        for s in self.semas.iter_mut().flatten() {
            s.waiters.retain(|&w| w != t.id);
        }
        for e in self.events.iter_mut().flatten() {
            e.waiters.retain(|&w| w != t.id);
        }
        t.stack
    }

    /// Pushes a nested call on the current thread: saves all registers,
    /// sets `a0..a3`, `ra` = [`FRAME_RETURN`], jumps to `entry`.
    pub fn push_frame(
        &mut self,
        kind: FrameKind,
        entry: u32,
        args: [u32; 4],
        sp: Option<u32>,
    ) -> bool {
        let Some(s) = self.cur else { return false };
        if self.thread(s).frames.len() >= MAX_FRAMES {
            return false;
        }
        let saved = self.st.regs.clone();
        self.thread_mut(s).frames.push(Frame { saved, kind });
        for (i, a) in args.into_iter().enumerate() {
            self.set(A0 + i as u8, a);
        }
        if let Some(sp) = sp {
            self.set(SP, sp);
        }
        self.set(RA, FRAME_RETURN);
        self.jump(entry);
        true
    }

    // ---- modules, code, libraries ----

    /// Adds a module's text as an executable code segment and records its
    /// import stubs.
    pub fn add_code(&mut self, base: u32, text: &[u8]) {
        self.image.segments.push(Segment {
            name: "iop-module".into(),
            addr: base as u64,
            bytes: text.to_vec(),
            executable: true,
        });
        for imp in irx::find_imports(text, base) {
            self.stubs.insert(imp.stub, (imp.lib, imp.fno));
        }
    }

    /// Forgets a module's code, stubs and libraries.
    pub fn remove_code(&mut self, base: u32, size: u32) {
        let end = base as u64 + size as u64;
        let inside = |a: u64| a >= base as u64 && a < end;
        self.image.segments.retain(|s| !inside(s.addr));
        self.stubs.retain(|&a, _| !inside(a as u64));
        self.libs.retain(|l| !inside(l.table as u64));
    }

    /// `FlushIcache`: code segments are re-read from RAM (self-modifying
    /// or patched code).
    pub fn refresh_code(&mut self) {
        let mut segs = std::mem::take(&mut self.image.segments);
        for s in &mut segs {
            let a = s.addr as u32;
            s.bytes = self.read_bytes(a, s.bytes.len() as u32);
        }
        self.image.segments = segs;
    }

    /// Function `fno` of a library registered by a module.
    pub fn export(&self, lib: &[u8; 8], fno: u16) -> Option<u32> {
        let l = self.libs.iter().find(|l| &l.name == lib)?;
        // Pointers follow magic, next, version/mode, name[8]; zero ends.
        for i in 0..=fno as u32 {
            let p = self.r32(l.table.wrapping_add(20 + 4 * i));
            if p == 0 {
                return None;
            }
            if i == fno as u32 {
                return Some(p);
            }
        }
        None
    }

    pub fn register_library(&mut self, table: u32) -> i32 {
        if self.r32(table) != irx::EXPORT_MAGIC {
            return KE_ERROR;
        }
        let mut name = [0u8; 8];
        for (i, b) in name.iter_mut().enumerate() {
            *b = self.r8(table.wrapping_add(12 + i as u32));
        }
        if self.libs.iter().any(|l| l.name == name) {
            return KE_LIBRARY_FOUND;
        }
        if self.libs.len() >= MAX_LIBS {
            return KE_ERROR;
        }
        self.libs.push(ExportLib { name, table });
        KE_OK
    }

    pub fn release_library(&mut self, table: u32) -> i32 {
        match self.libs.iter().position(|l| l.table == table) {
            Some(i) => {
                self.libs.remove(i);
                KE_OK
            }
            None => KE_LIBRARY_NOTFOUND,
        }
    }

    // ---- RPC ----

    pub fn server_by_sid(&self, sid: u32) -> Option<&Server> {
        self.servers.iter().find(|s| s.sid == sid)
    }
    pub fn server_at(&self, sd: u32) -> Option<&Server> {
        self.servers.iter().find(|s| s.sd == sd)
    }
    pub fn queue_mut(&mut self, qd: u32) -> Option<&mut Queue> {
        self.queues.iter_mut().find(|q| q.qd == qd)
    }

    pub fn set_rpc_queue(&mut self, qd: u32, thread: u32) {
        // SifRpcDataQueue_t: thread_id, active, link, start, end, next.
        self.w32(qd, thread);
        for i in 1..6 {
            self.w32(qd + 4 * i, 0);
        }
        self.queues.retain(|q| q.qd != qd);
        if self.queues.len() < MAX_QUEUES {
            self.queues.push(Queue {
                qd,
                thread,
                active: false,
                pending: VecDeque::new(),
            });
        }
    }

    pub fn register_rpc(&mut self, srv: Server) {
        // SifRpcServerData_t: sid, func, buf, size, cfunc, cbuf, size2,
        // client, pkt_addr, rpc_number, recvbuf, rsize, rmode, rid, link,
        // next, base (word offsets 0..16).
        let sd = srv.sd;
        for (i, v) in [
            (0, srv.sid),
            (1, srv.func),
            (2, srv.buf),
            (4, srv.cfunc),
            (5, srv.cbuf),
            (14, 0),
            (15, 0),
            (16, srv.qd),
        ] {
            self.w32(sd + 4 * i, v);
        }
        self.servers.retain(|s| s.sd != sd);
        if self.servers.len() < MAX_SERVERS {
            self.servers.push(srv);
        }
    }

    /// Queues an EE call on its server; wakes the server thread.
    pub fn queue_request(&mut self, req: Request) -> bool {
        let Some(qd) = self.server_at(req.sd).map(|s| s.qd) else {
            return false;
        };
        let sd = req.sd;
        // The request fields the IOP's sifcmd writes into the server data.
        for (i, v) in [
            (3, req.size),
            (9, req.fno),
            (10, req.recvbuf),
            (11, req.rsize),
        ] {
            self.w32(sd + 4 * i, v);
        }
        let Some(q) = self.queue_mut(qd) else {
            return false;
        };
        if q.pending.len() >= MAX_REQUESTS {
            return false;
        }
        q.pending.push_back(req);
        let (thread, active) = (q.thread, q.active);
        if let Some(slot) = self.slot_of(thread).filter(|_| thread != 0) {
            match self.thread(slot).state {
                ThState::Wait(Wait::RpcLoop(_)) => self.make_ready(slot),
                ThState::Wait(Wait::Sleep) if !active => self.finish_wait(slot, 0),
                ThState::Wait(_) | ThState::Ready if !active => {
                    self.thread_mut(slot).wakeups += 1;
                }
                _ => {}
            }
        }
        true
    }

    /// `sceSifGetNextRequest(qd)`: the next request's server (0 = none).
    pub fn next_request(&mut self, qd: u32) -> u32 {
        let Some(q) = self.queue_mut(qd) else {
            return 0;
        };
        let req = q.pending.pop_front();
        q.active = req.is_some();
        let Some(req) = req else { return 0 };
        let sd = req.sd;
        if let Some(s) = self.servers.iter_mut().find(|s| s.sd == sd) {
            s.current = Some(req);
        }
        sd
    }

    /// A guest VSync: VBlank waiters wake, VBlank handlers are queued
    /// (UNVERIFIED: a handler's return value is ignored, it stays
    /// registered until `ReleaseVblankHandler`).
    pub fn vblank(&mut self) {
        let waiting: Vec<usize> = self
            .threads
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.as_ref()
                    .is_some_and(|t| t.state == ThState::Wait(Wait::Vblank))
            })
            .map(|(i, _)| i)
            .collect();
        for s in waiting {
            self.finish_wait(s, 0);
        }
        for (h, arg) in self.vblank_handlers.clone() {
            self.queue_isr(h, [arg, 0, 0, 0]);
        }
    }

    /// Queues the time-up handlers of running hard timers that are due
    /// (D109), at most [`MAX_TIMER_CATCHUP`] per timer and call (the IOP runs
    /// in slices, so several periods can pass between calls). UNVERIFIED:
    /// the handler's return value (next compare, 0 = stop) is ignored; the
    /// timer keeps its period.
    pub fn fire_timers(&mut self) {
        let now = self.time;
        let mut due = Vec::new();
        for t in self
            .hard_timers
            .iter_mut()
            .filter(|t| t.running && t.handler != 0)
        {
            let period = t.period();
            let mut n = 0;
            while t.next_due <= now && n < MAX_TIMER_CATCHUP {
                due.push((t.handler, t.common));
                t.next_due += period;
                n += 1;
            }
            if t.next_due <= now {
                t.next_due = now + period;
            }
        }
        for (h, common) in due {
            self.queue_isr(h, [common, 0, 0, 0]);
        }
    }

    /// Every thread for the run report: (id, entry, priority, state, pc).
    pub fn thread_summary(&self) -> Vec<(u32, u32, u32, String, u32)> {
        self.threads
            .iter()
            .flatten()
            .map(|t| {
                let pc = t.regs.get(PC.0 as usize).map_or(0, |&v| v as u32);
                (t.id, t.entry, t.prio, format!("{:?}", t.state), pc)
            })
            .collect()
    }

    /// Queues a handler to run in interrupt context.
    pub fn queue_isr(&mut self, entry: u32, args: [u32; 4]) {
        if entry != 0 && self.pending_isr.len() < MAX_PENDING_ISR {
            self.pending_isr.push_back((entry, args));
        }
    }
}

/// Most hard timers (the IOP has six counters).
pub const MAX_HARD_TIMERS: usize = 6;
/// Most time-up interrupts queued per timer by one [`IopCpu::fire_timers`].
pub const MAX_TIMER_CATCHUP: u32 = 8;

/// One timrman hardware timer (D109).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HardTimer {
    pub id: u32,
    /// Counter input: 1 = system clock, 2 = pixel clock, 4 = H-line.
    pub source: u32,
    pub prescale: u32,
    pub compare: u32,
    pub handler: u32,
    pub common: u32,
    pub running: bool,
    /// IOP clock of `StartHardTimer` and of the next time-up.
    pub started: u64,
    pub next_due: u64,
}

impl HardTimer {
    /// IOP clocks per counter tick (pixel 13.5 MHz, H-line NTSC 15 734 Hz).
    pub fn clocks_per_tick(&self) -> u64 {
        let base = match self.source {
            2 => 3,    // 36.864 / 13.5 ≈ 2.73
            4 => 2343, // 36 864 000 / 15 734
            _ => 1,
        };
        base * self.prescale.max(1) as u64
    }
    /// IOP clocks between two time-ups (at least one clock).
    pub fn period(&self) -> u64 {
        (self.compare.max(1) as u64 * self.clocks_per_tick()).max(1)
    }
}

/// A trap in IOP code: the thread is stopped (report entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IopFault {
    pub pc: u32,
    pub code: u32,
    pub thread: u32,
}

/// Distinct faults kept for the report.
const MAX_FAULTS: usize = 16;

impl HleIop {
    /// Runs `f` with the IOP CPU (created on first use) and IOP RAM moved
    /// into its state. HLE code inside must use the CPU's memory accessors.
    pub(crate) fn with_cpu<R>(&mut self, f: impl FnOnce(&mut HleIop, &mut IopCpu) -> R) -> R {
        if self.ram.is_empty() {
            self.ram = vec![0; IOP_RAM_SIZE];
        }
        let mut cpu = self.cpu.take().unwrap_or_default();
        cpu.st.mem = std::mem::take(&mut self.ram);
        let r = f(self, &mut cpu);
        self.ram = std::mem::take(&mut cpu.st.mem);
        self.cpu = Some(cpu);
        r
    }

    /// Runs IOP threads until none is ready or `budget` instructions ran.
    /// Returns the instructions executed.
    pub(crate) fn run_threads(&mut self, cpu: &mut IopCpu, budget: u64) -> u64 {
        cpu.time = cpu.time.max(self.clock / EE_PER_IOP_CLOCK);
        let mut scratch = std::mem::take(&mut cpu.scratch);
        let mut steps = 0;
        while steps < budget {
            cpu.fire_timers();
            if !cpu.pending_isr.is_empty()
                && !cpu.threads.iter().flatten().any(|t| t.kind == ThKind::Isr)
            {
                self.start_isr(cpu);
            }
            cpu.pick();
            let Some(slot) = cpu.cur else { break };
            let pc = cpu.st.reg(PC) as u32;
            if cpu.st.reg(DS) == 0 {
                if pc >= MAGIC_BASE {
                    steps += 1;
                    self.magic_return(cpu, slot, pc);
                    continue;
                }
                if let Some(&(lib, fno)) = cpu.stubs.get(&pc) {
                    steps += 1;
                    cpu.time += 1;
                    match cpu.export(&lib, fno) {
                        // Another module's export: jump there; it returns
                        // straight to the caller.
                        Some(target) => cpu.jump(target),
                        None => {
                            self.import(cpu, lib, fno, pc);
                            cpu.preempt();
                        }
                    }
                    continue;
                }
            }
            steps += 1;
            cpu.time += 1;
            let mut bus = IopBus {
                scratch: &mut scratch,
                hw: 0,
            };
            let r = interp::step_bus(&cpu.mm, &cpu.image, &mut cpu.st, &mut bus);
            cpu.hw_accesses += bus.hw;
            match r {
                StepResult::Continue => {}
                StepResult::Trap(code) => self.fault(cpu, slot, pc, code),
                StepResult::Halt => self.fault(cpu, slot, pc, u32::MAX),
            }
        }
        cpu.scratch = scratch;
        // A thread cut off by the budget stays ready.
        cpu.switch_to(None);
        self.iop_steps += steps;
        steps
    }

    /// A trap in IOP code stops that thread (it becomes dormant) and is
    /// reported; the rest of the IOP goes on.
    fn fault(&mut self, cpu: &mut IopCpu, slot: usize, pc: u32, code: u32) {
        let thread = cpu.thread(slot).id;
        if self.iop_faults.len() < MAX_FAULTS {
            eprintln!("[pc-port] IOP thread {thread} trapped (code {code:#x}) at pc {pc:#010x}");
            self.iop_faults.push(IopFault { pc, code, thread });
        }
        cpu.switch_to(None);
        let kind = cpu.thread(slot).kind;
        match kind {
            ThKind::Normal => cpu.thread_mut(slot).state = ThState::Dormant,
            ThKind::Loader(m) => self.loader_done(cpu, slot, m, None),
            ThKind::Isr => {
                cpu.delete_thread(slot);
            }
        }
    }

    fn magic_return(&mut self, cpu: &mut IopCpu, slot: usize, pc: u32) {
        match pc {
            // A thread function returned: ExitThread.
            THREAD_EXIT => {
                cpu.switch_to(None);
                cpu.thread_mut(slot).state = ThState::Dormant;
            }
            LOADER_EXIT => {
                let v0 = cpu.reg(V0);
                cpu.switch_to(None);
                if let ThKind::Loader(m) = cpu.thread(slot).kind {
                    self.loader_done(cpu, slot, m, Some(v0));
                }
            }
            ISR_EXIT => {
                cpu.delete_thread(slot);
            }
            FRAME_RETURN => {
                let Some(frame) = cpu.thread_mut(slot).frames.pop() else {
                    self.fault(cpu, slot, pc, pc_port_arch_mips::TRAP_FETCH);
                    return;
                };
                let v0 = cpu.reg(V0);
                cpu.st.regs = frame.saved;
                match frame.kind {
                    FrameKind::Exec(req) => {
                        self.complete_request(cpu, &req, v0);
                        let ra = cpu.reg(RA);
                        cpu.jump(ra);
                    }
                    // Back on the sceSifRpcLoop stub: it runs again.
                    FrameKind::Loop(req) => self.complete_request(cpu, &req, v0),
                    FrameKind::Start { module, result } => {
                        self.module_started(cpu, module, v0);
                        if result != 0 {
                            cpu.w32(result, v0);
                        }
                        let id = cpu.modules[module].id;
                        cpu.ret(id);
                    }
                }
                cpu.preempt();
            }
            _ => self.fault(cpu, slot, pc, pc_port_arch_mips::TRAP_FETCH),
        }
    }

    /// A module's `start` returned `v0` (`None`: it trapped).
    fn loader_done(&mut self, cpu: &mut IopCpu, slot: usize, module: usize, v0: Option<u32>) {
        let stack = cpu.delete_thread(slot);
        self.heap_free(stack);
        match v0 {
            Some(v) => self.module_started(cpu, module, v),
            None => {
                let id = cpu.modules[module].id;
                if let Some(m) = self.modules.get_mut(id as usize - 1) {
                    m.started = false;
                }
            }
        }
    }

    /// Records `start`'s result; `NO_RESIDENT_END` unloads the module.
    fn module_started(&mut self, cpu: &mut IopCpu, module: usize, v0: u32) {
        let m = cpu.modules[module].clone();
        let resident = v0 & 3 != NO_RESIDENT_END;
        if let Some(r) = self.modules.get_mut(m.id as usize - 1) {
            r.started = true;
            r.resident = resident;
            r.start_result = Some(v0 as i32);
        }
        if !resident {
            cpu.remove_code(m.base, m.size);
            cpu.modules[module].alive = false;
            self.heap_free(m.base);
        }
    }

    /// Answers a module server's request: the reply bytes (`rsize` from the
    /// returned pointer, if not NULL) to the EE, then RPC_END.
    fn complete_request(&mut self, cpu: &mut IopCpu, req: &Request, v0: u32) {
        if v0 != 0 && req.rsize > 0 && req.recvbuf != 0 {
            let data = cpu.read_bytes(v0, req.rsize);
            self.ee_writes.push((req.recvbuf, data));
        }
        let end = crate::iop::rpc_end_packet(&req.packet, crate::iop::SIF_CMD_RPC_CALL, req.sd, 0);
        self.queue(end);
    }

    /// Starts the first pending interrupt-context handler on its own
    /// thread (priority 0: it runs before every other thread).
    fn start_isr(&mut self, cpu: &mut IopCpu) {
        if cpu.isr_stack == 0 {
            cpu.isr_stack = self.heap_alloc(ISR_STACK);
            if cpu.isr_stack == 0 {
                cpu.pending_isr.clear();
                return;
            }
        }
        let Some((entry, args)) = cpu.pending_isr.pop_front() else {
            return;
        };
        let gp = cpu
            .modules
            .iter()
            .find(|m| m.alive && entry >= m.base && entry < m.base + m.size)
            .map_or(0, |m| m.gp);
        let Some(id) = cpu.create_thread(
            entry,
            ISR_PRIORITY,
            cpu.isr_stack,
            ISR_STACK,
            gp,
            ThKind::Isr,
        ) else {
            return;
        };
        let slot = cpu.slot_of(id).expect("just created");
        cpu.start_thread(slot, args[0], args[1], ISR_EXIT);
        let t = cpu.thread_mut(slot);
        t.regs[gpr(A0 + 2).0 as usize] = sx(args[2]);
        t.regs[gpr(A0 + 3).0 as usize] = sx(args[3]);
        // It runs before every other thread.
        cpu.switch_to(None);
    }

    /// Loads an IRX image (`bytes`) at a fresh IOP heap block: relocates
    /// it, adds its code and stubs. Returns the index in `cpu.modules`.
    pub(crate) fn load_irx(
        &mut self,
        cpu: &mut IopCpu,
        bytes: &[u8],
        id: u32,
    ) -> Result<usize, irx::IrxError> {
        if cpu.modules.iter().filter(|m| m.alive).count() >= MAX_RUN_MODULES {
            return Err(irx::IrxError("too many modules"));
        }
        let x = irx::parse(bytes)?;
        let size = x.image.len() as u32;
        let base = self.heap_alloc(size);
        if base == 0 {
            return Err(irx::IrxError("IOP memory full"));
        }
        let image = match x.relocate(base) {
            Ok(m) => m,
            Err(e) => {
                self.heap_free(base);
                return Err(e);
            }
        };
        cpu.write_bytes(base, &image);
        cpu.add_code(base, &image[..x.text_size as usize]);
        cpu.modules.push(RunModule {
            id,
            base,
            size,
            text_size: x.text_size,
            entry: base + x.entry,
            gp: base.wrapping_add(x.gp),
            alive: true,
        });
        if let Some(r) = self.modules.get_mut(id as usize - 1) {
            r.base = base;
            r.version = x.version;
        }
        Ok(cpu.modules.len() - 1)
    }

    /// Writes `argv` (`argv0`, then the NUL-separated `args`) below `top`:
    /// returns (argc, argv address, new stack top).
    pub(crate) fn build_argv(
        cpu: &mut IopCpu,
        top: u32,
        argv0: &[u8],
        args: &[u8],
    ) -> (u32, u32, u32) {
        let mut strs: Vec<&[u8]> = vec![argv0];
        strs.extend(args.split(|&b| b == 0).filter(|s| !s.is_empty()).take(16));
        let bytes: u32 = strs.iter().map(|s| s.len() as u32 + 1).sum();
        let argv = (top
            .wrapping_sub(bytes + 4 * (strs.len() as u32 + 1))
            .wrapping_sub(16))
            & !15;
        let mut at = argv + 4 * (strs.len() as u32 + 1);
        for (i, s) in strs.iter().enumerate() {
            cpu.w32(argv + 4 * i as u32, at);
            cpu.write_bytes(at, s);
            cpu.w8(at + s.len() as u32, 0);
            at += s.len() as u32 + 1;
        }
        cpu.w32(argv + 4 * strs.len() as u32, 0);
        (strs.len() as u32, argv, argv.wrapping_sub(16))
    }

    /// Starts module `module`'s `start(argc, argv)` on a new loader thread.
    pub(crate) fn spawn_loader(
        &mut self,
        cpu: &mut IopCpu,
        module: usize,
        argv0: &[u8],
        args: &[u8],
    ) -> bool {
        let stack = self.heap_alloc(LOADER_STACK);
        if stack == 0 {
            return false;
        }
        let m = cpu.modules[module].clone();
        let Some(id) = cpu.create_thread(
            m.entry,
            LOADER_PRIORITY,
            stack,
            LOADER_STACK,
            m.gp,
            ThKind::Loader(module),
        ) else {
            self.heap_free(stack);
            return false;
        };
        let slot = cpu.slot_of(id).expect("just created");
        let top = (stack + LOADER_STACK) & !15;
        let (argc, argv, sp) = Self::build_argv(cpu, top, argv0, args);
        cpu.start_thread(slot, argc, argv, LOADER_EXIT);
        let t = cpu.thread_mut(slot);
        t.regs[gpr(SP).0 as usize] = sx(sp);
        true
    }

    /// Frees an IOP heap block by address.
    pub(crate) fn heap_free(&mut self, addr: u32) -> bool {
        match self.heap.iter().position(|b| b.0 == addr) {
            Some(i) => {
                self.heap.remove(i);
                true
            }
            None => false,
        }
    }
}

impl HleIop {
    /// IOP RAM buffer that SIF command packets are copied to for module
    /// command handlers (allocated once).
    pub(crate) fn command_buffer(&mut self, cpu: &mut IopCpu) -> u32 {
        if cpu.cmd_buf == 0 {
            cpu.cmd_buf = self.heap_alloc(crate::iop::MAX_PACKET as u32);
        }
        cpu.cmd_buf
    }
}
