// SPDX-License-Identifier: GPL-3.0-or-later
//! Toy machine code → IR.

use crate::discover::successors;
use crate::isa::{self, Cc, Op};
use crate::{C, PC, TRAP_ILLEGAL, Z};
use pc_port_core::{CodeImage, FunctionInfo, LiftError};
use pc_port_ir::{BinOp, BlockId, CastOp, Cond, Function, FunctionBuilder, Terminator, Ty, Value};
use std::collections::{BTreeMap, BTreeSet};

struct Ctx {
    b: FunctionBuilder,
    blocks: BTreeMap<u64, BlockId>,
    exits: BTreeMap<u64, BlockId>,
}

impl Ctx {
    fn reg(&mut self, i: u8) -> Value {
        if i == 0 {
            self.b.konst(Ty::I32, 0)
        } else {
            self.b.get_reg(pc_port_ir::RegId(i as u32), Ty::I32)
        }
    }
    fn set(&mut self, i: u8, v: Value) {
        if i != 0 {
            self.b.set_reg(pc_port_ir::RegId(i as u32), v);
        }
    }
    fn imm(&mut self, imm: i16) -> Value {
        self.b.konst(Ty::I32, imm as i32 as u32 as u64)
    }
    fn ea(&mut self, ra: u8, imm: i16) -> Value {
        let base = self.reg(ra);
        let off = self.imm(imm);
        self.b.bin(BinOp::Add, base, off)
    }
    /// Block that continues at guest address `target` (inside or exit).
    fn target(&mut self, target: u64) -> BlockId {
        if let Some(&b) = self.blocks.get(&target) {
            return b;
        }
        if let Some(&b) = self.exits.get(&target) {
            return b;
        }
        let b = self.b.new_block(None);
        self.exits.insert(target, b);
        b
    }
}

pub fn lift(image: &CodeImage, f: &FunctionInfo) -> Result<Function, LiftError> {
    if !f.contains(f.entry) {
        return Err(LiftError::NoCode(f.entry));
    }
    let addrs: BTreeSet<u64> = f.insn_addrs.iter().copied().collect();
    let decode = |a: u64| {
        isa::fetch(image, a)
            .map(isa::decode)
            .ok_or(LiftError::NoCode(a))
    };

    // Leaders: entry, in-function branch targets and fall-throughs after
    // control flow, and instructions not reachable by plain fall-through.
    let mut leaders = BTreeSet::from([f.entry]);
    for &a in &addrs {
        let op = decode(a)?;
        let fall = (a as u32).wrapping_add(4) as u64;
        if matches!(op, Op::B { .. }) {
            for s in successors(&op, a) {
                if addrs.contains(&s) {
                    leaders.insert(s);
                }
            }
        }
        if matches!(op, Op::B { .. } | Op::Halt | Op::Illegal(_)) && addrs.contains(&fall) {
            leaders.insert(fall);
        }
        let prev = (a as u32).wrapping_sub(4) as u64;
        if !addrs.contains(&prev) {
            leaders.insert(a);
        }
    }

    let mut cx = Ctx {
        b: FunctionBuilder::new(f.c_name(), f.entry),
        blocks: BTreeMap::new(),
        exits: BTreeMap::new(),
    };
    // Entry block must be block 0.
    let order: Vec<u64> = std::iter::once(f.entry)
        .chain(leaders.iter().copied().filter(|&l| l != f.entry))
        .collect();
    for &l in &order {
        let id = cx.b.new_block(Some(l));
        cx.blocks.insert(l, id);
    }

    for &l in &order {
        cx.b.switch_to(cx.blocks[&l]);
        let mut pc = l;
        loop {
            let op = decode(pc)?;
            let fall = (pc as u32).wrapping_add(4) as u64;
            if let Some(term) = lift_insn(&mut cx, &op, pc)? {
                cx.b.terminate(term);
                break;
            }
            // Straight-line op: continue unless the next address starts a block or leaves.
            if !addrs.contains(&fall) || leaders.contains(&fall) {
                let t = cx.target(fall);
                cx.b.terminate(Terminator::Jump(t));
                break;
            }
            pc = fall;
        }
    }

    let exits: Vec<(u64, BlockId)> = cx.exits.iter().map(|(&a, &b)| (a, b)).collect();
    for (addr, bb) in exits {
        cx.b.switch_to(bb);
        let v = cx.b.konst(Ty::I32, addr);
        cx.b.terminate(Terminator::Exit { next_pc: v });
    }
    Ok(cx.b.finish())
}

/// Emits IR for one instruction; returns a terminator if it ends the block.
fn lift_insn(cx: &mut Ctx, op: &Op, pc: u64) -> Result<Option<Terminator>, LiftError> {
    let bin = |cx: &mut Ctx, o: BinOp, rd: u8, ra: u8, rb: u8| {
        let a = cx.reg(ra);
        let b = cx.reg(rb);
        let v = cx.b.bin(o, a, b);
        cx.set(rd, v);
    };
    match *op {
        Op::Halt | Op::Illegal(_) => {
            let v = cx.b.konst(Ty::I32, pc);
            cx.b.set_reg(PC, v);
            return Ok(Some(if matches!(op, Op::Halt) {
                Terminator::Halt
            } else {
                Terminator::Trap { code: TRAP_ILLEGAL }
            }));
        }
        Op::Li { rd, imm } => {
            let v = cx.imm(imm);
            cx.set(rd, v);
        }
        Op::Add { rd, ra, rb } => bin(cx, BinOp::Add, rd, ra, rb),
        Op::Sub { rd, ra, rb } => bin(cx, BinOp::Sub, rd, ra, rb),
        Op::And { rd, ra, rb } => bin(cx, BinOp::And, rd, ra, rb),
        Op::Xor { rd, ra, rb } => bin(cx, BinOp::Xor, rd, ra, rb),
        Op::Shl { rd, ra, rb } | Op::Shr { rd, ra, rb } => {
            let a = cx.reg(ra);
            let b = cx.reg(rb);
            let m = cx.b.konst(Ty::I32, 31);
            let amt = cx.b.bin(BinOp::And, b, m);
            let o = if matches!(op, Op::Shl { .. }) {
                BinOp::Shl
            } else {
                BinOp::LShr
            };
            let v = cx.b.bin(o, a, amt);
            cx.set(rd, v);
        }
        Op::Addi { rd, ra, imm } => {
            let v = cx.ea(ra, imm);
            cx.set(rd, v);
        }
        Op::Ldw { rd, ra, imm } => {
            let a = cx.ea(ra, imm);
            let v = cx.b.load(Ty::I32, a);
            cx.set(rd, v);
        }
        Op::Ldb { rd, ra, imm } => {
            let a = cx.ea(ra, imm);
            let byte = cx.b.load(Ty::I8, a);
            let v = cx.b.cast(CastOp::Zext, byte, Ty::I32);
            cx.set(rd, v);
        }
        Op::Stw { rd, ra, imm } => {
            let a = cx.ea(ra, imm);
            let v = cx.reg(rd);
            cx.b.store(a, v);
        }
        Op::Cmp { ra, rb } => {
            let a = cx.reg(ra);
            let b = cx.reg(rb);
            let z = cx.b.cmp(Cond::Eq, a, b);
            let c = cx.b.cmp(Cond::Ult, a, b);
            cx.b.set_reg(Z, z);
            cx.b.set_reg(C, c);
        }
        Op::Divu { rd, ra, rb } => {
            let a = cx.reg(ra);
            let b = cx.reg(rb);
            let zero = cx.b.konst(Ty::I32, 0);
            let is0 = cx.b.cmp(Cond::Eq, b, zero);
            let q = cx.b.bin(BinOp::UDiv, a, b);
            let v = cx.b.select(is0, zero, q);
            cx.set(rd, v);
        }
        Op::B { cc, off } => {
            let taken = cx.target(isa::branch_target(pc, off));
            if cc == Cc::Al {
                return Ok(Some(Terminator::Jump(taken)));
            }
            let fall = cx.target((pc as u32).wrapping_add(4) as u64);
            let cond = match cc {
                Cc::Eq => cx.b.get_reg(Z, Ty::I1),
                Cc::Ltu => cx.b.get_reg(C, Ty::I1),
                Cc::Ne => {
                    let z = cx.b.get_reg(Z, Ty::I1);
                    let zero = cx.b.konst(Ty::I1, 0);
                    cx.b.cmp(Cond::Eq, z, zero)
                }
                Cc::Al => unreachable!(),
            };
            return Ok(Some(Terminator::Branch {
                cond,
                then_bb: taken,
                else_bb: fall,
            }));
        }
    }
    Ok(None)
}
