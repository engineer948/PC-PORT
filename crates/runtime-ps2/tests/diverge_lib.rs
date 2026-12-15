// SPDX-License-Identifier: GPL-3.0-or-later
//! Divergence finder (D85) with REAL lifted native libraries: no false
//! positives on correct code, and bugs injected into the generated C (the
//! kind of bug a lifter/codegen error would cause) are found at the right
//! native run with the right kind.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_arch_mips::{MipsArch, PC};
use pc_port_core::{Arch, Loader};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::diverge::{
    self, CheckConfig, DivergeKind, DivergeOptions, DivergeReport, Divergence, FastForward,
    TRAP_DIVERGED,
};
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::native::emit_native_library_parts;
use pc_port_runtime_ps2::native_run::{NativeCode, NativeHost, NativeStop};
use pc_port_runtime_ps2::nativelib::{load_or_build, NativeLib};
use pc_port_runtime_ps2::{Machine, Outcome, Session};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T3: u8 = 11;
const T4: u8 = 12;
const T5: u8 = 13;
const S0: u8 = 16;
const S1: u8 = 17;
const S2: u8 = 18;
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
fn mem(op: Mem, rt: u8, base: u8, off: i16) -> Op {
    Op::Mem {
        op,
        rt,
        base,
        imm: off,
    }
}
fn lw(rt: u8, base: u8, off: i16) -> Op {
    mem(Mem::Lw, rt, base, off)
}
fn sw(rt: u8, base: u8, off: i16) -> Op {
    mem(Mem::Sw, rt, base, off)
}
fn addu(rd: u8, rs: u8, rt: u8) -> Op {
    Op::Alu3 {
        op: Alu3::Addu,
        rd,
        rs,
        rt,
    }
}
fn syscall(num: i32) -> [Op; 2] {
    [li(V1, num as i16), SYSCALL]
}
fn exit_with(reg: u8) -> Vec<Op> {
    let mut v = vec![addu(A0, reg, ZERO)];
    v.extend(syscall(SYS_EXIT));
    v
}
fn br(op: Br2, rs: u8, rt: u8, at: usize, to: usize) -> Op {
    Op::Br2 {
        op,
        rs,
        rt,
        off: to as i16 - at as i16 - 1,
    }
}
fn jal(to: u32) -> Op {
    Op::J {
        link: true,
        index: (to >> 2) & 0x03ff_ffff,
    }
}
fn elf_bytes(ops: &[Op], data: &[u8]) -> Vec<u8> {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)];
    build_elf32(CODE, &segs, &[])
}
fn put_q(data: &mut [u8], at: usize, lo: u64, hi: u64) {
    data[at..at + 8].copy_from_slice(&lo.to_le_bytes());
    data[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
}

fn have_cc() -> bool {
    match pc_port_difftest::cc::find_c_compiler(None) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("skipping diverge_lib test: {e}");
            false
        }
    }
}

// ---------------------------------------------------------------- programs

type Prog = (Vec<Op>, Vec<u8>);

fn gif_dma_program() -> Prog {
    let mut data = vec![0u8; 0x200];
    put_q(&mut data, 0x100, 6 | 1 << 15 | 1 << 60, 0xE);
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
    ops.extend(la(T0, 0x1000_A000));
    ops.extend(la(T1, DATA + 0x100));
    ops.push(sw(T1, T0, 0x10));
    ops.push(li(T1, 7));
    ops.push(sw(T1, T0, 0x20));
    ops.push(li(T1, 0x101));
    ops.push(sw(T1, T0, 0));
    ops.push(lw(T2, T0, 0));
    ops.push(Op::Shift {
        op: Shift::Srl,
        rd: T2,
        rt: T2,
        sa: 8,
    });
    ops.push(imm(AluImm::Addiu, T2, T2, 10));
    ops.extend(exit_with(T2));
    (ops, data)
}

/// Handler address of [`vsync_handler_program`].
const HANDLER: u32 = CODE + 4 * 32;

/// VSync handler (counter at DATA, a marker store at DATA+4) polled by a
/// native loop that exits after 3 VSyncs.
fn vsync_handler_program() -> Prog {
    let mut ops = Vec::new();
    ops.push(li(A0, 2));
    ops.extend(la(A1, HANDLER));
    ops.push(li(A2, 0));
    ops.push(li(A3, 0));
    ops.extend(syscall(0x10));
    ops.push(li(A0, 2));
    ops.extend(syscall(0x14));
    ops.extend(la(T0, DATA));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Sltiu, T2, T1, 3));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(T1));
    assert!(ops.len() <= 32);
    ops.resize(32, NOP);
    ops.extend(la(T3, DATA));
    ops.push(lw(T4, T3, 0));
    ops.push(imm(AluImm::Addiu, T4, T4, 1));
    ops.push(sw(T4, T3, 0));
    ops.push(li(T5, 0x55));
    ops.push(sw(T5, T3, 4));
    ops.push(li(T5, 0));
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    (ops, vec![0u8; 16])
}

fn gs_csr_program() -> Prog {
    let mut ops = Vec::new();
    ops.extend(la(T0, 0x1200_1000));
    ops.push(li(S0, 0));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Andi, T1, T1, 8));
    ops.push(br(Br2::Beq, T1, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.push(li(T1, 8));
    ops.push(sw(T1, T0, 0));
    ops.push(imm(AluImm::Addiu, S0, S0, 1));
    ops.push(imm(AluImm::Sltiu, T2, S0, 4));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(S0));
    (ops, vec![0u8; 16])
}

fn sema_program() -> Prog {
    const WORKER: u32 = CODE + 0x400;
    let sys = |ops: &mut Vec<Op>, num: i32| {
        ops.extend(la(V1, num as u32));
        ops.push(SYSCALL);
    };
    let mut main = Vec::new();
    main.extend(la(A0, DATA));
    sys(&mut main, 0x40);
    main.extend(la(T0, DATA));
    main.push(sw(V0, T0, 0x100));
    main.extend(la(A0, 2));
    main.extend(la(A1, WORKER));
    main.extend([li(A2, 0), li(A3, 0)]);
    sys(&mut main, 0x10);
    main.extend(la(A0, 2));
    sys(&mut main, 0x14);
    for _ in 0..3 {
        main.extend(la(T0, DATA));
        main.push(lw(A0, T0, 0x100));
        sys(&mut main, 0x44);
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
    sys(&mut handler, -0x43);
    handler.extend([Op::Jr { rs: RA }, NOP]);
    assert!(main.len() * 4 <= (WORKER - CODE) as usize);
    main.resize(((WORKER - CODE) / 4) as usize, NOP);
    main.extend(handler);
    let mut data = vec![0u8; 0x200];
    data[4] = 1;
    (main, data)
}

/// Loads, stores (word/byte), calls (jal + delay slot), branches with delay
/// slots and Timer 0 COUNT reads.
fn mixed_program() -> Prog {
    const FUNC: u32 = CODE + 0x100;
    let mut ops = Vec::new();
    ops.extend(la(T0, DATA));
    ops.extend(la(T1, 0x1000_0000));
    ops.push(li(S1, 0));
    ops.push(li(S2, 0));
    let top = ops.len();
    ops.push(jal(FUNC));
    ops.push(imm(AluImm::Addiu, A0, S1, 3)); // delay slot
    ops.push(addu(S2, S2, V0));
    ops.push(lw(T2, T1, 0)); // Timer 0 COUNT
    ops.push(sw(T2, T0, 8));
    ops.push(li(A1, 2));
    ops.extend(syscall(0x14)); // splits the loop into several native runs
    ops.push(imm(AluImm::Addiu, S1, S1, 1));
    ops.push(imm(AluImm::Sltiu, T3, S1, 10));
    ops.push(br(Br2::Bne, T3, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(S2));
    assert!(ops.len() * 4 < 0x100);
    ops.resize(0x40, NOP);
    // FUNC
    let even = ops.len() + 9;
    ops.push(lw(T4, T0, 16));
    ops.push(addu(T4, T4, A0));
    ops.push(sw(T4, T0, 16));
    ops.push(mem(Mem::Sb, A0, T0, 20));
    ops.push(mem(Mem::Lbu, T5, T0, 20));
    ops.push(imm(AluImm::Andi, T5, T5, 1));
    ops.push(br(Br2::Beq, T5, ZERO, ops.len(), even));
    ops.push(imm(AluImm::Addiu, V0, A0, 100)); // delay slot
    ops.push(Op::Shift {
        op: Shift::Sll,
        rd: V0,
        rt: V0,
        sa: 1,
    });
    assert_eq!(ops.len(), even);
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    (ops, vec![0u8; 0x40])
}

/// Straight-line block reading Timer 0 COUNT after 6 instructions.
fn clock_program() -> Prog {
    let mut ops = vec![li(T1, 1), li(T2, 2), addu(T3, T1, T2), li(T4, 4)];
    ops.extend(la(T0, 0x1000_0000));
    ops.push(lw(T5, T0, 0));
    ops.extend(exit_with(T5));
    (ops, vec![0u8; 16])
}

// ----------------------------------------------------------------- harness

fn machine(elf: &[u8]) -> Machine {
    Machine::new(Elf32Loader.load(elf).unwrap()).unwrap()
}

/// Plain interpreter outcome and stdout.
fn interp(elf: &[u8]) -> (Option<Outcome>, Vec<u8>) {
    let mut m = machine(elf);
    let mut s = Session::new(&m);
    s.run(&mut m, 50_000_000);
    (s.outcome(), s.report().stdout)
}

/// Records the entry pc of every native run.
struct Logging {
    inner: Box<dyn NativeCode>,
    entries: Rc<RefCell<Vec<u32>>>,
}
impl NativeCode for Logging {
    fn is_entry(&self, pc: u32) -> bool {
        self.inner.is_entry(pc)
    }
    fn run(&mut self, regs: &mut [u64], mem: &mut [u8], host: &mut dyn NativeHost) -> NativeStop {
        self.entries.borrow_mut().push(regs[PC.0 as usize] as u32);
        self.inner.run(regs, mem, host)
    }
}

fn clean_lib(elf: &[u8], dir: &Path) -> Box<dyn NativeCode> {
    let p = dir.join("prog.elf");
    std::fs::write(&p, elf).unwrap();
    let m = machine(elf);
    load_or_build(
        m.image(),
        &p,
        Some(&dir.join("cache")),
        None,
        false,
        &mut |_| {},
    )
    .expect("native library")
}

fn nregs() -> usize {
    MipsArch::new().reg_file().len()
}

/// Library whose C source is rewritten by `mutate` before compiling.
fn mutated_lib(elf: &[u8], dir: &Path, mutate: &dyn Fn(&str) -> String) -> Box<dyn NativeCode> {
    let m = machine(elf);
    let parts = emit_native_library_parts(m.image(), &Default::default()).unwrap();
    let src = parts.single_source();
    let bad = mutate(&src);
    assert_ne!(src, bad, "mutation changed nothing");
    // `compile_library_parts` takes the emitted parts, not edited text, so
    // the edited single file goes to the shared-library step directly.
    let cc = pc_port_difftest::cc::find_c_compiler(None).unwrap();
    let path = pc_port_difftest::cc::compile_shared_library(&cc, &[bad], dir, "mutant").unwrap();
    Box::new(NativeLib::load(&path, nregs()).unwrap())
}

fn opts(check: CheckConfig, ff: FastForward) -> DivergeOptions {
    DivergeOptions {
        max_steps: 50_000_000,
        check,
        fast_forward: ff,
    }
}

fn run_diverge(
    elf: &[u8],
    lib: Box<dyn NativeCode>,
    check: CheckConfig,
    ff: FastForward,
) -> (DivergeReport, Vec<u32>) {
    let entries = Rc::new(RefCell::new(Vec::new()));
    let native = Box::new(Logging {
        inner: lib,
        entries: entries.clone(),
    });
    let mut m = machine(elf);
    let mut s = Session::new(&m);
    let r = diverge::run(&mut m, &mut s, native, &opts(check, ff));
    let e = entries.borrow().clone();
    (r, e)
}

/// The guest function `entry` in the C text: (start, end) byte offsets.
fn func_span(src: &str, entry: u32) -> (usize, usize) {
    let needle = format!("pcp_fn_fn_{entry:08x}(pcp_ctx *ctx) {{");
    let start = src
        .find(&needle)
        .expect("function definition in the C source");
    let tail = &src[start..];
    let end = tail.find("\n}\n").expect("function end") + start + 3;
    (start, end)
}

/// Replaces the `n`-th (0-based) occurrence of `from` inside the function
/// `entry` by `to`.
fn mutate_in(src: &str, entry: u32, from: &str, nth: usize, to: &str) -> String {
    let (s, e) = func_span(src, entry);
    let body = &src[s..e];
    let at = body
        .match_indices(from)
        .nth(nth)
        .unwrap_or_else(|| panic!("`{from}` #{nth} not in function {entry:#x}:\n{body}"))
        .0;
    let mut out = String::with_capacity(src.len());
    out.push_str(&src[..s + at]);
    out.push_str(to);
    out.push_str(&src[s + at + from.len()..]);
    out
}

fn same_outcome_no_divergence(
    elf: &[u8],
    lib: Box<dyn NativeCode>,
    check: CheckConfig,
    ff: FastForward,
) -> DivergeReport {
    let (o, _out) = interp(elf);
    assert!(matches!(o, Some(Outcome::Exited(_))), "{o:?}");
    let (r, entries) = run_diverge(elf, lib, check, ff);
    assert_eq!(r.outcome, o, "{:?}", r.state.divergence);
    assert!(r.state.divergence.is_none(), "{:?}", r.state.divergence);
    assert!(r.state.checks > 0, "nothing checked");
    assert!(!entries.is_empty());
    r
}

fn expect_found(r: &DivergeReport, kind: DivergeKind) -> Divergence {
    let d = r.state.divergence.clone().expect("divergence not found");
    assert_eq!(d.kind, kind, "{d:?}");
    assert!(
        matches!(
            r.outcome,
            Some(Outcome::Trap {
                code: TRAP_DIVERGED,
                ..
            })
        ),
        "{:?}",
        r.outcome
    );
    d
}

// ------------------------------------------------------------------- tests

fn clean_suite(name: &str, p: Prog) {
    let elf = elf_bytes(&p.0, &p.1);
    let dir = tempfile::tempdir().unwrap();
    let lib = clean_lib(&elf, dir.path());
    let r = same_outcome_no_divergence(&elf, lib, CheckConfig::default(), FastForward::Interp);
    assert_eq!(
        r.state.checks, r.state.native_runs,
        "{name}: unchecked runs"
    );
}

#[test]
fn clean_gif_dma() {
    if have_cc() {
        clean_suite("gif", gif_dma_program());
    }
}
#[test]
fn clean_vsync_handler() {
    if have_cc() {
        clean_suite("vsync", vsync_handler_program());
    }
}
#[test]
fn clean_gs_csr() {
    if have_cc() {
        clean_suite("csr", gs_csr_program());
    }
}
#[test]
fn clean_wait_sema() {
    if have_cc() {
        clean_suite("sema", sema_program());
    }
}

/// The mixed program with the default config, fast-forwarded native with
/// `check_from`, and `every: 3` (one library build).
#[test]
fn clean_mixed_all_configs() {
    if !have_cc() {
        return;
    }
    let (ops, data) = mixed_program();
    let elf = elf_bytes(&ops, &data);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let r = same_outcome_no_divergence(
        &elf,
        clean_lib(&elf, p),
        CheckConfig::default(),
        FastForward::Interp,
    );
    assert_eq!(r.state.checks, r.state.native_runs);
    let full = r.state.checked_steps;
    let cf = CheckConfig {
        check_from: full / 2,
        ..Default::default()
    };
    let r2 = same_outcome_no_divergence(&elf, clean_lib(&elf, p), cf, FastForward::Native);
    assert!(r2.state.native_runs >= r2.state.checks);
    let r3 = same_outcome_no_divergence(&elf, clean_lib(&elf, p), cf, FastForward::Interp);
    assert!(r3.state.checked_steps < full);
    let ev = CheckConfig {
        every: 3,
        ..Default::default()
    };
    let r4 = same_outcome_no_divergence(&elf, clean_lib(&elf, p), ev, FastForward::Interp);
    assert!(r4.state.checks < r4.state.native_runs);
}

/// `check_from` + native fast-forward on a program with many native runs.
#[test]
fn clean_vsync_native_fast_forward_and_every() {
    if !have_cc() {
        return;
    }
    let (ops, data) = vsync_handler_program();
    let elf = elf_bytes(&ops, &data);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let cf = CheckConfig {
        check_from: 1,
        ..Default::default()
    };
    let r = same_outcome_no_divergence(&elf, clean_lib(&elf, p), cf, FastForward::Native);
    assert!(r.state.native_runs >= r.state.checks);
    let ev = CheckConfig {
        every: 3,
        ..Default::default()
    };
    let r = same_outcome_no_divergence(&elf, clean_lib(&elf, p), ev, FastForward::Interp);
    assert!(r.state.checks < r.state.native_runs);
}

/// Three code segments separated by harmless syscalls (EnableIntc); the
/// resume point after each syscall is its own lifted function. Returns the
/// program and the entry pcs of segments 1..3.
///   seg1: t4 = 5 + 7; DATA[0] = t4
///   seg2: t5 = 0x55; DATA[4] = t5; t5 = 0   (only RAM differs afterwards)
///   seg3: exit(DATA[0])
fn segments_program() -> (Prog, [u32; 3]) {
    let mut ops = vec![li(T1, 5), imm(AluImm::Addiu, T4, T1, 7)];
    ops.extend(la(T0, DATA));
    ops.push(sw(T4, T0, 0));
    ops.push(li(A0, 2));
    ops.extend(syscall(0x14));
    let seg2 = CODE + 4 * ops.len() as u32;
    ops.extend([li(T5, 0x55), sw(T5, T0, 4), li(T5, 0), li(A0, 2)]);
    ops.extend(syscall(0x14));
    let seg3 = CODE + 4 * ops.len() as u32;
    ops.push(lw(T2, T0, 0));
    ops.extend(exit_with(T2));
    ((ops, vec![0u8; 16]), [CODE, seg2, seg3])
}

/// Builds `segments_program` with `mutate` applied to the C and runs the
/// divergence finder; returns the report, the native-run entry log.
fn run_mutant(p: Prog, mutate: &dyn Fn(&str) -> String) -> (DivergeReport, Vec<u32>) {
    let elf = elf_bytes(&p.0, &p.1);
    let dir = tempfile::tempdir().unwrap();
    let lib = mutated_lib(&elf, dir.path(), mutate);
    run_diverge(&elf, lib, CheckConfig::default(), FastForward::Interp)
}

fn first_run_of(entries: &[u32], pc: u32) -> u64 {
    entries
        .iter()
        .position(|&e| e == pc)
        .expect("entry never ran") as u64
}

#[test]
fn lifter_bug_in_register_result_is_found() {
    if !have_cc() {
        return;
    }
    let (p, [_, seg2, seg3]) = segments_program();
    // addiu t4, t1, 7: the immediate 7 becomes 9 in the generated C.
    let (r, entries) = run_mutant(p, &|c| {
        mutate_in(c, CODE, "UINT64_C(0x7)", 0, "UINT64_C(0x9)")
    });
    let d = expect_found(&r, DivergeKind::Registers);
    assert_eq!(d.entry, CODE);
    assert_eq!(d.check, first_run_of(&entries, CODE));
    assert_eq!(d.check, 0);
    assert_eq!(r.state.checks, 0);
    let t4 = d
        .registers
        .iter()
        .find(|x| x.name.contains("12") || x.name == "t4");
    let t4 = t4.unwrap_or_else(|| panic!("t4 not among {:?}", d.registers));
    assert_eq!((t4.reference, t4.native), (12, 14), "{d:?}");
    assert!(!entries.contains(&seg2) && !entries.contains(&seg3));
}

#[test]
fn lifter_bug_in_ram_store_is_found() {
    if !have_cc() {
        return;
    }
    let (p, [_, seg2, _]) = segments_program();
    // li t5, 0x55 -> 0x56 in segment 2 (t5 is reset afterwards: RAM only).
    let (r, entries) = run_mutant(p, &|c| {
        mutate_in(c, seg2, "UINT64_C(0x55)", 0, "UINT64_C(0x56)")
    });
    let d = expect_found(&r, DivergeKind::Memory);
    assert_eq!(d.entry, seg2);
    assert_eq!(d.check, first_run_of(&entries, seg2));
    assert_eq!(d.check, 1, "{entries:x?}");
    assert!(d.registers.is_empty(), "{:?}", d.registers);
    assert_eq!(d.memory_diff_bytes, 1);
    assert_eq!(
        (d.memory[0].addr, d.memory[0].reference, d.memory[0].native),
        (DATA + 4, 0x55, 0x56)
    );
    assert_eq!(r.state.checks, 1, "segment 1 was checked clean");
}

/// D83: the clock a native device access passes must equal the number of
/// instructions completed before it. The generated C flushes the pending
/// instruction count before the load; one fewer makes the clocks differ.
#[test]
fn dropped_clock_flush_before_device_load_is_found() {
    if !have_cc() {
        return;
    }
    let (ops, data) = clock_program();
    let elf = elf_bytes(&ops, &data);
    let dir = tempfile::tempdir().unwrap();
    // The first `r_clk` read of the entry function loads the clock that
    // the flush before the alignment check adds 6 (li li addu li lui ori)
    // to; make it 5.
    let lib = mutated_lib(&elf, dir.path(), &|c| {
        let (s, e) = func_span(c, CODE);
        let body = &c[s..e];
        let at = body.find("ctx->r_clk;").expect("clk read");
        let rest = &body[at..];
        let k = rest.find("UINT64_C(0x6)").expect("flush constant 6");
        let abs = s + at + k;
        let mut out = c.to_string();
        out.replace_range(abs..abs + "UINT64_C(0x6)".len(), "UINT64_C(0x5)");
        out
    });
    let (r, _) = run_diverge(&elf, lib, CheckConfig::default(), FastForward::Interp);
    let d = expect_found(&r, DivergeKind::Device);
    assert_eq!(d.check, 0);
    let (idx, n, rf) = d.device.expect("device detail");
    assert_eq!(idx, 0);
    let (n, rf) = (n.expect("native access"), rf.expect("reference access"));
    assert_eq!(n.addr, 0x1000_0000);
    assert_eq!(rf.addr, n.addr);
    assert_eq!((rf.write, rf.bytes), (n.write, n.bytes));
    assert_eq!(rf.clk, 6);
    assert_eq!(n.clk, 5);
}
