// SPDX-License-Identifier: GPL-3.0-or-later
//! Incremental native library builds: stable per-window parts, the object
//! cache, the C budget and cache housekeeping (D84, D86).

use pc_port_arch_mips::isa::{encode, AluImm, Mem, Op, Shift};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::native::emit_native_library_parts;
use pc_port_runtime_ps2::native_run::NativeCode;

use pc_port_runtime_ps2::nativelib::{
    build_library_incremental, clean_stale_builds, gc_object_cache, load_or_build_with,
};
use pc_port_runtime_ps2::{report_lines, Machine, RunReport, Session};

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
/// ELF bytes of a guest program.
fn elf_bytes(ops: &[Op], data: &[u8]) -> Vec<u8> {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)];
    build_elf32(CODE, &segs, &[])
}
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

const HELPER_A: u64 = CODE as u64 + 0x4100; // window 0x41
const HELPER_B: u64 = CODE as u64 + 0x8100; // window 0x42

/// The semaphore program padded so that two `jr ra` helpers sit in
/// different 16 KiB windows; they are only reached as learned entries.
fn program() -> Vec<u8> {
    let (mut ops, data) = sema_program();
    ops.resize(0x4100 / 4, NOP);
    ops.extend([Op::Jr { rs: RA }, NOP]);
    ops.resize(0x8100 / 4, NOP);
    ops.extend([Op::Jr { rs: RA }, NOP]);
    elf_bytes(&ops, &data)
}
fn have_cc() -> bool {
    pc_port_difftest::cc::find_c_compiler(None).is_ok()
}

fn known(v: &[u64]) -> BTreeSet<u64> {
    v.iter().copied().collect()
}

fn windows(elf: &[u8], k: &BTreeSet<u64>) -> BTreeMap<(u32, u32), String> {
    let m = Machine::new(Elf32Loader.load(elf).unwrap()).unwrap();
    let parts = emit_native_library_parts(m.image(), k).unwrap();
    parts
        .window_parts()
        .into_iter()
        .map(|p| ((p.window, p.chunk), p.text))
        .collect()
}

/// Adding an entry changes only the part of its window (no compiler needed).
#[test]
fn parts_are_stable_per_window() {
    let elf = program();
    let base = windows(&elf, &known(&[HELPER_A]));
    let more = windows(&elf, &known(&[HELPER_A, HELPER_B]));
    assert_eq!(
        base.keys().map(|k| k.0).collect::<Vec<_>>(),
        [0x40, 0x41],
        "windows of the base program"
    );
    assert_eq!(more.len(), 3);
    for (k, t) in &base {
        assert_eq!(more.get(k), Some(t), "window {:#x} must not change", k.0);
    }
    assert!(more.contains_key(&(0x42, 0)));
    // Adding an entry inside an existing window changes exactly that part.
    let inner = windows(&elf, &known(&[HELPER_A, HELPER_A + 8]));
    assert_ne!(inner.get(&(0x41, 0)), base.get(&(0x41, 0)));
    assert_eq!(inner.get(&(0x40, 0)), base.get(&(0x40, 0)));
    // Deterministic.
    assert_eq!(base, windows(&elf, &known(&[HELPER_A])));
}

fn run(elf: &[u8], native: Option<Box<dyn NativeCode>>) -> RunReport {
    let mut m = Machine::new(Elf32Loader.load(elf).unwrap()).unwrap();
    let mut s = Session::new(&m);
    s.set_native(native);
    assert!(s.run(&mut m, BIG).is_some(), "run did not finish");
    s.report()
}

const BIG: u64 = 200_000_000;

fn load(elf: &[u8], dir: &Path, k: &BTreeSet<u64>) -> (Box<dyn NativeCode>, Vec<String>) {
    let elf_path = dir.join("prog.elf");
    std::fs::write(&elf_path, elf).unwrap();
    let m = Machine::new(Elf32Loader.load(elf).unwrap()).unwrap();
    let mut log = Vec::new();
    let lib = load_or_build_with(
        m.image(),
        &elf_path,
        Some(&dir.join("cache")),
        None,
        false,
        k,
        &mut |l| log.push(l.to_string()),
    )
    .expect("native library");
    (lib, log)
}

fn summary(log: &[String]) -> &str {
    log.iter()
        .find(|l| l.contains("functions,"))
        .expect("summary line")
}

/// A second build with one more known entry compiles only the new/changed
/// parts, and the library still matches the interpreter.
#[test]
fn second_build_compiles_only_changed_parts() {
    if !have_cc() {
        return;
    }
    let elf = program();
    let want = report_lines(&run(&elf, None));
    let dir = tempfile::tempdir().unwrap();
    let (lib1, log1) = load(&elf, dir.path(), &known(&[HELPER_A]));
    // windows 0x40 and 0x41 plus the table file
    assert!(
        summary(&log1).contains("in 3 parts (0 cached, 3 to compile"),
        "{log1:?}"
    );
    assert!(log1.iter().any(|l| l == "native: linking"));
    assert_eq!(report_lines(&run(&elf, Some(lib1))), want);
    let (lib2, log2) = load(&elf, dir.path(), &known(&[HELPER_A, HELPER_B]));
    // new window 0x42 and the new table file; 0x40 and 0x41 are cached
    assert!(
        summary(&log2).contains("in 4 parts (2 cached, 2 to compile"),
        "{log2:?}"
    );
    assert!(log2.iter().any(|l| l == "native: compiled 2/2 parts"));
    assert_eq!(report_lines(&run(&elf, Some(lib2))), want);
    let objs = std::fs::read_dir(dir.path().join("cache/obj"))
        .unwrap()
        .count();
    assert_eq!(objs, 5);
}

/// More C than the budget: an error, no object compiled.
#[test]
fn budget_refuses_big_output() {
    let elf = program();
    let m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let parts = emit_native_library_parts(m.image(), &known(&[HELPER_A])).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let obj = dir.path().join("obj");
    let e = build_library_incremental(&parts, dir.path(), &obj, "x", None, 1, 1000, &mut |_| {})
        .unwrap_err();
    assert!(e.contains("budget"), "{e}");
    assert!(!obj.exists() || std::fs::read_dir(&obj).unwrap().next().is_none());
}

#[test]
fn housekeeping() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".build-old")).unwrap();
    std::fs::create_dir(dir.path().join("keepme")).unwrap();
    assert_eq!(
        clean_stale_builds(dir.path(), std::time::Duration::from_secs(3600)),
        0
    );
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(clean_stale_builds(dir.path(), std::time::Duration::ZERO), 1);
    assert!(dir.path().join("keepme").exists());
    assert!(!dir.path().join(".build-old").exists());

    let obj = dir.path().join("obj");
    std::fs::create_dir(&obj).unwrap();
    std::fs::write(obj.join("aa.o"), [0u8; 100]).unwrap();
    std::fs::write(obj.join("bb.o"), [0u8; 100]).unwrap();
    let keep = ["aa".to_string()].into_iter().collect();
    assert_eq!(gc_object_cache(&obj, &keep, 1000), 0, "under the limit");
    assert_eq!(gc_object_cache(&obj, &keep, 150), 1);
    assert!(obj.join("aa.o").exists() && !obj.join("bb.o").exists());
}

/// D87: parts over `BIG_PART_BYTES` compile with `-O0`, smaller ones with
/// `-O1` (huge game functions hit the compile timeout at `-O1`).
#[test]
fn big_parts_compile_fast() {
    use pc_port_runtime_ps2::nativelib::{is_big_part, BIG_PART_BYTES};
    assert!(!is_big_part(BIG_PART_BYTES));
    assert!(is_big_part(BIG_PART_BYTES + 1));
    assert!(!is_big_part(1 << 20));
}
