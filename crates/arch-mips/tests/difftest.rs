// SPDX-License-Identifier: GPL-3.0-or-later
//! Differential tests of the MIPS lifter: reference interpreter == IR
//! evaluator == compiled C, on random programs, per-opcode functions and
//! hand-written delay-slot edge cases.

use pc_port_arch_mips::fuzz::{self, all_kinds, image_from_ops, image_from_words, Kind};
use pc_port_arch_mips::isa::{
    encode, vu_op, Alu3, AluImm, Bc1, Br1, Br2, Mem, Op, Shift, VuArith, VuSrc, VU_DEST_XYZ,
};
use pc_port_arch_mips::lift::{lift_mutated, Mutation};
use pc_port_arch_mips::mmi::Pmmi;
use pc_port_arch_mips::{MipsArch, DS, NPC, PC, RA, TRAP_ADEL, TRAP_OV};
use pc_port_core::{Arch, CodeImage, FunctionInfo, Insn, LiftError, SplitMix64, StepResult};
use pc_port_difftest::{
    random_state, resume_inside, run, run_oracle, DiffConfig, DiffReport, FnStatus,
};
use pc_port_ir::{eval_function, validate, Function, GuestState, MemModel, Outcome, RegFile};

const BASE: u32 = 0x0010_0000;

const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const JR_RA: Op = Op::Jr { rs: 31 };
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T9: u8 = 25;
const ZERO: u8 = 0;
const RA_N: u8 = 31;

fn addiu(rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs,
        imm: imm as u16,
    }
}

/// Random programs can loop forever (e.g. `jr ra` back to a link address);
/// the difftest skips such cases. A function whose cases were *all* skipped
/// is `Unchecked`; tolerated in fuzz runs, but must stay rare.
fn all_skipped(f: &pc_port_difftest::FunctionReport) -> bool {
    f.status == FnStatus::Unchecked && f.cases_run == 0 && f.error.is_none()
}

fn assert_fuzz_report(rep: &DiffReport, expected: FnStatus, what: &str) -> (usize, usize) {
    assert!(
        rep.c_error.is_none(),
        "C toolchain error: {:?}",
        rep.c_error
    );
    let mut ok = 0;
    for f in &rep.functions {
        if all_skipped(f) {
            continue;
        }
        assert_eq!(f.status, expected, "{what}: {f:#?}");
        ok += 1;
    }
    (ok, rep.functions.len())
}

fn assert_all_verified(rep: &DiffReport) {
    assert!(
        rep.c_error.is_none(),
        "C toolchain error: {:?}",
        rep.c_error
    );
    for f in &rep.functions {
        assert_eq!(
            f.status,
            FnStatus::Verified,
            "function {:#x} not verified: {f:#?}",
            f.entry
        );
    }
}

fn verify(img: &CodeImage, cases: usize) -> DiffReport {
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(img);
    assert!(!funcs.is_empty());
    let rep = run(
        &arch,
        img,
        &funcs,
        &DiffConfig {
            cases,
            max_steps: 20_000,
            ..Default::default()
        },
    );
    assert_all_verified(&rep);
    rep
}

/// Runs oracle and IR evaluator from `st` (pc = function entry) and asserts
/// identical outcome and state. Returns the final state and outcome.
fn oracle_vs_ir(img: &CodeImage, init: &GuestState) -> (Outcome, GuestState) {
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(img);
    let f = &funcs[0];
    let ir = arch.lift_function(img, f).unwrap();
    validate(&ir, arch.reg_file()).unwrap();
    let mut exp = init.clone();
    let out = run_oracle(&arch, img, f, &mut exp, 100_000);
    let mut act = init.clone();
    let ir_out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut act, 100_000);
    let ir_out = resume_inside(&arch, img, f, ir_out, &mut act, 100_000);
    assert_eq!(out, ir_out);
    assert_eq!(exp, act, "IR state differs from the oracle");
    (out, exp)
}

fn state(entry: u32, regs: &[(u8, u64)]) -> GuestState {
    let arch = MipsArch::new();
    let mut rng = SplitMix64::new(77);
    let mut st = random_state(&arch, entry as u64, &mut rng);
    for &(r, v) in regs {
        st.regs[r as usize] = v;
    }
    st
}

fn pc_npc_ds(st: &GuestState) -> (u64, u64, u64) {
    (st.reg(PC), st.reg(NPC), st.reg(DS))
}

// ---------------------------------------------------------------- fuzzing

#[test]
fn fuzz_ir_layer_many_programs() {
    let arch = MipsArch::new();
    let mut total = 0;
    let mut functions = 0;
    let mut checked = 0;
    for seed in 0..320u64 {
        let mut rng = SplitMix64::new(seed);
        let img = fuzz::random_image(&mut rng, 4 + (seed % 40) as usize);
        let funcs = arch.discover_functions(&img);
        let rep = run(
            &arch,
            &img,
            &funcs,
            &DiffConfig {
                cases: 25,
                seed,
                max_steps: 20_000,
                check_c: false,
                ..Default::default()
            },
        );
        let (ok, n) = assert_fuzz_report(&rep, FnStatus::IrOnly, &format!("seed {seed}"));
        checked += ok;
        functions += n;
        total += rep.functions.iter().map(|f| f.cases_run).sum::<usize>();
    }
    assert!(checked >= 300, "too few checked functions: {checked}");
    assert!(
        checked * 100 >= functions * 97,
        "too many fully skipped functions: {checked}/{functions}"
    );
    assert!(total > 7000, "too few cases ran: {total}");
}

#[test]
fn fuzz_c_layer_batched() {
    let arch = MipsArch::new();
    let (mut checked, mut functions) = (0, 0);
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
                max_steps: 20_000,
                ..Default::default()
            },
        );
        let (ok, n) = assert_fuzz_report(&rep, FnStatus::Verified, &format!("seed {seed}"));
        checked += ok;
        functions += n;
    }
    assert!(checked >= 160, "too few verified functions: {checked}");
    assert!(
        checked * 100 >= functions * 97,
        "too many fully skipped functions: {checked}/{functions}"
    );
}

/// Every mnemonic in its own tiny function, 200 random states, all 3 layers.
#[test]
fn every_opcode_all_layers() {
    let kinds = all_kinds();
    assert_eq!(kinds.len(), 386);
    let mut rng = SplitMix64::new(4242);
    let arch = MipsArch::new();
    // Chunks keep the memory of the stored cases bounded (all cases of one
    // run are held at once).
    for chunk in kinds.chunks(70) {
        let mut words = Vec::new();
        let mut entries = Vec::new();
        let mut names = Vec::new();
        for kind in chunk {
            let at = BASE + 4 * words.len() as u32;
            entries.push(at);
            names.push((at as u64, kind.mnemonic()));
            // [op, addiu v0 (slot), addiu v0, jr t1, nop]; branches target the jr
            // (off 2). Not `jr ra`: after `bltzal` it would loop back forever.
            let jump_index = match kind {
                Kind::J => ((at + 12) >> 2) & 0x03FF_FFFF,
                _ => 0x0080_0000, // far away: 0x02000000
            };
            let mut op = kind.build(&mut rng, 2, jump_index);
            if let Op::Jr { rs } | Op::Jalr { rs, .. } = &mut op {
                *rs = A0;
            }
            for o in [
                op,
                addiu(V0, V0, 1),
                addiu(V0, V0, 2),
                Op::Jr { rs: T1 },
                NOP,
            ] {
                words.push(encode(&o));
            }
        }
        let img = image_from_words(BASE, &words, &entries[1..]);
        let funcs = arch.discover_functions(&img);
        assert_eq!(funcs.len(), chunk.len());
        let rep = run(
            &arch,
            &img,
            &funcs,
            &DiffConfig {
                cases: 200,
                seed: 7,
                ..Default::default()
            },
        );
        assert!(
            rep.c_error.is_none(),
            "C toolchain error: {:?}",
            rep.c_error
        );
        for f in &rep.functions {
            let name = &names.iter().find(|(a, _)| *a == f.entry).unwrap().1;
            assert_eq!(f.status, FnStatus::Verified, "{name}: {f:#?}");
            assert_eq!(f.cases_run, 200, "{name}");
        }
    }
}

/// Hard-wired registers on all layers: r0 (and its upper half) and vf0 =
/// (0, 0, 0, 1.0) as sources and destinations. Random states hold garbage in
/// the storage of r0h/vf0, so reading the storage instead of the constant is
/// caught (the per-kind test above picks register 0 too rarely).
#[test]
fn hard_wired_registers_all_layers() {
    let mem = |op, rt, base| Op::Mem {
        op,
        rt,
        base,
        imm: 0x10,
    };
    let cases = [
        Op::Qmfc2 {
            rt: T0,
            fd: 0,
            il: false,
        },
        Op::Qmtc2 {
            rt: 0,
            fd: 2,
            il: false,
        },
        Op::Qmtc2 {
            rt: T0,
            fd: 0,
            il: true,
        },
        mem(Mem::Sqc2, 0, A0),
        mem(Mem::Lqc2, 0, A0),
        mem(Mem::Sq, 0, A0),
        Op::Mtc1 { rt: 0, fs: 3 },
        Op::Mtc0 { rt: 0, rd: 12 },
        // vf0 as fs, ft and fd of VU ops (writes to vf0 are ignored).
        vu_op(VuArith::Add, VuSrc::Vec, false, 0xF, 1, 0, 2),
        vu_op(VuArith::Add, VuSrc::Vec, false, 0xF, 1, 2, 0),
        vu_op(VuArith::Mul, VuSrc::Vec, false, 0xF, 0, 1, 2),
        vu_op(VuArith::Sub, VuSrc::Bc(3), false, 0xF, 1, 2, 0),
        vu_op(VuArith::Mul, VuSrc::Bc(3), false, 0xF, 1, 0, 0),
        vu_op(VuArith::Madd, VuSrc::Vec, false, 0xF, 0, 0, 0),
        vu_op(VuArith::Madd, VuSrc::I, true, 0xF, 0, 0, 0),
        vu_op(VuArith::Msub, VuSrc::Q, false, 0xA, 0, 0, 0),
        vu_op(VuArith::Op, VuSrc::Vec, true, VU_DEST_XYZ, 0, 0, 1),
        vu_op(VuArith::Op, VuSrc::Vec, true, VU_DEST_XYZ, 0, 1, 0),
        vu_op(VuArith::Op, VuSrc::Vec, false, VU_DEST_XYZ, 0, 1, 2),
        vu_op(VuArith::Op, VuSrc::Vec, false, VU_DEST_XYZ, 3, 0, 0),
        // vf0 in the VU0 part-2 ops (D54).
        pc_port_arch_mips::isa::vu_un(pc_port_arch_mips::isa::VuUnary::Move, 0xF, 0, 1),
        pc_port_arch_mips::isa::vu_un(pc_port_arch_mips::isa::VuUnary::Abs, 0xF, 1, 0),
        Op::VuMfir {
            dest: 0xF,
            ft: 0,
            is: 1,
        },
        Op::VuMtir {
            it: 1,
            fs: 0,
            fsf: 3,
        },
        Op::VuClip { fs: 0, ft: 0 },
        pc_port_arch_mips::isa::vu_div(pc_port_arch_mips::isa::VuDiv::Div, 0, 3, 0, 3),
        // vi0 as source and destination of every vi consumer/producer.
        pc_port_arch_mips::isa::vu_ialu(pc_port_arch_mips::isa::VuIalu::Add, 1, 0, 0),
        pc_port_arch_mips::isa::vu_ialu(pc_port_arch_mips::isa::VuIalu::Add, 0, 1, 2),
        Op::VuIaddi {
            it: 0,
            is: 0,
            imm: 5,
        },
        Op::VuMfir {
            dest: 0xF,
            ft: 2,
            is: 0,
        },
        Op::VuMtir {
            it: 0,
            fs: 1,
            fsf: 0,
        },
        Op::Cfc2 {
            rt: T0,
            rd: 0,
            il: false,
        },
        Op::Ctc2 {
            rt: T0,
            rd: 0,
            il: false,
        },
        Op::Cfc2 {
            rt: 0,
            rd: 16,
            il: false,
        },
        // MMI (D65): r0 (both halves) as source and destination.
        Op::Mmi {
            op: Pmmi::Paddw,
            rd: T0,
            rs: 0,
            rt: A0,
        },
        Op::Mmi {
            op: Pmmi::Psubsb,
            rd: T0,
            rs: A0,
            rt: 0,
        },
        Op::Mmi {
            op: Pmmi::Pnor,
            rd: T0,
            rs: 0,
            rt: 0,
        },
        Op::Mmi {
            op: Pmmi::Pcgtb,
            rd: T0,
            rs: 0,
            rt: A0,
        },
        Op::Mmi {
            op: Pmmi::Psubuh,
            rd: 0,
            rs: A0,
            rt: A1,
        },
        Op::Plzcw { rd: T0, rs: 0 },
        Op::Plzcw { rd: 0, rs: A0 },
    ];
    let mut words = Vec::new();
    let mut entries = Vec::new();
    for op in cases {
        entries.push(BASE + 4 * words.len() as u32);
        for o in [op, NOP, Op::Jr { rs: T1 }, NOP] {
            words.push(encode(&o));
        }
    }
    let img = image_from_words(BASE, &words, &entries[1..]);
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), cases.len());
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 100,
            seed: 11,
            ..Default::default()
        },
    );
    assert!(rep.c_error.is_none(), "{:?}", rep.c_error);
    for f in &rep.functions {
        assert_eq!(f.status, FnStatus::Verified, "{f:#?}");
    }
}

// ---------------------------------------------------------- hand-written

#[test]
fn counting_loop_bne_backward_with_delay_slot() {
    // 0: andi  t1, a0, 0x3f
    // 1: addiu t1, t1, 1          n = 1..64
    // 2: addiu t0, zero, 0
    // 3: loop: addiu t0, t0, 1
    // 4: bne   t0, t1, loop       off = 3 - 5 = -2
    // 5:   daddu v0, v0, t0       (slot, every iteration)
    // 6: jr ra
    // 7:   nop
    let ops = [
        Op::AluImm {
            op: AluImm::Andi,
            rt: T1,
            rs: A0,
            imm: 0x3f,
        },
        addiu(T1, T1, 1),
        addiu(T0, 0, 0),
        addiu(T0, T0, 1),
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
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let rep = verify(&img, 200);
    assert_eq!(rep.functions[0].cases_skipped, 0);
    // n = 10: v0 += 1 + ... + 10.
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 9), (V0, 100), (31, 0x4000)]));
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.regs[V0 as usize], 155);
    assert_eq!(pc_npc_ds(&st), (0x4000, 0x4004, 0));
}

#[test]
fn beql_nullifies_slot_when_not_taken() {
    // 0: beql a0, a1, +2 (→ 3)
    // 1:   addiu v0, v0, 1 (slot: only when taken)
    // 2: addiu v1, zero, 7
    // 3: jr ra
    // 4:   nop
    let ops = [
        Op::Br2 {
            op: Br2::Beql,
            rs: A0,
            rt: A1,
            off: 2,
        },
        addiu(V0, V0, 1),
        addiu(V1, 0, 7),
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 200);
    let (_, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 1), (A1, 2), (V0, 10), (V1, 0)]));
    assert_eq!((st.regs[V0 as usize], st.regs[V1 as usize]), (10, 7));
    let (_, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 2), (A1, 2), (V0, 10), (V1, 0)]));
    assert_eq!((st.regs[V0 as usize], st.regs[V1 as usize]), (11, 0));
}

/// The ps2autotests pattern (`cpu/ee/branchdelay`, `cpu/ee_fpu/branchdelay`):
/// four branches in a row, each in the previous one's delay slot, targets
/// T1..T4 that set v0 = 1..4 and jump to the end. Returns the image; `br(k,
/// off)` builds branch k (0..4) with offset `off`.
fn chain_image(br: impl Fn(usize, i16) -> Op) -> CodeImage {
    // 0..3: B1..B4 (→ 5, 8, 11, 14), 4: nop, 5/8/11/14: v0 = 1..4; then
    // `beq zero, zero` to 17 with a nop slot; 17: v1 = v0; 18: jr t9; 19: nop.
    let skip = |from: usize| Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off: 17 - (from as i16 + 1),
    };
    let mut ops = vec![NOP; 20];
    for k in 0..4 {
        let t = 5 + 3 * k as i16;
        ops[k] = br(k, t - (k as i16 + 1));
        ops[5 + 3 * k] = addiu(V0, ZERO, k as i16 + 1);
        ops[6 + 3 * k] = skip(6 + 3 * k);
    }
    ops[17] = Op::Alu3 {
        op: Alu3::Addu,
        rd: V1,
        rs: V0,
        rt: ZERO,
    };
    ops[18] = Op::Jr { rs: T9 };
    image_from_ops(BASE, &ops, &[])
}

/// D94: branches in delay slots follow the classic pc/npc rules (real-PS2
/// values from ps2autotests), with the BC1 quirk; all three layers agree.
#[test]
fn branch_in_delay_slot_classic_rules_all_layers() {
    let beq = |_: usize, off: i16| Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off,
    };
    let bc1 = |op: Bc1| move |_: usize, off: i16| Op::Bc1 { op, off };
    let fcr_c = pc_port_arch_mips::FCR31_C as u64;
    let run = |img: &CodeImage, fcr: u64| {
        let mut init = state(BASE, &[(V0, 0x77), (T9, 0x0200_0000)]);
        init.regs[pc_port_arch_mips::FCR31.0 as usize] = fcr;
        let (out, st) = oracle_vs_ir(img, &init);
        assert_eq!(out, Outcome::Exit);
        st.regs[V1 as usize]
    };
    // Real PS2: beq chain → target 2, bc1tl chain → 2, bc1t chain → 4.
    let img = chain_image(beq);
    verify(&img, 60);
    assert_eq!(run(&img, 0), 2);
    let img = chain_image(bc1(Bc1::Tl));
    verify(&img, 60);
    assert_eq!(run(&img, fcr_c), 2);
    let img = chain_image(bc1(Bc1::T));
    verify(&img, 60);
    assert_eq!(run(&img, fcr_c), 4);
    // Hand-computed (classic rules, not measured): a not-taken branch in the
    // slot runs T1 as its slot and continues there → 1.
    let img = chain_image(|k, off| {
        if k == 1 {
            Op::Br2 {
                op: Br2::Bne,
                rs: ZERO,
                rt: ZERO,
                off,
            }
        } else {
            beq(k, off)
        }
    });
    verify(&img, 60);
    assert_eq!(run(&img, 0), 1);
    // A not-taken *likely* branch in the slot skips T1 (v0 = 1) and runs on
    // at T1 + 4 = the jump to the end → v0 keeps 0x77.
    let img = chain_image(|k, off| {
        if k == 1 {
            Op::Br2 {
                op: Br2::Bnel,
                rs: ZERO,
                rt: ZERO,
                off,
            }
        } else {
            beq(k, off)
        }
    });
    verify(&img, 60);
    assert_eq!(run(&img, 0), 0x77);
    // BC1T with a beq in its slot: the bc1t is ignored, the beq chain from
    // B2 on gives T2's slot then T3 → 3 (our generalisation of the quirk).
    let img = chain_image(|k, off| {
        if k == 0 {
            bc1(Bc1::T)(k, off)
        } else {
            beq(k, off)
        }
    });
    verify(&img, 60);
    assert_eq!(run(&img, fcr_c), 3);
}

/// D94: a call with a jump in its slot links first, then the jump's target
/// is the next pc after one instruction at the call target (outside here).
#[test]
fn jal_with_jump_in_slot_exits_with_classic_state() {
    let ops = [
        Op::J {
            link: true,
            index: 0x0080_0000,
        },
        Op::J {
            link: false,
            index: 0x400,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 50);
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[]));
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.reg(RA), BASE as u64 + 8);
    // pc = jal target (the j's slot), npc = j target, ds = 1.
    assert_eq!(pc_npc_ds(&st), (0x0200_0000, 0x1000, 1));
}

/// D94: `jalr ra` whose target is inside the function with a `jr` in its
/// slot (found by the fuzzer): the instruction at the jalr target runs as
/// the jr's slot, then control goes to the jr target.
#[test]
fn jr_in_slot_of_jalr_into_the_function() {
    // 0: jalr ra, t0   (t0 = BASE + 12)
    // 1:   jr t9        (in the slot; its own slot = the instruction at 3)
    // 2: addiu v0, zero, 5   (never runs)
    // 3: addiu v1, zero, 9   (runs once, as jr's slot)
    // 4: jr ra / 5: nop
    let ops = [
        Op::Jalr { rd: RA_N, rs: T0 },
        Op::Jr { rs: T9 },
        addiu(V0, ZERO, 5),
        addiu(V1, ZERO, 9),
        Op::Jr { rs: RA_N },
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 60);
    let (out, st) = oracle_vs_ir(
        &img,
        &state(
            BASE,
            &[(T0, BASE as u64 + 12), (T9, 0x0300_0000), (V0, 1), (V1, 2)],
        ),
    );
    assert_eq!(out, Outcome::Exit);
    assert_eq!((st.regs[V0 as usize], st.regs[V1 as usize]), (1, 9));
    assert_eq!(st.regs[RA_N as usize], BASE as u64 + 8);
    assert_eq!(pc_npc_ds(&st), (0x0300_0000, 0x0300_0004, 0));
}

#[test]
fn overflow_trap_in_delay_slot() {
    // 0: bne a0, a1, +2 (→ 3)
    // 1:   add v0, a2, a3 (slot)
    // 2: nop
    // 3: jr ra
    // 4:   nop
    let ops = [
        Op::Br2 {
            op: Br2::Bne,
            rs: A0,
            rt: A1,
            off: 2,
        },
        Op::Alu3 {
            op: Alu3::Add,
            rd: V0,
            rs: A2,
            rt: A3,
        },
        NOP,
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 200);
    let slot = BASE as u64 + 4;
    for (a0, npc) in [(1, BASE as u64 + 12), (0, slot + 4)] {
        let (out, st) = oracle_vs_ir(
            &img,
            &state(
                BASE,
                &[(A0, a0), (A1, 0), (A2, 0x7fff_ffff), (A3, 1), (V0, 5)],
            ),
        );
        assert_eq!(out, Outcome::Trap(TRAP_OV));
        assert_eq!(pc_npc_ds(&st), (slot, npc, 1));
        assert_eq!(st.regs[V0 as usize], 5, "trapping add must not write");
    }
}

#[test]
fn misaligned_lw_in_slot_of_taken_branch() {
    // 0: beq zero, zero, +5 (→ 6, outside: exit)
    // 1:   lw v0, 1(a0)
    let ops = [
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: 5,
        },
        Op::Mem {
            op: Mem::Lw,
            rt: V0,
            base: A0,
            imm: 1,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 200);
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 0x100), (V0, 9)]));
    assert_eq!(out, Outcome::Trap(TRAP_ADEL));
    assert_eq!(pc_npc_ds(&st), (BASE as u64 + 4, BASE as u64 + 24, 1));
    assert_eq!(st.regs[V0 as usize], 9);
    // Aligned: the load happens and the function exits to the target.
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 0x103)]));
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (BASE as u64 + 24, BASE as u64 + 28, 0));
}

#[test]
fn jal_exits_with_link_and_slot() {
    let ops = [
        Op::J {
            link: true,
            index: 0x0080_0000,
        },
        addiu(V0, V0, 1),
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 100);
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[(V0, 41)]));
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (0x0200_0000, 0x0200_0004, 0));
    assert_eq!(st.reg(RA), BASE as u64 + 8);
    assert_eq!(st.regs[V0 as usize], 42);
}

#[test]
fn jr_exits_to_dynamic_target_and_dispatches_inside() {
    // 0: bne a1, zero, +2 (→ 3)
    // 1:   nop
    // 2: jr a0
    // 3:   addiu v0, v0, 1
    // 4: addiu v1, v1, 1
    // 5: jr ra
    // 6:   nop
    let ops = [
        Op::Br2 {
            op: Br2::Bne,
            rs: A1,
            rt: 0,
            off: 2,
        },
        NOP,
        Op::Jr { rs: A0 },
        addiu(V0, V0, 1),
        addiu(V1, V1, 1),
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    assert_eq!(
        MipsArch::new().discover_functions(&img)[0].insn_addrs.len(),
        7
    );
    verify(&img, 200);
    // Outside: exit (low 32 bits of a0, misaligned allowed).
    let (out, st) = oracle_vs_ir(
        &img,
        &state(BASE, &[(A1, 0), (A0, 0xffff_ffff_8000_0003), (V0, 1)]),
    );
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (0x8000_0003, 0x8000_0007, 0));
    assert_eq!(st.regs[V0 as usize], 2);
    // Inside the function: execution continues there.
    // (Targets 0..=2 would loop forever: a0 is unchanged.)
    for target in 3..7u64 {
        let (out, _) = oracle_vs_ir(
            &img,
            &state(
                BASE,
                &[(A1, 0), (A0, BASE as u64 + 4 * target), (31, 0x2000)],
            ),
        );
        assert_eq!(out, Outcome::Exit);
    }
    let (out, st) = oracle_vs_ir(
        &img,
        &state(
            BASE,
            &[(A1, 0), (A0, BASE as u64 + 16), (V1, 0), (31, 0x2000)],
        ),
    );
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.regs[V1 as usize], 1);
    assert_eq!(pc_npc_ds(&st), (0x2000, 0x2004, 0));
}

/// D111: a dynamic jump dispatches only to block starts; a target inside the
/// function that is not one exits with the exact oracle state there (and the
/// differential harness finishes the run in the oracle).
#[test]
fn jr_to_a_non_block_start_inside_exits_there() {
    // 0: bne a1, zero, +3 (→ 4)
    // 1:   nop
    // 2: jr a0
    // 3:   nop
    // 4: addiu v0, v0, 1      block start (branch target, after the slot)
    // 5: addiu v1, v1, 1      not a block start
    // 6: jr ra
    // 7:   nop
    let ops = [
        Op::Br2 {
            op: Br2::Bne,
            rs: A1,
            rt: 0,
            off: 3,
        },
        NOP,
        Op::Jr { rs: A0 },
        NOP,
        addiu(V0, V0, 1),
        addiu(V1, V1, 1),
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let arch = MipsArch::new();
    let f = &arch.discover_functions(&img)[0];
    let ir = arch.lift_function(&img, f).unwrap();
    let run_ir = |target: u32| {
        let mut st = state(
            BASE,
            &[(A1, 0), (A0, target as u64), (V0, 0), (V1, 0), (31, 0x2000)],
        );
        let out = eval_function(&ir, arch.reg_file(), arch.mem_model(), &mut st, 1000);
        (out, st)
    };
    // Block start: continues inside, leaves through `jr ra`.
    let (out, st) = run_ir(BASE + 16);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (0x2000, 0x2004, 0));
    assert_eq!((st.regs[V0 as usize], st.regs[V1 as usize]), (1, 1));
    // Not a block start: exits right at the target, nothing of it executed.
    let (out, st) = run_ir(BASE + 20);
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (BASE as u64 + 20, BASE as u64 + 24, 0));
    assert_eq!((st.regs[V0 as usize], st.regs[V1 as usize]), (0, 0));
    // Both agree with the oracle once the harness finishes the run.
    verify(&img, 200);
    oracle_vs_ir(
        &img,
        &state(BASE, &[(A1, 0), (A0, BASE as u64 + 20), (31, 0x2000)]),
    );
}

#[test]
fn bltzal_links_and_recursive_jal_jumps() {
    // 0: bltzal a0, +2 (→ 3)   links unconditionally
    // 1:   addiu v0, v0, 1
    // 2: addiu v1, v1, 1
    // 3: bgezall a1, far       likely: slot only when taken
    // 4:   addiu v0, v0, 3
    // 5: jal 7                 a call into the function's own set = jump
    // 6:   nop
    // 7: addiu a2, a2, 5
    // 8: jr a3
    // 9:   nop
    let ops = [
        Op::Br1 {
            op: Br1::Bltzal,
            rs: A0,
            off: 2,
        },
        addiu(V0, V0, 1),
        addiu(V1, V1, 1),
        Op::Br1 {
            op: Br1::Bgezall,
            rs: A1,
            off: 1000,
        },
        addiu(V0, V0, 3),
        Op::J {
            link: true,
            index: (BASE + 28) >> 2,
        },
        NOP,
        addiu(A2, A2, 5),
        Op::Jr { rs: A3 },
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 200);
    let (out, st) = oracle_vs_ir(
        &img,
        &state(BASE, &[(A0, 1), (A1, u64::MAX), (A2, 0), (A3, 0x3000)]),
    );
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.reg(RA), BASE as u64 + 28);
    assert_eq!(st.regs[A2 as usize], 5);
    assert_eq!(pc_npc_ds(&st), (0x3000, 0x3004, 0));
}

#[test]
fn r0_writes_are_ignored() {
    let ops = [
        addiu(0, A0, 5),
        Op::Lui { rt: 0, imm: 0x1234 },
        Op::Alu3 {
            op: Alu3::Addu,
            rd: V0,
            rs: 0,
            rt: 0,
        },
        Op::Mem {
            op: Mem::Lb,
            rt: 0,
            base: A1,
            imm: 0,
        },
        Op::Mul {
            op: pc_port_arch_mips::isa::Mul::Mult,
            rd: 0,
            rs: A0,
            rt: A1,
        },
        Op::Jalr { rd: 0, rs: A2 },
        Op::Alu3 {
            op: Alu3::Or,
            rd: V1,
            rs: 0,
            rt: A3,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    verify(&img, 200);
    let (out, st) = oracle_vs_ir(
        &img,
        &state(BASE, &[(0, 0), (A0, 3), (A2, 0x5000), (A3, 0xab)]),
    );
    assert_eq!(out, Outcome::Exit);
    assert_eq!(st.regs[0], 0);
    assert_eq!(st.regs[V0 as usize], 0);
    assert_eq!(st.regs[V1 as usize], 0xab);
    assert_eq!(st.reg(PC), 0x5000);
}

#[test]
fn delay_slot_outside_the_function() {
    // A branch as the very last word of the segment: its slot cannot be
    // fetched, so the oracle leaves the function with ds = 1.
    let ops = [
        addiu(V0, V0, 1),
        Op::Br2 {
            op: Br2::Bne,
            rs: A0,
            rt: A1,
            off: 7,
        },
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let arch = MipsArch::new();
    assert_eq!(arch.discover_functions(&img)[0].insn_addrs.len(), 2);
    verify(&img, 100);
    let (out, st) = oracle_vs_ir(&img, &state(BASE, &[(A0, 1), (A1, 2)]));
    assert_eq!(out, Outcome::Exit);
    assert_eq!(pc_npc_ds(&st), (BASE as u64 + 8, BASE as u64 + 36, 1));
}

// ------------------------------------------------------------- mutations

/// MIPS with a deliberately broken lifter.
struct Mutant(MipsArch, Mutation);

impl Arch for Mutant {
    fn name(&self) -> &'static str {
        "mips-mutant"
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
        lift_mutated(i, f, self.1)
    }
    fn step(&self, i: &CodeImage, s: &mut GuestState) -> StepResult {
        self.0.step(i, s)
    }
    fn sanitize_state(&self, s: &mut GuestState) {
        self.0.sanitize_state(s)
    }
}

fn mutant_report(m: Mutation, img: &CodeImage, cases: usize) -> DiffReport {
    let arch = Mutant(MipsArch::new(), m);
    let funcs = arch.discover_functions(img);
    run(
        &arch,
        img,
        &funcs,
        &DiffConfig {
            cases,
            ..Default::default()
        },
    )
}

#[test]
fn broken_lifter_drop_taken_slot_is_detected() {
    let ops = [
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: 2,
        },
        addiu(V0, V0, 1),
        NOP,
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let rep = mutant_report(Mutation::DropTakenSlot, &img, 20);
    let f = &rep.functions[0];
    assert_eq!(f.status, FnStatus::Failed);
    assert_eq!(f.ir_mismatches, 20, "{f:#?}");
    assert_eq!(f.c_mismatches, 20, "C layer must see the same bug");
}

#[test]
fn broken_lifter_cond_after_slot_is_detected() {
    // The slot changes a compared register.
    let ops = [
        Op::Br2 {
            op: Br2::Beq,
            rs: A0,
            rt: A1,
            off: 2,
        },
        addiu(A0, A0, 1),
        addiu(V1, 0, 1),
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    let rep = mutant_report(Mutation::CondAfterSlot, &img, 200);
    let f = &rep.functions[0];
    assert_eq!(f.status, FnStatus::Failed);
    assert!(f.ir_mismatches >= 5, "{f:#?}");
    assert_eq!(f.c_mismatches, f.ir_mismatches);
}

#[test]
fn broken_lifters_are_detected_on_random_programs() {
    for m in [
        Mutation::DropTakenSlot,
        Mutation::CondAfterSlot,
        Mutation::ClkOffByOne,
    ] {
        let mut failed = 0;
        for seed in 0..40u64 {
            let mut rng = SplitMix64::new(seed);
            let img = fuzz::random_image(&mut rng, 20);
            let arch = Mutant(MipsArch::new(), m);
            let funcs = arch.discover_functions(&img);
            let rep = run(
                &arch,
                &img,
                &funcs,
                &DiffConfig {
                    cases: 25,
                    seed,
                    max_steps: 20_000,
                    check_c: false,
                    ..Default::default()
                },
            );
            failed += rep
                .functions
                .iter()
                .filter(|f| f.status == FnStatus::Failed)
                .count();
        }
        assert!(failed >= 5, "{m:?} detected in only {failed} functions");
    }
}

/// VU0 macro-mode sequences on all layers: ACC flow (vmula/vmadda/vmadd), the
/// cross product (vopmula + vopmsub), broadcast/I/Q forms, partial dest masks
/// and the same register as fs/ft/fd. The per-kind test builds one instance
/// per kind and cannot see these interactions.
#[test]
fn vu_sequences_all_layers() {
    use VuArith::{Add, Madd, Msub, Mul, Sub};
    const OP: VuArith = VuArith::Op;
    let v = |op, src, acc, dest, fd, fs, ft| vu_op(op, src, acc, dest, fd, fs, ft);
    let sequences: Vec<Vec<Op>> = vec![
        // ACC flow: ACC = a*b; ACC += c*d.x; vf5 = ACC + e*f.
        vec![
            v(Mul, VuSrc::Vec, true, 0xF, 0, 1, 2),
            v(Madd, VuSrc::Bc(0), true, 0xF, 0, 3, 4),
            v(Madd, VuSrc::Vec, false, 0xF, 5, 2, 4),
            v(Msub, VuSrc::Vec, false, 0xF, 6, 2, 4),
        ],
        // Partial ACC writes keep the other lanes, then are read back.
        vec![
            v(Add, VuSrc::Vec, true, 0xF, 0, 1, 2),
            v(Mul, VuSrc::Bc(2), true, 0b0101, 0, 3, 4),
            v(Madd, VuSrc::I, true, 0b1000, 0, 3, 4),
            v(Msub, VuSrc::Q, false, 0b0110, 7, 1, 2),
            v(Sub, VuSrc::Vec, true, 0b0011, 0, 2, 1),
            v(Madd, VuSrc::Vec, false, 0xF, 8, 1, 1),
        ],
        // Cross product: OPMULA then OPMSUB with swapped operands.
        vec![
            v(OP, VuSrc::Vec, true, VU_DEST_XYZ, 0, 1, 2),
            v(OP, VuSrc::Vec, false, VU_DEST_XYZ, 3, 2, 1),
        ],
        // Cross product into one of its sources, and a self cross product.
        vec![
            v(OP, VuSrc::Vec, true, VU_DEST_XYZ, 0, 1, 2),
            v(OP, VuSrc::Vec, false, VU_DEST_XYZ, 1, 2, 1),
            v(OP, VuSrc::Vec, true, VU_DEST_XYZ, 0, 1, 1),
            v(OP, VuSrc::Vec, false, VU_DEST_XYZ, 2, 2, 2),
        ],
        // Every broadcast lane, I and Q.
        vec![
            v(Add, VuSrc::Bc(0), false, 0xF, 1, 1, 2),
            v(Sub, VuSrc::Bc(1), false, 0b1010, 2, 1, 2),
            v(Mul, VuSrc::Bc(2), false, 0b0111, 3, 1, 2),
            v(Mul, VuSrc::Bc(3), false, 0b1100, 4, 1, 2),
            v(Add, VuSrc::I, false, 0xF, 5, 1, 0),
            v(Mul, VuSrc::Q, false, 0b1001, 6, 2, 0),
            v(Madd, VuSrc::I, false, 0xF, 7, 3, 0),
            v(Msub, VuSrc::Q, true, 0b0001, 0, 3, 0),
        ],
        // Same register as fs, ft and fd.
        vec![
            v(Add, VuSrc::Vec, false, 0xF, 1, 1, 1),
            v(Mul, VuSrc::Vec, false, 0b1011, 2, 2, 2),
            v(Sub, VuSrc::Bc(1), false, 0xF, 3, 3, 3),
            v(Madd, VuSrc::Bc(3), false, 0b0110, 4, 4, 4),
        ],
        // Empty destination mask: no write at all.
        vec![
            v(Add, VuSrc::Vec, false, 0, 1, 1, 2),
            v(Mul, VuSrc::Vec, true, 0, 0, 1, 2),
        ],
        // Mix with QMTC2/QMFC2 and a branch delay slot.
        vec![
            Op::Qmtc2 {
                rt: A0,
                fd: 1,
                il: false,
            },
            v(Mul, VuSrc::Bc(0), false, 0xF, 2, 1, 1),
            Op::Qmfc2 {
                rt: V1,
                fd: 2,
                il: true,
            },
        ],
        vec![
            Op::Br2 {
                op: Br2::Beq,
                rs: A0,
                rt: A0,
                off: 3,
            },
            v(Madd, VuSrc::Vec, false, 0xF, 1, 2, 3),
        ],
    ];
    let mut words = Vec::new();
    let mut entries = Vec::new();
    for seq in &sequences {
        entries.push(BASE + 4 * words.len() as u32);
        for o in seq
            .iter()
            .copied()
            .chain([NOP, addiu(V0, V0, 2), Op::Jr { rs: T1 }, NOP])
        {
            words.push(encode(&o));
        }
    }
    let img = image_from_words(BASE, &words, &entries[1..]);
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), sequences.len());
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 300,
            seed: 22,
            ..Default::default()
        },
    );
    assert!(rep.c_error.is_none(), "{:?}", rep.c_error);
    for f in &rep.functions {
        assert_eq!(f.status, FnStatus::Verified, "{f:#?}");
    }
}

/// FPU sequences on all layers: the C bit is written by `c.cond.s` and read
/// by every `bc1x` (including the delay slot that itself writes FCR31/ACC),
/// ACC chains, and the CFC1/CTC1 round trip. The per-kind test above builds
/// one instance per kind and cannot see these interactions.
#[test]
fn fpu_sequences_all_layers() {
    use pc_port_arch_mips::isa::{fpu_op, Bc1, Fpu};
    let bc = |op| Op::Bc1 { op, off: 3 };
    let sequences: Vec<Vec<Op>> = vec![
        vec![fpu_op(Fpu::CLt, 0, 1, 2), bc(Bc1::T), addiu(V0, V0, 1)],
        vec![fpu_op(Fpu::CLe, 0, 1, 2), bc(Bc1::F), addiu(V0, V0, 1)],
        vec![fpu_op(Fpu::CEq, 0, 1, 1), bc(Bc1::Tl), addiu(V0, V0, 1)],
        vec![fpu_op(Fpu::CEq, 0, 1, 2), bc(Bc1::Fl), addiu(V0, V0, 1)],
        vec![fpu_op(Fpu::CF, 0, 1, 2), bc(Bc1::Fl), addiu(V0, V0, 1)],
        // The slot writes the condition after the branch read it.
        vec![bc(Bc1::T), fpu_op(Fpu::CLt, 0, 1, 2)],
        vec![bc(Bc1::Tl), fpu_op(Fpu::CF, 0, 1, 2)],
        vec![
            fpu_op(Fpu::Mula, 0, 1, 2),
            fpu_op(Fpu::Madda, 0, 3, 4),
            fpu_op(Fpu::Msuba, 0, 1, 3),
            fpu_op(Fpu::Madd, 5, 2, 4),
            fpu_op(Fpu::Msub, 6, 2, 4),
        ],
        vec![
            Op::Ctc1 { rt: A0, fs: 31 },
            bc(Bc1::F),
            Op::Cfc1 { rt: V1, fs: 31 },
        ],
        vec![Op::Cfc1 { rt: V0, fs: 0 }, Op::Cfc1 { rt: V1, fs: 7 }],
        vec![
            fpu_op(Fpu::CvtWS, 3, 1, 0),
            fpu_op(Fpu::CvtSW, 4, 3, 0),
            fpu_op(Fpu::Sqrt, 5, 0, 4),
            fpu_op(Fpu::Rsqrt, 6, 1, 5),
        ],
    ];
    let mut words = Vec::new();
    let mut entries = Vec::new();
    for seq in &sequences {
        entries.push(BASE + 4 * words.len() as u32);
        for o in seq
            .iter()
            .copied()
            .chain([NOP, addiu(V0, V0, 2), Op::Jr { rs: T1 }, NOP])
        {
            words.push(encode(&o));
        }
    }
    let img = image_from_words(BASE, &words, &entries[1..]);
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), sequences.len());
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 300,
            seed: 21,
            ..Default::default()
        },
    );
    assert!(rep.c_error.is_none(), "{:?}", rep.c_error);
    for f in &rep.functions {
        assert_eq!(f.status, FnStatus::Verified, "{f:#?}");
    }
}

/// Runs `sequences` (each followed by a jump to t1) as separate functions on
/// all three layers; every function must verify.
fn verify_sequences(sequences: &[Vec<Op>], cases: usize, seed: u64) {
    let mut words = Vec::new();
    let mut entries = Vec::new();
    for seq in sequences {
        entries.push(BASE + 4 * words.len() as u32);
        for o in seq
            .iter()
            .copied()
            .chain([NOP, addiu(V0, V0, 2), Op::Jr { rs: T1 }, NOP])
        {
            words.push(encode(&o));
        }
    }
    let img = image_from_words(BASE, &words, &entries[1..]);
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), sequences.len());
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases,
            seed,
            ..Default::default()
        },
    );
    assert!(rep.c_error.is_none(), "{:?}", rep.c_error);
    for f in &rep.functions {
        assert_eq!(f.status, FnStatus::Verified, "{f:#?}");
    }
}

fn cfc2(rt: u8, rd: u8) -> Op {
    Op::Cfc2 { rt, rd, il: false }
}
fn ctc2(rt: u8, rd: u8) -> Op {
    Op::Ctc2 { rt, rd, il: false }
}

/// BC0 on CPCOND (D95) on all layers. D_PCR / D_STAT are written by the
/// program (bits 8 and 9 of random registers), so the condition is often true
/// and often false, also with the store in the delay slot and BC0 in a slot.
/// Then the performance-counter moves.
#[test]
fn cpcond_and_perf_sequences_all_layers() {
    const AT: u8 = 1;
    let bits = |rt, rs| Op::AluImm {
        op: AluImm::Andi,
        rt,
        rs,
        imm: 0x300,
    };
    // 0x1001_0000 - 0x1FE0 = D_PCR, - 0x1FF0 = D_STAT.
    let lui = Op::Lui {
        rt: AT,
        imm: 0x1001,
    };
    let sw = |rt, imm| Op::Mem {
        op: Mem::Sw,
        rt,
        base: AT,
        imm,
    };
    let bc = |op, off| Op::Bc0 { op, off };
    let set = [
        bits(A0, A0),
        bits(A1, A1),
        lui,
        sw(A0, -0x1FE0),
        sw(A1, -0x1FF0),
    ];
    let with = |tail: &[Op]| set.iter().chain(tail).copied().collect::<Vec<_>>();
    let mut sequences: Vec<Vec<Op>> = [Bc1::F, Bc1::T, Bc1::Fl, Bc1::Tl]
        .into_iter()
        .map(|op| with(&[bc(op, 2), addiu(V0, V0, 1), addiu(V0, V0, 4)]))
        .collect();
    // The slot changes D_STAT after the branch read it.
    sequences.push(with(&[bc(Bc1::T, 2), sw(A2, -0x1FF0), addiu(V0, V0, 4)]));
    // BC0 in the delay slot of a branch, and BC1 before it (no BC1 quirk for
    // a BC0 in turn: chains follow pc/npc).
    sequences.push(with(&[
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: 3,
        },
        bc(Bc1::T, 4),
        addiu(V0, V0, 4),
        addiu(V0, V0, 8),
        addiu(V0, V0, 16),
        addiu(V0, V0, 32),
    ]));
    sequences.push(with(&[
        bc(Bc1::T, 3),
        bc(Bc1::T, 4),
        addiu(V0, V0, 4),
        addiu(V0, V0, 8),
        addiu(V0, V0, 16),
        addiu(V0, V0, 32),
    ]));
    sequences.push(vec![
        Op::Mtps { rt: A0, reg: 0 },
        Op::Mtps { rt: A1, reg: 1 },
        Op::Mfps { rt: V0, reg: 7 },
        Op::Mtpc { rt: A2, reg: 2 },
        Op::Mtpc { rt: A3, reg: 3 },
        Op::Mfpc { rt: V1, reg: 5 },
        Op::Mfpc { rt: T0, reg: 4 },
    ]);
    verify_sequences(&sequences, 200, 95);
}

/// Sequences where VU0 flags are read back with CFC2 (MAC, status, clip, Q),
/// written with CTC2, and the vi chain VMTIR -> VIADD -> VMFIR.
#[test]
fn vu_flag_sequences_all_layers() {
    use pc_port_arch_mips::isa::{vu_div, vu_ialu, vu_un, VuDiv, VuIalu, VuUnary};
    use VuArith::{Add, Madd, Msub, Mul, Sub};
    let v = |op, src, acc, dest, fd, fs, ft| vu_op(op, src, acc, dest, fd, fs, ft);
    let clip = |fs, ft| Op::VuClip { fs, ft };
    let sequences: Vec<Vec<Op>> = vec![
        // FMAC ops, then status and MAC.
        vec![
            v(Add, VuSrc::Vec, false, 0xF, 3, 1, 2),
            cfc2(V0, 16),
            cfc2(V1, 17),
        ],
        vec![
            v(Mul, VuSrc::Vec, false, 0b1010, 3, 1, 2),
            cfc2(V0, 16),
            cfc2(V1, 17),
        ],
        vec![
            v(Mul, VuSrc::Vec, true, 0xF, 0, 1, 2),
            v(Madd, VuSrc::Bc(1), false, 0xF, 3, 1, 2),
            cfc2(A2, 17),
            v(Msub, VuSrc::Q, false, 0b0110, 4, 1, 0),
            cfc2(A3, 16),
            cfc2(T0, 17),
        ],
        vec![
            v(Sub, VuSrc::I, false, 0b0001, 3, 1, 0),
            v(Add, VuSrc::Vec, false, 0, 3, 1, 2),
            cfc2(V0, 16),
            cfc2(V1, 17),
        ],
        // The outer product writes flags too (xyz lanes only).
        vec![
            v(VuArith::Op, VuSrc::Vec, true, VU_DEST_XYZ, 0, 1, 2),
            cfc2(V0, 17),
            v(VuArith::Op, VuSrc::Vec, false, VU_DEST_XYZ, 3, 2, 1),
            cfc2(V1, 17),
            cfc2(A2, 16),
        ],
        // MAX/MINI and the unary ops leave the flags alone.
        vec![
            v(Add, VuSrc::Vec, false, 0xF, 3, 1, 2),
            v(VuArith::Max, VuSrc::Vec, false, 0xF, 4, 1, 2),
            vu_un(VuUnary::Abs, 0xF, 5, 1),
            vu_un(VuUnary::Ftoi(2), 0xF, 5, 1),
            cfc2(V0, 17),
            cfc2(V1, 16),
        ],
        // Divide unit: Q, I/D flags, sticky bits.
        vec![
            vu_div(VuDiv::Div, 1, 0, 2, 1),
            cfc2(V0, 22),
            cfc2(V1, 16),
            vu_div(VuDiv::Sqrt, 0, 0, 2, 2),
            cfc2(A2, 22),
            cfc2(A3, 16),
            vu_div(VuDiv::Rsqrt, 1, 3, 2, 0),
            cfc2(T0, 22),
            cfc2(T1, 16),
        ],
        // Divide by zero (vf0.x) and 0/0.
        vec![
            vu_div(VuDiv::Div, 1, 1, 0, 0),
            cfc2(V0, 16),
            vu_div(VuDiv::Div, 0, 0, 0, 0),
            cfc2(V1, 16),
            vu_div(VuDiv::Rsqrt, 0, 0, 0, 1),
            cfc2(A2, 16),
        ],
        // FMAC after a divide keeps I/D; the divide keeps Z/S/U/O.
        vec![
            vu_div(VuDiv::Div, 1, 0, 2, 1),
            v(Mul, VuSrc::Q, false, 0xF, 3, 1, 0),
            cfc2(V0, 16),
            v(Add, VuSrc::Vec, false, 0xF, 3, 1, 2),
            vu_div(VuDiv::Sqrt, 0, 0, 3, 3),
            cfc2(V1, 16),
        ],
        // Clip: judgements shift up, then read back.
        vec![clip(1, 2), clip(2, 1), cfc2(V0, 18)],
        vec![
            clip(1, 1),
            clip(1, 2),
            clip(3, 2),
            clip(2, 3),
            clip(1, 3),
            clip(2, 2),
            cfc2(V0, 18),
        ],
        // CTC2 clip then CLIP (shift of a written value, 24-bit mask).
        vec![ctc2(A0, 18), clip(1, 2), cfc2(V0, 18)],
        // CTC2 status (only bits 6..11), then FMAC, then CFC2.
        vec![
            ctc2(A0, 16),
            cfc2(V0, 16),
            v(Add, VuSrc::Vec, false, 0xF, 3, 1, 2),
            cfc2(V1, 16),
        ],
        vec![
            ctc2(A0, 16),
            vu_div(VuDiv::Div, 1, 0, 2, 1),
            cfc2(V0, 16),
            ctc2(A1, 17),
            cfc2(V1, 17),
        ],
        // CTC2/CFC2 of R, I, Q and undefined registers; I and Q feed FMAC ops.
        vec![
            ctc2(A0, 20),
            cfc2(V0, 20),
            ctc2(A1, 21),
            cfc2(V1, 21),
            v(Mul, VuSrc::I, false, 0xF, 3, 1, 0),
            ctc2(A2, 22),
            cfc2(A3, 22),
            v(Add, VuSrc::Q, false, 0xF, 4, 1, 0),
            ctc2(A0, 19),
            cfc2(T0, 19),
            ctc2(A0, 25),
            cfc2(T1, 28),
        ],
        // vi chain: VMTIR -> VIADD -> VMFIR, VIADDI, CFC2 of vi.
        vec![
            Op::VuMtir {
                it: 1,
                fs: 1,
                fsf: 0,
            },
            Op::VuMtir {
                it: 2,
                fs: 2,
                fsf: 3,
            },
            vu_ialu(VuIalu::Add, 3, 1, 2),
            vu_ialu(VuIalu::Sub, 4, 1, 2),
            vu_ialu(VuIalu::And, 5, 3, 4),
            vu_ialu(VuIalu::Or, 6, 3, 4),
            Op::VuIaddi {
                it: 7,
                is: 6,
                imm: -16,
            },
            Op::VuMfir {
                dest: 0xF,
                ft: 3,
                is: 3,
            },
            Op::VuMfir {
                dest: 0b0101,
                ft: 4,
                is: 7,
            },
            cfc2(V0, 3),
            cfc2(V1, 7),
        ],
        vec![
            ctc2(A0, 1),
            Op::VuIaddi {
                it: 1,
                is: 1,
                imm: 15,
            },
            Op::VuIaddi {
                it: 2,
                is: 1,
                imm: 15,
            },
            cfc2(V0, 1),
            cfc2(V1, 2),
            Op::VuMfir {
                dest: 0b1000,
                ft: 5,
                is: 2,
            },
        ],
        // Conversions, MOVE/MR32 with partial masks, VNOP/VWAITQ.
        vec![
            vu_un(VuUnary::Itof(1), 0xF, 3, 1),
            vu_un(VuUnary::Ftoi(3), 0b1011, 4, 3),
            vu_un(VuUnary::Mr32, 0b0110, 4, 4),
            vu_un(VuUnary::Move, 0b1001, 5, 4),
            Op::VuNop { waitq: false },
            Op::VuNop { waitq: true },
        ],
        // Flags in a branch delay slot.
        vec![
            Op::Br2 {
                op: Br2::Beq,
                rs: A0,
                rt: A0,
                off: 3,
            },
            v(Madd, VuSrc::Vec, false, 0xF, 1, 2, 3),
            cfc2(V0, 17),
        ],
    ];
    verify_sequences(&sequences, 300, 54);
}

/// vi0 reads 0 and ignores writes in every vi consumer and producer.
#[test]
fn vi0_is_hard_wired_all_layers() {
    use pc_port_arch_mips::isa::{vu_ialu, VuIalu};
    let sequences: Vec<Vec<Op>> = vec![
        vec![vu_ialu(VuIalu::Add, 1, 0, 0), cfc2(V0, 1)],
        vec![vu_ialu(VuIalu::Add, 1, 0, 2), cfc2(V0, 1)],
        vec![vu_ialu(VuIalu::Or, 0, 1, 2), cfc2(V0, 0), cfc2(V1, 1)],
        vec![vu_ialu(VuIalu::Sub, 1, 0, 2), cfc2(V0, 1)],
        vec![
            Op::VuIaddi {
                it: 1,
                is: 0,
                imm: -3,
            },
            cfc2(V0, 1),
        ],
        vec![
            Op::VuIaddi {
                it: 0,
                is: 2,
                imm: 7,
            },
            cfc2(V0, 0),
        ],
        vec![
            Op::VuMfir {
                dest: 0xF,
                ft: 3,
                is: 0,
            },
            Op::Qmfc2 {
                rt: V0,
                fd: 3,
                il: false,
            },
        ],
        vec![
            Op::VuMtir {
                it: 0,
                fs: 1,
                fsf: 2,
            },
            cfc2(V0, 0),
        ],
        vec![ctc2(A0, 0), cfc2(V0, 0), cfc2(V1, 1)],
        // CFC2 into $zero is dropped.
        vec![cfc2(0, 16), cfc2(0, 5)],
    ];
    verify_sequences(&sequences, 100, 55);
}

/// VCALLMS, VCALLMSR and CTC2 to register 31 trap with `TRAP_VU` on all
/// layers and leave the state unchanged.
#[test]
fn vu_calls_and_ctc2_31_trap_all_layers() {
    use pc_port_arch_mips::TRAP_VU;
    let ops = [
        Op::VuCallms { imm: 0x123 },
        Op::VuCallmsr,
        ctc2(A0, 31),
        ctc2(0, 31),
    ];
    let mut words = Vec::new();
    let mut entries = Vec::new();
    for op in ops {
        entries.push(BASE + 4 * words.len() as u32);
        for o in [op, addiu(V0, V0, 1), Op::Jr { rs: T1 }, NOP] {
            words.push(encode(&o));
        }
    }
    let img = image_from_words(BASE, &words, &entries[1..]);
    let arch = MipsArch::new();
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), ops.len());
    let rep = run(
        &arch,
        &img,
        &funcs,
        &DiffConfig {
            cases: 50,
            seed: 56,
            ..Default::default()
        },
    );
    assert!(rep.c_error.is_none(), "{:?}", rep.c_error);
    for f in &rep.functions {
        assert_eq!(f.status, FnStatus::Verified, "{f:#?}");
    }
    // Per function: single-op images, oracle == IR, outcome TRAP_VU and the
    // registers are those of the initial state.
    for (i, op) in ops.iter().enumerate() {
        let img = image_from_ops(BASE, &[*op, addiu(V0, V0, 1), JR_RA, NOP], &[]);
        let st = state(BASE, &[(A0, 5)]);
        let (out, fin) = oracle_vs_ir(&img, &st);
        assert_eq!(out, Outcome::Trap(TRAP_VU), "op {i}");
        assert_eq!(fin.regs, st.regs, "op {i}: state must be unchanged");
    }
}

/// A MAC/status lifter bug must be caught (swapped Z and S bits; dropped
/// sticky bits), on the IR evaluator and the compiled C alike.
#[test]
fn broken_lifter_vu_flags_are_detected() {
    use VuArith::{Add, Mul};
    let ops = [
        vu_op(Add, VuSrc::Vec, false, 0xF, 3, 1, 2),
        cfc2(V0, 17),
        vu_op(Mul, VuSrc::Vec, false, 0xF, 4, 1, 2),
        cfc2(V1, 16),
        JR_RA,
        NOP,
    ];
    let img = image_from_ops(BASE, &ops, &[]);
    for m in [Mutation::VuMacSwapZs, Mutation::VuDropSticky] {
        let rep = mutant_report(m, &img, 200);
        let f = &rep.functions[0];
        assert_eq!(f.status, FnStatus::Failed, "{m:?}: {f:#?}");
        assert!(f.ir_mismatches >= 5, "{m:?}: {f:#?}");
        assert_eq!(f.c_mismatches, f.ir_mismatches, "{m:?}");
    }
}
