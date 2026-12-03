// SPDX-License-Identifier: GPL-3.0-or-later
//! Architecture-independent check of the C code generator: random IR
//! functions using every op at every width are run through the IR evaluator
//! and through compiled C; results must be identical.

use pc_port_codegen_c::harness::{decode_results, emit_harness, encode_cases};
use pc_port_core::SplitMix64;
use pc_port_difftest::cc;
use pc_port_ir::*;

const TYS: [Ty; 5] = [Ty::I1, Ty::I8, Ty::I16, Ty::I32, Ty::I64];
const BINOPS: [BinOp; 13] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::UDiv,
    BinOp::SDiv,
    BinOp::URem,
    BinOp::SRem,
    BinOp::And,
    BinOp::Or,
    BinOp::Xor,
    BinOp::Shl,
    BinOp::LShr,
    BinOp::AShr,
];
const CONDS: [Cond; 10] = [
    Cond::Eq,
    Cond::Ne,
    Cond::Ult,
    Cond::Ule,
    Cond::Ugt,
    Cond::Uge,
    Cond::Slt,
    Cond::Sle,
    Cond::Sgt,
    Cond::Sge,
];

fn reg_file() -> RegFile {
    // Two registers of each type, then pc (i64).
    let mut regs = vec![];
    for t in TYS {
        for k in 0..2 {
            regs.push(RegDesc {
                name: format!("{t}_{k}"),
                ty: t,
            });
        }
    }
    regs.push(RegDesc {
        name: "pc".into(),
        ty: Ty::I64,
    });
    let pc = RegId(regs.len() as u32 - 1);
    RegFile { regs, pc }
}

fn pick<T: Copy>(r: &mut SplitMix64, xs: &[T]) -> T {
    xs[r.below(xs.len() as u64) as usize]
}

/// Emits a random straight-line body into the current block.
fn body(b: &mut FunctionBuilder, rf: &RegFile, r: &mut SplitMix64, n: usize) -> Vec<Value> {
    let mut vals: Vec<Value> = vec![];
    let of = |b: &FunctionBuilder, vals: &[Value], t: Ty| -> Vec<Value> {
        vals.iter().copied().filter(|&v| b.ty(v) == t).collect()
    };
    // Seed with all registers and some constants.
    for (i, d) in rf.regs.iter().enumerate() {
        vals.push(b.get_reg(RegId(i as u32), d.ty));
    }
    for t in TYS {
        let c = r.interesting(t.mask());
        vals.push(b.konst(t, c));
    }
    for _ in 0..n {
        let t = pick(r, &TYS);
        let cands = of(b, &vals, t);
        let x = pick(r, &cands);
        let y = pick(r, &cands);
        let v = match r.below(9) {
            0..=2 => b.bin(pick(r, &BINOPS), x, y),
            3 => b.un(
                if r.below(2) == 0 {
                    UnOp::Not
                } else {
                    UnOp::Neg
                },
                x,
            ),
            4 => b.cmp(pick(r, &CONDS), x, y),
            5 => {
                let to = pick(r, &TYS);
                if to.bits() > t.bits() {
                    b.cast(
                        if r.below(2) == 0 {
                            CastOp::Zext
                        } else {
                            CastOp::Sext
                        },
                        x,
                        to,
                    )
                } else if to.bits() < t.bits() {
                    b.cast(CastOp::Trunc, x, to)
                } else {
                    let c = of(b, &vals, Ty::I1);
                    let c = pick(r, &c);
                    b.select(c, x, y)
                }
            }
            6 | 7 => {
                // PS2 float op on i32 values; unary ops use b == a.
                let ints = of(b, &vals, Ty::I32);
                let fa = pick(r, &ints);
                let op = pick(r, &FpOp::ALL);
                let fb = if matches!(op, FpOp::Sqrt | FpOp::CvtSW | FpOp::CvtWS) {
                    fa
                } else {
                    pick(r, &ints)
                };
                let f = b.fp(op, fa, fb);
                if op.is_compare() && r.below(2) == 0 {
                    // Make the i1 result visible as an i32 as well.
                    let z = b.cast(CastOp::Zext, f, Ty::I32);
                    vals.push(z);
                }
                f
            }
            _ => {
                let addr = pick(r, &vals);
                if t == Ty::I1 {
                    b.cmp(Cond::Ne, x, y)
                } else if r.below(2) == 0 {
                    b.load(t, addr)
                } else {
                    b.store(addr, x);
                    x
                }
            }
        };
        vals.push(v);
    }
    // Write some results back to registers of matching type.
    for (i, d) in rf.regs.iter().enumerate() {
        if RegId(i as u32) != rf.pc && r.below(2) == 0 {
            let c = of(b, &vals, d.ty);
            let v = pick(r, &c);
            b.set_reg(RegId(i as u32), v);
        }
    }
    vals
}

fn random_function(rf: &RegFile, r: &mut SplitMix64, idx: usize) -> Function {
    let mut b = FunctionBuilder::new(format!("f{idx}"), idx as u64);
    let entry = b.new_block(None);
    let left = b.new_block(None);
    let right = b.new_block(None);
    b.switch_to(entry);
    let vals = body(&mut b, rf, r, 30);
    let conds: Vec<Value> = vals
        .iter()
        .copied()
        .filter(|&v| b.ty(v) == Ty::I1)
        .collect();
    let c = pick(r, &conds);
    b.terminate(Terminator::Branch {
        cond: c,
        then_bb: left,
        else_bb: right,
    });
    b.switch_to(left);
    let vals = body(&mut b, rf, r, 15);
    let pcs: Vec<Value> = vals
        .iter()
        .copied()
        .filter(|&v| b.ty(v) == Ty::I64)
        .collect();
    let pcv = pick(r, &pcs);
    b.terminate(Terminator::Exit { next_pc: pcv });
    b.switch_to(right);
    body(&mut b, rf, r, 15);
    b.terminate(if r.below(2) == 0 {
        Terminator::Halt
    } else {
        Terminator::Trap { code: 7 }
    });
    b.finish()
}

#[test]
fn ir_evaluator_matches_compiled_c() {
    let rf = reg_file();
    for endian in [Endian::Little, Endian::Big] {
        let mm = MemModel::new(256, endian);
        let mut r = SplitMix64::new(if endian == Endian::Little { 11 } else { 12 });
        let fns: Vec<Function> = (0..60).map(|i| random_function(&rf, &mut r, i)).collect();
        for f in &fns {
            validate(f, &rf).expect("generator emits valid IR");
        }
        let mut inits = vec![];
        let mut expected = vec![];
        for (i, f) in fns.iter().enumerate() {
            for _ in 0..30 {
                let mut st = GuestState::new(&rf, &mm);
                for (k, d) in rf.regs.iter().enumerate() {
                    st.regs[k] = r.interesting(d.ty.mask());
                }
                r.fill(&mut st.mem);
                let mut out = st.clone();
                let o = eval_function(f, &rf, &mm, &mut out, 10);
                inits.push((i as u32, st));
                expected.push((o, out));
            }
        }
        let src = emit_harness(&fns, &rf, &mm).unwrap();
        let compiler = cc::find_c_compiler(None).expect("C compiler required (set PCPORT_CC)");
        let dir = tempfile::tempdir().unwrap();
        let exe = cc::compile_executable(&compiler, &src, dir.path(), "h").unwrap();
        let refs: Vec<(u32, &GuestState)> = inits.iter().map(|(i, s)| (*i, s)).collect();
        std::fs::write(dir.path().join("in"), encode_cases(&refs)).unwrap();
        let st = std::process::Command::new(&exe)
            .arg(dir.path().join("in"))
            .arg(dir.path().join("out"))
            .status()
            .unwrap();
        assert!(st.success());
        let data = std::fs::read(dir.path().join("out")).unwrap();
        let res = decode_results(&data, inits.len(), &rf, &mm).unwrap();
        for (k, ((status, trap, got), (eo, es))) in res.into_iter().zip(&expected).enumerate() {
            let o = match status {
                0 => Outcome::Exit,
                1 => Outcome::Halt,
                _ => Outcome::Trap(trap),
            };
            let fi = inits[k].0 as usize;
            assert_eq!(
                (&o, &got.regs),
                (eo, &es.regs),
                "{endian:?} case {k}\n{}",
                fns[fi].to_text(&rf)
            );
            assert!(
                got.mem == es.mem,
                "{endian:?} case {k}: memory differs\n{}",
                fns[fi].to_text(&rf)
            );
        }
    }
}
