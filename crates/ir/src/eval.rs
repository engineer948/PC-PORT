// SPDX-License-Identifier: GPL-3.0-or-later
//! Reference evaluator for the IR. Used by differential tests as the fast
//! middle layer (oracle ↔ IR evaluator ↔ compiled C).

use crate::func::*;
use crate::state::{GuestState, MemModel, RegFile, Ty};
use serde::Serialize;

/// How a run (of an IR function or a reference interpreter) ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "code", rename_all = "snake_case")]
pub enum Outcome {
    /// Control left the function; the PC register holds the target.
    Exit,
    Halt,
    Trap(u32),
    /// The step/block budget ran out (e.g. an infinite loop).
    Limit,
}

/// Executes `f` on `state`, at most `max_blocks` block executions.
/// `f` must be valid (see [`crate::validate`]).
pub fn eval_function(
    f: &Function,
    rf: &RegFile,
    mm: &MemModel,
    state: &mut GuestState,
    max_blocks: u64,
) -> Outcome {
    let mut vals = vec![0u64; f.value_tys.len()];
    let mut bb = BlockId(0);
    for _ in 0..max_blocks {
        let b = f.block(bb);
        for i in &b.insts {
            exec(i, f, rf, mm, state, &mut vals);
        }
        match b.term {
            Terminator::Jump(t) => bb = t,
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                bb = if vals[cond.0 as usize] != 0 {
                    then_bb
                } else {
                    else_bb
                }
            }
            Terminator::Exit { next_pc } => {
                state.set_reg(rf, rf.pc, vals[next_pc.0 as usize]);
                return Outcome::Exit;
            }
            Terminator::Halt => return Outcome::Halt,
            Terminator::Trap { code } => return Outcome::Trap(code),
        }
    }
    Outcome::Limit
}

fn exec(i: &Inst, f: &Function, rf: &RegFile, mm: &MemModel, st: &mut GuestState, v: &mut [u64]) {
    let g = |v: &[u64], x: Value| v[x.0 as usize];
    match *i {
        Inst::Const { dst, value } => v[dst.0 as usize] = value,
        Inst::GetReg { dst, reg } => v[dst.0 as usize] = st.reg(reg),
        Inst::SetReg { reg, src } => st.set_reg(rf, reg, g(v, src)),
        Inst::Load { dst, addr } => {
            let n = f.ty(dst).bytes().expect("validated");
            v[dst.0 as usize] = st.read(mm, g(v, addr), n);
        }
        Inst::Store { addr, src } => {
            let n = f.ty(src).bytes().expect("validated");
            st.write(mm, g(v, addr), n, g(v, src));
        }
        Inst::Bin { dst, op, a, b } => {
            v[dst.0 as usize] = bin_op(op, f.ty(a), g(v, a), g(v, b));
        }
        Inst::Un { dst, op, a } => {
            let t = f.ty(a);
            let x = g(v, a);
            v[dst.0 as usize] = match op {
                UnOp::Not => !x,
                UnOp::Neg => 0u64.wrapping_sub(x),
            } & t.mask();
        }
        Inst::Cmp { dst, cond, a, b } => {
            v[dst.0 as usize] = cmp(cond, f.ty(a), g(v, a), g(v, b)) as u64;
        }
        Inst::Cast { dst, op, src } => {
            let (from, to) = (f.ty(src), f.ty(dst));
            let x = g(v, src);
            v[dst.0 as usize] = match op {
                CastOp::Zext | CastOp::Trunc => x & to.mask(),
                CastOp::Sext => sext(x, from) & to.mask(),
            };
        }
        Inst::Select { dst, cond, a, b } => {
            v[dst.0 as usize] = if g(v, cond) != 0 { g(v, a) } else { g(v, b) };
        }
    }
}

/// Sign-extends the `t`-wide value `x` to 64 bits.
pub fn sext(x: u64, t: Ty) -> u64 {
    let s = t.sign_bit();
    ((x & t.mask()) ^ s).wrapping_sub(s)
}

/// Binary op semantics on `t`-wide operands (inputs already masked). Public so
/// reference interpreters can share the exact same total semantics if they want.
pub fn bin_op(op: BinOp, t: Ty, a: u64, b: u64) -> u64 {
    let m = t.mask();
    let w = t.bits() as u64;
    let neg = |x: u64| sext(x, t) >> 63 != 0;
    let abs = |x: u64| {
        let s = sext(x, t);
        if s >> 63 != 0 {
            0u64.wrapping_sub(s)
        } else {
            s
        }
    };
    let r = match op {
        BinOp::Add => a.wrapping_add(b),
        BinOp::Sub => a.wrapping_sub(b),
        BinOp::Mul => a.wrapping_mul(b),
        BinOp::UDiv => {
            if b == 0 {
                m
            } else {
                a / b
            }
        }
        BinOp::URem => {
            if b == 0 {
                a
            } else {
                a % b
            }
        }
        BinOp::SDiv => {
            if b == 0 {
                m
            } else {
                let q = abs(a) / abs(b);
                if neg(a) != neg(b) {
                    0u64.wrapping_sub(q)
                } else {
                    q
                }
            }
        }
        BinOp::SRem => {
            if b == 0 {
                a
            } else {
                let r = abs(a) % abs(b);
                if neg(a) {
                    0u64.wrapping_sub(r)
                } else {
                    r
                }
            }
        }
        BinOp::And => a & b,
        BinOp::Or => a | b,
        BinOp::Xor => a ^ b,
        BinOp::Shl => {
            if b >= w {
                0
            } else {
                a << b
            }
        }
        BinOp::LShr => {
            if b >= w {
                0
            } else {
                a >> b
            }
        }
        BinOp::AShr => {
            let s = sext(a, t);
            if b >= w {
                if neg(a) {
                    u64::MAX
                } else {
                    0
                }
            } else {
                let fill = if neg(a) { !(u64::MAX >> b) } else { 0 };
                (s >> b) | fill
            }
        }
    };
    r & m
}

pub fn cmp(c: Cond, t: Ty, a: u64, b: u64) -> bool {
    let sb = t.sign_bit();
    let (sa, sbv) = (a ^ sb, b ^ sb); // signed order via sign-bit flip
    match c {
        Cond::Eq => a == b,
        Cond::Ne => a != b,
        Cond::Ult => a < b,
        Cond::Ule => a <= b,
        Cond::Ugt => a > b,
        Cond::Uge => a >= b,
        Cond::Slt => sa < sbv,
        Cond::Sle => sa <= sbv,
        Cond::Sgt => sa > sbv,
        Cond::Sge => sa >= sbv,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_edge_cases() {
        let t = Ty::I32;
        assert_eq!(bin_op(BinOp::UDiv, t, 7, 0), 0xffff_ffff);
        assert_eq!(bin_op(BinOp::URem, t, 7, 0), 7);
        assert_eq!(
            bin_op(BinOp::SDiv, t, 0x8000_0000, 0xffff_ffff),
            0x8000_0000
        );
        assert_eq!(bin_op(BinOp::SRem, t, 0x8000_0000, 0xffff_ffff), 0);
        assert_eq!(
            bin_op(BinOp::SDiv, t, (-7i32) as u32 as u64, 2),
            (-3i32) as u32 as u64
        );
        assert_eq!(
            bin_op(BinOp::SRem, t, (-7i32) as u32 as u64, 2),
            (-1i32) as u32 as u64
        );
        assert_eq!(
            bin_op(BinOp::SDiv, Ty::I64, i64::MIN as u64, u64::MAX),
            i64::MIN as u64
        );
    }

    #[test]
    fn shifts() {
        assert_eq!(bin_op(BinOp::Shl, Ty::I32, 1, 31), 0x8000_0000);
        assert_eq!(bin_op(BinOp::Shl, Ty::I32, 1, 32), 0);
        assert_eq!(bin_op(BinOp::AShr, Ty::I8, 0x80, 1), 0xc0);
        assert_eq!(bin_op(BinOp::AShr, Ty::I8, 0x80, 200), 0xff);
        assert_eq!(bin_op(BinOp::AShr, Ty::I64, 1 << 63, 63), u64::MAX);
        assert_eq!(bin_op(BinOp::LShr, Ty::I16, 0x8000, 15), 1);
    }

    #[test]
    fn compares_and_sext() {
        assert!(cmp(Cond::Slt, Ty::I8, 0xff, 0x01));
        assert!(!cmp(Cond::Ult, Ty::I8, 0xff, 0x01));
        assert_eq!(sext(0x80, Ty::I8), 0xffff_ffff_ffff_ff80);
        assert_eq!(sext(1, Ty::I1), u64::MAX);
    }
}
