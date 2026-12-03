// SPDX-License-Identifier: GPL-3.0-or-later
//! Structural and type validation of IR functions.

use crate::func::*;
use crate::state::{RegFile, Ty};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub block: u32,
    pub message: String,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bb{}: {}", self.block, self.message)
    }
}
impl std::error::Error for ValidationError {}

/// Checks: block ids, single definition of every value, block-local use after
/// definition, operand types, register types, memory access sizes, branch targets.
pub fn validate(f: &Function, rf: &RegFile) -> Result<(), ValidationError> {
    if f.blocks.is_empty() {
        return Err(ValidationError {
            block: 0,
            message: "function has no blocks".into(),
        });
    }
    let mut defined_anywhere = HashSet::new();
    for (i, b) in f.blocks.iter().enumerate() {
        let err = |m: String| ValidationError {
            block: i as u32,
            message: m,
        };
        if b.id.0 as usize != i {
            return Err(err(format!("block id {} at index {i}", b.id.0)));
        }
        let mut local: HashSet<Value> = HashSet::new();
        let ty_of = |v: Value| -> Result<Ty, ValidationError> {
            f.value_tys
                .get(v.0 as usize)
                .copied()
                .ok_or_else(|| err(format!("v{} has no type", v.0)))
        };
        for inst in &b.insts {
            for u in inst.uses() {
                if !local.contains(&u) {
                    return Err(err(format!(
                        "v{} used before definition in this block",
                        u.0
                    )));
                }
            }
            if let Some(d) = inst.dst() {
                ty_of(d)?;
                if !defined_anywhere.insert(d) {
                    return Err(err(format!("v{} defined twice", d.0)));
                }
            }
            check_inst(inst, f, rf).map_err(&err)?;
            if let Some(d) = inst.dst() {
                local.insert(d);
            }
        }
        let target_ok = |t: BlockId| (t.0 as usize) < f.blocks.len();
        match b.term {
            Terminator::Jump(t) if !target_ok(t) => {
                return Err(err(format!("bad target bb{}", t.0)))
            }
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                if !local.contains(&cond) {
                    return Err(err(format!("branch cond v{} not defined in block", cond.0)));
                }
                if ty_of(cond)? != Ty::I1 {
                    return Err(err("branch condition must be i1".into()));
                }
                if !target_ok(then_bb) || !target_ok(else_bb) {
                    return Err(err("bad branch target".into()));
                }
            }
            Terminator::Exit { next_pc } => {
                if !local.contains(&next_pc) {
                    return Err(err(format!("exit pc v{} not defined in block", next_pc.0)));
                }
                if ty_of(next_pc)? != rf.get(rf.pc).ty {
                    return Err(err("exit pc type differs from PC register type".into()));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_inst(i: &Inst, f: &Function, rf: &RegFile) -> Result<(), String> {
    let t = |v: Value| f.ty(v);
    let reg_ok = |r: crate::RegId| (r.0 as usize) < rf.len();
    match *i {
        Inst::Const { dst, value } => {
            if value & !t(dst).mask() != 0 {
                return Err(format!("const {value:#x} does not fit {}", t(dst)));
            }
        }
        Inst::GetReg { dst, reg } => {
            if !reg_ok(reg) || rf.get(reg).ty != t(dst) {
                return Err(format!("getreg type mismatch for reg {}", reg.0));
            }
        }
        Inst::SetReg { reg, src } => {
            if !reg_ok(reg) || rf.get(reg).ty != t(src) {
                return Err(format!("setreg type mismatch for reg {}", reg.0));
            }
        }
        Inst::Load { dst, .. } => {
            if t(dst) == Ty::I1 {
                return Err("load of i1".into());
            }
        }
        Inst::Store { src, .. } => {
            if t(src) == Ty::I1 {
                return Err("store of i1".into());
            }
        }
        Inst::Bin { dst, a, b, .. } => {
            if t(a) != t(b) || t(dst) != t(a) {
                return Err("binary operand types differ".into());
            }
        }
        Inst::Un { dst, a, .. } => {
            if t(dst) != t(a) {
                return Err("unary type mismatch".into());
            }
        }
        Inst::Cmp { dst, a, b, .. } => {
            if t(a) != t(b) || t(dst) != Ty::I1 {
                return Err("compare type mismatch".into());
            }
        }
        Inst::Cast { dst, op, src } => {
            let (from, to) = (t(src).bits(), t(dst).bits());
            let ok = match op {
                CastOp::Zext | CastOp::Sext => to > from,
                CastOp::Trunc => to < from,
            };
            if !ok {
                return Err(format!("invalid {op:?} from {} to {}", t(src), t(dst)));
            }
        }
        Inst::Select { dst, cond, a, b } => {
            if t(cond) != Ty::I1 || t(a) != t(b) || t(dst) != t(a) {
                return Err("select type mismatch".into());
            }
        }
        Inst::Fp { dst, op, a, b } => {
            let want = if op.is_compare() { Ty::I1 } else { Ty::I32 };
            if t(a) != Ty::I32 || t(b) != Ty::I32 || t(dst) != want {
                return Err("fp type mismatch".into());
            }
        }
    }
    Ok(())
}
