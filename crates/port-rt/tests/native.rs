// SPDX-License-Identifier: GPL-3.0-or-later
//! Native build vs interpreter: the same hand-built ELFs must give the same
//! debug output and exit status when lifted to C, linked with the
//! `pcport_rt` static library (built here with cargo) and run natively.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::{CodeImage, Loader};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::native::{build_executable, EXIT_TRAP};
use pc_port_runtime_ps2::{Machine, Outcome};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T9: u8 = 25;
const RA: u8 = 31;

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
fn addu(rd: u8, rs: u8, rt: u8) -> Op {
    Op::Alu3 {
        op: Alu3::Addu,
        rd,
        rs,
        rt,
    }
}
fn beq0(off: i16) -> Op {
    Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off,
    }
}
fn jal(addr: u32) -> Op {
    Op::J {
        link: true,
        index: (addr >> 2) & 0x03ff_ffff,
    }
}
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const SYSCALL: Op = Op::Syscall { code: 0 };

fn set_v1(num: i32) -> [Op; 2] {
    [
        Op::Lui {
            rt: V1,
            imm: (num as u32 >> 16) as u16,
        },
        imm(AluImm::Ori, V1, V1, (num as u32 & 0xffff) as u16 as i16),
    ]
}
fn exit_with(reg: u8) -> [Op; 3] {
    [addu(A0, reg, ZERO), li(V1, SYS_EXIT as i16), SYSCALL]
}

fn image(ops: &[Op], data: &[u8]) -> CodeImage {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X)];
    if !data.is_empty() {
        segs.push((DATA, data, PF_R | PF_W));
    }
    Elf32Loader
        .load(&build_elf32(CODE, &segs, &[]))
        .expect("load")
}

struct Native {
    code: i32,
    stdout: Vec<u8>,
    stderr: String,
}

/// `cargo test` does not produce staticlib artifacts, so build `pcport_rt`
/// with cargo (same profile; cargo releases its lock before running tests)
/// and take the library path from cargo's JSON messages — never derive it
/// from the test binary's location (cargo's directory layout changes).
fn build_rt_lib() -> PathBuf {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args([
        "build",
        "-p",
        "pc-port-port-rt",
        "--message-format=json-render-diagnostics",
    ])
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .stderr(std::process::Stdio::inherit());
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "building pcport_rt failed");
    let name = pc_port_runtime_ps2::native::rt_lib_name();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["reason"] != "compiler-artifact" {
            continue;
        }
        for f in v["filenames"].as_array().into_iter().flatten() {
            let p = PathBuf::from(f.as_str().unwrap_or_default());
            if p.file_name().is_some_and(|n| n == name) {
                return p;
            }
        }
    }
    panic!("cargo reported no {name} artifact");
}

fn rt_lib() -> &'static PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(build_rt_lib)
}

fn run_native(img: &CodeImage) -> Native {
    run_native_report(img).0
}

/// Runs the port with `PCPORT_REPORT` set; returns the written report too.
fn run_native_report(img: &CodeImage) -> (Native, String) {
    let dir = tempfile::tempdir().unwrap();
    let (exe, _) = build_executable(img, dir.path(), "port", None, rt_lib(), &Default::default())
        .expect("build");
    let report = dir.path().join("report.txt");
    // A broken port may spin forever: kill it after a timeout.
    let mut child = Command::new(&exe)
        .env("PCPORT_REPORT", &report)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run native");
    let t0 = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if t0.elapsed() > std::time::Duration::from_secs(30) {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let o = child.wait_with_output().expect("collect output");
    let text = std::fs::read_to_string(&report).unwrap_or_default();
    (
        Native {
            code: o
                .status
                .code()
                .expect("exit code (killed after a timeout?)"),
            stdout: o.stdout,
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        text,
    )
}

/// Native and interpreter agree on output and exit status.
fn assert_same(img: CodeImage, want_status: i32) -> Native {
    let n = run_native(&img);
    let r = Machine::new(img).unwrap().run_interp(1_000_000);
    assert_eq!(r.outcome, Outcome::Exited(want_status));
    assert_eq!(n.code, want_status & 0xff, "native stderr: {}", n.stderr);
    assert_eq!(n.stdout, r.stdout);
    n
}

#[test]
fn loop_print_store_and_exit() {
    let mut ops = vec![
        li(T0, 0),
        li(T1, 10),
        addu(T0, T0, T1),
        imm(AluImm::Addiu, T1, T1, -1),
        Op::Br2 {
            op: Br2::Bne,
            rs: T1,
            rt: ZERO,
            off: -3,
        },
        NOP,
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Sw,
            rt: T0,
            base: A0,
            imm: 0x10,
        },
        li(A1, 7),
    ];
    ops.extend(set_v1(SYS_PCPORT_DEBUG_PRINT));
    ops.extend([SYSCALL, li(V1, 0x43), SYSCALL]);
    ops.extend(exit_with(T0));
    let n = assert_same(image(&ops, b"hello\r\n"), 55);
    assert_eq!(n.stdout, b"hello\r\n");
    assert!(
        n.stderr.contains("unimplemented syscall 67"),
        "{}",
        n.stderr
    );
}

/// Calls and returns: main calls f twice (`jal`, `jr ra`), sums the results.
#[test]
fn calls_and_returns() {
    let f = CODE + 4 * 9;
    let ops = vec![
        jal(f), // 0
        NOP,
        addu(T0, V0, ZERO), // 2: return site
        jal(f),
        NOP,
        addu(T0, T0, V0), // 5: return site
        addu(A0, T0, ZERO),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
        li(V0, 42), // 9: f
        Op::Jr { rs: RA },
        NOP,
    ];
    assert_same(image(&ops, &[]), 84);
}

/// A syscall in a taken branch's delay slot resumes at the branch target.
#[test]
fn syscall_in_delay_slot() {
    let ops = vec![
        li(V1, 0x41),
        beq0(2), // → index 4
        SYSCALL,
        Op::Break { code: 0 },
        li(T0, 7),
        li(V1, SYS_EXIT as i16),
        addu(A0, T0, ZERO),
        SYSCALL,
    ];
    assert_same(image(&ops, &[]), 7);
}

fn jump_to(addr: u32) -> [Op; 4] {
    [
        Op::Lui {
            rt: T9,
            imm: (addr >> 16) as u16,
        },
        imm(AluImm::Ori, T9, T9, (addr & 0xffff) as i16),
        Op::Jr { rs: T9 },
        NOP,
    ]
}

/// Computed jumps to addresses that are no function entry run in the
/// interpreter fallback. `f` is lifted (main calls it statically). The
/// interpreted region calls `f`, so control returns to native code; `f`
/// returns to a site that discovery never saw (it lies in code reachable only
/// through the computed jump), so a second, separate fallback starts there.
/// Two fallbacks prove that control really went back to native code.
#[test]
fn computed_jumps_run_in_interpreter_fallback() {
    let f = CODE + 4 * 15;
    let mut ops = vec![jal(f), NOP]; // 0: native call
    ops.extend(jump_to(CODE + 4 * 7)); // 2..=5
    ops.push(Op::Break { code: 0 }); // 6
    ops.extend([li(T0, 9), jal(f), NOP]); // 7: interpreted → native f
    ops.push(addu(T0, T0, V0)); // 10: undiscovered return site → interpreter
    ops.extend(exit_with(T0)); // 11..=13
    ops.push(Op::Break { code: 0 }); // 14
    ops.extend([li(V0, 33), Op::Jr { rs: RA }, NOP]); // 15: f
    let n = assert_same(image(&ops, &[]), 42);
    let lines: Vec<&str> = n
        .stderr
        .lines()
        .filter(|l| l.contains("interpreter fallback at pc"))
        .collect();
    assert_eq!(lines.len(), 2, "{}", n.stderr);
    assert!(lines[0].ends_with("0x0010001c"), "{}", n.stderr);
    assert!(lines[1].ends_with("0x00100028"), "{}", n.stderr);
}

#[test]
fn fatal_trap_is_reported() {
    let n = run_native(&image(&[NOP, Op::Break { code: 0 }], &[]));
    assert_eq!(n.code, EXIT_TRAP);
    assert!(
        n.stderr.contains("trap 0x9 at pc 0x00100004"),
        "{}",
        n.stderr
    );
}

#[test]
fn self_test_program_matches_natively() {
    use pc_port_runtime_ps2::native::{self_test_image, SELF_TEST_OUTPUT, SELF_TEST_STATUS};
    let n = assert_same(self_test_image(), SELF_TEST_STATUS);
    assert_eq!(n.stdout, SELF_TEST_OUTPUT);
    assert!(n.stderr.contains("interpreter fallback"), "{}", n.stderr);
}

fn li32(rt: u8, v: u32) -> [Op; 2] {
    [
        Op::Lui {
            rt,
            imm: (v >> 16) as u16,
        },
        imm(AluImm::Ori, rt, rt, v as u16 as i16),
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

/// Native loads and stores reach the devices: scratchpad (0x7000_0000), the
/// GS CSR (write-1-to-clear) and INTC I_MASK (write toggles). In plain RAM
/// semantics the scratchpad store would land at RAM address 0 and CSR/I_MASK
/// would read back what was written, so the exit status (sum of the values
/// read back) is only 0x5a if the devices saw the accesses.
#[test]
fn native_code_reaches_scratchpad_and_gs_devices() {
    let (s0, s1, s2, s3) = (16, 17, 18, 19);
    let mut ops = Vec::new();
    ops.extend(li32(T0, 0x7000_0000)); // scratchpad
    ops.extend([
        li(T1, 0x5a),
        mem(Mem::Sw, T1, T0, 0),
        mem(Mem::Lw, s0, T0, 0),
    ]);
    ops.push(mem(Mem::Lw, s1, ZERO, 0)); // RAM address 0 must stay 0
    ops.extend(li32(T0, 0x1200_1000)); // GS CSR
    ops.extend([
        li(T1, 0x1f),
        mem(Mem::Sw, T1, T0, 0),
        mem(Mem::Lw, s2, T0, 0),
    ]);
    ops.extend(li32(T0, 0x1000_f010)); // I_MASK toggles
    ops.extend([li(T1, 4), mem(Mem::Sw, T1, T0, 0), mem(Mem::Sw, T1, T0, 0)]);
    ops.push(mem(Mem::Lw, s3, T0, 0));
    ops.extend([addu(T2, s0, s1), addu(T2, T2, s2), addu(T2, T2, s3)]);
    ops.extend(exit_with(T2));
    assert_same(image(&ops, &[]), 0x5a);
}

/// A polling loop on EE timer 0 COUNT terminates natively with exactly the
/// interpreter's result: COUNT follows the instruction clock (one tick per
/// two instructions), so the final value and the iteration count prove that
/// the clock seen by the device is exact. The loop body has an odd length so
/// an off-by-one clock changes the result.
#[test]
fn timer_polling_loop_terminates_with_interpreter_result() {
    let (s0, s1) = (16, 17);
    let mut ops = Vec::new();
    ops.extend(li32(T0, 0x1000_0000)); // T0_COUNT; MODE at +0x10
    ops.extend([li(T1, 0x80), mem(Mem::Sw, T1, T0, 0x10)]); // CUE, BUSCLK
    ops.push(li(s1, 0));
    let top = ops.len() as i16;
    ops.extend([
        mem(Mem::Lw, s0, T0, 0),
        imm(AluImm::Sltiu, T2, s0, 101),
        imm(AluImm::Addiu, s1, s1, 1),
    ]);
    let here = ops.len() as i16;
    ops.push(Op::Br2 {
        op: Br2::Bne,
        rs: T2,
        rt: ZERO,
        off: top - here - 1,
    });
    ops.push(NOP);
    ops.extend([addu(T2, s0, s1), imm(AluImm::Andi, T2, T2, 0xff)]);
    ops.extend(exit_with(T2));
    let r = Machine::new(image(&ops, &[]))
        .unwrap()
        .run_interp(1_000_000);
    let Outcome::Exited(want) = r.outcome else {
        panic!("{r:?}")
    };
    assert!(r.steps > 200, "loop must really spin: {}", r.steps);
    let n = run_native(&image(&ops, &[]));
    assert_eq!(n.code, want & 0xff, "stderr: {}", n.stderr);
}

/// Native code waits for the VSync interrupt with `WaitSema` while an INTC
/// handler signals the semaphore: the runtime idles to the next VSync (no
/// deadlock), runs the handler and the report equals the interpreter's.
#[test]
fn vsync_wait_sema_report_matches_interpreter() {
    use pc_port_runtime_ps2::report_lines;
    const WORKER: u32 = CODE + 0x400;
    let sys = |ops: &mut Vec<Op>, num: i32| {
        ops.extend(li32(V1, num as u32));
        ops.push(SYSCALL);
    };
    let mut main = Vec::new();
    main.extend(li32(A0, DATA));
    sys(&mut main, 0x40); // CreateSema
    main.extend(li32(T0, DATA));
    main.push(mem(Mem::Sw, V0, T0, 0x100));
    main.extend(li32(A0, 2)); // INTC_VBLANK_S
    main.extend(li32(A1, WORKER));
    main.extend([li(6, 0), li(7, 0)]);
    sys(&mut main, 0x10); // AddIntcHandler
    main.extend(li32(A0, 2));
    sys(&mut main, 0x14); // EnableIntc
    for _ in 0..3 {
        main.extend(li32(T0, DATA));
        main.push(mem(Mem::Lw, A0, T0, 0x100));
        sys(&mut main, 0x44); // WaitSema
    }
    main.extend(li32(T0, DATA));
    main.push(mem(Mem::Lw, A0, T0, 0x108));
    sys(&mut main, SYS_EXIT);
    // Handler: counter (DATA+0x108) += 1; iSignalSema(sema).
    let mut handler = Vec::new();
    handler.extend(li32(T0, DATA));
    handler.extend([
        mem(Mem::Lw, T1, T0, 0x108),
        imm(AluImm::Addiu, T1, T1, 1),
        mem(Mem::Sw, T1, T0, 0x108),
        mem(Mem::Lw, A0, T0, 0x100),
    ]);
    sys(&mut handler, -0x43);
    handler.extend([Op::Jr { rs: RA }, NOP]);
    assert!(main.len() * 4 <= (WORKER - CODE) as usize);
    main.resize(((WORKER - CODE) / 4) as usize, NOP);
    main.extend(handler);
    let mut data = vec![0u8; 0x200];
    data[4] = 1; // sema max_count
    let img = image(&main, &data);
    let want = report_lines(&Machine::new(img.clone()).unwrap().run_interp(100_000));
    assert!(
        want.contains("outcome=exit 3") && want.contains("vblanks=3"),
        "{want}"
    );
    let (n, got) = run_native_report(&img);
    assert_eq!(n.code, 3, "stderr: {}", n.stderr);
    assert_eq!(got, want);
}

/// A long loop without any device access or syscall: only the instruction
/// clock carried between native code and the runtime makes the VSync due
/// (4.92M instructions per frame). 6M instructions must show exactly one
/// VBLANK in the report, like the interpreter.
#[test]
fn long_native_loop_takes_vsync_from_instruction_clock() {
    use pc_port_runtime_ps2::report_lines;
    let (s0, s1) = (16, 17);
    let mut ops = Vec::new();
    ops.extend(li32(s1, 2_000_000));
    ops.push(li(s0, 0));
    ops.extend([
        imm(AluImm::Addiu, s0, s0, 1),
        Op::Br2 {
            op: Br2::Bne,
            rs: s0,
            rt: s1,
            off: -2,
        },
        NOP,
    ]);
    ops.extend(exit_with(ZERO));
    let img = image(&ops, &[]);
    let want = report_lines(&Machine::new(img.clone()).unwrap().run_interp(10_000_000));
    assert!(
        want.contains("vblanks=1") && want.contains("outcome=exit 0"),
        "{want}"
    );
    let (n, got) = run_native_report(&img);
    assert_eq!(n.code, 0, "stderr: {}", n.stderr);
    assert_eq!(got, want);
}
