// SPDX-License-Identifier: GPL-3.0-or-later
//! `Session` (D68): a run split into chunks must equal one long run.

use pc_port_arch_mips::isa::{encode, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::intc::*;
use pc_port_runtime_ps2::threads::*;
use pc_port_runtime_ps2::timers::*;
use pc_port_runtime_ps2::{Machine, Outcome, RunReport, Session};

const CODE: u32 = 0x0010_0000;
const WORKER: u32 = CODE + 0x400;
const VHANDLER: u32 = CODE + 0x800;
const THANDLER: u32 = CODE + 0xC00;
const DATA: u32 = 0x0020_0000;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const S0: u8 = 16;
const RA: u8 = 31;
const BIG: u64 = 50_000_000;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

/// Tiny assembler for straight-line test code.
#[derive(Default)]
struct Asm(Vec<Op>);

impl Asm {
    fn li(&mut self, rt: u8, v: u32) -> &mut Self {
        self.0.push(Op::Lui {
            rt,
            imm: (v >> 16) as u16,
        });
        self.0.push(Op::AluImm {
            op: AluImm::Ori,
            rt,
            rs: rt,
            imm: v as u16,
        });
        self
    }
    fn sys(&mut self, num: i32) -> &mut Self {
        self.li(V1, num as u32);
        self.0.push(Op::Syscall { code: 0 });
        self
    }
    fn mem(&mut self, op: Mem, rt: u8, off: u32) -> &mut Self {
        self.li(1, DATA);
        self.0.push(Op::Mem {
            op,
            rt,
            base: 1,
            imm: off as i16,
        });
        self
    }
    /// `*(u32*)addr = v` (clobbers t1, t2).
    fn store(&mut self, addr: u32, v: u32) -> &mut Self {
        self.li(T1, addr).li(T2, v);
        self.0.push(Op::Mem {
            op: Mem::Sw,
            rt: T2,
            base: T1,
            imm: 0,
        });
        self
    }
    /// Prints the 2-byte string at DATA + `off`.
    fn print(&mut self, off: u32) -> &mut Self {
        self.li(A0, DATA + off)
            .li(A1, 2)
            .sys(SYS_PCPORT_DEBUG_PRINT)
    }
    fn addiu(&mut self, rt: u8, rs: u8, imm: i16) -> &mut Self {
        self.0.push(Op::AluImm {
            op: AluImm::Addiu,
            rt,
            rs,
            imm: imm as u16,
        });
        self
    }
    fn ret(&mut self) -> &mut Self {
        self.0.extend([Op::Jr { rs: RA }, NOP]);
        self
    }
}

fn machine(parts: &[(u32, &Asm)], data: &[u8]) -> Machine {
    let mut ops: Vec<Op> = Vec::new();
    for (addr, a) in parts {
        ops.resize(((addr - CODE) / 4) as usize, NOP);
        ops.extend(a.0.iter().copied());
    }
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

/// Data: +0x00 / +0x20 ee_sema_t (max 1), +0x40 ee_thread_t (WORKER),
/// +0x100 / +0x104 sema ids, +0x108 VBLANK count, +0x10C timer count,
/// +0x200 print strings.
fn data() -> Vec<u8> {
    let mut d = vec![0u8; 0x2000];
    let mut put = |at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    put(0x04, 1);
    put(0x24, 1);
    put(0x44, WORKER);
    put(0x48, DATA + 0x1000);
    put(0x4C, 0x400);
    for (i, s) in [b"T1", b"W1", b"M1", b"V1"].iter().enumerate() {
        d[0x200 + 8 * i..0x200 + 8 * i + 2].copy_from_slice(&s[..]);
    }
    d
}

/// `*(u32*)(DATA+counter) += 1; iSignalSema(sema at DATA+sema)`.
fn handler(counter: u32, sema: u32, ack: Option<(u32, u32)>) -> Asm {
    let mut h = Asm::default();
    if let Some((addr, v)) = ack {
        h.store(addr, v);
    }
    h.mem(Mem::Lw, T0, counter).addiu(T0, T0, 1);
    h.mem(Mem::Sw, T0, counter)
        .mem(Mem::Lw, A0, sema)
        .sys(SYS_I_SIGNAL_SEMA)
        .ret();
    h
}

/// Timer 1 compare interrupts (periodic, 16-bit wrap), VBLANK interrupts, a
/// thread switch, prints, a busy loop, and idle skips across three VSyncs.
/// Exits with the VBLANK handler's count.
fn program() -> Machine {
    let t1_mode = MODE_CUE | MODE_CMPE;
    let mut main = Asm::default();
    main.li(A0, DATA)
        .sys(SYS_CREATE_SEMA)
        .mem(Mem::Sw, V1 - 1, 0x100)
        .li(A0, DATA + 0x20)
        .sys(SYS_CREATE_SEMA)
        .mem(Mem::Sw, V1 - 1, 0x104)
        .li(A0, INTC_VBLANK_S)
        .li(A1, VHANDLER)
        .li(6, 0)
        .sys(SYS_ADD_INTC_HANDLER)
        .li(A0, INTC_VBLANK_S)
        .sys(SYS_ENABLE_INTC)
        .li(A0, INTC_TIM0 + 1)
        .li(A1, THANDLER)
        .li(6, 0)
        .sys(SYS_ADD_INTC_HANDLER)
        .li(A0, INTC_TIM0 + 1)
        .sys(SYS_ENABLE_INTC)
        .store(0xB000_0820, 1000)
        .store(0xB000_0810, t1_mode)
        .mem(Mem::Lw, A0, 0x104)
        .sys(SYS_WAIT_SEMA)
        .print(0x200) // T1
        .li(A0, DATA + 0x40)
        .sys(SYS_CREATE_THREAD)
        .mv(S0)
        .addiu(A0, S0, 0)
        .li(A1, 0)
        .sys(SYS_START_THREAD)
        .print(0x210) // M1 (same priority: worker still ready)
        .li(A0, 0)
        .li(A1, 1)
        .sys(SYS_CHANGE_THREAD_PRIORITY) // worker runs: W1
        .li(T0, 20_000);
    main.addiu(T0, T0, -1).0.push(Op::Br2 {
        op: Br2::Bne,
        rs: T0,
        rt: 0,
        off: -2,
    });
    main.0.push(NOP);
    for _ in 0..3 {
        main.mem(Mem::Lw, A0, 0x100).sys(SYS_WAIT_SEMA);
    }
    main.print(0x218) // V1
        .mem(Mem::Lw, A0, 0x108)
        .sys(SYS_EXIT);
    let mut worker = Asm::default();
    worker.print(0x208).ret();
    machine(
        &[
            (CODE, &main),
            (WORKER, &worker),
            (VHANDLER, &handler(0x108, 0x100, None)),
            (
                THANDLER,
                &handler(0x10C, 0x104, Some((0xB000_0810, t1_mode | MODE_EQUF))),
            ),
        ],
        &data(),
    )
}

impl Asm {
    fn mv(&mut self, rs: u8) -> &mut Self {
        // s0 = v0 (rs is the destination register here)
        self.addiu(rs, 2, 0)
    }
}

/// Everything a run produced that must not depend on chunking.
type Snapshot = (RunReport, Vec<u64>, Vec<u8>);

fn snapshot(m: &Machine, s: &Session) -> Snapshot {
    (s.report(), m.state.regs.clone(), m.state.mem.clone())
}

fn run_chunked(chunk: u64) -> Snapshot {
    let mut m = program();
    let mut s = Session::new(&m);
    let mut calls = 0u64;
    while s.run(&mut m, chunk).is_none() {
        calls += 1;
        assert!(s.steps() < BIG, "chunk {chunk}: did not end");
        assert!(calls < 100_000_000);
    }
    snapshot(&m, &s)
}

fn run_once() -> Snapshot {
    let mut m = program();
    let mut s = Session::new(&m);
    assert!(s.run(&mut m, BIG).is_some());
    snapshot(&m, &s)
}

#[test]
fn chunked_runs_equal_one_run() {
    let (r, regs, mem) = run_once();
    assert_eq!(r.outcome, Outcome::Exited(3), "{r:?}");
    assert_eq!(String::from_utf8_lossy(&r.stdout), "T1M1W1V1");
    assert!(r.vblanks >= 3, "{}", r.vblanks);
    assert!(r.thread_switches >= 2, "{}", r.thread_switches);
    assert!(r.steps > 60_000 && r.steps < 1_000_000, "{}", r.steps);
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    for chunk in [1, 7, 1000, VSYNC_INTERVAL] {
        let (r2, regs2, mem2) = run_chunked(chunk);
        assert_eq!(r2.outcome, r.outcome, "chunk {chunk}");
        assert_eq!(r2.stdout, r.stdout, "chunk {chunk}");
        assert_eq!(r2.vblanks, r.vblanks, "chunk {chunk}");
        assert_eq!(r2.thread_switches, r.thread_switches, "chunk {chunk}");
        assert_eq!(r2.steps, r.steps, "chunk {chunk}");
        assert_eq!(r2, r, "chunk {chunk}");
        assert_eq!(regs2, regs, "chunk {chunk}: registers");
        assert!(mem2 == mem, "chunk {chunk}: memory");
    }
}

#[test]
fn ended_session_stays_ended() {
    let mut m = program();
    let mut s = Session::new(&m);
    let o = s.run(&mut m, BIG);
    assert_eq!(o, Some(Outcome::Exited(3)));
    let (steps, regs) = (s.steps(), m.state.regs.clone());
    for n in [0, 1, 1000] {
        assert_eq!(s.run(&mut m, n), o);
        assert_eq!(s.outcome(), o);
        assert_eq!(s.steps(), steps);
        assert_eq!(m.state.regs, regs);
    }
    assert_eq!(s.report().outcome, Outcome::Exited(3));
}

#[test]
fn run_interp_equals_session_run() {
    let mut a = program();
    let r = a.run_interp(BIG);
    let (r2, regs, mem) = run_once();
    assert_eq!(r, r2);
    assert_eq!(a.state.regs, regs);
    assert!(a.state.mem == mem);
}

#[test]
fn endless_loop_runs_at_least_one_chunk_and_has_no_outcome() {
    let mut main = Asm::default();
    main.0.extend([
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: -1,
        },
        NOP,
    ]);
    let mut m = machine(&[(CODE, &main)], &data());
    let mut s = Session::new(&m);
    assert_eq!(s.outcome(), None);
    assert_eq!(s.run(&mut m, 1000), None);
    assert!(s.steps() >= 1000, "{}", s.steps());
    assert_eq!(s.outcome(), None);
    let first = s.steps();
    assert_eq!(s.run(&mut m, 1000), None);
    assert!(s.steps() >= first + 1000);
    // A run that has not ended reports StepLimit.
    assert_eq!(s.report().outcome, Outcome::StepLimit);
}

// ---------------------------------------------------------------------------
// probe::run (D90): the shared headless loop of `run` and MCP `run_probe`
// ---------------------------------------------------------------------------

use pc_port_runtime_ps2::probe::{self, Halt, ProbeOpts};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn probe_run(
    m: &mut Machine,
    s: &mut Session,
    max: u64,
    o: &ProbeOpts,
) -> (Option<Outcome>, probe::ProbeReport, Vec<(usize, u64, bool)>) {
    let mut seen = Vec::new();
    let mut f = |i: usize, v: u64, fr: Option<pc_port_gpu_ps2::Frame>| {
        seen.push((i, v, fr.is_some()));
        Ok(())
    };
    let (out, rep) = probe::run(s, m, max, o, None, &mut f).expect("probe");
    (out, rep, seen)
}

#[test]
fn probe_with_every_watch_equals_one_run() {
    let want = run_once();
    let mut m = program();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        frames: vec![1, 2, 3, 1000],
        peek: vec![DATA + 0x108, DATA + 0x200],
        pc_from: Some(0),
        fpu_from: Some(2),
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(600)),
        cancel: Some(Arc::new(AtomicBool::new(false))),
        ..Default::default()
    };
    let (out, rep, seen) = probe_run(&mut m, &mut s, BIG, &o);
    assert_eq!(out, Some(Outcome::Exited(3)));
    assert_eq!(snapshot(&m, &s), want, "watching changed the run");
    assert_eq!(rep.steps, want.0.steps);
    assert_eq!(rep.halt, None);
    // VSyncs 1..3 reached (no display set up: no frame), 1000 never.
    assert_eq!(seen.iter().map(|x| x.0).collect::<Vec<_>>(), vec![0, 1, 2]);
    assert!(seen.iter().all(|x| !x.2));
    assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1));
    assert_eq!(rep.reached.len(), 3);
    assert_eq!(rep.unreached, vec![3]);
    // One peek per reached target plus the end; at the end the VBLANK
    // handler count is 3 and the print string "T1" is there.
    assert_eq!(rep.peeks.len(), 4);
    let end = &rep.peeks[3].1;
    assert_eq!(end[0], 3);
    assert_eq!(end[1], u32::from_le_bytes(*b"T1\0\0"));
    assert!(rep.fpu_events.is_empty());
}

#[test]
fn probe_stop_cancel_and_deadline_end_an_endless_run() {
    let endless = || {
        let mut main = Asm::default();
        main.0.extend([
            Op::Br2 {
                op: Br2::Beq,
                rs: 0,
                rt: 0,
                off: -1,
            },
            NOP,
        ]);
        machine(&[(CODE, &main)], &data())
    };
    // stop_at: ends at the first chunk boundary at or after VSync 2.
    let mut m = endless();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        stop_at: Some(2),
        ..Default::default()
    };
    let (out, rep, _) = probe_run(&mut m, &mut s, u64::MAX, &o);
    assert_eq!(out, None);
    assert_eq!(rep.halt, Some(Halt::StopAt(s.hs.intc.vblanks)));
    assert!(s.hs.intc.vblanks >= 2);
    assert!(rep.steps < 3 * VSYNC_INTERVAL + probe::CAPTURE_CHUNK);
    // A set cancel flag ends the run after the first chunk.
    let mut m = endless();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        cancel: Some(Arc::new(AtomicBool::new(true))),
        ..Default::default()
    };
    let (out, rep, _) = probe_run(&mut m, &mut s, u64::MAX, &o);
    assert_eq!((out, rep.halt), (None, Some(Halt::Cancelled)));
    assert_eq!(rep.steps, probe::CAPTURE_CHUNK);
    // A deadline in the past ends it the same way.
    let mut m = endless();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        deadline: Some(std::time::Instant::now()),
        ..Default::default()
    };
    let (out, rep, _) = probe_run(&mut m, &mut s, u64::MAX, &o);
    assert_eq!((out, rep.halt), (None, Some(Halt::Deadline)));
    assert_eq!(rep.steps, probe::CAPTURE_CHUNK);
    // Without either, the step budget ends it (no halt).
    let mut m = endless();
    let mut s = Session::new(&m);
    let (out, rep, _) = probe_run(&mut m, &mut s, 5000, &ProbeOpts::default());
    assert_eq!((out, rep.halt, rep.steps), (None, None, 5000));
    // pc sampling starts at the first chunk boundary at or after the VSync,
    // then takes one sample every 1009 instructions (known values).
    let mut m = endless();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        pc_from: Some(0),
        ..Default::default()
    };
    let max = 5_000_000;
    let (_, rep, _) = probe_run(&mut m, &mut s, max, &o);
    let want = (max - probe::CAPTURE_CHUNK).div_ceil(probe::PC_SAMPLE_CHUNK);
    assert_eq!(rep.samples, want);
    assert_eq!(rep.pc_hist.iter().map(|x| x.1).sum::<u64>(), want);
    assert!(rep.pc_hist.iter().all(|x| x.0 == CODE || x.0 == CODE + 4));
    assert_eq!(rep.ra_hist, vec![(0, want)]);
}

#[test]
fn probe_rejects_unordered_frames() {
    let mut m = program();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        frames: vec![3, 3],
        ..Default::default()
    };
    let mut f = |_: usize, _: u64, _: Option<pc_port_gpu_ps2::Frame>| Ok(());
    assert!(probe::run(&mut s, &mut m, 10, &o, None, &mut f).is_err());
    assert_eq!(s.steps(), 0);
}

#[test]
fn probe_frame_sink_error_ends_the_run() {
    let mut m = program();
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        frames: vec![1],
        ..Default::default()
    };
    let mut f = |_: usize, _: u64, _: Option<pc_port_gpu_ps2::Frame>| Err("disk full".to_string());
    assert_eq!(
        probe::run(&mut s, &mut m, BIG, &o, None, &mut f).unwrap_err(),
        "disk full"
    );
}

#[test]
fn probe_fpu_watch_logs_divide_by_zero_with_known_values() {
    // div.s $f0, $f1, $f2 with $f1 = 1.0, $f2 = 0.0; then exit(0).
    let mut a = Asm::default();
    a.li(T0, 0x3F80_0000);
    let mtc1 = 0x4480_0000 | (u32::from(T0) << 16) | (1 << 11); // mtc1 t0, $f1
    let div = 0x4600_0003 | (2 << 16) | (1 << 11); // div.s $f0, $f1, $f2
    let mut words: Vec<u32> = a.0.iter().map(encode).collect();
    words.extend([mtc1, 0, div, 0]);
    let mut tail = Asm::default();
    tail.li(A0, 0).sys(SYS_EXIT);
    words.extend(tail.0.iter().map(encode));
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let elf = build_elf32(CODE, &[(CODE, &code, PF_R | PF_X)], &[]);
    let mut m = Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine");
    let mut s = Session::new(&m);
    let o = ProbeOpts {
        fpu_from: Some(0),
        ..Default::default()
    };
    let (out, rep, _) = probe_run(&mut m, &mut s, 1000, &o);
    assert_eq!(out, Some(Outcome::Exited(0)));
    assert_eq!(rep.fpu_events.len(), 1, "{:?}", rep.fpu_events);
    let e = &rep.fpu_events[0];
    assert_eq!((e.pc, e.insn), (CODE + 4 * 4, div));
    assert_eq!((e.fs, e.ft), (0x3F80_0000, 0));
    // PS2 FPU: x / 0 = ±max (exponent 255), not infinity.
    assert_eq!(e.fd >> 23 & 0xFF, 0xFF);
}
