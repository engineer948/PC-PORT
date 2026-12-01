// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end proof of the pipeline on the toy CPU:
//! reference interpreter == IR evaluator == compiled C, on random programs
//! and random register/memory states.

use pc_port_arch_toy::{asm, format::ToyLoader, fuzz, ToyArch};
use pc_port_core::{
    Arch, CodeImage, FunctionInfo, Insn, LiftError, Loader, SplitMix64, StepResult,
};
use pc_port_difftest::{run, DiffConfig, FnStatus, Layer};
use pc_port_ir::{BinOp, Function, GuestState, Inst, MemModel, RegFile};

fn assert_all_verified(rep: &pc_port_difftest::DiffReport) {
    for f in &rep.functions {
        assert_eq!(
            f.status,
            FnStatus::Verified,
            "function {:#x} not verified: {:#?}\nc_error: {:?}",
            f.entry,
            f,
            rep.c_error
        );
    }
}

#[test]
fn fuzz_ir_layer_many_programs() {
    let arch = ToyArch::new();
    let cfg = DiffConfig {
        cases: 25,
        check_c: false,
        ..Default::default()
    };
    let mut total = 0;
    for seed in 0..300u64 {
        let mut rng = SplitMix64::new(seed);
        let img = fuzz::random_image(&mut rng, 4 + (seed % 40) as usize);
        let funcs = arch.discover_functions(&img);
        let rep = run(
            &arch,
            &img,
            &funcs,
            &DiffConfig {
                seed,
                ..cfg.clone()
            },
        );
        for f in &rep.functions {
            assert_eq!(f.status, FnStatus::IrOnly, "seed {seed}: {f:#?}");
            total += f.cases_run;
        }
    }
    assert!(total > 5000, "too few cases ran: {total}");
}

#[test]
fn fuzz_c_layer_batched() {
    let arch = ToyArch::new();
    for seed in 0..4u64 {
        let mut rng = SplitMix64::new(1000 + seed);
        let img = fuzz::random_multi_image(&mut rng, 40, 24);
        let funcs = arch.discover_functions(&img);
        assert!(funcs.len() >= 40);
        let rep = run(
            &arch,
            &img,
            &funcs,
            &DiffConfig {
                cases: 40,
                seed,
                ..Default::default()
            },
        );
        assert!(
            rep.c_error.is_none(),
            "C toolchain error: {:?}",
            rep.c_error
        );
        assert_all_verified(&rep);
    }
}

fn load_asm(src: &str) -> CodeImage {
    ToyLoader
        .load(&asm::assemble(src).unwrap().to_bytes())
        .unwrap()
}

const LOOP_SRC: &str = r#"
; sum = 1 + 2 + ... + n, n = byte at mem[r2]; result stored at mem[r2 + 4]
.entry main
main:
    ldb  r1, 0(r2)      ; n (0..255) -> loop always terminates
    li   r3, 0          ; sum
    li   r4, 0          ; i
    li   r5, 1
loop:
    cmp  r4, r1
    beq  done
    add  r4, r4, r5
    add  r3, r3, r4
    b    loop
done:
    stw  r3, 4(r2)
    divu r6, r3, r1     ; divu by zero when n == 0
    halt
"#;

#[test]
fn handwritten_loop_program() {
    let arch = ToyArch::new();
    let img = load_asm(LOOP_SRC);
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), 1);
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 200,
            ..Default::default()
        },
    );
    assert_eq!(rep.functions[0].cases_skipped, 0);
    assert_all_verified(&rep);

    // And the program actually computes what it claims.
    let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
    st.regs[2] = 0x100;
    st.mem[0x100] = 10;
    let out = pc_port_difftest::run_oracle(&arch, &img, &funcs[0], &mut st, 10_000);
    assert_eq!(out, pc_port_ir::Outcome::Halt);
    assert_eq!(st.read(arch.mem_model(), 0x104, 4), 55);
}

#[test]
fn exits_traps_and_r0() {
    let arch = ToyArch::new();
    let img = load_asm(
        ".func other\n li r0, 5\n add r1, r0, r0\n cmp r1, r2\n bltu 0x4000\n bne skip\n .word 0xff000000\nskip: stw r0, 0(r1)\n",
    );
    let funcs = arch.discover_functions(&img);
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 100,
            ..Default::default()
        },
    );
    assert_all_verified(&rep);
}

/// A deliberately broken lifter: every `add` becomes `sub`. The difftest must
/// catch it — otherwise the whole verification story would be vacuous.
struct BrokenToy(ToyArch);

impl Arch for BrokenToy {
    fn name(&self) -> &'static str {
        "broken-toy"
    }
    fn reg_file(&self) -> &RegFile {
        self.0.reg_file()
    }
    fn mem_model(&self) -> &MemModel {
        self.0.mem_model()
    }
    fn decode(&self, i: &CodeImage, a: u64) -> Option<Insn> {
        self.0.decode(i, a)
    }
    fn discover_functions(&self, i: &CodeImage) -> Vec<FunctionInfo> {
        self.0.discover_functions(i)
    }
    fn lift_function(&self, i: &CodeImage, f: &FunctionInfo) -> Result<Function, LiftError> {
        let mut ir = self.0.lift_function(i, f)?;
        for b in &mut ir.blocks {
            for inst in &mut b.insts {
                if let Inst::Bin { op, .. } = inst {
                    if *op == BinOp::Add {
                        *op = BinOp::Sub;
                    }
                }
            }
        }
        Ok(ir)
    }
    fn step(&self, i: &CodeImage, s: &mut GuestState) -> StepResult {
        self.0.step(i, s)
    }
}

#[test]
fn broken_lifter_is_detected() {
    let arch = BrokenToy(ToyArch::new());
    let img = load_asm("li r1, 7\n add r3, r1, r2\n halt\n");
    let funcs = arch.discover_functions(&img);
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 20,
            ..Default::default()
        },
    );
    let f = &rep.functions[0];
    assert_eq!(f.status, FnStatus::Failed);
    // Cases with r2 == 0 (edge values are common) cannot tell add from sub.
    assert!(f.ir_mismatches >= 10, "{f:#?}");
    assert_eq!(
        f.c_mismatches, f.ir_mismatches,
        "C layer must see the same bug"
    );
    let m = f.first_mismatch.as_ref().unwrap();
    assert_eq!(m.layer, Layer::Ir);
    assert_eq!(m.reg_diffs.len(), 1);
    assert_eq!(m.reg_diffs[0].reg, "r3");
}
