// SPDX-License-Identifier: GPL-3.0-or-later
//! Tests of the IOP CPU (D104): IRX modules hand-assembled from encoded
//! MIPS ops, loaded through the HLE LOADFILE server and run.

use std::collections::HashMap;

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op};
use pc_port_platform_ps2::testutil::{build_irx, irx_export_table, irx_import_table, IrxSpec};

use crate::iop::*;
use crate::iopcpu::*;
use crate::irx::{lib_key, R_MIPS_26, R_MIPS_32, R_MIPS_HI16, R_MIPS_LO16};

const ZERO: u8 = 0;
const V0: u8 = 2;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const S0: u8 = 16;
const SP: u8 = 29;
const RA: u8 = 31;
/// Module data starts here (the text is padded up to it).
const D: u32 = 0x800;

/// A tiny assembler for test modules: import tables first, then code;
/// module-relative addresses get relocations.
struct Asm {
    w: Vec<u32>,
    relocs: Vec<(u32, u8)>,
    stubs: HashMap<(&'static [u8], u16), u32>,
    data: Vec<u8>,
}

impl Asm {
    fn new(imports: &[(&'static [u8], &[u16])]) -> Self {
        let mut a = Asm {
            w: Vec::new(),
            relocs: Vec::new(),
            stubs: HashMap::new(),
            data: vec![0; 0x400],
        };
        for &(lib, fnos) in imports {
            let base = a.here();
            for (i, &f) in fnos.iter().enumerate() {
                a.stubs.insert((lib, f), base + 20 + 8 * i as u32);
            }
            a.w.extend(irx_import_table(lib, fnos));
        }
        a
    }
    fn here(&self) -> u32 {
        4 * self.w.len() as u32
    }
    fn op(&mut self, o: Op) {
        self.w.push(encode(&o));
    }
    fn nop(&mut self) {
        self.w.push(0);
    }
    fn imm(&mut self, op: AluImm, rt: u8, rs: u8, imm: u16) {
        self.op(Op::AluImm { op, rt, rs, imm });
    }
    fn li(&mut self, r: u8, v: u32) {
        self.op(Op::Lui {
            rt: r,
            imm: (v >> 16) as u16,
        });
        self.imm(AluImm::Ori, r, r, v as u16);
    }
    fn mov(&mut self, rd: u8, rs: u8) {
        self.op(Op::Alu3 {
            op: Alu3::Addu,
            rd,
            rs,
            rt: ZERO,
        });
    }
    fn addu(&mut self, rd: u8, rs: u8, rt: u8) {
        self.op(Op::Alu3 {
            op: Alu3::Addu,
            rd,
            rs,
            rt,
        });
    }
    /// `r` = module address `off` (HI16/LO16 relocations).
    fn la(&mut self, r: u8, off: u32) {
        let lo = off as u16;
        let hi = (off.wrapping_add(0x8000) >> 16) as u16;
        self.relocs.push((self.here(), R_MIPS_HI16));
        self.op(Op::Lui { rt: r, imm: hi });
        self.relocs.push((self.here(), R_MIPS_LO16));
        self.imm(AluImm::Addiu, r, r, lo);
    }
    fn lw(&mut self, rt: u8, base: u8, imm: i16) {
        self.op(Op::Mem {
            op: Mem::Lw,
            rt,
            base,
            imm,
        });
    }
    fn sw(&mut self, rt: u8, base: u8, imm: i16) {
        self.op(Op::Mem {
            op: Mem::Sw,
            rt,
            base,
            imm,
        });
    }
    fn jal(&mut self, off: u32) {
        self.relocs.push((self.here(), R_MIPS_26));
        self.op(Op::J {
            link: true,
            index: off >> 2,
        });
        self.nop();
    }
    fn call(&mut self, lib: &'static [u8], fno: u16) {
        let s = self.stubs[&(lib, fno)];
        self.jal(s);
    }
    fn enter(&mut self) {
        self.imm(AluImm::Addiu, SP, SP, (-32i16) as u16);
        self.sw(RA, SP, 28);
    }
    /// `v0 = reg`, then return from an `enter` frame.
    fn leave(&mut self, reg: u8) {
        self.mov(V0, reg);
        self.lw(RA, SP, 28);
        self.imm(AluImm::Addiu, SP, SP, 32);
        self.op(Op::Jr { rs: RA });
        self.nop();
    }
    /// Branch to itself (a thread that must never get here).
    fn hang(&mut self) {
        self.op(Op::Br2 {
            op: Br2::Beq,
            rs: ZERO,
            rt: ZERO,
            off: -1,
        });
        self.nop();
    }
    fn data_word(&mut self, off: u32, v: u32) {
        let o = (off - D) as usize;
        self.data[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    /// A data word holding module address `target` (R_MIPS_32).
    fn data_ptr(&mut self, off: u32, target: u32) {
        self.data_word(off, target);
        self.relocs.push((off, R_MIPS_32));
    }
    fn build(mut self, name: &[u8], entry: u32) -> Vec<u8> {
        assert!(self.here() <= D, "code overflows into data");
        self.w.resize((D / 4) as usize, 0);
        build_irx(&IrxSpec {
            name: name.to_vec(),
            version: 0x0101,
            text: self.w,
            data: self.data,
            bss: 0x100,
            entry,
            gp: D,
            relocs: self.relocs,
        })
    }
}

fn word(p: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(p[4 * i..4 * i + 4].try_into().unwrap())
}

fn words(p: &[u8]) -> Vec<u32> {
    (0..p.len() / 4).map(|i| word(p, i)).collect()
}

fn bind(iop: &mut HleIop, sid: u32) -> (u32, u32) {
    iop.command(&packet(SIF_CMD_RPC_BIND, &[0, 0, 0, 0, sid]));
    let end = words(&iop.pending.pop_back().unwrap());
    (end[9], end[10])
}

/// RPC call with `args` already DMA'd to `buf`; returns the EE writes.
fn call(
    iop: &mut HleIop,
    sd: u32,
    buf: u32,
    func: u32,
    args: &[u32],
    rsize: u32,
) -> Vec<(u32, Vec<u8>)> {
    let a: Vec<u8> = args.iter().flat_map(|w| w.to_le_bytes()).collect();
    iop.dma_to_iop(buf, &a);
    iop.command(&packet(
        SIF_CMD_RPC_CALL,
        &[0, 0, 0, 0, func, a.len() as u32, 0x3000, rsize, 1, sd],
    ));
    std::mem::take(&mut iop.ee_writes)
}

/// `SifExecModuleBuffer`: heap alloc, DMA the IRX, LOADFILE function 6.
fn load(iop: &mut HleIop, irx: &[u8]) -> Vec<u32> {
    let (heap, hbuf) = bind(iop, SID_IOPHEAP);
    let w = call(iop, heap, hbuf, IH_ALLOC, &[irx.len() as u32], 4);
    let at = word(&w[0].1, 0);
    iop.dma_to_iop(at, irx);
    let (lf, lbuf) = bind(iop, SID_LOADFILE);
    let w = call(iop, lf, lbuf, LF_F_MOD_BUF_LOAD, &[at, 0], 8);
    words(&w.last().unwrap().1)
}

fn tty(iop: &mut HleIop) -> Vec<u8> {
    std::mem::take(&mut iop.tty)
        .into_iter()
        .flat_map(|t| t.0)
        .collect()
}

/// The module's `start` prints with printf and returns NO_RESIDENT_END:
/// it ran, its output reached the tty, and its memory was freed.
#[test]
fn module_start_runs_prints_and_unloads() {
    let mut a = Asm::new(&[(b"stdio", &[4])]);
    let start = a.here();
    a.enter();
    a.la(A0, D);
    a.li(A1, 7);
    a.call(b"stdio", 4);
    a.li(S0, NO_RESIDENT_END);
    a.leave(S0);
    let fmt = b"hi %d from %s\n\0";
    a.data[..fmt.len()].copy_from_slice(fmt);
    let irx = a.build(b"hello", start);
    let mut iop = HleIop::default();
    let r = load(&mut iop, &irx);
    assert_eq!(r, [1, NO_RESIDENT_END]);
    let m = iop.modules.last().unwrap().clone();
    assert_eq!(
        (m.run, m.started, m.resident),
        (ModuleRun::Iop, true, false)
    );
    assert_eq!(m.name, b"hello");
    assert_eq!(m.version, 0x0101);
    assert!(m.base >= IOP_HEAP_BASE);
    // "%s" of a NULL pointer (a2 was 0).
    assert_eq!(tty(&mut iop), b"hi 7 from (null)\n");
    let cpu = iop.cpu.as_ref().unwrap();
    assert!(cpu.image.segments.is_empty(), "the module was unloaded");
    assert!(
        !iop.heap.iter().any(|b| b.0 == m.base),
        "its memory was freed"
    );
    assert!(iop.unimplemented_imports.is_empty());
    assert!(iop.iop_steps > 0);
}

/// Builds the RPC server module: `start` creates and starts a thread that
/// registers server `sid` on its queue and calls `sceSifRpcLoop`; the
/// server function returns a pointer to `{buf[0] + fno, size}`.
fn rpc_module(sid: u32) -> Vec<u8> {
    let mut a = Asm::new(&[(b"thbase", &[4, 6, 20]), (b"sifcmd", &[14, 17, 19, 22])]);
    let (thparam, qd, sd, buf, reply) = (D, D + 0x20, D + 0x40, D + 0x100, D + 0x180);
    let func = a.here();
    a.lw(T0, A1, 0);
    a.addu(T0, T0, A0);
    a.la(V0, reply);
    a.sw(T0, V0, 0);
    a.sw(A2, V0, 4);
    a.op(Op::Jr { rs: RA });
    a.nop();
    let thread = a.here();
    a.enter();
    a.li(A0, 0);
    a.call(b"sifcmd", 14);
    a.call(b"thbase", 20);
    a.la(A0, qd);
    a.mov(A1, V0);
    a.call(b"sifcmd", 19);
    a.la(A0, sd);
    a.li(A1, sid);
    a.la(A2, func);
    a.la(A3, buf);
    a.sw(ZERO, SP, 16);
    a.sw(ZERO, SP, 20);
    a.la(T0, qd);
    a.sw(T0, SP, 24);
    a.call(b"sifcmd", 17);
    a.la(A0, qd);
    a.call(b"sifcmd", 22);
    a.hang();
    let start = a.here();
    a.enter();
    a.la(A0, thparam);
    a.call(b"thbase", 4);
    a.mov(A0, V0);
    a.li(A1, 0);
    a.call(b"thbase", 6);
    a.leave(ZERO);
    // iop_thread_t: attr, option, entry, stacksize, priority.
    a.data_word(thparam, 0x0200_0000);
    a.data_ptr(thparam + 8, thread);
    a.data_word(thparam + 12, 0x800);
    a.data_word(thparam + 16, 0x20);
    a.build(b"rpcsrv", start)
}

/// End to end on the IOP side: the module's own RPC server answers a bind
/// with its real server data and buffer, and calls with its reply bytes;
/// the server thread loops for the next request.
#[test]
fn module_rpc_server_answers_bind_and_calls() {
    let mut iop = HleIop::default();
    let r = load(&mut iop, &rpc_module(0x0012_3456));
    assert_eq!(r[1], RESIDENT_END);
    let m = iop.modules.last().unwrap().clone();
    assert!(m.resident && m.started);
    let (sd, buf) = bind(&mut iop, 0x0012_3456);
    assert_eq!((sd, buf), (m.base + D + 0x40, m.base + D + 0x100));
    for (fno, x) in [(5, 100), (1, 41)] {
        iop.pending.clear();
        let w = call(&mut iop, sd, buf, fno, &[x, 0], 8);
        assert_eq!(
            w,
            [(
                0x3000,
                [x + fno, 8]
                    .iter()
                    .flat_map(|v: &u32| v.to_le_bytes())
                    .collect()
            )]
        );
        let end = words(&iop.pending.pop_front().expect("RPC_END"));
        assert_eq!(
            (end[2], end[8], end[9]),
            (SIF_CMD_RPC_END, SIF_CMD_RPC_CALL, sd)
        );
    }
    // recv_size 0: no data, still an RPC_END.
    iop.pending.clear();
    assert!(call(&mut iop, sd, buf, 2, &[1], 0).is_empty());
    assert_eq!(iop.pending.len(), 1);
    // Other servers stay HLE (placeholder handles), and calls to unknown
    // HLE functions are still counted as before.
    let (fio, _) = bind(&mut iop, 0x8000_0001);
    assert_eq!(fio & 0xFFFF_0000, HLE_SERVER_BASE & 0xFFFF_0000);
    assert!(iop.rpc_calls.is_empty());
    assert!(
        iop.unimplemented_imports.is_empty(),
        "{:?}",
        iop.unimplemented_imports
    );
    // The server thread waits in its loop.
    let cpu = iop.cpu.as_ref().unwrap();
    let waiting = cpu
        .threads
        .iter()
        .flatten()
        .filter(|t| matches!(t.state, ThState::Wait(Wait::RpcLoop(_))))
        .count();
    assert_eq!(waiting, 1);
}

/// Module A registers library "mylib" (function 4 = add one); module B
/// imports it and returns its result shifted left by 4.
#[test]
fn exported_library_is_used_by_a_second_module() {
    let mut a = Asm::new(&[(b"loadcore", &[6])]);
    let add_one = a.here();
    a.imm(AluImm::Addiu, V0, A0, 1);
    a.op(Op::Jr { rs: RA });
    a.nop();
    let table = a.here();
    // Entries 0..3 (start, reinit, deinit, reserved) are never NULL in a
    // real table: a NULL pointer ends it (loadcore counts exports so).
    a.w.extend(irx_export_table(b"mylib", 0x0101, &[add_one; 5]));
    for i in 0..5 {
        a.relocs.push((table + 20 + 4 * i, R_MIPS_32));
    }
    let start = a.here();
    a.enter();
    a.la(A0, table);
    a.call(b"loadcore", 6);
    a.mov(S0, V0); // KE_OK
    a.leave(S0);
    let mod_a = a.build(b"liba", start);

    let mut b = Asm::new(&[(b"mylib", &[4])]);
    let start = b.here();
    b.enter();
    b.li(A0, 41);
    b.call(b"mylib", 4);
    b.op(Op::Shift {
        op: pc_port_arch_mips::isa::Shift::Sll,
        rd: S0,
        rt: V0,
        sa: 4,
    });
    b.leave(S0);
    let mod_b = b.build(b"usesa", start);

    let mut iop = HleIop::default();
    assert_eq!(load(&mut iop, &mod_a)[1], 0);
    assert_eq!(load(&mut iop, &mod_b)[1], 42 << 4);
    assert!(iop.unimplemented_imports.is_empty());
    // A second registration of the same name is refused.
    let cpu = iop.cpu.as_mut().unwrap();
    let t = cpu.libs[0].table;
    iop.with_cpu(|_, cpu| assert_eq!(cpu.register_library(t), KE_LIBRARY_FOUND));
}

/// Imports nobody implements return 0 and are counted per (library,
/// function) with the first caller's pc.
#[test]
fn unknown_imports_are_counted() {
    let mut a = Asm::new(&[(b"foolib", &[9]), (b"sysclib", &[99])]);
    let stub = a.stubs[&(&b"foolib"[..], 9)];
    let start = a.here();
    a.enter();
    a.call(b"foolib", 9);
    a.call(b"foolib", 9);
    a.call(b"sysclib", 99);
    a.li(S0, 1);
    a.leave(S0);
    let mut iop = HleIop::default();
    let r = load(&mut iop, &a.build(b"unknown", start));
    assert_eq!(r[1], 1);
    let u = &iop.unimplemented_imports;
    assert_eq!(u.len(), 2);
    assert_eq!((u[0].lib, u[0].fno, u[0].count), (lib_key(b"foolib"), 9, 2));
    let base = iop.modules.last().unwrap().base;
    assert_eq!(u[0].first_pc, base + stub);
    assert_eq!(
        (u[1].lib, u[1].fno, u[1].count),
        (lib_key(b"sysclib"), 99, 1)
    );
}

/// A thread that waits on a semaphore is woken by `SignalSema` and,
/// having the higher priority, runs at once: `start` sees the marker
/// before (0) and after (1) the signal.
#[test]
fn semaphore_wait_blocks_and_signal_wakes_the_higher_priority_thread() {
    let mut a = Asm::new(&[(b"thbase", &[4, 6]), (b"thsemap", &[4, 6, 8])]);
    let (thparam, semparam, semid, marker) = (D, D + 0x20, D + 0x40, D + 0x44);
    let thread = a.here();
    a.enter();
    a.la(T0, semid);
    a.lw(A0, T0, 0);
    a.call(b"thsemap", 8); // WaitSema
    a.la(T0, marker);
    a.li(T1, 1);
    a.sw(T1, T0, 0);
    a.leave(ZERO); // returns → ExitThread
    let start = a.here();
    a.enter();
    a.la(A0, semparam);
    a.call(b"thsemap", 4); // CreateSema(init 0, max 1)
    a.la(T0, semid);
    a.sw(V0, T0, 0);
    a.la(A0, thparam);
    a.call(b"thbase", 4);
    a.mov(A0, V0);
    a.li(A1, 0);
    a.call(b"thbase", 6); // StartThread: runs until WaitSema blocks
    a.la(T0, marker);
    a.lw(S0, T0, 0); // before
    a.la(T0, semid);
    a.lw(A0, T0, 0);
    a.call(b"thsemap", 6); // SignalSema: the waiter preempts us
    a.la(T0, marker);
    a.lw(T1, T0, 0); // after
    a.op(Op::Shift {
        op: pc_port_arch_mips::isa::Shift::Sll,
        rd: S0,
        rt: S0,
        sa: 8,
    });
    a.op(Op::Shift {
        op: pc_port_arch_mips::isa::Shift::Sll,
        rd: T1,
        rt: T1,
        sa: 4,
    });
    a.addu(S0, S0, T1);
    a.leave(S0);
    a.data_word(thparam, 0x0200_0000);
    a.data_ptr(thparam + 8, thread);
    a.data_word(thparam + 12, 0x400);
    a.data_word(thparam + 16, 0x10);
    a.data_word(semparam + 8, 0);
    a.data_word(semparam + 12, 1);
    let mut iop = HleIop::default();
    let r = load(&mut iop, &a.build(b"semtest", start));
    assert_eq!(r[1], 0x010, "before = 0, after = 1");
    // The thread exited (dormant) and the semaphore count is back to 0.
    let cpu = iop.cpu.as_ref().unwrap();
    let t = cpu.threads.iter().flatten().next().unwrap();
    assert_eq!(t.state, ThState::Dormant);
    assert_eq!(cpu.semas[0].as_ref().unwrap().count, 0);
}

/// Calls one library function directly on a fresh CPU with one running
/// thread; returns v0.
fn direct(iop: &mut HleIop, lib: &[u8], fno: u16, args: &[u32]) -> u32 {
    iop.with_cpu(|s, cpu| {
        if cpu.cur.is_none() {
            let stack = s.heap_alloc(0x1000);
            let id = cpu
                .create_thread(0x1000, 50, stack, 0x1000, 0, ThKind::Normal)
                .unwrap_or(1);
            let slot = cpu.slot_of(id).unwrap();
            cpu.start_thread(slot, 0, 0, THREAD_EXIT);
            cpu.switch_to(Some(slot));
        }
        for (i, &a) in args.iter().enumerate().take(4) {
            cpu.set(A0 + i as u8, a);
        }
        let sp = cpu.reg(SP);
        for (i, &a) in args.iter().enumerate().skip(4) {
            cpu.w32(sp + 4 * i as u32, a);
        }
        cpu.set(RA, 0x1234);
        s.import(cpu, lib_key(lib), fno, 0x1000);
        let v0 = cpu.reg(V0);
        if cpu.cur.is_some() {
            assert_eq!(
                cpu.st.reg(pc_port_arch_mips::PC) as u32,
                0x1234,
                "returned to ra"
            );
        }
        v0
    })
}

#[test]
fn sysclib_string_and_memory_functions() {
    let mut iop = HleIop::default();
    iop.dma_to_iop(0x5000, b"hello, world\0");
    iop.dma_to_iop(0x5100, b"hello\0");
    assert_eq!(direct(&mut iop, b"sysclib", 27, &[0x5000]), 12); // strlen
    assert_eq!(
        direct(&mut iop, b"sysclib", 21, &[0x5000, b'o' as u32]),
        0x5004
    ); // strchr
    assert_eq!(
        direct(&mut iop, b"sysclib", 32, &[0x5000, b'o' as u32]),
        0x5008
    ); // strrchr
    assert_eq!(direct(&mut iop, b"sysclib", 21, &[0x5000, b'z' as u32]), 0); // not found
    assert_eq!(direct(&mut iop, b"sysclib", 29, &[0x5000, 0x5100, 5]), 0); // strncmp
    assert!((direct(&mut iop, b"sysclib", 22, &[0x5000, 0x5100]) as i32) > 0); // strcmp
    assert_eq!(direct(&mut iop, b"sysclib", 34, &[0x5000, 0x5100]), 0x5000); // strstr
    assert_eq!(direct(&mut iop, b"sysclib", 23, &[0x6000, 0x5000]), 0x6000); // strcpy
    assert_eq!(
        direct(&mut iop, b"sysclib", 12, &[0x6100, 0x5000, 5]),
        0x6100
    ); // memcpy
    assert_eq!(
        direct(&mut iop, b"sysclib", 14, &[0x6105, b'!' as u32, 2]),
        0x6105
    ); // memset
    assert_eq!(direct(&mut iop, b"sysclib", 11, &[0x6000, 0x5000, 12]), 0); // memcmp
    assert_eq!(
        direct(&mut iop, b"sysclib", 30, &[0x6200, 0x5100, 8]),
        0x6200
    ); // strncpy pads
    iop.dma_to_iop(0x5200, b"n=%d %s|%04x\0");
    iop.dma_to_iop(0x5300, b"-12 rest\0");
    let n = direct(
        &mut iop,
        b"sysclib",
        19,
        &[0x6300, 0x5200, (-5i32) as u32, 0x5100, 0xAB],
    );
    assert_eq!(n, 15); // sprintf with a fifth argument on the stack
    let end_ptr = 0x6400;
    assert_eq!(
        direct(&mut iop, b"sysclib", 36, &[0x5300, end_ptr, 10]),
        (-12i32) as u32
    ); // strtol
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.cstr(0x6000, 64), b"hello, world");
        assert_eq!(cpu.read_bytes(0x6100, 8), b"hello!!\0");
        assert_eq!(cpu.read_bytes(0x6200, 8), b"hello\0\0\0");
        assert_eq!(cpu.cstr(0x6300, 64), b"n=-5 hello|00ab");
        assert_eq!(cpu.r32(end_ptr), 0x5303);
    });
}

/// strtok (sysclib#35) splits at any delimiter, skips runs of them and
/// keeps its position between calls.
#[test]
fn sysclib_strtok_walks_tokens() {
    let mut iop = HleIop::default();
    iop.dma_to_iop(0x5000, b",,a,bc,,d\0");
    iop.dma_to_iop(0x5100, b",\0");
    assert_eq!(direct(&mut iop, b"sysclib", 35, &[0x5000, 0x5100]), 0x5002);
    assert_eq!(direct(&mut iop, b"sysclib", 35, &[0, 0x5100]), 0x5004);
    assert_eq!(direct(&mut iop, b"sysclib", 35, &[0, 0x5100]), 0x5008);
    assert_eq!(direct(&mut iop, b"sysclib", 35, &[0, 0x5100]), 0);
    assert_eq!(direct(&mut iop, b"sysclib", 35, &[0, 0x5100]), 0);
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.cstr(0x5002, 8), b"a");
        assert_eq!(cpu.cstr(0x5004, 8), b"bc");
        assert_eq!(cpu.cstr(0x5008, 8), b"d");
    });
}

#[test]
fn semaphore_and_event_flag_calls() {
    let mut iop = HleIop::default();
    iop.dma_to_iop(0x5000, &[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]); // init 2, max 3
    let s = direct(&mut iop, b"thsemap", 4, &[0x5000]);
    assert_eq!(s, 1);
    assert_eq!(direct(&mut iop, b"thsemap", 9, &[s]), 0); // poll: 2 → 1
    assert_eq!(direct(&mut iop, b"thsemap", 9, &[s]), 0); // 1 → 0
    assert_eq!(direct(&mut iop, b"thsemap", 9, &[s]) as i32, KE_SEMA_ZERO);
    for _ in 0..3 {
        assert_eq!(direct(&mut iop, b"thsemap", 6, &[s]), 0);
    }
    assert_eq!(direct(&mut iop, b"thsemap", 6, &[s]) as i32, KE_SEMA_OVF);
    assert_eq!(direct(&mut iop, b"thsemap", 11, &[s, 0x5100]), 0);
    iop.with_cpu(|_, cpu| assert_eq!(cpu.r32(0x5100 + 16), 3)); // current
    assert_eq!(direct(&mut iop, b"thsemap", 5, &[s]), 0);
    assert_eq!(
        direct(&mut iop, b"thsemap", 9, &[s]) as i32,
        KE_UNKNOWN_SEMID
    );
    // Event flag: bits 0b0101.
    iop.dma_to_iop(0x5200, &[0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0]);
    let e = direct(&mut iop, b"thevent", 4, &[0x5200]);
    assert_eq!(
        direct(&mut iop, b"thevent", 11, &[e, 0b0011, 0, 0x5300]) as i32,
        KE_EVF_COND
    ); // AND
    assert_eq!(direct(&mut iop, b"thevent", 11, &[e, 0b0011, 1, 0x5300]), 0); // OR
    assert_eq!(
        direct(&mut iop, b"thevent", 11, &[e, 0, 1, 0]) as i32,
        KE_EVF_ILPAT
    );
    assert_eq!(direct(&mut iop, b"thevent", 6, &[e, 0b0010]), 0); // set
    assert_eq!(
        direct(&mut iop, b"thevent", 11, &[e, 0b0011, 0x10, 0x5300]),
        0
    ); // AND + clear
    iop.with_cpu(|_, cpu| assert_eq!(cpu.r32(0x5300), 0b0111));
    assert_eq!(
        direct(&mut iop, b"thevent", 11, &[e, 0b0001, 1, 0]) as i32,
        KE_EVF_COND
    );
}

/// A thread sleeping in DelayThread wakes when IOP time (EE clock / 8)
/// has passed; GetSystemTime reads that clock.
#[test]
fn delay_thread_wakes_with_the_vsync_clock() {
    let mut a = Asm::new(&[(b"thbase", &[4, 6, 33])]);
    let (thparam, marker) = (D, D + 0x40);
    let thread = a.here();
    a.enter();
    a.li(A0, 1000); // 1 ms
    a.call(b"thbase", 33);
    a.la(T0, marker);
    a.li(T1, 7);
    a.sw(T1, T0, 0);
    a.leave(ZERO);
    let start = a.here();
    a.enter();
    a.la(A0, thparam);
    a.call(b"thbase", 4);
    a.mov(A0, V0);
    a.li(A1, 0);
    a.call(b"thbase", 6);
    a.leave(ZERO);
    a.data_word(thparam, 0x0200_0000);
    a.data_ptr(thparam + 8, thread);
    a.data_word(thparam + 12, 0x400);
    a.data_word(thparam + 16, 0x30);
    let mut iop = HleIop::default();
    load(&mut iop, &a.build(b"delay", start));
    let m = iop.modules.last().unwrap().base + D + 0x40;
    let marker_of = |iop: &mut HleIop| iop.with_cpu(|_, cpu| cpu.r32(m));
    assert_eq!(marker_of(&mut iop), 0);
    iop.iop_vsync(); // no time has passed (EE clock 0)
    assert_eq!(marker_of(&mut iop), 0);
    iop.clock = 8 * 40_000; // 40 000 IOP clocks > 36 864 (1 ms)
    iop.iop_vsync();
    assert_eq!(marker_of(&mut iop), 7);
}

/// HLE-emulated modules stay HLE (no CPU is created), hardware drivers
/// are recorded but not run, LOADFILE function 255 answers the version.
#[test]
fn hle_modules_stay_hle_and_loadfile_version_answers() {
    let mut iop = HleIop::default();
    let r = load(&mut iop, &crate::iop::tests::fake_irx(b"sio2man"));
    assert_eq!(r, [1, 0]);
    load(&mut iop, &crate::iop::tests::fake_irx(b"usbd"));
    load(&mut iop, &crate::iop::tests::fake_irx(b"IOX/File_Manager"));
    let runs: Vec<ModuleRun> = iop.modules.iter().map(|m| m.run).collect();
    assert_eq!(runs, [ModuleRun::Hle, ModuleRun::NotRun, ModuleRun::Hle]);
    assert!(iop.cpu.is_none(), "no IOP CPU for HLE modules");
    let (lf, buf) = bind(&mut iop, SID_LOADFILE);
    let w = call(&mut iop, lf, buf, LF_F_GET_VERSION, &[], 4);
    assert_eq!(w, [(0x3000, LOADFILE_VERSION.to_le_bytes().to_vec())]);
    assert!(iop.rpc_calls.is_empty());
}

/// After a reset that boots an `IOPRPnnn` image, LOADFILE reports that
/// image's version (D108): Sony's EE loadfile refuses to load modules when
/// the word differs from its own. Without such an image the ROM's "3000".
#[test]
fn loadfile_version_follows_the_ioprp_image() {
    let version = |iop: &mut HleIop| {
        let (lf, buf) = bind(iop, SID_LOADFILE);
        call(iop, lf, buf, LF_F_GET_VERSION, &[], 4)[0].1.clone()
    };
    let reset = |path: &str| {
        let mut p = crate::iop::packet(SIF_CMD_RESET_CMD, &[path.len() as u32, 0]);
        p.extend_from_slice(path.as_bytes());
        p.push(0);
        p
    };
    let mut iop = HleIop::default();
    iop.command(&reset("rom0:UDNL cdrom0:\\IOPRP300.IMG;1"));
    iop.finish_reboot();
    assert_eq!(version(&mut iop), b"3000");
    iop.command(&reset("rom0:UDNL cdrom0:\\ioprp310.img;1"));
    iop.finish_reboot();
    assert_eq!(version(&mut iop), b"3100");
    iop.command(&reset(""));
    iop.finish_reboot();
    assert_eq!(version(&mut iop), LOADFILE_VERSION.to_le_bytes());
    assert_eq!(ioprp_loadfile_version(&reset("x IOPRPab.IMG")), None);
    assert_eq!(ioprp_loadfile_version(&reset("IOPRP3")), None);
}

/// A module with a broken relocation is refused (error reply, "failed"),
/// a module whose `start` traps is reported, the IOP goes on.
#[test]
fn bad_modules_fail_cleanly() {
    let mut a = Asm::new(&[]);
    let start = a.here();
    a.nop();
    a.relocs.push((0, 3)); // R_MIPS_REL32: unsupported
    let mut iop = HleIop::default();
    let r = load(&mut iop, &a.build(b"broken", start));
    assert_eq!(r, [KE_ILLEGAL_OBJECT as u32, 0]);
    assert_eq!(iop.modules.last().unwrap().run, ModuleRun::Failed);

    let mut a = Asm::new(&[]);
    let start = a.here();
    a.op(Op::Break { code: 0 });
    let r = load(&mut iop, &a.build(b"trapper", start));
    assert_eq!(r[1], 0, "start never returned");
    let m = iop.modules.last().unwrap();
    assert!(!m.started);
    assert_eq!(iop.iop_faults.len(), 1);
    assert_eq!(iop.iop_faults[0].pc, m.base + start);
    assert_eq!(iop.iop_faults[0].code, pc_port_arch_mips::TRAP_BREAK);
    // The loader thread is gone; nothing is left ready.
    assert!(!iop.cpu.as_ref().unwrap().has_ready());
}

/// An IOP reboot drops the CPU and its modules but keeps the report.
#[test]
fn reboot_drops_the_iop_cpu_but_keeps_the_report() {
    let mut iop = HleIop::default();
    load(&mut iop, &rpc_module(0x0012_3456));
    let steps = iop.iop_steps;
    iop.finish_reboot();
    assert!(iop.cpu.is_none());
    assert_eq!(iop.iop_steps, steps);
    assert_eq!(iop.modules.last().unwrap().run, ModuleRun::Iop);
    // The server is gone: the sid gets an HLE placeholder again.
    let (sd, _) = bind(&mut iop, 0x0012_3456);
    assert_eq!(sd, HLE_SERVER_BASE);
}

/// A thread looping on `WaitVblankStart` counts one per guest VSync.
#[test]
fn wait_vblank_start_wakes_once_per_vsync() {
    let mut a = Asm::new(&[(b"thbase", &[4, 6]), (b"vblank", &[4])]);
    let (thparam, counter) = (D, D + 0x40);
    let thread = a.here();
    a.enter();
    let top = a.here();
    a.call(b"vblank", 4);
    a.la(T0, counter);
    a.lw(T1, T0, 0);
    a.imm(AluImm::Addiu, T1, T1, 1);
    a.sw(T1, T0, 0);
    let back = (top as i32 - (a.here() as i32 + 4)) / 4;
    a.op(Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off: back as i16,
    });
    a.nop();
    let start = a.here();
    a.enter();
    a.la(A0, thparam);
    a.call(b"thbase", 4);
    a.mov(A0, V0);
    a.li(A1, 0);
    a.call(b"thbase", 6);
    a.leave(ZERO);
    a.data_word(thparam, 0x0200_0000);
    a.data_ptr(thparam + 8, thread);
    a.data_word(thparam + 12, 0x400);
    a.data_word(thparam + 16, 0x30);
    let mut iop = HleIop::default();
    load(&mut iop, &a.build(b"vbl", start));
    let at = iop.modules.last().unwrap().base + counter;
    for n in 1..=3 {
        iop.iop_vsync();
        assert_eq!(iop.with_cpu(|_, cpu| cpu.r32(at)), n);
    }
    assert!(iop.unimplemented_imports.is_empty());
}

/// timrman (D109): a started timer queues its handler every `compare` ticks
/// (system clock / prescale), at most MAX_TIMER_CATCHUP per call; a stopped
/// timer is silent; GetSystemTimeLow-style time comes from `cpu.time`.
#[test]
fn hard_timer_fires_every_period() {
    let mut cpu = IopCpu::default();
    let t = HardTimer {
        id: 1 << 28,
        source: 1,
        prescale: 256,
        compare: 144, // 1 ms at 36.864 MHz / 256
        handler: 0x1000,
        common: 7,
        running: true,
        started: 0,
        next_due: 36_864,
    };
    assert_eq!(t.period(), 36_864);
    cpu.hard_timers.push(t);
    cpu.time = 36_864 * 3;
    cpu.fire_timers();
    assert_eq!(cpu.pending_isr.len(), 3);
    assert_eq!(cpu.pending_isr[0], (0x1000, [7, 0, 0, 0]));
    cpu.fire_timers();
    assert_eq!(cpu.pending_isr.len(), 3, "nothing new is due");
    cpu.time += 36_864 * 100;
    cpu.fire_timers();
    assert_eq!(cpu.pending_isr.len(), 3 + MAX_TIMER_CATCHUP as usize);
    cpu.hard_timers[0].running = false;
    cpu.time += 36_864 * 5;
    let before = cpu.pending_isr.len();
    cpu.fire_timers();
    assert_eq!(cpu.pending_isr.len(), before);
    let hline = HardTimer {
        source: 4,
        prescale: 1,
        compare: 10,
        ..t
    };
    assert_eq!(hline.period(), 23_430);
}

/// sceSifGetOtherData (D113): the runtime copies EE memory into IOP RAM at
/// its next service point; the size is capped, addresses wrap in IOP RAM.
#[test]
fn ee_reads_copy_into_iop_ram() {
    let mut iop = HleIop::default();
    iop.ee_reads.push(EeRead {
        src: 0x100,
        dest: 0x2000,
        size: 4,
        thread: 99, // no such thread: nothing to wake
    });
    iop.serve_ee_reads(&|a| (a & 0xff) as u8);
    assert_eq!(&iop.ram[0x2000..0x2004], &[0, 1, 2, 3]);
    assert!(iop.ee_reads.is_empty());
    iop.serve_ee_reads(&|_| panic!("nothing pending"));
}

/// D114 end to end: a module drives sio2man like Sony's pad and card
/// drivers. A PIO pad poll on port 0 sees the host input; a DMA card probe
/// on port 2 sees an inserted card; secrman authentication succeeds; the
/// transfer lock is balanced afterwards.
#[test]
fn sio2man_pad_poll_and_memory_card_probe() {
    let mut a = Asm::new(&[(b"sio2man", &[51, 61, 62, 63]), (b"secrman", &[4, 6])]);
    a.data.resize(0x800, 0);
    let (td1, pin, pout) = (D, D + 0xA0, D + 0xB0);
    let (td2, mcin, mcout, res) = (D + 0x100, D + 0x200, D + 0x300, D + 0x400);
    let start = a.here();
    a.enter();
    a.call(b"sio2man", 61);
    a.la(A0, td1);
    a.call(b"sio2man", 51);
    a.la(T0, res);
    a.sw(V0, T0, 0);
    a.call(b"sio2man", 62);
    a.call(b"sio2man", 63);
    a.la(A0, td2);
    a.call(b"sio2man", 51);
    a.call(b"sio2man", 62);
    a.la(A0, start);
    a.call(b"secrman", 4);
    a.li(A0, 2);
    a.li(A1, 0);
    a.li(A2, 0);
    a.call(b"secrman", 6);
    a.la(T0, res);
    a.sw(V0, T0, 4);
    a.li(S0, RESIDENT_END);
    a.leave(S0);
    // td1: regdata[0] = port 0, 5 bytes each way; PIO in/out.
    a.data_word(td1 + 40, 0x40 | 5 << 8 | 5 << 18);
    a.data_word(td1 + 108, 5);
    a.data_word(td1 + 112, 5);
    a.data_ptr(td1 + 116, pin);
    a.data_ptr(td1 + 120, pout);
    a.data[(pin - D) as usize..(pin - D) as usize + 2].copy_from_slice(&[0x01, 0x42]);
    // td2: port 2 (card slot 0), 4 bytes; one 144-byte DMA block each way.
    a.data_word(td2 + 40, 2 | 0x70 | 4 << 8 | 4 << 18);
    a.data_ptr(td2 + 124, mcin);
    a.data_word(td2 + 128, 0x24);
    a.data_word(td2 + 132, 1);
    a.data_ptr(td2 + 136, mcout);
    a.data_word(td2 + 140, 0x24);
    a.data_word(td2 + 144, 1);
    a.data[(mcin - D) as usize..(mcin - D) as usize + 2].copy_from_slice(&[0x81, 0x11]);
    a.data[(mcout - D) as usize..(mcout - D) as usize + 0x90].fill(0xEE);
    let irx = a.build(b"sio2test", start);
    let mut iop = HleIop::default();
    iop.pads.input = crate::pad::PadInput::pressed(crate::pad::BTN_CROSS);
    let r = load(&mut iop, &irx);
    assert_eq!(r[1], RESIDENT_END);
    assert!(
        iop.unimplemented_imports.is_empty(),
        "{:?}",
        iop.unimplemented_imports
    );
    let base = iop.modules.last().unwrap().base;
    let (got, lock) = iop.with_cpu(|_, cpu| {
        let rd = |o: u32, n: u32| cpu.read_bytes(base + o, n);
        let w = |o: u32| cpu.r32(base + o);
        let lock = cpu.semas[cpu.sio2_lock as usize - 1]
            .as_ref()
            .unwrap()
            .count;
        (
            (
                rd(pout, 5),
                w(td1),
                w(td1 + 36),
                rd(mcout, 0x90),
                w(td2),
                w(res),
                w(res + 4),
            ),
            lock,
        )
    });
    assert_eq!(got.0, [0xFF, 0x41, 0x5A, 0xFF, 0xBF], "cross is held");
    assert_eq!((got.1, got.2), (0x1100, 0xF), "pad answered");
    assert_eq!(&got.3[..4], &[0, 0, 0x2B, 0x55], "card probe");
    assert!(got.3[4..].iter().all(|&b| b == 0), "rest of the DMA block");
    assert_eq!(got.4 & 0xF000, 0x1000, "card answered");
    assert_eq!((got.5, got.6), (1, 1), "transfer and SecrAuthCard return 1");
    assert_eq!(lock, 1, "init/reset pairs leave the lock free");
    assert_eq!(iop.sio2.transfers, 2);
    assert_eq!(iop.sio2.secr_handlers[0], base + start);
}

/// sceSifSetDmaIntr (sifman#32, D117): the transfer is copied into EE RAM
/// like sceSifSetDma and the completion callback is queued as an interrupt.
#[test]
fn sif_set_dma_intr_copies_and_queues_the_callback() {
    let mut iop = HleIop::default();
    iop.dma_to_iop(0x5000, b"abcd");
    let mut desc = Vec::new();
    for w in [0x5000u32, 0x0020_0000, 4, 0] {
        desc.extend_from_slice(&w.to_le_bytes());
    }
    iop.dma_to_iop(0x6000, &desc);
    let id = direct(&mut iop, b"sifman", 32, &[0x6000, 1, 0x7000, 0x1234]);
    assert_ne!(id, 0);
    assert_eq!(iop.ee_writes, vec![(0x0020_0000, b"abcd".to_vec())]);
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.pending_isr.back(), Some(&(0x7000, [0x1234, 0, 0, 0])));
    });
}

/// `sceCdSC` (D119): -9 reports the driver version, -13 / -12 answer 1,
/// unknown codes 0 (the driver's default case), and the import is no longer
/// unimplemented.
#[test]
fn cdvdman_sc_answers_version_and_defaults() {
    let mut iop = HleIop::default();
    let sc = |iop: &mut HleIop, code: i32| direct(iop, b"cdvdman", 50, &[code as u32, 0x5000]);
    assert_eq!(sc(&mut iop, -9), 0x0226);
    assert_eq!(sc(&mut iop, -13), 1);
    assert_eq!(sc(&mut iop, -12), 1);
    assert_eq!(sc(&mut iop, -100), 0);
    assert!(iop.unimplemented_imports.is_empty());
}

// ---- libsd (D122) ----

/// libsd entries: `SD_VOICE(core, v)` plus a parameter number in bits 8..15.
fn sd(param: u32, core: u32, voice: u32) -> u32 {
    (param << 8) | core | (voice << 1)
}
const SD_PITCH: u32 = 0x02;
const SD_ENVX: u32 = 0x05;
const SD_KON: u32 = 0x15;
const SD_ENDX: u32 = 0x17;
const SD_SSA: u32 = 0x20;
const SD_LSAX: u32 = 0x21;
const SD_NAX: u32 = 0x22;

/// ADPCM blocks of a constant level (nibble 1, filter 0); the last one
/// carries `last_flags`.
fn adpcm(blocks: usize, last_flags: u8) -> Vec<u8> {
    let mut v = Vec::new();
    for b in 0..blocks {
        let mut blk = [0x11u8; 16];
        blk[0] = 0;
        blk[1] = if b + 1 == blocks { last_flags } else { 0 };
        v.extend_from_slice(&blk);
    }
    v
}

/// VoiceTrans (libsd#17) copies IOP RAM into sound RAM in whole 64-byte
/// DMA blocks and queues the channel's handler with (channel, argument);
/// READ copies back; I/O mode copies halfwords and raises no interrupt.
#[test]
fn libsd_voice_trans_copies_between_iop_and_sound_ram() {
    let mut iop = HleIop::default();
    let data: Vec<u8> = (0..100u32).map(|i| (i * 7 + 1) as u8).collect();
    iop.dma_to_iop(0x8000, &data);
    iop.audsrv.spu.write_ram(0x10000, &[0xee; 256]);
    assert_eq!(direct(&mut iop, b"libsd", 26, &[1, 0x7000, 0x55]), 0);
    assert_eq!(
        direct(&mut iop, b"libsd", 17, &[1, 0, 0x8000, 0x10000, 100]),
        100
    );
    let spu = &iop.audsrv.spu;
    assert!((0..100).all(|i| spu.ram_byte(0x10000 + i) == data[i as usize]));
    assert_eq!(
        spu.ram_byte(0x10000 + 100),
        0,
        "the 64-byte block is copied"
    );
    assert_eq!(spu.ram_byte(0x10000 + 127), 0);
    assert_eq!(spu.ram_byte(0x10000 + 128), 0xee, "nothing past it");
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.pending_isr.back(), Some(&(0x7000, [1, 0x55, 0, 0])));
    });
    assert_eq!(direct(&mut iop, b"libsd", 19, &[1, 0]), 1, "complete");
    // READ: sound RAM back into IOP RAM.
    assert_eq!(
        direct(&mut iop, b"libsd", 17, &[0, 1, 0x9000, 0x10000, 64]),
        64
    );
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.read_bytes(0x9000, 64), data[..64].to_vec());
    });
    // I/O mode (8): 3 bytes → 2 halfwords, no interrupt for channel 0.
    let queued = iop.with_cpu(|_, cpu| cpu.pending_isr.len());
    assert_eq!(
        direct(&mut iop, b"libsd", 17, &[0, 8, 0x8000, 0x20000, 3]),
        3
    );
    assert_eq!(iop.audsrv.spu.ram_byte(0x20003), data[3]);
    assert_eq!(iop.audsrv.spu.ram_byte(0x20004), 0);
    assert_eq!(iop.with_cpu(|_, cpu| cpu.pending_isr.len()), queued);
    assert!(iop.unimplemented_imports.is_empty());
}

/// A module's own sound code (libsd imports from a hand-built IRX) keys a
/// voice on; with guest time the voice advances NAX block by block and
/// sets ENDX at its END block, and ENVX drops to 0.
#[test]
fn libsd_key_on_from_a_module_advances_nax_and_sets_endx() {
    let mut a = Asm::new(&[(b"libsd", &[4, 5, 7, 9])]);
    let start = a.here();
    a.enter();
    a.li(A0, 0);
    a.call(b"libsd", 4); // sceSdInit(0)
    a.li(A0, sd(SD_SSA, 1, 0));
    a.li(A1, 0x10000);
    a.call(b"libsd", 9); // SetAddr(SSA)
    a.li(A0, sd(SD_PITCH, 1, 0));
    a.li(A1, 0x1000);
    a.call(b"libsd", 5); // SetParam(PITCH)
    a.li(A0, sd(SD_KON, 1, 0));
    a.li(A1, 1);
    a.call(b"libsd", 7); // SetSwitch(KON, voice 0)
    a.li(S0, NO_RESIDENT_END);
    a.leave(S0);
    let irx = a.build(b"sdtest", start);
    let mut iop = HleIop::default();
    // 40 blocks = 1120 samples, the last one ends without repeat.
    iop.audsrv
        .spu
        .write_ram(0x10000, &adpcm(40, crate::spu2::FLAG_END));
    assert_eq!(load(&mut iop, &irx), [1, NO_RESIDENT_END]);
    assert!(iop.unimplemented_imports.is_empty());
    let nax = |iop: &mut HleIop| direct(iop, b"libsd", 10, &[sd(SD_NAX, 1, 0)]);
    let endx = |iop: &mut HleIop| direct(iop, b"libsd", 8, &[sd(SD_ENDX, 1, 0)]);
    assert_eq!(nax(&mut iop), 0x10000);
    assert_eq!(endx(&mut iop) & 1, 0, "init and KON clear ENDX");
    assert_eq!(direct(&mut iop, b"libsd", 6, &[sd(SD_ENVX, 1, 0)]), 0x7fff);
    // First VSync: one 512-frame block = sample 512 = ADPCM block 18.
    iop.audsrv_vsync();
    assert_eq!(nax(&mut iop), 0x10000 + 18 * 16);
    assert_eq!(endx(&mut iop) & 1, 0);
    // Second VSync: two more blocks (1536 frames > 1120): ended.
    iop.audsrv_vsync();
    assert_eq!(endx(&mut iop) & 1, 1, "END block sets ENDX");
    assert_eq!(direct(&mut iop, b"libsd", 6, &[sd(SD_ENVX, 1, 0)]), 0);
    assert!(!iop.audsrv.spu.voice(1, 0).active);
    // Writing ENDX clears it.
    direct(&mut iop, b"libsd", 7, &[sd(SD_ENDX, 1, 0), 0]);
    assert_eq!(endx(&mut iop), 0);
}

/// A loop address set with SetAddr(LSAX) before KON makes the voice repeat
/// there (no START flag in the data): it keeps sounding, ENDX is set at
/// each loop end and NAX stays inside the loop.
#[test]
fn libsd_lsax_loops_the_voice() {
    let mut iop = HleIop::default();
    direct(&mut iop, b"libsd", 4, &[0]);
    let flags = crate::spu2::FLAG_END | crate::spu2::FLAG_REPEAT;
    iop.audsrv.spu.write_ram(0x20000, &adpcm(10, flags));
    direct(&mut iop, b"libsd", 9, &[sd(SD_SSA, 0, 3), 0x20000]);
    direct(
        &mut iop,
        b"libsd",
        9,
        &[sd(SD_LSAX, 0, 3), 0x20000 + 6 * 16],
    );
    direct(&mut iop, b"libsd", 5, &[sd(SD_PITCH, 0, 3), 0x1000]);
    direct(&mut iop, b"libsd", 7, &[sd(SD_KON, 0, 3), 1 << 3]);
    // 3 VSyncs = 4 SPU2 blocks = 2048 frames: 280 to the first loop end,
    // then 1768 = 15·112 + 88 into the 4-block loop: block 6 + 3 (looping
    // from SSA would be at block 2048 % 280 / 28 = 3).
    for _ in 0..3 {
        iop.audsrv_vsync();
    }
    let nax = direct(&mut iop, b"libsd", 10, &[sd(SD_NAX, 0, 3)]);
    assert!(iop.audsrv.spu.voice(0, 3).active, "repeats");
    assert_eq!(direct(&mut iop, b"libsd", 8, &[sd(SD_ENDX, 0, 0)]), 1 << 3);
    assert_eq!(nax, 0x20000 + 9 * 16, "inside the loop");
    assert_eq!(
        direct(&mut iop, b"libsd", 10, &[sd(SD_LSAX, 0, 3)]),
        0x20000 + 6 * 16
    );
}

/// Parameters, switches, addresses and core attributes read back what was
/// set (with the hardware's address granularity), and sceSdInit leaves the
/// library's documented state.
#[test]
fn libsd_set_get_round_trips_and_init_state() {
    let mut iop = HleIop::default();
    direct(&mut iop, b"libsd", 4, &[0]);
    let get = |iop: &mut HleIop, e: u32| direct(iop, b"libsd", 6, &[e]);
    assert_eq!(get(&mut iop, sd(SD_PITCH, 1, 5)), 0x3fff, "init pitch");
    assert_eq!(get(&mut iop, 0x0800), 0xff0, "core 0 MMIX");
    assert_eq!(get(&mut iop, 0x0801), 0xffc, "core 1 MMIX");
    assert_eq!(iop.audsrv.spu.mmix, [0xff0, 0xffc]);
    assert_eq!(
        direct(&mut iop, b"libsd", 10, &[sd(SD_SSA, 1, 5)]),
        crate::libsd::INIT_BLOCK
    );
    assert_eq!(direct(&mut iop, b"libsd", 10, &[0x1d00]), 0x1d_ffff, "EEA");
    for (p, v) in [
        (0, 0x1234),
        (1, 0x3fff),
        (2, 0x0800),
        (3, 0x80ff),
        (4, 0x1fc0),
    ] {
        direct(&mut iop, b"libsd", 5, &[sd(p, 1, 5), v]);
        assert_eq!(get(&mut iop, sd(p, 1, 5)), v, "voice param {p}");
    }
    let vo = iop.audsrv.spu.voice(1, 5);
    assert_eq!((vo.voll, vo.volr, vo.pitch), (0x1234, 0x3fff, 0x0800));
    assert_eq!(
        get(&mut iop, sd(SD_PITCH, 0, 5)),
        0x3fff,
        "other core untouched"
    );
    // Core parameters (bit 7): MVOLL core 1, MMIX core 0.
    direct(&mut iop, b"libsd", 5, &[0x0981, 0x3fff]);
    assert_eq!(get(&mut iop, 0x0981), 0x3fff);
    assert_eq!(get(&mut iop, 0x0980), 0);
    direct(&mut iop, b"libsd", 5, &[0x0800, 0x0f30]);
    assert_eq!(iop.audsrv.spu.mmix[0], 0x0f30);
    // Switches: PMON round trip (24 bits).
    direct(&mut iop, b"libsd", 7, &[0x1301, 0x1ff_ffff]);
    assert_eq!(direct(&mut iop, b"libsd", 8, &[0x1301]), 0xff_ffff);
    // Addresses: 16-byte granularity.
    direct(&mut iop, b"libsd", 9, &[sd(SD_SSA, 0, 7), 0x12345]);
    assert_eq!(direct(&mut iop, b"libsd", 10, &[sd(SD_SSA, 0, 7)]), 0x12340);
    direct(&mut iop, b"libsd", 9, &[0x1c01, 0x1f_0008]); // ESA core 1
    assert_eq!(direct(&mut iop, b"libsd", 10, &[0x1c01]), 0x1f_0000);
    // Core attributes: effects enable (2), mute (6), noise clock (8).
    assert_eq!(
        direct(&mut iop, b"libsd", 12, &[2]),
        0,
        "no effects after init(0)"
    );
    assert_eq!(direct(&mut iop, b"libsd", 12, &[6]), 1, "muted after init");
    direct(&mut iop, b"libsd", 11, &[3, 1]);
    assert_eq!(direct(&mut iop, b"libsd", 12, &[3]), 1);
    assert_eq!(direct(&mut iop, b"libsd", 12, &[2]), 0);
    direct(&mut iop, b"libsd", 11, &[8, 0x25]);
    assert_eq!(direct(&mut iop, b"libsd", 12, &[8]), 0x25);
    // Note2Pitch: centre → 0x1000, octaves double / halve.
    assert_eq!(direct(&mut iop, b"libsd", 13, &[60, 0, 60, 0]), 0x1000);
    assert_eq!(direct(&mut iop, b"libsd", 13, &[60, 0, 72, 0]), 0x2000);
    assert_eq!(direct(&mut iop, b"libsd", 13, &[60, 0, 48, 0]), 0x800);
    assert_eq!(direct(&mut iop, b"libsd", 13, &[60, 0, 61, 0]), 0x10f4);
    assert_eq!(direct(&mut iop, b"libsd", 14, &[60, 0, 0x1000]), 60 << 8);
    assert_eq!(direct(&mut iop, b"libsd", 14, &[60, 0, 0x2000]), 72 << 8);
    // Effect calls stay accepted (reverb is not modelled).
    for f in [16, 23, 24, 25, 31] {
        assert_eq!(direct(&mut iop, b"libsd", f, &[0, 0, 0, 0]), 0);
    }
    assert!(iop.unimplemented_imports.is_empty());
}

/// ProcBatch runs SET/GET commands in order and stores the results.
#[test]
fn libsd_proc_batch_sets_and_gets() {
    let mut iop = HleIop::default();
    let cmd = |f: u16, e: u32, v: u32| {
        let mut b = f.to_le_bytes().to_vec();
        b.extend_from_slice(&(e as u16).to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
        b
    };
    let batch: Vec<u8> = [
        cmd(1, sd(SD_PITCH, 0, 2), 0x0abc),
        cmd(0x11, sd(SD_PITCH, 0, 2), 0),
        cmd(3, sd(SD_SSA, 0, 2), 0x3000),
        cmd(0x13, sd(SD_SSA, 0, 2), 0),
    ]
    .concat();
    iop.dma_to_iop(0x6000, &batch);
    assert_eq!(direct(&mut iop, b"libsd", 15, &[0x6000, 0x6100, 4]), 4);
    iop.with_cpu(|_, cpu| {
        let r: Vec<u32> = (0..4).map(|i| cpu.r32(0x6100 + 4 * i)).collect();
        assert_eq!(r, [0, 0x0abc, 0, 0x3000]);
    });
    iop.dma_to_iop(0x6200, &cmd(0x99, 0, 0));
    assert_eq!(direct(&mut iop, b"libsd", 15, &[0x6200, 0, 1]) as i32, -1);
}

/// BlockTrans in write+loop mode streams IOP RAM into the core input as
/// guest time passes (1024 bytes per 256 frames: 512 bytes of left, then
/// right samples); the transfer handler is queued once per finished half,
/// BlockTransStatus reports (half << 24) | DMA address and the PCM reaches
/// the output through MMIX. A one-shot transfer stops after its buffer.
#[test]
fn libsd_block_trans_streams_with_a_handler_per_half() {
    let mut iop = HleIop::default();
    iop.audsrv.capture = true;
    direct(&mut iop, b"libsd", 4, &[0]);
    direct(&mut iop, b"libsd", 26, &[0, 0x7100, 9]);
    // 0x2000 bytes: two halves of 4 chunks (1024 frames) each.
    let mut pcm = Vec::new();
    for _ in 0..8 {
        pcm.extend(std::iter::repeat_n(1000i16.to_le_bytes(), 256).flatten());
        pcm.extend(std::iter::repeat_n((-2000i16).to_le_bytes(), 256).flatten());
    }
    iop.dma_to_iop(0x40000, &pcm);
    assert_eq!(
        direct(&mut iop, b"libsd", 18, &[0, 0x10, 0x40000, 0x2000]),
        0
    );
    let status = |iop: &mut HleIop| direct(iop, b"libsd", 20, &[0, 0]);
    let isrs = |iop: &mut HleIop, h: u32| {
        iop.with_cpu(|_, cpu| cpu.pending_isr.iter().filter(|i| i.0 == h).count())
    };
    assert_eq!(status(&mut iop), 0x40000);
    iop.audsrv_vsync(); // 512 frames: 2 chunks of half 0
    assert_eq!(isrs(&mut iop, 0x7100), 0);
    assert_eq!(status(&mut iop), 0x40800);
    let out = iop.audsrv.take_output();
    assert_eq!(out.len(), 2 * 512);
    assert!(
        out.chunks(2).all(|f| f == [1000, -2000]),
        "PCM through MMIX"
    );
    iop.audsrv_vsync(); // 1024 more: half 0 done at frame 1024
    assert_eq!(isrs(&mut iop, 0x7100), 1);
    iop.with_cpu(|_, cpu| {
        assert_eq!(cpu.pending_isr.back(), Some(&(0x7100, [0, 9, 0, 0])));
    });
    assert_eq!(status(&mut iop), (1 << 24) | (0x41000 + 0x800));
    iop.audsrv_vsync(); // 512: half 1 done at frame 2048
    iop.audsrv_vsync(); // 1024: half 0 again done at 3072
    assert_eq!(isrs(&mut iop, 0x7100), 3);
    assert_eq!(status(&mut iop) >> 24, 1);
    // STOP returns the DMA address and ends the stream.
    assert_ne!(direct(&mut iop, b"libsd", 18, &[0, 2, 0, 0]), 0);
    assert_eq!(status(&mut iop) & 0xff_ffff, 0);
    // One-shot on core 1: 0x800 bytes = 512 frames, then off with the MMIX
    // dry input cleared.
    direct(&mut iop, b"libsd", 26, &[1, 0x7200, 4]);
    assert_eq!(direct(&mut iop, b"libsd", 18, &[1, 0, 0x40000, 0x800]), 0);
    iop.audsrv_vsync();
    iop.audsrv_vsync();
    assert_eq!(isrs(&mut iop, 0x7200), 1);
    assert_eq!(direct(&mut iop, b"libsd", 20, &[1, 0]) & 0xff_ffff, 0);
    assert_eq!(iop.audsrv.spu.mmix[1] & 0xc0, 0);
    assert!(iop.unimplemented_imports.is_empty());
}
