// SPDX-License-Identifier: GPL-3.0-or-later
//! The instruction clock `clk` and the loop exits of lifted code (D83).
//!
//! * `clk` counts completed oracle steps; the lifter adds the same counts
//!   (the ordinary differential tests compare it on all layers, because it
//!   is part of the register file). Here: known values by hand.
//! * With `clk >= clk_limit` lifted code leaves loops at a back edge (or a
//!   dynamic jump). Property: whatever the IR does, its final state equals
//!   the oracle after exactly `clk_after - clk_before` steps (plus the
//!   trapping step for a trap) — an exit is just a prefix of the oracle run.

use pc_port_arch_mips::fuzz::{self, image_from_ops, Kind};
use pc_port_arch_mips::isa::{Alu3, AluImm, Br2, Op, Shift};
use pc_port_arch_mips::lift::{lift_mutated, Mutation};
use pc_port_arch_mips::{MipsArch, CLK, CLK_LIMIT, PC, TRAP_OV, TRAP_SYSCALL};
use pc_port_core::{Arch, CodeImage, FunctionInfo, SplitMix64, StepResult};
use pc_port_difftest::{random_state, run, run_oracle, DiffConfig, FnStatus};
use pc_port_ir::{eval_function, validate, GuestState, Outcome};

const BASE: u32 = 0x0010_0000;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const A0: u8 = 4;
const V0: u8 = 2;
const T0: u8 = 8;
const T1: u8 = 9;

fn addiu(rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs,
        imm: imm as u16,
    }
}

/// `t1 = a0 + 1; t0 = 0; loop: t0++; bne t0, t1, loop; (slot) v0 += t0; jr ra; nop`
fn counting_loop() -> [Op; 8] {
    [
        addiu(T1, A0, 1),
        addiu(T0, 0, 0),
        NOP,
        addiu(T0, T0, 1), // 3: loop
        Op::Br2 {
            op: Br2::Bne,
            rs: T0,
            rt: T1,
            off: -2,
        },
        Op::Alu3 {
            op: Alu3::Daddu,
            rd: V0,
            rs: V0,
            rt: T0,
        },
        Op::Jr { rs: 31 },
        NOP,
    ]
}

fn start(entry: u32, regs: &[(u8, u64)]) -> GuestState {
    let arch = MipsArch::new();
    let mut st = random_state(&arch, entry as u64, &mut SplitMix64::new(5));
    for &(r, v) in regs {
        st.regs[r as usize] = v;
    }
    st.regs[CLK.0 as usize] = 1000;
    st
}

/// Oracle and IR from `init`; asserts equal outcome and state; returns them.
fn both(
    img: &CodeImage,
    f: &FunctionInfo,
    init: &GuestState,
    m: Mutation,
) -> (Outcome, GuestState, GuestState) {
    let arch = MipsArch::new();
    let ir = lift_mutated(img, f, m).unwrap();
    validate(&ir, arch.reg_file()).unwrap();
    let mut exp = init.clone();
    let out = run_oracle(&arch, img, f, &mut exp, 100_000);
    let mut act = init.clone();
    let ir_out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut act, 100_000);
    assert_eq!(out, ir_out);
    (out, exp, act)
}

#[test]
fn clock_counts_a_loop_by_hand() {
    let img = image_from_ops(BASE, &counting_loop(), &[]);
    let f = &MipsArch::new().discover_functions(&img)[0];
    // a0 = 9 → 10 iterations: 3 + 10 × (addiu, bne, slot) + jr + slot = 35.
    let init = start(BASE, &[(A0, 9), (V0, 0), (31, 0x4000)]);
    let (out, exp, act) = both(&img, f, &init, Mutation::None);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(exp.reg(CLK), 1035);
    assert_eq!(act, exp);
    // The off-by-one mutant is caught by the same comparison.
    let (_, exp, act) = both(&img, f, &init, Mutation::ClkOffByOne);
    assert_ne!(act.reg(CLK), exp.reg(CLK));
}

#[test]
fn clock_excludes_the_trapping_step() {
    // 0: addiu t0, zero, 1; 1: lui t1, 0x7fff; 2: ori t1, t1, 0xffff;
    // 3: add t1, t1, t0 → overflow trap: 3 completed steps.
    let ops = [
        addiu(T0, 0, 1),
        Op::Lui {
            rt: T1,
            imm: 0x7fff,
        },
        Op::AluImm {
            op: AluImm::Ori,
            rt: T1,
            rs: T1,
            imm: 0xffff,
        },
        Op::Alu3 {
            op: Alu3::Add,
            rd: T1,
            rs: T1,
            rt: T0,
        },
        Op::Jr { rs: 31 },
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let f = &MipsArch::new().discover_functions(&img)[0];
    let (out, exp, act) = both(&img, f, &start(BASE, &[]), Mutation::None);
    assert_eq!(out, Outcome::Trap(TRAP_OV));
    assert_eq!(exp.reg(CLK), 1003);
    assert_eq!(act, exp);

    // A SYSCALL in the delay slot of a taken branch: the branch counts.
    let ops = [
        addiu(T0, 0, 1),
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: 2,
        },
        Op::Syscall { code: 0 },
        NOP,
        Op::Jr { rs: 31 },
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let f = &MipsArch::new().discover_functions(&img)[0];
    let (out, exp, act) = both(&img, f, &start(BASE, &[]), Mutation::None);
    assert_eq!(out, Outcome::Trap(TRAP_SYSCALL));
    assert_eq!(exp.reg(CLK), 1002);
    assert_eq!(act, exp);
}

#[test]
fn due_clock_leaves_the_loop_at_its_header() {
    let img = image_from_ops(BASE, &counting_loop(), &[]);
    let arch = MipsArch::new();
    let f = &arch.discover_functions(&img)[0];
    let ir = lift_mutated(&img, f, Mutation::None).unwrap();
    // Limit reached after the 2nd iteration's slot (3 + 2 × 3 = 9 steps).
    let mut st = start(BASE, &[(A0, 9), (V0, 0), (31, 0x4000)]);
    st.regs[CLK_LIMIT.0 as usize] = 1009;
    let out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut st, 1000);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.reg(PC), (BASE + 12) as u64, "exit at the loop header");
    assert_eq!(st.reg(CLK), 1009);
    assert_eq!(st.regs[V0 as usize], 3, "v0 = 1 + 2");
    // Without the check the loop runs to the end.
    let ir = lift_mutated(&img, f, Mutation::NoLoopCheck).unwrap();
    let mut st2 = start(BASE, &[(A0, 9), (V0, 0), (31, 0x4000)]);
    st2.regs[CLK_LIMIT.0 as usize] = 1009;
    eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut st2, 1000);
    assert_eq!(st2.reg(PC), 0x4000);
}

/// Steps the oracle exactly `n` times from `init` (all must continue).
fn oracle_prefix(img: &CodeImage, init: &GuestState, n: u64) -> Option<GuestState> {
    let arch = MipsArch::new();
    let mut st = init.clone();
    for _ in 0..n {
        if arch.step(img, &mut st) != StepResult::Continue {
            return None;
        }
    }
    Some(st)
}

/// Random non-branch instruction.
fn straight(rng: &mut SplitMix64, kinds: &[Kind]) -> Op {
    loop {
        let k = kinds[rng.below(kinds.len() as u64) as usize];
        if !k.is_branch() {
            return k.build(rng, 0, 0);
        }
    }
}

/// A random program with a counted loop (t9) and sometimes a nested one
/// (t8) around random straight-line code (`fuzz` only branches forward).
fn loop_program(rng: &mut SplitMix64) -> CodeImage {
    let kinds = fuzz::all_kinds();
    let mut ops = Vec::new();
    for _ in 0..rng.below(4) {
        ops.push(straight(rng, &kinds));
    }
    ops.push(addiu(25, 0, 1 + rng.below(5) as i16));
    let outer = ops.len();
    for _ in 0..rng.below(5) {
        ops.push(straight(rng, &kinds));
    }
    if rng.below(2) == 0 {
        ops.push(addiu(24, 0, 1 + rng.below(4) as i16));
        let inner = ops.len();
        for _ in 0..rng.below(3) {
            ops.push(straight(rng, &kinds));
        }
        ops.push(addiu(24, 24, -1));
        let off = inner as i16 - ops.len() as i16 - 1;
        ops.push(Op::Br2 {
            op: Br2::Bne,
            rs: 24,
            rt: 0,
            off,
        });
        ops.push(straight(rng, &kinds));
    }
    ops.push(addiu(25, 25, -1));
    let off = outer as i16 - ops.len() as i16 - 1;
    ops.push(Op::Br2 {
        op: Br2::Bne,
        rs: 25,
        rt: 0,
        off,
    });
    ops.push(straight(rng, &kinds));
    for _ in 0..rng.below(3) {
        ops.push(straight(rng, &kinds));
    }
    ops.push(Op::Jr { rs: 31 });
    ops.push(NOP);
    image_from_ops(BASE, &ops, &[])
}

#[test]
fn loop_programs_all_layers() {
    // Back edges + their clock checks (never due here: clk_limit = MAX)
    // through oracle, IR and compiled C.
    let arch = MipsArch::new();
    let mut verified = 0;
    for seed in 0..40u64 {
        let img = loop_program(&mut SplitMix64::new(1000 + seed));
        let funcs = arch.discover_functions(&img);
        let rep = run(
            &arch,
            &img,
            &funcs,
            &DiffConfig {
                cases: 30,
                seed,
                max_steps: 20_000,
                ..Default::default()
            },
        );
        for f in &rep.functions {
            assert_ne!(f.status, FnStatus::Failed, "seed {seed}: {f:#?}");
            verified += (f.status == FnStatus::Verified) as usize;
        }
    }
    assert!(verified >= 30, "only {verified} verified");
}

#[test]
fn any_ir_run_is_an_oracle_prefix_on_random_programs() {
    let arch = MipsArch::new();
    let (mut cases, mut early) = (0, 0);
    for seed in 0..240u64 {
        let mut rng = SplitMix64::new(seed);
        let img = if seed % 2 == 0 {
            fuzz::random_image(&mut rng, 24)
        } else {
            loop_program(&mut rng)
        };
        for f in arch.discover_functions(&img) {
            let Ok(ir) = lift_mutated(&img, &f, Mutation::None) else {
                continue;
            };
            for _ in 0..6 {
                let mut init = random_state(&arch, f.entry, &mut rng);
                let clk = rng.next_u64() >> 1;
                init.regs[CLK.0 as usize] = clk;
                init.regs[CLK_LIMIT.0 as usize] = clk + rng.below(40);
                let mut act = init.clone();
                let out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut act, 20_000);
                if out == Outcome::Limit {
                    continue;
                }
                cases += 1;
                let n = act.reg(CLK) - clk;
                let exp = oracle_prefix(&img, &init, n)
                    .unwrap_or_else(|| panic!("seed {seed}: oracle stopped before {n} steps"));
                if let Outcome::Trap(c) = out {
                    let mut t = exp.clone();
                    assert_eq!(arch.step(&img, &mut t), StepResult::Trap(c), "seed {seed}");
                }
                assert_eq!(act, exp, "seed {seed} entry {:#x}", f.entry);
                if out == Outcome::Exit && f.contains(act.reg(PC)) {
                    early += 1;
                }
            }
        }
    }
    assert!(cases > 500, "only {cases} cases");
    assert!(early > 20, "only {early} early loop exits");
}

#[test]
fn loop_check_mutant_is_seen_by_the_prefix_property() {
    // NoLoopCheck still gives oracle-equal states (it only runs longer), so
    // the property above cannot catch it; the exit count can.
    let arch = MipsArch::new();
    let img = image_from_ops(BASE, &counting_loop(), &[]);
    let f = &arch.discover_functions(&img)[0];
    let mut init = start(BASE, &[(A0, 50), (31, 0x4000)]);
    init.regs[CLK_LIMIT.0 as usize] = 1000;
    for (m, inside) in [(Mutation::None, true), (Mutation::NoLoopCheck, false)] {
        let ir = lift_mutated(&img, f, m).unwrap();
        let mut st = init.clone();
        eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut st, 10_000);
        assert_eq!(f.contains(st.reg(PC)), inside, "{m:?}");
    }
}

/// Lifted code leaves ERET to the interpreter (D102): it exits at the ERET
/// with the state the oracle has just before it, then the oracle's ERET
/// jumps through ErrorEPC.
#[test]
fn eret_exits_lifted_code_before_the_instruction() {
    use pc_port_arch_mips::{cop0, COP0_STATUS};
    let ops = [
        Op::AluImm {
            op: AluImm::Addiu,
            rt: 2,
            rs: 0,
            imm: 7,
        },
        Op::Eret,
        Op::Jr { rs: 31 },
        Op::Shift {
            op: Shift::Sll,
            rd: 0,
            rt: 0,
            sa: 0,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let arch = MipsArch::new();
    let f = &arch.discover_functions(&img)[0];
    let ir = lift_mutated(&img, f, Mutation::None).unwrap();
    let mut st = start(BASE, &[]);
    st.regs[cop0(COP0_STATUS).0 as usize] = 4;
    st.regs[cop0(30).0 as usize] = 0x0040_0000;
    st.regs[CLK_LIMIT.0 as usize] = u64::MAX;
    let out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut st, 1000);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.reg(PC), (BASE + 4) as u64, "exit at the ERET");
    assert_eq!(st.regs[2], 7);
    assert_eq!(st.regs[cop0(COP0_STATUS).0 as usize], 4, "ERL still set");
    assert_eq!(arch.step(&img, &mut st), StepResult::Continue);
    assert_eq!(st.reg(PC), 0x0040_0000);
}

/// MFC0 Count reads `clk + 1` in the middle of a block, in the oracle and in
/// lifted code alike (D106): three ALU steps, then two reads.
#[test]
fn count_reads_the_exact_clock_inside_a_block() {
    let addiu = |rt: u8, imm: u16| Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: 0,
        imm,
    };
    let ops = [
        addiu(8, 1),
        addiu(9, 2),
        addiu(10, 3),
        Op::Mfc0 { rt: 2, rd: 9 },
        Op::Mfc0 { rt: 3, rd: 9 },
        Op::Jr { rs: 31 },
        Op::Shift {
            op: Shift::Sll,
            rd: 0,
            rt: 0,
            sa: 0,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let f = &MipsArch::new().discover_functions(&img)[0];
    let mut init = start(BASE, &[(31, 0x4000)]);
    init.regs[CLK.0 as usize] = 0xFFFF_FFF0; // low word wraps past 2^32 - 1 → negative
    let (out, exp, act) = both(&img, f, &init, Mutation::None);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(act, exp);
    assert_eq!(
        exp.regs[2], 0xFFFF_FFFF_FFFF_FFF4,
        "clk + 3 done + 1, sign-extended"
    );
    assert_eq!(exp.regs[3], 0xFFFF_FFFF_FFFF_FFF5);
}
