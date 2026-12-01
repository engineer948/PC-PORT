// SPDX-License-Identifier: GPL-3.0-or-later
//! Functions, blocks, instructions and terminators, plus a text printer.
//!
//! ## Semantics (normative — the evaluator and the C generator implement exactly this)
//! All arithmetic is on unsigned bit patterns of the operand width `W`, results
//! masked to `W` bits. Operands of a binary op / compare have the same type.
//! - `add/sub/mul/and/or/xor/not/neg`: wrapping two's complement.
//! - `udiv a,b`: `b == 0` → all ones; `urem a,b`: `b == 0` → `a`.
//! - `sdiv a,b`: `b == 0` → all ones (-1); `MIN / -1` → `MIN`.
//!   `srem a,b`: `b == 0` → `a`; `MIN % -1` → `0`; sign follows the dividend.
//! - `shl/lshr a,b`: `b` is an unsigned amount; `b >= W` → `0`.
//!   `ashr a,b`: `b >= W` → all sign bits. Lifters must mask amounts themselves
//!   if their architecture does (e.g. `& 31`).
//! - compares produce `i1`; `s*` compares interpret operands as signed.
//! - `zext/sext` widen, `trunc` narrows (strictly).
//! - `load/store`: size from the value type (not `i1`), address of any integer
//!   type zero-extended to 64 bits, then the [`crate::MemModel`] wrap/endian rules.

use crate::state::{RegFile, RegId, Ty};
use serde::Serialize;
use std::fmt::{self, Write as _};

/// An SSA temporary. Defined exactly once; usable only later in the same block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct Value(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct BlockId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    UDiv,
    SDiv,
    URem,
    SRem,
    And,
    Or,
    Xor,
    Shl,
    LShr,
    AShr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UnOp {
    Not,
    Neg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cond {
    Eq,
    Ne,
    Ult,
    Ule,
    Ugt,
    Uge,
    Slt,
    Sle,
    Sgt,
    Sge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CastOp {
    Zext,
    Sext,
    Trunc,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Inst {
    Const {
        dst: Value,
        value: u64,
    },
    GetReg {
        dst: Value,
        reg: RegId,
    },
    SetReg {
        reg: RegId,
        src: Value,
    },
    Load {
        dst: Value,
        addr: Value,
    },
    Store {
        addr: Value,
        src: Value,
    },
    Bin {
        dst: Value,
        op: BinOp,
        a: Value,
        b: Value,
    },
    Un {
        dst: Value,
        op: UnOp,
        a: Value,
    },
    Cmp {
        dst: Value,
        cond: Cond,
        a: Value,
        b: Value,
    },
    Cast {
        dst: Value,
        op: CastOp,
        src: Value,
    },
    Select {
        dst: Value,
        cond: Value,
        a: Value,
        b: Value,
    },
}

impl Inst {
    pub fn dst(&self) -> Option<Value> {
        match *self {
            Inst::Const { dst, .. }
            | Inst::GetReg { dst, .. }
            | Inst::Load { dst, .. }
            | Inst::Bin { dst, .. }
            | Inst::Un { dst, .. }
            | Inst::Cmp { dst, .. }
            | Inst::Cast { dst, .. }
            | Inst::Select { dst, .. } => Some(dst),
            Inst::SetReg { .. } | Inst::Store { .. } => None,
        }
    }
    pub fn uses(&self) -> Vec<Value> {
        match *self {
            Inst::Const { .. } | Inst::GetReg { .. } => vec![],
            Inst::SetReg { src, .. } => vec![src],
            Inst::Load { addr, .. } => vec![addr],
            Inst::Store { addr, src } => vec![addr, src],
            Inst::Bin { a, b, .. } | Inst::Cmp { a, b, .. } => vec![a, b],
            Inst::Un { a, .. } => vec![a],
            Inst::Cast { src, .. } => vec![src],
            Inst::Select { cond, a, b, .. } => vec![cond, a, b],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Terminator {
    /// Unconditional jump to another block of this function.
    Jump(BlockId),
    /// `cond` must be `i1`.
    Branch {
        cond: Value,
        then_bb: BlockId,
        else_bb: BlockId,
    },
    /// Leave the function: PC := `next_pc` (same type as the PC register).
    Exit { next_pc: Value },
    /// Stop execution (guest halted). PC is whatever the block set.
    Halt,
    /// Stop execution with a trap code (illegal instruction, fault, ...).
    Trap { code: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Block {
    pub id: BlockId,
    /// Guest address this block was lifted from (informational).
    pub guest_addr: Option<u64>,
    pub insts: Vec<Inst>,
    pub term: Terminator,
}

/// A lifted function. `blocks[0]` is the entry block; `blocks[i].id == BlockId(i)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Function {
    /// Must be a valid C identifier suffix; generated by our code (never taken
    /// from binary symbols, which are untrusted).
    pub name: String,
    pub entry_addr: u64,
    pub blocks: Vec<Block>,
    /// Type of every value, indexed by `Value.0`.
    pub value_tys: Vec<Ty>,
}

impl Function {
    pub fn ty(&self, v: Value) -> Ty {
        self.value_tys[v.0 as usize]
    }
    pub fn block(&self, b: BlockId) -> &Block {
        &self.blocks[b.0 as usize]
    }
    pub fn inst_count(&self) -> usize {
        self.blocks.iter().map(|b| b.insts.len() + 1).sum()
    }

    /// Human/AI-readable text form.
    pub fn to_text(&self, rf: &RegFile) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "fn {} @ {:#x} {{", self.name, self.entry_addr);
        for b in &self.blocks {
            match b.guest_addr {
                Some(a) => {
                    let _ = writeln!(s, "bb{}:  ; guest {:#x}", b.id.0, a);
                }
                None => {
                    let _ = writeln!(s, "bb{}:", b.id.0);
                }
            }
            for i in &b.insts {
                let _ = writeln!(s, "  {}", self.inst_text(i, rf));
            }
            let _ = writeln!(s, "  {}", term_text(&b.term));
        }
        s.push_str("}\n");
        s
    }

    fn inst_text(&self, i: &Inst, rf: &RegFile) -> String {
        let d = |v: Value| format!("v{}:{}", v.0, self.ty(v));
        match *i {
            Inst::Const { dst, value } => format!("{} = const {:#x}", d(dst), value),
            Inst::GetReg { dst, reg } => format!("{} = getreg {}", d(dst), rf.get(reg).name),
            Inst::SetReg { reg, src } => format!("setreg {}, v{}", rf.get(reg).name, src.0),
            Inst::Load { dst, addr } => format!("{} = load v{}", d(dst), addr.0),
            Inst::Store { addr, src } => format!("store v{}, v{}", addr.0, src.0),
            Inst::Bin { dst, op, a, b } => {
                format!("{} = {} v{}, v{}", d(dst), lower(&op), a.0, b.0)
            }
            Inst::Un { dst, op, a } => format!("{} = {} v{}", d(dst), lower(&op), a.0),
            Inst::Cmp { dst, cond, a, b } => {
                format!("{} = cmp.{} v{}, v{}", d(dst), lower(&cond), a.0, b.0)
            }
            Inst::Cast { dst, op, src } => format!("{} = {} v{}", d(dst), lower(&op), src.0),
            Inst::Select { dst, cond, a, b } => {
                format!("{} = select v{}, v{}, v{}", d(dst), cond.0, a.0, b.0)
            }
        }
    }
}

fn lower<T: fmt::Debug>(t: &T) -> String {
    format!("{t:?}").to_lowercase()
}

fn term_text(t: &Terminator) -> String {
    match *t {
        Terminator::Jump(b) => format!("jump bb{}", b.0),
        Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } => {
            format!("branch v{}, bb{}, bb{}", cond.0, then_bb.0, else_bb.0)
        }
        Terminator::Exit { next_pc } => format!("exit v{}", next_pc.0),
        Terminator::Halt => "halt".into(),
        Terminator::Trap { code } => format!("trap {code}"),
    }
}
