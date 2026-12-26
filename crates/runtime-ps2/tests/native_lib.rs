// SPDX-License-Identifier: GPL-3.0-or-later
//! Native library (D84): the same guest programs run in a `Session` with and
//! without the shared library of lifted code must give the same report and
//! output, in one run and in small chunks; plus the build cache.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::{CodeImage, Loader};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::native::{compile_library_parts, emit_native_library_parts};
use pc_port_runtime_ps2::native_run::{NativeCode, NativeHost, NativeStop};
use pc_port_runtime_ps2::nativelib::{load_or_build, NativeLib};
use pc_port_runtime_ps2::{report_lines, Machine, Outcome, RunReport, Session};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const V0: u8 = 2;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T3: u8 = 11;
const T4: u8 = 12;
const S0: u8 = 16;
const RA: u8 = 31;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const SYSCALL: Op = Op::Syscall { code: 0 };

fn imm(op: AluImm, rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op,
        rt,
        rs,
        imm: imm as u16,
    }
}
fn li(rt: u8, v: i16) -> Op {
    imm(AluImm::Addiu, rt, ZERO, v)
}
fn la(rt: u8, a: u32) -> [Op; 2] {
    [
        Op::Lui {
            rt,
            imm: (a >> 16) as u16,
        },
        imm(AluImm::Ori, rt, rt, (a & 0xffff) as u16 as i16),
    ]
}
fn lw(rt: u8, base: u8, off: i16) -> Op {
    Op::Mem {
        op: Mem::Lw,
        rt,
        base,
        imm: off,
    }
}
fn sw(rt: u8, base: u8, off: i16) -> Op {
    Op::Mem {
        op: Mem::Sw,
        rt,
        base,
        imm: off,
    }
}
fn syscall(num: i32) -> [Op; 2] {
    [li(V1, num as i16), SYSCALL]
}
fn exit_with(reg: u8) -> Vec<Op> {
    let mut v = vec![Op::Alu3 {
        op: Alu3::Addu,
        rd: A0,
        rs: reg,
        rt: ZERO,
    }];
    v.extend(syscall(SYS_EXIT));
    v
}
/// Branch from instruction index `at` to index `to`.
fn br(op: Br2, rs: u8, rt: u8, at: usize, to: usize) -> Op {
    Op::Br2 {
        op,
        rs,
        rt,
        off: to as i16 - at as i16 - 1,
    }
}

/// ELF bytes of a guest program.
fn elf_bytes(ops: &[Op], data: &[u8]) -> Vec<u8> {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)];
    build_elf32(CODE, &segs, &[])
}

fn have_cc() -> bool {
    match pc_port_difftest::cc::find_c_compiler(None) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("skipping native library test: {e}");
            false
        }
    }
}

const BIG: u64 = 200_000_000;

/// Wraps a library and counts how often native code ran.
struct Counting {
    inner: Box<dyn NativeCode>,
    runs: Rc<Cell<u32>>,
    entries_run: Rc<Cell<u32>>,
}

impl NativeCode for Counting {
    fn is_entry(&self, pc: u32) -> bool {
        self.inner.is_entry(pc)
    }
    fn run(&mut self, regs: &mut [u64], mem: &mut [u8], host: &mut dyn NativeHost) -> NativeStop {
        self.runs.set(self.runs.get() + 1);
        let r = self.inner.run(regs, mem, host);
        if r != NativeStop::NeedInterp {
            self.entries_run.set(self.entries_run.get() + 1);
        }
        r
    }
}

fn run_session(elf: &[u8], native: Option<Box<dyn NativeCode>>, chunk: u64) -> (RunReport, String) {
    let mut m = Machine::new(Elf32Loader.load(elf).unwrap()).unwrap();
    let mut s = Session::new(&m);
    s.set_native(native);
    let mut left = BIG;
    loop {
        if s.run(&mut m, chunk.min(left)).is_some() {
            break;
        }
        left = left.saturating_sub(chunk);
        assert!(left > 0, "run did not finish");
    }
    let r = s.report();
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    (r, out)
}

/// Builds the library of the machine's (patched) image through
/// `load_or_build` into `dir`, wrapped in a call counter.
fn load_counting(elf: &[u8], dir: &Path) -> (Box<dyn NativeCode>, Rc<Cell<u32>>) {
    let elf_path = dir.join("prog.elf");
    std::fs::write(&elf_path, elf).unwrap();
    let m = Machine::new(Elf32Loader.load(elf).unwrap()).unwrap();
    let lib = load_or_build(
        m.image(),
        &elf_path,
        Some(&dir.join("cache")),
        None,
        false,
        &mut |_| {},
    )
    .expect("native library");
    let runs = Rc::new(Cell::new(0));
    let c = Counting {
        inner: lib,
        runs: runs.clone(),
        entries_run: Rc::new(Cell::new(0)),
    };
    (Box::new(c), runs)
}

/// Interpreter vs native (one long run) vs native (chunks of 100k
/// instructions): reports and stdout must agree; native code must run.
fn assert_same_report(ops: &[Op], data: &[u8]) -> RunReport {
    let elf = elf_bytes(ops, data);
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run_session(&elf, None, BIG);
    let (n1, runs1) = load_counting(&elf, dir.path());
    let (r1, out1) = run_session(&elf, Some(n1), BIG);
    assert!(runs1.get() > 0, "native code never ran");
    assert_eq!(report_lines(&r1), report_lines(&r), "native vs interpreter");
    assert_eq!(out1, out);
    let (n2, runs2) = load_counting(&elf, dir.path());
    let (r2, out2) = run_session(&elf, Some(n2), 100_000);
    assert!(runs2.get() > 0);
    assert_eq!(report_lines(&r2), report_lines(&r), "chunked native");
    assert_eq!(out2, out);
    r
}
fn put_q(data: &mut [u8], at: usize, lo: u64, hi: u64) {
    data[at..at + 8].copy_from_slice(&lo.to_le_bytes());
    data[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
}

/// Native stores kick a GIF DMA transfer (sprite packet); the program reads
/// CHCR back and exits with STR + 10 (10 = transfer finished).
#[test]
fn gif_dma_from_native_code() {
    if !have_cc() {
        return;
    }
    let mut data = vec![0u8; 0x200];
    put_q(&mut data, 0x100, 6 | 1 << 15 | 1 << 60, 0xE); // GIFtag: 6 × A+D
    let regs: [(u64, u64); 5] = [
        (0x4C, 1 << 16),
        (0x40, 63 << 16 | 31 << 48),
        (0x00, 6),
        (0x01, 0x00FF_00FF),
        (0x05, (8 << 4) | (4 << 4) << 16),
    ];
    for (i, (r, v)) in regs.iter().enumerate() {
        put_q(&mut data, 0x110 + 16 * i, *v, *r);
    }
    put_q(&mut data, 0x160, (16 << 4) | (8 << 4) << 16, 0x05);
    let mut ops = Vec::new();
    ops.extend(la(T0, 0x1000_A000)); // GIF channel (ch 2) CHCR
    ops.extend(la(T1, DATA + 0x100));
    ops.push(sw(T1, T0, 0x10)); // MADR
    ops.push(li(T1, 7));
    ops.push(sw(T1, T0, 0x20)); // QWC
    ops.push(li(T1, 0x101));
    ops.push(sw(T1, T0, 0)); // CHCR: STR, normal mode, from memory
    ops.push(lw(T2, T0, 0));
    ops.push(Op::Shift {
        op: Shift::Srl,
        rd: T2,
        rt: T2,
        sa: 8,
    });
    ops.push(imm(AluImm::Addiu, T2, T2, 10));
    ops.extend(exit_with(T2));
    let r = assert_same_report(&ops, &data);
    assert_eq!(r.outcome, Outcome::Exited(10));
    assert_eq!(r.gs_prims, 1);
    assert_eq!(r.dma_qwords[2], 7);
}

/// A VSync handler counts in RAM; a native loop polls the counter (it has no
/// device access, so only the loop exit at the back edge lets the runtime
/// deliver the interrupt) and exits after 3 VSyncs.
#[test]
fn vsync_handler_polled_by_a_native_loop() {
    if !have_cc() {
        return;
    }
    let handler = CODE + 4 * 32;
    let mut ops = Vec::new();
    ops.push(li(A0, 2)); // VBLANK_S
    ops.extend(la(A1, handler));
    ops.push(li(A2, 0));
    ops.push(li(A3, 0));
    ops.extend(syscall(0x10)); // AddIntcHandler
    ops.push(li(A0, 2));
    ops.extend(syscall(0x14)); // EnableIntc
    ops.extend(la(T0, DATA));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Sltiu, T2, T1, 3));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(T1));
    assert!(ops.len() <= 32);
    ops.resize(32, NOP);
    // handler: counter += 1
    ops.extend(la(T3, DATA));
    ops.push(lw(T4, T3, 0));
    ops.push(imm(AluImm::Addiu, T4, T4, 1));
    ops.push(sw(T4, T3, 0));
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let r = assert_same_report(&ops, &[0u8; 16]);
    assert_eq!(r.outcome, Outcome::Exited(3));
    assert_eq!(r.vblanks, 3);
}

/// A DMA ends while the program has interrupts disabled (D126): the DMAC
/// handler must wait for EI, and native code must keep running meanwhile —
/// the native loop used to retry the (held-back) service forever without
/// executing a guest instruction.
#[test]
fn dma_end_inside_a_di_section_does_not_stall_native_code() {
    if !have_cc() {
        return;
    }
    let handler = CODE + 4 * 48;
    let mut ops = Vec::new();
    ops.push(li(A0, 9)); // toSPR
    ops.extend(la(A1, handler));
    ops.push(li(A2, 0));
    ops.extend(syscall(0x12)); // AddDmacHandler
    ops.push(li(A0, 9));
    ops.extend(syscall(0x16)); // _EnableDmac
    ops.push(Op::Di);
    ops.extend(la(T0, 0x1000_D400));
    ops.extend(la(T1, DATA));
    ops.push(sw(T1, T0, 0x10)); // MADR
    ops.push(li(T1, 1));
    ops.push(sw(T1, T0, 0x20)); // QWC
    ops.push(li(T1, 0x100));
    ops.push(sw(T1, T0, 0)); // CHCR: STR -> the transfer ends at once
    ops.push(li(S0, 0));
    let top = ops.len();
    ops.push(imm(AluImm::Addiu, S0, S0, 1));
    ops.push(imm(AluImm::Slti, T2, S0, 2000));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.push(Op::Ei);
    ops.extend(la(T0, DATA + 0x40));
    let wait = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(br(Br2::Beq, T1, ZERO, ops.len(), wait));
    ops.push(NOP);
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: T1,
        rs: T1,
        rt: S0,
    });
    ops.extend(exit_with(T1));
    assert!(ops.len() <= 48);
    ops.resize(48, NOP);
    // handler: flag = 7
    ops.extend(la(T3, DATA + 0x40));
    ops.push(li(T4, 7));
    ops.push(sw(T4, T3, 0));
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let r = assert_same_report(&ops, &[0u8; 0x80]);
    assert_eq!(r.outcome, Outcome::Exited(2007));
}

/// `AddDmacHandler2` (D126): the fourth argument reaches the handler as its
/// second argument; the handler counts DMA ends through it.
#[test]
fn dmac_handler_gets_its_argument() {
    if !have_cc() {
        return;
    }
    let handler = CODE + 4 * 48;
    let mut ops = Vec::new();
    ops.push(li(A0, 9)); // toSPR
    ops.extend(la(A1, handler));
    ops.push(li(A2, 0));
    ops.extend(la(A3, DATA + 0x40));
    ops.extend(syscall(0x12)); // AddDmacHandler(2)
    ops.push(li(A0, 9));
    ops.extend(syscall(0x16)); // _EnableDmac
    ops.extend(la(T0, 0x1000_D400));
    ops.extend(la(T2, DATA + 0x40));
    // Two transfers, each waited for (native code takes the interrupt at
    // the loop's back edge).
    for k in 1..=2 {
        ops.push(li(T1, 1));
        ops.push(sw(T1, T0, 0x20)); // QWC
        ops.push(li(T1, 0x100));
        ops.push(sw(T1, T0, 0)); // CHCR: STR
        let wait = ops.len();
        ops.push(lw(T1, T2, 0));
        ops.push(imm(AluImm::Slti, T3, T1, k));
        ops.push(br(Br2::Bne, T3, ZERO, ops.len(), wait));
        ops.push(NOP);
    }
    ops.extend(exit_with(T1));
    assert!(ops.len() <= 48);
    ops.resize(48, NOP);
    // handler(channel, arg): *arg += 1
    ops.push(lw(T4, A1, 0));
    ops.push(imm(AluImm::Addiu, T4, T4, 1));
    ops.push(sw(T4, A1, 0));
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let r = assert_same_report(&ops, &[0u8; 0x80]);
    assert_eq!(r.outcome, Outcome::Exited(2));
}

/// A native loop polls GS CSR.VSINT through the device bus, acknowledges it
/// and exits after 4 VSyncs.
#[test]
fn gs_csr_vsync_polling_in_native_code() {
    if !have_cc() {
        return;
    }
    let mut ops = Vec::new();
    ops.extend(la(T0, 0x1200_1000)); // GS CSR
    ops.push(li(S0, 0));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Andi, T1, T1, 8)); // VSINT
    ops.push(br(Br2::Beq, T1, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.push(li(T1, 8));
    ops.push(sw(T1, T0, 0)); // write 1 to clear VSINT
    ops.push(imm(AluImm::Addiu, S0, S0, 1));
    ops.push(imm(AluImm::Sltiu, T2, S0, 4));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(S0));
    let r = assert_same_report(&ops, &[0u8; 16]);
    assert_eq!(r.outcome, Outcome::Exited(4));
    assert_eq!(r.vblanks, 4);
}

/// The sema program of the native tests: WaitSema x3 for a VSync handler
/// that calls iSignalSema. Returns (ops, data).
fn sema_program() -> (Vec<Op>, Vec<u8>) {
    const WORKER: u32 = CODE + 0x400;
    let sys = |ops: &mut Vec<Op>, num: i32| {
        ops.extend(la(V1, num as u32));
        ops.push(SYSCALL);
    };
    let mut main = Vec::new();
    main.extend(la(A0, DATA));
    sys(&mut main, 0x40); // CreateSema
    main.extend(la(T0, DATA));
    main.push(sw(V0, T0, 0x100));
    main.extend(la(A0, 2)); // INTC_VBLANK_S
    main.extend(la(A1, WORKER));
    main.extend([li(A2, 0), li(A3, 0)]);
    sys(&mut main, 0x10); // AddIntcHandler
    main.extend(la(A0, 2));
    sys(&mut main, 0x14); // EnableIntc
    for _ in 0..3 {
        main.extend(la(T0, DATA));
        main.push(lw(A0, T0, 0x100));
        sys(&mut main, 0x44); // WaitSema
    }
    main.extend(la(T0, DATA));
    main.push(lw(A0, T0, 0x108));
    sys(&mut main, SYS_EXIT);
    let mut handler = Vec::new();
    handler.extend(la(T0, DATA));
    handler.extend([
        lw(T1, T0, 0x108),
        imm(AluImm::Addiu, T1, T1, 1),
        sw(T1, T0, 0x108),
        lw(A0, T0, 0x100),
    ]);
    sys(&mut handler, -0x43); // iSignalSema
    handler.extend([Op::Jr { rs: RA }, NOP]);
    assert!(main.len() * 4 <= (WORKER - CODE) as usize);
    main.resize(((WORKER - CODE) / 4) as usize, NOP);
    main.extend(handler);
    let mut data = vec![0u8; 0x200];
    data[4] = 1; // sema max_count
    (main, data)
}

/// WaitSema on the VSync interrupt, native code idles until the next frame.
#[test]
fn vsync_wait_sema_loop() {
    if !have_cc() {
        return;
    }
    let (ops, data) = sema_program();
    let r = assert_same_report(&ops, &data);
    assert_eq!(r.outcome, Outcome::Exited(3));
    assert_eq!(r.vblanks, 3);
}

/// A library split over several C files (threshold 1) behaves the same.
#[test]
fn split_library_matches_single_file() {
    if !have_cc() {
        return;
    }
    let (ops, data) = sema_program();
    let elf = elf_bytes(&ops, &data);
    let m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let parts = emit_native_library_parts(m.image(), &Default::default()).unwrap();
    let sources = parts.sources(1);
    // One window part + the table file (parts are per 16 KiB guest window).
    assert!(
        sources.len() >= 2,
        "expected several files, got {}",
        sources.len()
    );
    let dir = tempfile::tempdir().unwrap();
    let path = compile_library_parts(&parts, dir.path(), "split", None, 1).unwrap();
    let lib = NativeLib::load(
        &path,
        pc_port_core::Arch::reg_file(&pc_port_arch_mips::MipsArch::new()).len(),
    )
    .unwrap();
    assert_eq!(lib.entry_count(), parts.functions);
    assert!(lib.is_entry(CODE));
    let want = run_session(&elf, None, BIG).0;
    let got = run_session(&elf, Some(Box::new(lib)), BIG).0;
    assert_eq!(report_lines(&got), report_lines(&want));
}

/// The cache: the second load reuses the file, `rebuild` builds again, and a
/// different (e.g. HLE-patched) image gets its own file.
#[test]
fn cache_reuse_rebuild_and_key() {
    if !have_cc() {
        return;
    }
    let (ops, data) = sema_program();
    let elf = elf_bytes(&ops, &data);
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("prog.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let cache = dir.path().join("cache");
    let m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let load = |img: &CodeImage, rebuild: bool| {
        let mut log = Vec::new();
        load_or_build(img, &elf_path, Some(&cache), None, rebuild, &mut |l| {
            log.push(l.to_string())
        })
        .expect("load");
        log.join("\n")
    };
    let libs = || {
        std::fs::read_dir(&cache)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .count()
    };
    let first = load(m.image(), false);
    assert!(
        first.contains("native: building") && first.contains("functions"),
        "{first}"
    );
    assert_eq!(libs(), 1);
    let mtime = |c: &Path| {
        std::fs::read_dir(c)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.metadata().unwrap().modified().unwrap())
            .max()
    };
    let t0 = mtime(&cache);
    let second = load(m.image(), false);
    assert!(second.contains("native: using cached"), "{second}");
    assert!(!second.contains("building"), "{second}");
    assert_eq!(mtime(&cache), t0, "cached file must not be rewritten");
    let third = load(m.image(), true);
    assert!(third.contains("native: building"), "{third}");
    assert_eq!(libs(), 1);
    // Same ELF file, different lifted code: another cache entry.
    let mut patched = m.image().clone();
    patched.segments[0].bytes[0x20] ^= 0x01;
    let fourth = load(&patched, false);
    assert!(fourth.contains("native: building"), "{fourth}");
    assert_eq!(libs(), 2);
}

/// `--profile` splits instructions between native code and the interpreter
/// and names the pcs where the interpreter took over.
#[test]
fn profile_reports_native_split() {
    if !have_cc() {
        return;
    }
    let (ops, data) = sema_program();
    let elf = elf_bytes(&ops, &data);
    let dir = tempfile::tempdir().unwrap();
    let (n, _) = load_counting(&elf, dir.path());
    let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let mut s = Session::new(&m);
    s.set_native(Some(n));
    s.set_profile(true);
    s.run(&mut m, BIG);
    let r = s.report();
    assert_eq!(r.outcome, Outcome::Exited(3));
    let p = r.profile.expect("profile");
    let ns = &p.native_stats;
    assert!(ns.native_insns > 0 && ns.runs > 0, "{ns:?}");
    assert_eq!(
        ns.stop_service + ns.stop_syscall + ns.stop_need_interp,
        ns.runs
    );
    // Every syscall of main (5) stops native code.
    assert!(ns.stop_syscall >= 5, "{ns:?}");
    assert!(
        ns.native_insns + ns.interp_insns <= r.steps,
        "{ns:?} {}",
        r.steps
    );
    let top = ns.top_fallbacks(3);
    assert!(top.iter().map(|t| t.2).sum::<u64>() <= ns.interp_insns);
    assert!(p.native.calls == ns.runs, "{} {}", p.native.calls, ns.runs);
}

/// D86: a function reached only through `jalr` (a function pointer) is not
/// discovered, so it runs in the interpreter; its pc is recorded, and a
/// library built with the learned entries runs it natively.
#[test]
fn learned_entries_move_pointer_calls_to_native_code() {
    use pc_port_runtime_ps2::nativelib::{
        entries_path, learn_entries, load_or_build_with, read_entries,
    };
    if !have_cc() {
        return;
    }
    const FUNC: u32 = CODE + 0x200;
    const T9: u8 = 25;
    let mut ops = vec![li(S0, 0)];
    let top = ops.len();
    ops.extend(la(T9, FUNC));
    ops.push(Op::Jalr { rd: RA, rs: T9 });
    ops.push(NOP);
    ops.push(imm(AluImm::Addiu, S0, S0, 1));
    ops.push(li(T0, 20));
    let at = ops.len();
    ops.push(br(Br2::Bne, S0, T0, at, top));
    ops.push(NOP);
    ops.extend(exit_with(V0));
    ops.resize(((FUNC - CODE) / 4) as usize, NOP);
    // FUNC: v0 += 1 a hundred times, straight-line (no interior entries:
    // a loop's back-edge target would become a resume point).
    for _ in 0..100 {
        ops.push(imm(AluImm::Addiu, V0, V0, 1));
    }
    ops.extend([Op::Jr { rs: RA }, NOP]);
    let elf = elf_bytes(&ops, &[0u8; 16]);
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("prog.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let cache = dir.path().join("cache");
    let (reference, _) = run_session(&elf, None, BIG);
    assert_eq!(reference.outcome, Outcome::Exited(2000));
    let run = |known: &std::collections::BTreeSet<u64>| {
        let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
        let lib = load_or_build_with(
            m.image(),
            &elf_path,
            Some(&cache),
            None,
            false,
            known,
            &mut |_| {},
        )
        .expect("library");
        let mut s = Session::new(&m);
        s.set_native(Some(lib));
        s.run(&mut m, BIG);
        assert_eq!(report_lines(&s.report()), report_lines(&reference));
        s.hs.native_fallbacks.clone()
    };
    let path = entries_path(&elf_path, Some(&cache));
    assert!(read_entries(&path, &mut |_| {}).is_empty());
    let first = run(&Default::default());
    let at_func = first.get(&FUNC).copied().unwrap_or(0);
    assert!(at_func >= 20 * 100, "FUNC not interpreted: {first:?}");
    assert!(learn_entries(&path, &Default::default(), &first).unwrap() >= 1);
    let known = read_entries(&path, &mut |_| {});
    assert!(known.contains(&(FUNC as u64)), "{known:?}");
    let second = run(&known);
    assert!(!second.contains_key(&FUNC), "{second:?}");
    let total = |m: &std::collections::BTreeMap<u32, u64>| m.values().sum::<u64>();
    assert!(
        total(&second) * 10 < total(&first),
        "{second:?} vs {first:?}"
    );
    // Nothing new to learn: the file is left alone.
    assert_eq!(learn_entries(&path, &known, &second).unwrap(), 0);
}

/// D85 review L4: a panic in a host bus callback (called from C) must not
/// abort the process. It surfaces as an ordinary Rust panic after the C call
/// returned, and the host is not called again during that run.
#[test]
fn panic_in_bus_callback_unwinds_after_the_c_call() {
    if !have_cc() {
        return;
    }
    struct Boom(u32);
    impl NativeHost for Boom {
        fn bus_read(
            &mut self,
            _: &mut [u8],
            _: u32,
            _: u32,
            _: u64,
            limit: &mut u64,
        ) -> Option<u64> {
            *limit = u64::MAX;
            self.0 += 1;
            panic!("bus boom");
        }
        fn bus_write(
            &mut self,
            _: &mut [u8],
            _: u32,
            _: u32,
            _: u64,
            _: u64,
            limit: &mut u64,
        ) -> bool {
            *limit = u64::MAX;
            self.0 += 1;
            false
        }
    }
    // Three device reads (timer 0 COUNT), then exit.
    let mut ops: Vec<Op> = la(T0, 0x1000_0000).to_vec();
    ops.extend([lw(T1, T0, 0), lw(T2, T0, 0), lw(T3, T0, 0)]);
    ops.extend(exit_with(ZERO));
    let elf = elf_bytes(&ops, &[0; 16]);
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("prog.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let mut lib = load_or_build(
        m.image(),
        &elf_path,
        Some(&dir.path().join("cache")),
        None,
        false,
        &mut |_| {},
    )
    .expect("native library");
    assert!(lib.is_entry(CODE));
    let mut host = Boom(0);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lib.run(&mut m.state.regs, &mut m.state.mem, &mut host)
    }));
    let p = r.expect_err("the panic must reach Rust");
    assert_eq!(p.downcast_ref::<&str>(), Some(&"bus boom"));
    assert_eq!(host.0, 1, "host called again after its panic");
    // The library stays usable for the next run.
    let mut quiet = Boom(0);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lib.run(&mut m.state.regs, &mut m.state.mem, &mut quiet)
    }));
}

/// D83/D111: a device access that lowers `clk_limit` (an interrupt became
/// due) makes lifted code leave at the very next loop back edge, although the
/// function keeps the other registers in C locals.
#[test]
fn device_access_lowering_the_limit_stops_at_the_next_back_edge() {
    if !have_cc() {
        return;
    }
    /// Claims every read (value 0) and makes the clock due at the first one.
    struct DueNow(u32);
    impl NativeHost for DueNow {
        fn bus_read(
            &mut self,
            _: &mut [u8],
            _: u32,
            _: u32,
            clk: u64,
            limit: &mut u64,
        ) -> Option<u64> {
            self.0 += 1;
            *limit = if self.0 == 1 { clk } else { u64::MAX };
            Some(0)
        }
        fn bus_write(
            &mut self,
            _: &mut [u8],
            _: u32,
            _: u32,
            _: u64,
            _: u64,
            limit: &mut u64,
        ) -> bool {
            *limit = u64::MAX;
            false
        }
    }
    // t2 = 0; t3 = 100; do { t1 = TIMER0_COUNT; t2 += 1 } while (t2 != t3)
    let mut ops: Vec<Op> = la(T0, 0x1000_0000).to_vec();
    ops.extend([li(T2, 0), li(T3, 100)]);
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Addiu, T2, T2, 1));
    ops.push(br(Br2::Bne, T2, T3, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(T2));
    let elf = elf_bytes(&ops, &[0; 16]);
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("prog.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let mut lib = load_or_build(
        m.image(),
        &elf_path,
        Some(&dir.path().join("cache")),
        None,
        false,
        &mut |_| {},
    )
    .expect("native library");
    assert!(lib.is_entry(CODE));
    let (clk, lim) = (
        pc_port_arch_mips::CLK.0 as usize,
        pc_port_arch_mips::CLK_LIMIT.0 as usize,
    );
    m.state.regs[clk] = 0;
    m.state.regs[lim] = u64::MAX;
    let mut host = DueNow(0);
    let stop = lib.run(&mut m.state.regs, &mut m.state.mem, &mut host);
    assert_eq!(stop, NativeStop::Service);
    assert_eq!(host.0, 1, "one device read before the back edge");
    assert_eq!(m.state.regs[T2 as usize], 1, "left at the first back edge");
    assert_eq!(
        m.state.regs[pc_port_arch_mips::PC.0 as usize],
        (CODE + 4 * top as u32) as u64
    );
    // la (2) + li (2) + lw + addiu + bne + its slot.
    assert_eq!(m.state.regs[clk], 8);
}

/// COP0 performance counters (D95) count retired instructions, the same in
/// the interpreter and with a lifted callee (counted per native chunk).
#[test]
fn performance_counters_count_native_chunks() {
    if !have_cc() {
        return;
    }
    let func = CODE + 4 * 32;
    // CTE, counter 0 = cycles in all modes; counter 1 off.
    let mut ops = vec![
        Op::Lui {
            rt: T0,
            imm: 0x8000,
        },
        imm(AluImm::Ori, T0, T0, 0x1E | 1 << 5),
        Op::Mtps { rt: T0, reg: 0 },
    ];
    ops.push(Op::J {
        link: true,
        index: func >> 2,
    });
    ops.push(NOP);
    ops.push(Op::Mtps { rt: ZERO, reg: 0 });
    ops.push(Op::Mfpc { rt: S0, reg: 0 });
    ops.extend(exit_with(S0));
    ops.resize(32, NOP);
    // func: 1000 x (addiu, bne, nop), then jr ra; nop.
    ops.push(li(T1, 1000));
    let top = ops.len();
    ops.push(imm(AluImm::Addiu, T1, T1, -1));
    ops.push(br(Br2::Bne, T1, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let r = assert_same_report(&ops, &[0u8; 16]);
    // jal + slot, li, 3000 loop, jr + slot, and the disabling mtps.
    assert_eq!(r.outcome, Outcome::Exited(3006));
}

/// D111: the dispatcher's lookup cache is direct-mapped on `pc >> 2`; two
/// lifted functions 16 KiB apart share a slot and must still each run.
#[test]
fn colliding_entries_in_the_lookup_cache() {
    if !have_cc() {
        return;
    }
    let (f1, f2) = (CODE + 0x1000, CODE + 0x5000);
    let call = |f: u32| Op::J {
        link: true,
        index: f >> 2,
    };
    let mut ops = vec![call(f1), NOP];
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: S0,
        rs: V0,
        rt: ZERO,
    });
    ops.extend([call(f2), NOP, call(f1), NOP]);
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: S0,
        rs: S0,
        rt: V0,
    });
    ops.extend([call(f2), NOP]);
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: S0,
        rs: S0,
        rt: V0,
    });
    ops.extend(exit_with(S0));
    for (f, v) in [(f1, 1), (f2, 0x20)] {
        ops.resize(((f - CODE) / 4) as usize, NOP);
        ops.extend([Op::Jr { rs: RA }, li(V0, v)]);
    }
    let r = assert_same_report(&ops, &[0u8; 16]);
    assert_eq!(r.outcome, Outcome::Exited(0x22));
}

#[path = "common/iop_program.rs"]
mod iop_program;

/// D104: the program that loads and calls its own IOP module gives the
/// same report natively (the IOP work runs in the shared service paths).
#[test]
fn iop_module_rpc_native_matches_interpreter() {
    if !have_cc() {
        return;
    }
    let (ops, data) = iop_program::ee_program();
    let r = assert_same_report(&ops, &data);
    assert_eq!(r.outcome, Outcome::Exited(23));
    assert_eq!(r.stdout, iop_program::MODULE_BANNER);
}
