// SPDX-License-Identifier: GPL-3.0-or-later
//! Convenience builder used by lifters.

use crate::func::*;
use crate::state::{RegId, Ty};

pub struct FunctionBuilder {
    name: String,
    entry_addr: u64,
    blocks: Vec<Option<Block>>,
    pending: Vec<(Option<u64>, Vec<Inst>)>,
    value_tys: Vec<Ty>,
    cur: Option<BlockId>,
}

impl FunctionBuilder {
    pub fn new(name: impl Into<String>, entry_addr: u64) -> Self {
        FunctionBuilder {
            name: name.into(),
            entry_addr,
            blocks: vec![],
            pending: vec![],
            value_tys: vec![],
            cur: None,
        }
    }

    /// Creates a new empty block. The first block created is the entry.
    pub fn new_block(&mut self, guest_addr: Option<u64>) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(None);
        self.pending.push((guest_addr, vec![]));
        id
    }

    pub fn switch_to(&mut self, b: BlockId) {
        assert!(
            self.blocks[b.0 as usize].is_none(),
            "block already terminated"
        );
        self.cur = Some(b);
    }

    fn val(&mut self, ty: Ty) -> Value {
        self.value_tys.push(ty);
        Value(self.value_tys.len() as u32 - 1)
    }
    fn push(&mut self, i: Inst) {
        let b = self.cur.expect("no current block");
        self.pending[b.0 as usize].1.push(i);
    }
    pub fn ty(&self, v: Value) -> Ty {
        self.value_tys[v.0 as usize]
    }

    pub fn konst(&mut self, ty: Ty, value: u64) -> Value {
        let dst = self.val(ty);
        self.push(Inst::Const {
            dst,
            value: value & ty.mask(),
        });
        dst
    }
    pub fn get_reg(&mut self, reg: RegId, ty: Ty) -> Value {
        let dst = self.val(ty);
        self.push(Inst::GetReg { dst, reg });
        dst
    }
    pub fn set_reg(&mut self, reg: RegId, src: Value) {
        self.push(Inst::SetReg { reg, src });
    }
    pub fn load(&mut self, ty: Ty, addr: Value) -> Value {
        let dst = self.val(ty);
        self.push(Inst::Load { dst, addr });
        dst
    }
    pub fn store(&mut self, addr: Value, src: Value) {
        self.push(Inst::Store { addr, src });
    }
    pub fn bin(&mut self, op: BinOp, a: Value, b: Value) -> Value {
        let dst = self.val(self.ty(a));
        self.push(Inst::Bin { dst, op, a, b });
        dst
    }
    pub fn un(&mut self, op: UnOp, a: Value) -> Value {
        let dst = self.val(self.ty(a));
        self.push(Inst::Un { dst, op, a });
        dst
    }
    pub fn cmp(&mut self, cond: Cond, a: Value, b: Value) -> Value {
        let dst = self.val(Ty::I1);
        self.push(Inst::Cmp { dst, cond, a, b });
        dst
    }
    pub fn cast(&mut self, op: CastOp, src: Value, to: Ty) -> Value {
        let dst = self.val(to);
        self.push(Inst::Cast { dst, op, src });
        dst
    }
    /// PS2-style float op (D49); `a`, `b` must be `i32` (unary ops: pass `a`
    /// twice).
    pub fn fp(&mut self, op: FpOp, a: Value, b: Value) -> Value {
        let dst = self.val(if op.is_compare() { Ty::I1 } else { Ty::I32 });
        self.push(Inst::Fp { dst, op, a, b });
        dst
    }
    pub fn select(&mut self, cond: Value, a: Value, b: Value) -> Value {
        let dst = self.val(self.ty(a));
        self.push(Inst::Select { dst, cond, a, b });
        dst
    }

    /// Ends the current block.
    pub fn terminate(&mut self, term: Terminator) {
        let b = self.cur.take().expect("no current block");
        let (guest_addr, insts) = std::mem::take(&mut self.pending[b.0 as usize]);
        self.blocks[b.0 as usize] = Some(Block {
            id: b,
            guest_addr,
            insts,
            term,
        });
    }

    /// Finishes the function. Panics if a block was left unterminated
    /// (a lifter bug); run [`crate::validate`] for semantic checks.
    pub fn finish(self) -> Function {
        let blocks = self
            .blocks
            .into_iter()
            .enumerate()
            .map(|(i, b)| b.unwrap_or_else(|| panic!("block bb{i} not terminated")))
            .collect();
        Function {
            name: self.name,
            entry_addr: self.entry_addr,
            blocks,
            value_tys: self.value_tys,
        }
    }
}
