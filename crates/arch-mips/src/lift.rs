// SPDX-License-Identifier: GPL-3.0-or-later
//! MIPS R5900 integer core: machine code → IR (`docs/ARCH_MIPS.md` §6).
//!
//! The lifted function must behave exactly like the reference interpreter
//! ([`crate::interp`]) stepped while `pc` is inside the function's instruction
//! set (the difftest contract). Key points:
//!
//! - `pc`/`npc`/`ds` are not tracked inside the function; every exit and every
//!   trap materializes them (exit: `npc = pc + 4`, `ds = 0`; trap: the values
//!   the oracle has *before* the trapping instruction).
//! - A branch's condition (and a `jr`/`jalr` target) is computed before its
//!   delay slot; the link register is written at the branch, before the slot.
//!   The slot is lifted inline in every successor path where it executes
//!   (taken path; not-taken path unless *likely*).
//! - A dynamic target (`jr`/`jalr`) is kept in the `npc` register (which is
//!   exactly the oracle's state while the slot executes) and dispatched after
//!   the slot: a block start inside the function continues there, anything
//!   else exits with the exact oracle state at the target (D111). Exiting at
//!   an address inside the function is a prefix of the oracle run; the
//!   runtime resumes there and the differential tests finish such a run in
//!   the oracle (`pc_port_difftest::resume_inside`). Before D111 every
//!   instruction of a function with a dynamic jump was a block, so every one
//!   was a dispatch target — which made each instruction a control-flow merge
//!   point and kept the C compiler from optimizing across instructions.
//! - Static branch/jump targets inside the set are jumps; outside, exits. This
//!   includes calls (`jal`, `bltzal`, ...): a call into the function's own
//!   instruction set (e.g. direct recursion) is a jump, because the oracle
//!   keeps stepping there.
//! - Trap checks happen before any write of the instruction. Since IR values
//!   are block-local, the instruction's result is recomputed (from unchanged
//!   registers) in the continuation block after the check.

use crate::isa::{
    self, Alu3, AluImm, Bc1, Br1, Br2, Div, Fpu, Mem, Mul, Op, Shift, ShiftV, TrapI, TrapR,
    VuArith, VuSrc,
};
use crate::{
    CLK, CLK_LIMIT, DS, HI, LO, NPC, PC, TRAP_ADEL, TRAP_ADES, TRAP_BREAK, TRAP_OV, TRAP_RI,
    TRAP_SYSCALL, TRAP_TR,
};
use pc_port_core::{CodeImage, FunctionInfo, LiftError};
use pc_port_ir::{
    BinOp, BlockId, CastOp, Cond, Function, FunctionBuilder, RegId, Terminator, Ty, UnOp, Value,
};
use std::collections::{BTreeMap, BTreeSet};

/// Deliberate lifter bugs, used only by mutation tests to prove the
/// differential tests are not vacuous. Never use outside tests.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutation {
    None,
    /// Do not lift the delay slot on the taken path.
    DropTakenSlot,
    /// Evaluate conditional-branch conditions after the delay slot.
    CondAfterSlot,
    /// Swap the Z and S bit positions of the VU0 MAC flag.
    VuMacSwapZs,
    /// Do not OR the sticky bits (6..9) into the VU0 status flag.
    VuDropSticky,
    /// Count one instruction too many at every clock flush (D83).
    ClkOffByOne,
    /// No clock check on loop back edges (D83).
    NoLoopCheck,
}

/// Lifts one discovered function.
pub fn lift(image: &CodeImage, f: &FunctionInfo) -> Result<Function, LiftError> {
    lift_mutated(image, f, Mutation::None)
}

/// [`lift`] with an optional deliberate bug (mutation tests only).
#[doc(hidden)]
pub fn lift_mutated(
    image: &CodeImage,
    f: &FunctionInfo,
    mutation: Mutation,
) -> Result<Function, LiftError> {
    if !f.contains(f.entry) {
        return Err(LiftError::NoCode(f.entry));
    }
    let mut ops = BTreeMap::new();
    for &a in &f.insn_addrs {
        let a32 = u32::try_from(a)
            .map_err(|_| LiftError::Other(format!("address {a:#x} is not 32-bit")))?;
        let w = isa::fetch(image, a).ok_or(LiftError::NoCode(a))?;
        ops.insert(a32, isa::decode(w));
    }
    let entry = f.entry as u32;
    let leaders = leaders(&ops, entry);
    let mut branch_at = BTreeSet::new();
    for (&a, op) in &ops {
        if op.is_branch() {
            let cands = [Some(a.wrapping_add(4)), static_target(op, a)];
            for c in cands.into_iter().flatten() {
                if crate::interp::slot_is_branch(image, c) {
                    branch_at.insert(c);
                }
            }
        }
    }

    let mut lf = Lifter {
        b: FunctionBuilder::new(f.c_name(), f.entry),
        ops,
        leaders,
        blocks: BTreeMap::new(),
        exits: BTreeMap::new(),
        deferred: Vec::new(),
        dispatch: None,
        mutation,
        pending: 0,
        loop_checks: BTreeMap::new(),
        branch_at,
        slot_depth: 0,
        slot_dispatch: None,
    };
    // Entry block must be block 0.
    let order: Vec<u32> = std::iter::once(entry)
        .chain(lf.leaders.iter().copied().filter(|&l| l != entry))
        .collect();
    for &l in &order {
        let id = lf.b.new_block(Some(l as u64));
        lf.blocks.insert(l, id);
    }
    for &l in &order {
        lf.b.switch_to(lf.blocks[&l]);
        let mut pc = l;
        loop {
            let op = lf.ops[&pc];
            if !lf.lift_op(&op, At { pc, slot: None })? {
                break;
            }
            lf.pending += 1;
            let next = pc.wrapping_add(4);
            if lf.ops.contains_key(&next) && !lf.leaders.contains(&next) {
                pc = next;
                continue;
            }
            let t = lf.goto(next)?;
            lf.term(Terminator::Jump(t));
            break;
        }
    }
    lf.lift_slot_dispatch()?;
    lf.finish_deferred();
    Ok(lf.b.finish())
}

/// Static target of a branch/jump (`None` for `jr`/`jalr`).
fn static_target(op: &Op, pc: u32) -> Option<u32> {
    match *op {
        Op::Br2 { off, .. } | Op::Br1 { off, .. } | Op::Bc1 { off, .. } | Op::Bc0 { off, .. } => {
            Some(isa::branch_target(pc, off))
        }
        Op::J { index, .. } => Some(isa::jump_target(pc, index)),
        _ => None,
    }
}

/// Block leaders: the entry, in-function static targets, the address after a
/// branch's delay slot, the address after an always-trapping instruction, and
/// addresses not reachable by fall-through. Dynamic jumps dispatch to these
/// only (D111).
fn leaders(ops: &BTreeMap<u32, Op>, entry: u32) -> BTreeSet<u32> {
    let mut l = BTreeSet::from([entry]);
    let has_slot_branch = ops
        .iter()
        .any(|(&a, o)| o.is_branch() && ops.get(&a.wrapping_add(4)).is_some_and(|s| s.is_branch()));
    for (&a, op) in ops {
        if op.is_branch() {
            if let Some(t) = static_target(op, a) {
                if ops.contains_key(&t) {
                    l.insert(t);
                }
            }
            let after = a.wrapping_add(8);
            if ops.contains_key(&after) {
                l.insert(after);
            }
            // A branch chain through delay slots may continue right after
            // any static target (D94: e.g. a not-taken branch in a slot).
            // (Only when some branch sits in a slot.)
            if let Some(t) = static_target(op, a) {
                if has_slot_branch && ops.contains_key(&t.wrapping_add(4)) {
                    l.insert(t.wrapping_add(4));
                }
            }
        }
        let next = a.wrapping_add(4);
        if matches!(
            op,
            Op::Reserved(_)
                | Op::Syscall { .. }
                | Op::Break { .. }
                | Op::VuCallms { .. }
                | Op::VuCallmsr
                | Op::Ctc2 { rd: 31, .. }
        ) && ops.contains_key(&next)
        {
            l.insert(next);
        }
        if !ops.contains_key(&a.wrapping_sub(4)) {
            l.insert(a);
        }
    }
    l
}

/// Where the oracle's `npc` comes from while a delay slot executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Npc {
    Const(u32),
    /// Already in the `npc` register (dynamic `jr`/`jalr` target).
    Reg,
}

/// Position of the instruction being lifted.
#[derive(Clone, Copy, Debug)]
struct At {
    pc: u32,
    /// `Some(npc)` = executing as a delay slot (oracle state `ds = 1`, `npc`).
    slot: Option<Npc>,
}

/// Branch target: known address or the value in the `npc` register.
#[derive(Clone, Copy, Debug)]
enum Target {
    Static(u32),
    Dynamic,
}

/// A block whose contents are emitted at the end.
enum Deferred {
    /// Set `pc`, `npc` (unless `Npc::Reg`) and `ds`, then exit to `pc`.
    Exit {
        bb: BlockId,
        pc: u32,
        npc: Npc,
        ds: bool,
    },
    /// Set `pc`, `npc` (unless `Npc::Reg`) and `ds`, then trap.
    Trap { bb: BlockId, at: At, code: u32 },
    /// `if clk >= clk_limit { exit } else { body }` (loop back edge, D83).
    LoopCheck {
        bb: BlockId,
        body: BlockId,
        exit: BlockId,
    },
}

struct Lifter {
    b: FunctionBuilder,
    ops: BTreeMap<u32, Op>,
    leaders: BTreeSet<u32>,
    blocks: BTreeMap<u32, BlockId>,
    /// Normal exits (`npc = pc + 4`, `ds = 0`) by target address.
    exits: BTreeMap<u32, BlockId>,
    deferred: Vec<Deferred>,
    dispatch: Option<BlockId>,
    mutation: Mutation,
    /// Completed instructions of the current block not yet added to `clk`
    /// (D83). Flushed before every terminator and memory access, so a trap
    /// path counts exactly the steps before the trapping one.
    pending: u64,
    /// Loop-exit checks by back-edge target (D83).
    loop_checks: BTreeMap<u32, BlockId>,
    /// Addresses (slots and static targets of the function's branches) whose
    /// instruction in the image is a branch, also outside the function (for
    /// the BC1 delay-slot quirk, D94).
    branch_at: BTreeSet<u32>,
    /// Nesting of branches lifted inside delay slots (D94).
    slot_depth: u32,
    /// Root of the "run the instruction at `pc` as a delay slot, then go to
    /// `npc`" dispatch (both in registers; D94), and its per-address blocks.
    slot_dispatch: Option<BlockId>,
}

/// Branch chains (a branch in the slot of a branch in the slot of ...) deeper
/// than this exit to the runtime with the exact oracle state (D94).
const MAX_SLOT_DEPTH: u32 = 8;

impl Lifter {
    // ---- small helpers -------------------------------------------------

    fn k64(&mut self, v: u64) -> Value {
        self.b.konst(Ty::I64, v)
    }
    fn k32(&mut self, v: u32) -> Value {
        self.b.konst(Ty::I32, v as u64)
    }
    /// Reads GPR `r` (r0 reads 0).
    fn gpr(&mut self, r: u8) -> Value {
        if r == 0 {
            self.k64(0)
        } else {
            self.b.get_reg(RegId(r as u32), Ty::I64)
        }
    }
    /// Writes GPR `r` (writes to r0 are dropped).
    fn set_gpr(&mut self, r: u8, v: Value) {
        if r != 0 {
            self.b.set_reg(RegId(r as u32), v);
        }
    }
    fn lo32(&mut self, v: Value) -> Value {
        self.b.cast(CastOp::Trunc, v, Ty::I32)
    }
    fn sx64(&mut self, v: Value) -> Value {
        self.b.cast(CastOp::Sext, v, Ty::I64)
    }
    fn zx64(&mut self, v: Value) -> Value {
        self.b.cast(CastOp::Zext, v, Ty::I64)
    }
    /// Low 32 bits of GPR `r`.
    fn gpr32(&mut self, r: u8) -> Value {
        let v = self.gpr(r);
        self.lo32(v)
    }
    /// `v < 0` (signed), any width.
    fn is_neg(&mut self, v: Value) -> Value {
        let zero = self.b.konst(self.b.ty(v), 0);
        self.b.cmp(Cond::Slt, v, zero)
    }
    fn bool64(&mut self, c: Value) -> Value {
        self.zx64(c)
    }

    // ---- clock (D83) --------------------------------------------------

    /// Adds the pending instruction count to `clk`.
    fn flush_clk(&mut self) {
        if self.pending == 0 {
            return;
        }
        let n = if self.mutation == Mutation::ClkOffByOne {
            self.pending + 1
        } else {
            self.pending
        };
        self.pending = 0;
        let c = self.b.get_reg(CLK, Ty::I64);
        let k = self.k64(n);
        let v = self.b.bin(BinOp::Add, c, k);
        self.b.set_reg(CLK, v);
    }
    /// Ends the current block (after flushing the clock).
    fn term(&mut self, t: Terminator) {
        self.flush_clk();
        self.b.terminate(t);
    }
    /// Memory accesses see the exact clock (device reads, D83).
    fn load(&mut self, ty: Ty, a: Value) -> Value {
        self.flush_clk();
        self.b.load(ty, a)
    }
    fn store(&mut self, a: Value, v: Value) {
        self.flush_clk();
        self.b.store(a, v)
    }
    /// `clk >= clk_limit` (unsigned).
    fn clk_due(&mut self) -> Value {
        let c = self.b.get_reg(CLK, Ty::I64);
        let l = self.b.get_reg(CLK_LIMIT, Ty::I64);
        self.b.cmp(Cond::Uge, c, l)
    }
    /// Successor block for a taken static branch at `from` to `t`: a back edge
    /// inside the function (`t <= from`) goes through a clock check that exits
    /// to `t` when `clk >= clk_limit` (every loop has such an edge or a
    /// dynamic jump), so long-running native loops reach the runtime.
    fn edge(&mut self, t: u32, from: u32) -> Result<BlockId, LiftError> {
        if t > from || !self.ops.contains_key(&t) || self.mutation == Mutation::NoLoopCheck {
            return self.goto(t);
        }
        if let Some(&b) = self.loop_checks.get(&t) {
            return Ok(b);
        }
        let body = self.goto(t)?;
        let exit = self.special_exit(t, Npc::Const(t.wrapping_add(4)), false);
        let bb = self.b.new_block(None);
        self.loop_checks.insert(t, bb);
        self.deferred.push(Deferred::LoopCheck { bb, body, exit });
        Ok(bb)
    }

    // ---- control flow helpers ----------------------------------------

    /// Block that continues normally at `addr` (`npc = addr + 4`, `ds = 0`).
    fn goto(&mut self, addr: u32) -> Result<BlockId, LiftError> {
        if self.ops.contains_key(&addr) {
            return self.blocks.get(&addr).copied().ok_or_else(|| {
                LiftError::Other(format!("internal: {addr:#x} is not a block leader"))
            });
        }
        if let Some(&b) = self.exits.get(&addr) {
            return Ok(b);
        }
        let bb = self.b.new_block(None);
        self.exits.insert(addr, bb);
        self.deferred.push(Deferred::Exit {
            bb,
            pc: addr,
            npc: Npc::Const(addr.wrapping_add(4)),
            ds: false,
        });
        Ok(bb)
    }

    /// Exit block with an arbitrary oracle state (delay slot outside the set).
    fn special_exit(&mut self, pc: u32, npc: Npc, ds: bool) -> BlockId {
        let bb = self.b.new_block(None);
        self.deferred.push(Deferred::Exit { bb, pc, npc, ds });
        bb
    }

    /// Root of the dynamic-target dispatch (reads the target from `npc`).
    fn dispatch(&mut self) -> BlockId {
        if let Some(b) = self.dispatch {
            return b;
        }
        let b = self.b.new_block(None);
        self.dispatch = Some(b);
        b
    }

    /// Ends the current block with `if cond { trap(code) }`, continuing in a
    /// fresh block. Nothing of the instruction may be written before this.
    fn trap_if(&mut self, cond: Value, code: u32, at: At) {
        let tb = self.b.new_block(Some(at.pc as u64));
        let cont = self.b.new_block(Some(at.pc as u64));
        self.term(Terminator::Branch {
            cond,
            then_bb: tb,
            else_bb: cont,
        });
        self.deferred.push(Deferred::Trap { bb: tb, at, code });
        self.b.switch_to(cont);
    }

    /// Unconditional trap: ends the current block.
    fn trap_now(&mut self, code: u32, at: At) {
        self.emit_state(at.pc, at_npc(at), at.slot.is_some());
        self.term(Terminator::Trap { code });
    }

    fn emit_state(&mut self, pc: u32, npc: Npc, ds: bool) -> Value {
        let p = self.k32(pc);
        self.b.set_reg(PC, p);
        if let Npc::Const(n) = npc {
            let n = self.k32(n);
            self.b.set_reg(NPC, n);
        }
        let d = self.b.konst(Ty::I1, ds as u64);
        self.b.set_reg(DS, d);
        p
    }

    /// Root of the slot dispatch (D94): `pc` holds the address to run as a
    /// delay slot, `npc` where to go afterwards.
    fn slot_dispatch(&mut self) -> BlockId {
        if let Some(b) = self.slot_dispatch {
            return b;
        }
        let b = self.b.new_block(None);
        self.slot_dispatch = Some(b);
        b
    }

    /// Emits the slot dispatch if used: one block per instruction that lifts
    /// it as a delay slot (`npc` in the register) and continues at the
    /// dynamic `npc`; a `pc` outside the function exits with `ds = 1`.
    fn lift_slot_dispatch(&mut self) -> Result<(), LiftError> {
        let Some(root) = self.slot_dispatch else {
            return Ok(());
        };
        let addrs: Vec<u32> = self.ops.keys().copied().collect();
        let mut hits = BTreeMap::new();
        for &a in &addrs {
            let bb = self.b.new_block(Some(a as u64));
            hits.insert(a, bb);
            self.b.switch_to(bb);
            let op = self.ops[&a];
            let at = At {
                pc: a,
                slot: Some(Npc::Reg),
            };
            if self.lift_op(&op, at)? {
                self.pending += 1;
                let d = self.dispatch();
                self.term(Terminator::Jump(d));
            }
        }
        let miss = self.b.new_block(None);
        self.b.switch_to(miss);
        let p = self.b.get_reg(PC, Ty::I32);
        let d = self.b.konst(Ty::I1, 1);
        self.b.set_reg(DS, d);
        self.term(Terminator::Exit { next_pc: p });
        self.build_search(root, PC, &addrs, &hits, miss);
        Ok(())
    }

    fn finish_deferred(&mut self) {
        for d in std::mem::take(&mut self.deferred) {
            match d {
                Deferred::Exit { bb, pc, npc, ds } => {
                    self.b.switch_to(bb);
                    let p = self.emit_state(pc, npc, ds);
                    self.term(Terminator::Exit { next_pc: p });
                }
                Deferred::Trap { bb, at, code } => {
                    self.b.switch_to(bb);
                    self.trap_now(code, at);
                }
                Deferred::LoopCheck { bb, body, exit } => {
                    self.b.switch_to(bb);
                    let due = self.clk_due();
                    self.term(Terminator::Branch {
                        cond: due,
                        then_bb: exit,
                        else_bb: body,
                    });
                }
            }
        }
        if let Some(root) = self.dispatch {
            // Only block starts are dispatch targets (D111).
            let addrs: Vec<u32> = self.blocks.keys().copied().collect();
            let dyn_exit = self.b.new_block(None);
            // A dynamic jump may close a loop too (D83): leave when due.
            let search = self.b.new_block(None);
            self.b.switch_to(root);
            let due = self.clk_due();
            self.term(Terminator::Branch {
                cond: due,
                then_bb: dyn_exit,
                else_bb: search,
            });
            let hits = self.blocks.clone();
            self.build_search(search, NPC, &addrs, &hits, dyn_exit);
            // Dynamic exit: pc = npc (the target), npc = pc + 4, ds = 0.
            self.b.switch_to(dyn_exit);
            let t = self.b.get_reg(NPC, Ty::I32);
            self.b.set_reg(PC, t);
            let four = self.k32(4);
            let n = self.b.bin(BinOp::Add, t, four);
            self.b.set_reg(NPC, n);
            let d = self.b.konst(Ty::I1, 0);
            self.b.set_reg(DS, d);
            self.term(Terminator::Exit { next_pc: t });
        }
    }

    /// Binary search over the (sorted, non-empty) instruction addresses on the
    /// address held in register `reg` (`npc` or `pc`), jumping to `hits[a]`.
    fn build_search(
        &mut self,
        bb: BlockId,
        reg: RegId,
        addrs: &[u32],
        hits: &BTreeMap<u32, BlockId>,
        miss: BlockId,
    ) {
        self.b.switch_to(bb);
        let t = self.b.get_reg(reg, Ty::I32);
        if let [a] = addrs {
            let c = self.k32(*a);
            let eq = self.b.cmp(Cond::Eq, t, c);
            let hit = hits[a];
            self.term(Terminator::Branch {
                cond: eq,
                then_bb: hit,
                else_bb: miss,
            });
            return;
        }
        let mid = addrs.len() / 2;
        let c = self.k32(addrs[mid]);
        let lt = self.b.cmp(Cond::Ult, t, c);
        let l = self.b.new_block(None);
        let r = self.b.new_block(None);
        self.term(Terminator::Branch {
            cond: lt,
            then_bb: l,
            else_bb: r,
        });
        self.build_search(l, reg, &addrs[..mid], hits, miss);
        self.build_search(r, reg, &addrs[mid..], hits, miss);
    }

    // ---- instructions ------------------------------------------------

    /// Lifts one instruction into the current block. Returns `false` if the
    /// block was terminated (control flow handled completely).
    fn lift_op(&mut self, op: &Op, at: At) -> Result<bool, LiftError> {
        if op.is_branch() {
            match at.slot {
                None => self.lift_branch(op, at.pc)?,
                Some(Npc::Const(n)) if self.slot_depth < MAX_SLOT_DEPTH => {
                    self.slot_depth += 1;
                    let r = self.lift_branch_in_slot(op, at.pc, n);
                    self.slot_depth -= 1;
                    r?;
                }
                // The outer target is dynamic: run this branch, then leave
                // to that target with the oracle's exact state.
                Some(Npc::Reg) => self.lift_branch_in_dyn_slot(op, at.pc)?,
                // Chain too deep: leave before this branch with the oracle's
                // state; the runtime's interpreter continues (it handles
                // `ds = 1`).
                Some(npc) => {
                    let e = self.special_exit(at.pc, npc, true);
                    self.term(Terminator::Jump(e));
                }
            }
            return Ok(false);
        }
        match *op {
            Op::Alu3 { op, rd, rs, rt } => self.alu3(op, rd, rs, rt, at),
            Op::Shift { op, rd, rt, sa } => self.shift(op, rd, rt, sa),
            Op::ShiftV { op, rd, rt, rs } => self.shiftv(op, rd, rt, rs),
            Op::AluImm { op, rt, rs, imm } => self.aluimm(op, rt, rs, imm, at),
            Op::Lui { rt, imm } => {
                let v = self.k64(crate::interp::sx32((imm as u64) << 16));
                self.set_gpr(rt, v);
            }
            Op::Mul { op, rd, rs, rt } => self.mul(op, rd, rs, rt),
            Op::Div { op, rs, rt } => self.div(op, rs, rt),
            Op::Qmfc2 { rt, fd, .. } => {
                let (lo, hi) = self.vf(fd);
                if rt != 0 {
                    self.set_gpr(rt, lo);
                    self.b.set_reg(crate::gpr_hi(rt), hi);
                }
            }
            Op::Qmtc2 { rt, fd, .. } => {
                let lo = self.gpr(rt);
                let hi = if rt == 0 {
                    self.k64(0)
                } else {
                    self.b.get_reg(crate::gpr_hi(rt), Ty::I64)
                };
                self.set_vf(fd, lo, hi);
            }
            Op::Mfhi1 { rd } => {
                let v = self.b.get_reg(crate::HI1, Ty::I64);
                self.set_gpr(rd, v);
            }
            Op::Mflo1 { rd } => {
                let v = self.b.get_reg(crate::LO1, Ty::I64);
                self.set_gpr(rd, v);
            }
            Op::Mthi1 { rs } => {
                let v = self.gpr(rs);
                self.b.set_reg(crate::HI1, v);
            }
            Op::Mtlo1 { rs } => {
                let v = self.gpr(rs);
                self.b.set_reg(crate::LO1, v);
            }
            Op::Pmfhl { rd, fmt } => self.pmfhl(rd, fmt),
            Op::Pmthl { rs } => self.pmthl(rs),
            Op::Mmi { op, rd, rs, rt } => self.mmi(op, rd, rs, rt),
            Op::Plzcw { rd, rs } => {
                let x = self.gpr(rs);
                let lo = self.lo32(x);
                let hi = self.lshr_k(x, 32);
                let hi = self.lo32(hi);
                let a = self.lzc_minus1(lo);
                let b = self.lzc_minus1(hi);
                let a = self.zx64(a);
                let b = self.zx64(b);
                let b = self.shl_k(b, 32);
                let v = self.or(a, b);
                self.set_gpr(rd, v);
            }
            Op::Mfc1 { rt, fs } => {
                let v = self.b.get_reg(crate::fpr(fs), Ty::I32);
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Mtc1 { rt, fs } => {
                let v = self.gpr32(rt);
                self.b.set_reg(crate::fpr(fs), v);
            }
            Op::Cfc1 { rt, fs } => {
                // D93: fs 0..15 read FCR0, 16..31 read FCR31 (masked).
                let v = if fs < 16 {
                    self.k32(crate::FCR0_VALUE)
                } else {
                    let f = self.b.get_reg(crate::FCR31, Ty::I32);
                    let m = self.k32(crate::FCR31_READ_MASK);
                    let f = self.b.bin(BinOp::And, f, m);
                    let ones = self.k32(crate::FCR31_READ_ONES);
                    self.b.bin(BinOp::Or, f, ones)
                };
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Ctc1 { rt, fs } => {
                if fs >= 16 {
                    let v = self.gpr32(rt);
                    self.b.set_reg(crate::FCR31, v);
                }
            }
            Op::Fpu { op, fd, fs, ft } => self.fpu(op, fd, fs, ft),
            Op::Mfc0 { rt, rd } if rd == crate::COP0_COUNT => {
                // `clk + 1`, exact inside a native run (D106).
                self.flush_clk();
                let c = self.b.get_reg(CLK, Ty::I64);
                let one = self.k64(1);
                let c = self.b.bin(BinOp::Add, c, one);
                let v = self.lo32(c);
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Mfc0 { rt, rd } => {
                let v = self.b.get_reg(crate::cop0(rd), Ty::I32);
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Mtc0 { rt, rd } => {
                let v = self.gpr32(rt);
                self.b.set_reg(crate::cop0(rd), v);
            }
            Op::Mfps { rt, .. } => {
                let v = self.b.get_reg(crate::PCCR, Ty::I32);
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Mtps { rt, reg } => {
                if reg == 0 {
                    let v = self.gpr32(rt);
                    let m = self.k32(crate::PCCR_MASK);
                    let v = self.b.bin(BinOp::And, v, m);
                    self.b.set_reg(crate::PCCR, v);
                }
            }
            Op::Mfpc { rt, reg } => {
                let v = self.b.get_reg(crate::pcr(reg), Ty::I32);
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Mtpc { rt, reg } => {
                let v = self.gpr32(rt);
                self.b.set_reg(crate::pcr(reg), v);
            }
            Op::Mfhi { rd } => {
                let v = self.b.get_reg(HI, Ty::I64);
                self.set_gpr(rd, v);
            }
            Op::Mflo { rd } => {
                let v = self.b.get_reg(LO, Ty::I64);
                self.set_gpr(rd, v);
            }
            Op::Mthi { rs } => {
                let v = self.gpr(rs);
                self.b.set_reg(HI, v);
            }
            Op::Mtlo { rs } => {
                let v = self.gpr(rs);
                self.b.set_reg(LO, v);
            }
            Op::Mem { op, rt, base, imm } => self.mem(op, rt, base, imm, at),
            Op::Syscall { .. } => {
                self.trap_now(TRAP_SYSCALL, at);
                return Ok(false);
            }
            Op::Break { .. } => {
                self.trap_now(TRAP_BREAK, at);
                return Ok(false);
            }
            Op::Sync { .. } | Op::NoEffect { .. } => {}
            // Status.EIE (D119), as the oracle.
            Op::Ei | Op::Di => {
                let r = crate::cop0(crate::COP0_STATUS);
                let s = self.b.get_reg(r, Ty::I32);
                let v = if *op == Op::Ei {
                    let m = self.k32(crate::STATUS_EIE);
                    self.b.bin(BinOp::Or, s, m)
                } else {
                    let m = self.k32(!crate::STATUS_EIE);
                    self.b.bin(BinOp::And, s, m)
                };
                self.b.set_reg(r, v);
            }
            Op::TrapR { op, rs, rt, .. } => {
                let a = self.gpr(rs);
                let b = self.gpr(rt);
                let cond = match op {
                    TrapR::Tge => Cond::Sge,
                    TrapR::Tgeu => Cond::Uge,
                    TrapR::Tlt => Cond::Slt,
                    TrapR::Tltu => Cond::Ult,
                    TrapR::Teq => Cond::Eq,
                    TrapR::Tne => Cond::Ne,
                };
                let hit = self.b.cmp(cond, a, b);
                self.trap_if(hit, TRAP_TR, at);
            }
            Op::TrapI { op, rs, imm } => {
                let a = self.gpr(rs);
                let b = self.k64(imm as i64 as u64);
                let cond = match op {
                    TrapI::Tgei => Cond::Sge,
                    TrapI::Tgeiu => Cond::Uge,
                    TrapI::Tlti => Cond::Slt,
                    TrapI::Tltiu => Cond::Ult,
                    TrapI::Teqi => Cond::Eq,
                    TrapI::Tnei => Cond::Ne,
                };
                let hit = self.b.cmp(cond, a, b);
                self.trap_if(hit, TRAP_TR, at);
            }
            Op::Vu {
                op,
                src,
                acc,
                dest,
                fd,
                fs,
                ft,
            } => self.vu(op, src, acc, dest, fd, fs, ft),
            Op::VuUn { op, dest, ft, fs } => self.vu_unary(op, dest, ft, fs),
            Op::VuClip { fs, ft } => self.vu_clip(fs, ft),
            Op::VuDiv {
                op,
                fs,
                fsf,
                ft,
                ftf,
            } => self.vu_div(op, fs, fsf, ft, ftf),
            Op::VuNop { .. } => {}
            Op::VuMtir { it, fs, fsf } => {
                let (lo, hi) = self.vf(fs);
                let l = self.lanes(lo, hi)[fsf as usize & 3];
                let v = self.b.cast(CastOp::Trunc, l, Ty::I16);
                self.set_vi(it, v);
            }
            Op::VuMfir { dest, ft, is } => {
                let v16 = self.vi(is);
                let v = self.b.cast(CastOp::Sext, v16, Ty::I32);
                let (lo, hi) = self.vf(ft);
                let mut l = self.lanes(lo, hi);
                for (i, x) in l.iter_mut().enumerate() {
                    if dest & pc_port_ir::ps2vu::lane_bit(i) != 0 {
                        *x = v;
                    }
                }
                let (lo, hi) = self.pack_lanes(l);
                self.set_vf(ft, lo, hi);
            }
            Op::VuMem { op, dest, vf, vi } => self.vu_mem(op, dest, vf, vi),
            Op::VuR {
                op,
                dest,
                ft,
                fs,
                fsf,
            } => self.vu_r(op, dest, ft, fs, fsf),
            Op::VuIalu { op, id, is, it } => {
                let a = self.vi(is);
                let b = self.vi(it);
                let bop = match op {
                    isa::VuIalu::Add => BinOp::Add,
                    isa::VuIalu::Sub => BinOp::Sub,
                    isa::VuIalu::And => BinOp::And,
                    isa::VuIalu::Or => BinOp::Or,
                };
                let r = self.b.bin(bop, a, b);
                self.set_vi(id, r);
            }
            Op::VuIaddi { it, is, imm } => {
                let a = self.vi(is);
                let k = self.b.konst(Ty::I16, imm as i16 as u16 as u64);
                let r = self.b.bin(BinOp::Add, a, k);
                self.set_vi(it, r);
            }
            Op::VuCallms { .. } | Op::VuCallmsr | Op::Ctc2 { rd: 31, .. } => {
                self.trap_now(crate::TRAP_VU, at);
                return Ok(false);
            }
            Op::Cfc2 { rt, rd, .. } => {
                let v = match rd {
                    0..=15 => {
                        let x = self.vi(rd);
                        self.b.cast(CastOp::Zext, x, Ty::I32)
                    }
                    16 => self.b.get_reg(crate::VU0_STATUS, Ty::I32),
                    17 => self.b.get_reg(crate::VU0_MAC, Ty::I32),
                    18 => self.b.get_reg(crate::VU0_CLIP, Ty::I32),
                    20 => self.b.get_reg(crate::VU0_R, Ty::I32),
                    21 => self.b.get_reg(crate::VU0_I, Ty::I32),
                    22 => self.b.get_reg(crate::VU0_Q, Ty::I32),
                    19 => self.k32(crate::VU0_CR19_VALUE),
                    24 => self.k32(crate::VU0_CR24_VALUE),
                    26 => self.b.get_reg(crate::VU0_TPC, Ty::I32),
                    27 => self.b.get_reg(crate::VU0_CMSAR0, Ty::I32),
                    31 => self.b.get_reg(crate::VU0_CMSAR1, Ty::I32),
                    _ => self.k32(0),
                };
                let v = self.sx64(v);
                self.set_gpr(rt, v);
            }
            Op::Ctc2 { rt, rd, .. } => self.ctc2(rt, rd),
            // MMI part 2 (D66).
            Op::Pperm { op, rd, rs, rt } => self.pperm(op, rd, rs, rt),
            Op::Pshift { op, rd, rt, sa } => self.pshift(op, rd, rt, sa),
            Op::Philo { op, rd, rs, rt } => self.philo(op, rd, rs, rt),
            Op::Qfsrv { rd, rs, rt } => self.qfsrv(rd, rs, rt),
            Op::Mfsa { rd } => {
                let sa = self.b.get_reg(crate::SA, Ty::I32);
                let sa = self.zx64(sa);
                let v = self.and_k(sa, crate::mmi2::SA_MASK as u64);
                self.set_gpr(rd, v);
            }
            Op::Mtsa { rs } => {
                let v = self.gpr(rs);
                let v = self.and_k(v, crate::mmi2::SA_MASK as u64);
                self.set_sa(v);
            }
            Op::Mtsab { rs, imm } => {
                let v = self.gpr(rs);
                let v = self.xor_k(v, imm as u64);
                let v = self.and_k(v, 15);
                self.set_sa(v);
            }
            Op::Mtsah { rs, imm } => {
                let v = self.gpr(rs);
                let v = self.xor_k(v, imm as u64);
                let v = self.and_k(v, 7);
                let v = self.shl_k(v, 1);
                self.set_sa(v);
            }
            Op::Reserved(_) => {
                self.trap_now(TRAP_RI, at);
                return Ok(false);
            }
            Op::Eret => {
                // Left to the interpreter (D102): exit with the state just
                // before the ERET.
                let p = self.emit_state(at.pc, at_npc(at), at.slot.is_some());
                self.term(Terminator::Exit { next_pc: p });
                return Ok(false);
            }
            Op::Br2 { .. }
            | Op::Br1 { .. }
            | Op::Bc1 { .. }
            | Op::Bc0 { .. }
            | Op::J { .. }
            | Op::Jr { .. }
            | Op::Jalr { .. } => {
                unreachable!("handled above")
            }
        }
        Ok(true)
    }

    /// Signed-overflow condition of `a op b = r` (`op` = add or sub), any width.
    fn overflow(&mut self, sub: bool, a: Value, b: Value, r: Value) -> Value {
        // add: (a ^ r) & (b ^ r) < 0;  sub: (a ^ b) & (a ^ r) < 0.
        let ar = self.b.bin(BinOp::Xor, a, r);
        let other = if sub {
            self.b.bin(BinOp::Xor, a, b)
        } else {
            self.b.bin(BinOp::Xor, b, r)
        };
        let m = self.b.bin(BinOp::And, ar, other);
        self.is_neg(m)
    }

    /// Trapping 32-bit add/sub of GPR `rs` and `b()` into `rd`.
    fn add32_trap(&mut self, sub: bool, rd: u8, rs: u8, rhs: Rhs, at: At) {
        let op = if sub { BinOp::Sub } else { BinOp::Add };
        let a = self.gpr32(rs);
        let b = self.rhs32(rhs);
        let r = self.b.bin(op, a, b);
        let ov = self.overflow(sub, a, b, r);
        self.trap_if(ov, TRAP_OV, at);
        // Recompute in the continuation block (values are block-local).
        let a = self.gpr32(rs);
        let b = self.rhs32(rhs);
        let r = self.b.bin(op, a, b);
        let v = self.sx64(r);
        self.set_gpr(rd, v);
    }

    /// Trapping 64-bit add/sub.
    fn add64_trap(&mut self, sub: bool, rd: u8, rs: u8, rhs: Rhs, at: At) {
        let op = if sub { BinOp::Sub } else { BinOp::Add };
        let a = self.gpr(rs);
        let b = self.rhs64(rhs);
        let r = self.b.bin(op, a, b);
        let ov = self.overflow(sub, a, b, r);
        self.trap_if(ov, TRAP_OV, at);
        let a = self.gpr(rs);
        let b = self.rhs64(rhs);
        let r = self.b.bin(op, a, b);
        self.set_gpr(rd, r);
    }

    fn rhs64(&mut self, rhs: Rhs) -> Value {
        match rhs {
            Rhs::Reg(r) => self.gpr(r),
            Rhs::Imm(i) => self.k64(i as i64 as u64),
        }
    }
    fn rhs32(&mut self, rhs: Rhs) -> Value {
        match rhs {
            Rhs::Reg(r) => self.gpr32(r),
            Rhs::Imm(i) => self.k32(i as i32 as u32),
        }
    }

    fn alu3(&mut self, op: Alu3, rd: u8, rs: u8, rt: u8, at: At) {
        match op {
            Alu3::Add => return self.add32_trap(false, rd, rs, Rhs::Reg(rt), at),
            Alu3::Sub => return self.add32_trap(true, rd, rs, Rhs::Reg(rt), at),
            Alu3::Dadd => return self.add64_trap(false, rd, rs, Rhs::Reg(rt), at),
            Alu3::Dsub => return self.add64_trap(true, rd, rs, Rhs::Reg(rt), at),
            _ => {}
        }
        if rd == 0 {
            return; // no trap possible, result discarded
        }
        let v = match op {
            Alu3::Addu | Alu3::Subu => {
                let a = self.gpr32(rs);
                let b = self.gpr32(rt);
                let o = if op == Alu3::Addu {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                let r = self.b.bin(o, a, b);
                self.sx64(r)
            }
            Alu3::Movz | Alu3::Movn => {
                let a = self.gpr(rs);
                let b = self.gpr(rt);
                let zero = self.k64(0);
                let c = if op == Alu3::Movz { Cond::Eq } else { Cond::Ne };
                let take = self.b.cmp(c, b, zero);
                let old = self.gpr(rd);
                self.b.select(take, a, old)
            }
            _ => {
                let a = self.gpr(rs);
                let b = self.gpr(rt);
                match op {
                    Alu3::And => self.b.bin(BinOp::And, a, b),
                    Alu3::Or => self.b.bin(BinOp::Or, a, b),
                    Alu3::Xor => self.b.bin(BinOp::Xor, a, b),
                    Alu3::Nor => {
                        let o = self.b.bin(BinOp::Or, a, b);
                        self.b.un(UnOp::Not, o)
                    }
                    Alu3::Slt => {
                        let c = self.b.cmp(Cond::Slt, a, b);
                        self.bool64(c)
                    }
                    Alu3::Sltu => {
                        let c = self.b.cmp(Cond::Ult, a, b);
                        self.bool64(c)
                    }
                    Alu3::Daddu => self.b.bin(BinOp::Add, a, b),
                    Alu3::Dsubu => self.b.bin(BinOp::Sub, a, b),
                    _ => unreachable!(),
                }
            }
        };
        self.set_gpr(rd, v);
    }

    fn shift(&mut self, op: Shift, rd: u8, rt: u8, sa: u8) {
        if rd == 0 {
            return;
        }
        let sa = sa as u64;
        let v = match op {
            Shift::Sll | Shift::Srl | Shift::Sra => {
                let x = self.gpr32(rt);
                let s = self.k32(sa as u32);
                let o = match op {
                    Shift::Sll => BinOp::Shl,
                    Shift::Srl => BinOp::LShr,
                    _ => BinOp::AShr,
                };
                let r = self.b.bin(o, x, s);
                self.sx64(r)
            }
            _ => {
                let x = self.gpr(rt);
                let (o, amt) = match op {
                    Shift::Dsll => (BinOp::Shl, sa),
                    Shift::Dsrl => (BinOp::LShr, sa),
                    Shift::Dsra => (BinOp::AShr, sa),
                    Shift::Dsll32 => (BinOp::Shl, sa + 32),
                    Shift::Dsrl32 => (BinOp::LShr, sa + 32),
                    _ => (BinOp::AShr, sa + 32),
                };
                let s = self.k64(amt);
                self.b.bin(o, x, s)
            }
        };
        self.set_gpr(rd, v);
    }

    fn shiftv(&mut self, op: ShiftV, rd: u8, rt: u8, rs: u8) {
        if rd == 0 {
            return;
        }
        let v = match op {
            ShiftV::Sllv | ShiftV::Srlv | ShiftV::Srav => {
                let x = self.gpr32(rt);
                let s = self.gpr32(rs);
                let m = self.k32(31);
                let s = self.b.bin(BinOp::And, s, m);
                let o = match op {
                    ShiftV::Sllv => BinOp::Shl,
                    ShiftV::Srlv => BinOp::LShr,
                    _ => BinOp::AShr,
                };
                let r = self.b.bin(o, x, s);
                self.sx64(r)
            }
            _ => {
                let x = self.gpr(rt);
                let s = self.gpr(rs);
                let m = self.k64(63);
                let s = self.b.bin(BinOp::And, s, m);
                let o = match op {
                    ShiftV::Dsllv => BinOp::Shl,
                    ShiftV::Dsrlv => BinOp::LShr,
                    _ => BinOp::AShr,
                };
                self.b.bin(o, x, s)
            }
        };
        self.set_gpr(rd, v);
    }

    fn aluimm(&mut self, op: AluImm, rt: u8, rs: u8, imm: u16, at: At) {
        let simm = imm as i16;
        match op {
            AluImm::Addi => return self.add32_trap(false, rt, rs, Rhs::Imm(simm), at),
            AluImm::Daddi => return self.add64_trap(false, rt, rs, Rhs::Imm(simm), at),
            _ => {}
        }
        if rt == 0 {
            return;
        }
        let v = match op {
            AluImm::Addiu => {
                let a = self.gpr32(rs);
                let b = self.k32(simm as i32 as u32);
                let r = self.b.bin(BinOp::Add, a, b);
                self.sx64(r)
            }
            _ => {
                let a = self.gpr(rs);
                let sext = simm as i64 as u64;
                match op {
                    AluImm::Slti | AluImm::Sltiu => {
                        let b = self.k64(sext);
                        let c = if op == AluImm::Slti {
                            Cond::Slt
                        } else {
                            Cond::Ult
                        };
                        let c = self.b.cmp(c, a, b);
                        self.bool64(c)
                    }
                    AluImm::Andi | AluImm::Ori | AluImm::Xori => {
                        let b = self.k64(imm as u64);
                        let o = match op {
                            AluImm::Andi => BinOp::And,
                            AluImm::Ori => BinOp::Or,
                            _ => BinOp::Xor,
                        };
                        self.b.bin(o, a, b)
                    }
                    AluImm::Daddiu => {
                        let b = self.k64(sext);
                        self.b.bin(BinOp::Add, a, b)
                    }
                    _ => unreachable!(),
                }
            }
        };
        self.set_gpr(rt, v);
    }

    fn mul(&mut self, op: Mul, rd: u8, rs: u8, rt: u8) {
        let (op, p1) = op.split();
        let (hi_r, lo_r) = if p1 {
            (crate::HI1, crate::LO1)
        } else {
            (HI, LO)
        };
        let a = self.gpr32(rs);
        let b = self.gpr32(rt);
        let signed = matches!(op, Mul::Mult | Mul::Madd);
        let (a, b) = if signed {
            (self.sx64(a), self.sx64(b))
        } else {
            (self.zx64(a), self.zx64(b))
        };
        let mut result = self.b.bin(BinOp::Mul, a, b);
        if matches!(op, Mul::Madd | Mul::Maddu) {
            let hi = self.b.get_reg(hi_r, Ty::I64);
            let lo = self.b.get_reg(lo_r, Ty::I64);
            let hi32 = self.lo32(hi);
            let lo32 = self.lo32(lo);
            let hi64 = self.zx64(hi32);
            let lo64 = self.zx64(lo32);
            let k32 = self.k64(32);
            let hi_sh = self.b.bin(BinOp::Shl, hi64, k32);
            let acc = self.b.bin(BinOp::Or, hi_sh, lo64);
            result = self.b.bin(BinOp::Add, acc, result);
        }
        let r_lo = self.lo32(result);
        let lo = self.sx64(r_lo);
        let k32 = self.k64(32);
        let sh = self.b.bin(BinOp::LShr, result, k32);
        let r_hi = self.lo32(sh);
        let hi = self.sx64(r_hi);
        self.b.set_reg(lo_r, lo);
        self.b.set_reg(hi_r, hi);
        self.set_gpr(rd, lo);
    }

    /// 32-bit divide with the oracle's rules (`mmi2::sdiv32`/`udiv32`).
    fn divrem32(&mut self, signed: bool, a: Value, b: Value) -> (Value, Value) {
        if signed {
            // IR sdiv/srem already give MIN/-1 = MIN rem 0 and x%0 = x;
            // only the quotient on divide-by-zero differs (oracle:
            // `a < 0 ? 1 : -1`, IR: -1).
            let q = self.b.bin(BinOp::SDiv, a, b);
            let r = self.b.bin(BinOp::SRem, a, b);
            let zero = self.k32(0);
            let bz = self.b.cmp(Cond::Eq, b, zero);
            let an = self.is_neg(a);
            let one = self.k32(1);
            let m1 = self.k32(u32::MAX);
            let qz = self.b.select(an, one, m1);
            let q = self.b.select(bz, qz, q);
            (q, r)
        } else {
            // IR udiv/urem by zero = all ones / dividend = the oracle's values.
            (self.b.bin(BinOp::UDiv, a, b), self.b.bin(BinOp::URem, a, b))
        }
    }

    fn div(&mut self, op: Div, rs: u8, rt: u8) {
        let (op, p1) = op.split();
        let (hi_r, lo_r) = if p1 {
            (crate::HI1, crate::LO1)
        } else {
            (HI, LO)
        };
        let a = self.gpr32(rs);
        let b = self.gpr32(rt);
        let (q, r) = self.divrem32(op == Div::Div, a, b);
        let lo = self.sx64(q);
        let hi = self.sx64(r);
        self.b.set_reg(lo_r, lo);
        self.b.set_reg(hi_r, hi);
    }

    /// Effective address (i32): low 32 bits of `base + sext(imm)`.
    fn ea(&mut self, base: u8, imm: i16) -> Value {
        let b = self.gpr32(base);
        let o = self.k32(imm as i32 as u32);
        self.b.bin(BinOp::Add, b, o)
    }

    /// LWL/LWR/SWL/SWR: same formulas as the interpreter, with the byte
    /// offset `b = ea & 3` and all shifts/masks computed at run time (i32).
    fn mem_unaligned(&mut self, op: Mem, rt: u8, base: u8, imm: i16) {
        let ea = self.ea(base, imm);
        let not3 = self.k32(!3);
        let aligned = self.b.bin(BinOp::And, ea, not3);
        let three = self.k32(3);
        let b = self.b.bin(BinOp::And, ea, three);
        let w = self.load(Ty::I32, aligned);
        let r32 = self.gpr32(rt);
        let three_s = self.k32(3);
        let inv = self.b.bin(BinOp::Xor, b, three_s); // 3 - b
        let k3 = self.k32(3);
        let sh_hi = self.b.bin(BinOp::Shl, inv, k3); // (3 - b) * 8
        let k3b = self.k32(3);
        let sh_lo = self.b.bin(BinOp::Shl, b, k3b); // b * 8
        let ones = self.k32(u32::MAX);
        let one = self.k32(1);
        match op {
            Mem::Lwl | Mem::Swr => {
                // keep = (1 << sh) - 1, sh = sh_hi (LWL) / sh_lo (SWR)
                let sh = if op == Mem::Lwl { sh_hi } else { sh_lo };
                let p = self.b.bin(BinOp::Shl, one, sh);
                let keep = self.b.bin(BinOp::Sub, p, one);
                if op == Mem::Lwl {
                    if rt == 0 {
                        return;
                    }
                    let kept = self.b.bin(BinOp::And, r32, keep);
                    let moved = self.b.bin(BinOp::Shl, w, sh);
                    let merged = self.b.bin(BinOp::Or, kept, moved);
                    let v = self.sx64(merged);
                    self.set_gpr(rt, v);
                } else {
                    let kept = self.b.bin(BinOp::And, w, keep);
                    let moved = self.b.bin(BinOp::Shl, r32, sh);
                    let merged = self.b.bin(BinOp::Or, kept, moved);
                    self.store(aligned, merged);
                }
            }
            _ => {
                // keep = !(0xFFFFFFFF >> sh), sh = sh_lo (LWR) / sh_hi (SWL)
                let sh = if op == Mem::Lwr { sh_lo } else { sh_hi };
                let low = self.b.bin(BinOp::LShr, ones, sh);
                let keep = self.b.bin(BinOp::Xor, low, ones);
                if op == Mem::Lwr {
                    if rt == 0 {
                        return;
                    }
                    let kept = self.b.bin(BinOp::And, r32, keep);
                    let moved = self.b.bin(BinOp::LShr, w, sh);
                    let merged = self.b.bin(BinOp::Or, kept, moved);
                    let full = self.sx64(merged);
                    let r = self.gpr(rt);
                    let hi_mask = self.k64(0xFFFF_FFFF_0000_0000);
                    let hi = self.b.bin(BinOp::And, r, hi_mask);
                    let lo = self.zx64(merged);
                    let part = self.b.bin(BinOp::Or, hi, lo);
                    let zero = self.k32(0);
                    let is_full = self.b.cmp(Cond::Eq, b, zero);
                    let v = self.b.select(is_full, full, part);
                    self.set_gpr(rt, v);
                } else {
                    let kept = self.b.bin(BinOp::And, w, keep);
                    let moved = self.b.bin(BinOp::LShr, r32, sh);
                    let merged = self.b.bin(BinOp::Or, kept, moved);
                    self.store(aligned, merged);
                }
            }
        }
    }

    /// LDL/LDR/SDL/SDR: the 64-bit counterpart of [`Self::mem_unaligned`].
    fn mem_unaligned64(&mut self, op: Mem, rt: u8, base: u8, imm: i16) {
        let ea = self.ea(base, imm);
        let not7 = self.k32(!7);
        let aligned = self.b.bin(BinOp::And, ea, not7);
        let seven = self.k32(7);
        let b32 = self.b.bin(BinOp::And, ea, seven);
        let b = self.zx64(b32);
        let d = self.load(Ty::I64, aligned);
        let r = self.gpr(rt);
        let k7 = self.k64(7);
        let inv = self.b.bin(BinOp::Xor, b, k7); // 7 - b
        let k3 = self.k64(3);
        let hi_sh = self.b.bin(BinOp::Shl, inv, k3); // (7 - b) * 8
        let k3b = self.k64(3);
        let lo_sh = self.b.bin(BinOp::Shl, b, k3b); // b * 8
        let ones = self.k64(u64::MAX);
        let one = self.k64(1);
        // low_mask(sh) = (1 << sh) - 1; high_mask(sh) = !(MAX >> sh)
        let (sh, low_keep) = match op {
            Mem::Ldl => (hi_sh, true),
            Mem::Sdr => (lo_sh, true),
            Mem::Ldr => (lo_sh, false),
            _ => (hi_sh, false), // SDL
        };
        let keep = if low_keep {
            let p = self.b.bin(BinOp::Shl, one, sh);
            self.b.bin(BinOp::Sub, p, one)
        } else {
            let low = self.b.bin(BinOp::LShr, ones, sh);
            self.b.bin(BinOp::Xor, low, ones)
        };
        match op {
            Mem::Ldl | Mem::Ldr => {
                if rt == 0 {
                    return;
                }
                let kept = self.b.bin(BinOp::And, r, keep);
                let moved = if op == Mem::Ldl {
                    self.b.bin(BinOp::Shl, d, sh)
                } else {
                    self.b.bin(BinOp::LShr, d, sh)
                };
                let v = self.b.bin(BinOp::Or, kept, moved);
                self.set_gpr(rt, v);
            }
            _ => {
                let kept = self.b.bin(BinOp::And, d, keep);
                let moved = if op == Mem::Sdr {
                    self.b.bin(BinOp::Shl, r, sh)
                } else {
                    self.b.bin(BinOp::LShr, r, sh)
                };
                let v = self.b.bin(BinOp::Or, kept, moved);
                self.store(aligned, v);
            }
        }
    }

    /// LQ/SQ: 16 bytes at `ea & !15` (no trap); the upper half lives in
    /// the `r{n}h` registers.
    fn mem128(&mut self, op: Mem, rt: u8, base: u8, imm: i16) {
        let ea = self.ea(base, imm);
        let m = self.k32(!15);
        let a = self.b.bin(BinOp::And, ea, m);
        let eight = self.k32(8);
        let a_hi = self.b.bin(BinOp::Add, a, eight);
        if op == Mem::Sq {
            let lo = self.gpr(rt);
            let hi = if rt == 0 {
                self.k64(0)
            } else {
                self.b.get_reg(crate::gpr_hi(rt), Ty::I64)
            };
            self.store(a, lo);
            self.store(a_hi, hi);
        } else if rt != 0 {
            let lo = self.load(Ty::I64, a);
            let hi = self.load(Ty::I64, a_hi);
            self.set_gpr(rt, lo);
            self.b.set_reg(crate::gpr_hi(rt), hi);
        }
    }

    /// Reads `vf{i}` as (low, high) i64 halves (vf0 is constant).
    fn vf(&mut self, i: u8) -> (Value, Value) {
        if i == 0 {
            (self.k64(crate::VF0_LO), self.k64(crate::VF0_HI))
        } else {
            (
                self.b.get_reg(crate::vf_lo(i), Ty::I64),
                self.b.get_reg(crate::vf_hi(i), Ty::I64),
            )
        }
    }
    fn set_vf(&mut self, i: u8, lo: Value, hi: Value) {
        if i != 0 {
            self.b.set_reg(crate::vf_lo(i), lo);
            self.b.set_reg(crate::vf_hi(i), hi);
        }
    }

    /// Four i32 lanes (x, y, z, w) of a vector's two halves.
    fn lanes(&mut self, lo: Value, hi: Value) -> [Value; 4] {
        let mut out = Vec::with_capacity(4);
        for h in [lo, hi] {
            let l = self.lo32(h);
            let sh = self.lshr_k(h, 32);
            let u = self.lo32(sh);
            out.push(l);
            out.push(u);
        }
        [out[0], out[1], out[2], out[3]]
    }

    /// Packs four i32 lanes into (low, high) halves.
    fn pack_lanes(&mut self, l: [Value; 4]) -> (Value, Value) {
        let half = |lf: &mut Lifter, a: Value, b: Value| {
            let a = lf.zx64(a);
            let b = lf.zx64(b);
            let b = lf.shl_k(b, 32);
            lf.or(a, b)
        };
        let lo = half(self, l[0], l[1]);
        let hi = half(self, l[2], l[3]);
        (lo, hi)
    }

    /// VU0 macro-mode upper op; mirrors `ps2vu::compute` + `merge`. All
    /// inputs are read before any write.
    #[allow(clippy::too_many_arguments)]
    fn vu(&mut self, op: VuArith, src: VuSrc, acc: bool, dest: u8, fd: u8, fs: u8, ft: u8) {
        use pc_port_ir::ps2vu::{lane_bit, OUTER_FS, OUTER_FT};
        use pc_port_ir::FpOp;
        let (flo, fhi) = self.vf(fs);
        let fsl = self.lanes(flo, fhi);
        let (tlo, thi) = self.vf(ft);
        let ftl = self.lanes(tlo, thi);
        let alo = self.b.get_reg(crate::VACC_LO, Ty::I64);
        let ahi = self.b.get_reg(crate::VACC_HI, Ty::I64);
        let accl = self.lanes(alo, ahi);
        let iv = self.b.get_reg(crate::VU0_I, Ty::I32);
        let qv = self.b.get_reg(crate::VU0_Q, Ty::I32);
        // Old destination lanes (ACC for the ACC forms, vf fd otherwise).
        let old = if acc {
            accl
        } else {
            let (dlo, dhi) = self.vf(fd);
            self.lanes(dlo, dhi)
        };
        let mut res = old;
        let mut mac = self.k32(0);
        for l in 0..4 {
            if dest & lane_bit(l) == 0 {
                continue;
            }
            let (s, t) = if op == VuArith::Op {
                (fsl[OUTER_FS[l]], ftl[OUTER_FT[l]])
            } else {
                let t = match src {
                    VuSrc::Vec => ftl[l],
                    VuSrc::Bc(b) => ftl[b as usize & 3],
                    VuSrc::I => iv,
                    VuSrc::Q => qv,
                };
                (fsl[l], t)
            };
            res[l] = match op {
                VuArith::Add => self.b.fp(FpOp::Add, s, t),
                VuArith::Sub => self.b.fp(FpOp::Sub, s, t),
                VuArith::Mul => self.b.fp(FpOp::Mul, s, t),
                VuArith::Max => self.b.fp(FpOp::Max, s, t),
                VuArith::Min => self.b.fp(FpOp::Min, s, t),
                VuArith::Madd => {
                    let p = self.b.fp(FpOp::Mul, s, t);
                    self.b.fp(FpOp::Add, accl[l], p)
                }
                VuArith::Msub => {
                    let p = self.b.fp(FpOp::Mul, s, t);
                    self.b.fp(FpOp::Sub, accl[l], p)
                }
                VuArith::Op => {
                    let p = self.b.fp(FpOp::Mul, s, t);
                    if acc {
                        p
                    } else {
                        self.b.fp(FpOp::Sub, accl[l], p)
                    }
                }
            };
            if op.sets_flags() {
                // O/U of the final rounding step only (D54), same operands
                // as `ps2vu::lane_ou`.
                let sign = self.k32(0x8000_0000);
                let ou = match op {
                    VuArith::Add => self.b.fp(FpOp::AddOu, s, t),
                    VuArith::Sub => {
                        let nt = self.b.bin(BinOp::Xor, t, sign);
                        self.b.fp(FpOp::AddOu, s, nt)
                    }
                    VuArith::Mul => self.b.fp(FpOp::MulOu, s, t),
                    VuArith::Op if acc => self.b.fp(FpOp::MulOu, s, t),
                    VuArith::Madd => {
                        let p = self.b.fp(FpOp::Mul, s, t);
                        self.b.fp(FpOp::AddOu, accl[l], p)
                    }
                    VuArith::Msub | VuArith::Op => {
                        let p = self.b.fp(FpOp::Mul, s, t);
                        let np = self.b.bin(BinOp::Xor, p, sign);
                        self.b.fp(FpOp::AddOu, accl[l], np)
                    }
                    VuArith::Max | VuArith::Min => unreachable!(),
                };
                let m = self.mac_lane(l, res[l], ou);
                mac = self.or32(mac, m);
            }
        }
        if op.sets_flags() {
            self.set_fmac_flags(mac);
        }
        let (lo, hi) = self.pack_lanes(res);
        if acc {
            self.b.set_reg(crate::VACC_LO, lo);
            self.b.set_reg(crate::VACC_HI, hi);
        } else {
            self.set_vf(fd, lo, hi);
        }
    }

    /// VU0 data-memory ops; mirrors `interp` (D93).
    fn vu_mem(&mut self, op: isa::VuMemOp, dest: u8, t: u8, r: u8) {
        use isa::VuMemOp as M;
        use pc_port_ir::ps2vu::lane_bit;
        let one = self.b.konst(Ty::I16, 1);
        if matches!(op, M::Lqd | M::Sqd) && r & 15 != 0 {
            let v = self.vi(r);
            let v = self.b.bin(BinOp::Sub, v, one);
            self.set_vi(r, v);
        }
        let v16 = self.vi(r);
        let v = self.b.cast(CastOp::Zext, v16, Ty::I32);
        let v = self.bin_k32(BinOp::Shl, v, 4);
        let v = self.bin_k32(BinOp::And, v, 0xFFF);
        let a = self.bin_k32(BinOp::Add, v, isa::VU0_MEM_BASE);
        let lane_addr = |s: &mut Lifter, l: usize| s.bin_k32(BinOp::Add, a, 4 * l as u32);
        match op {
            M::Ilwr | M::Iswr => {
                if let Some(l) = (0..4).find(|&l| dest & lane_bit(l) != 0) {
                    if op == M::Ilwr {
                        let la = lane_addr(self, l);
                        let w = self.load(Ty::I32, la);
                        let w = self.b.cast(CastOp::Trunc, w, Ty::I16);
                        self.set_vi(t, w);
                    } else {
                        let x = self.vi(t);
                        let x = self.b.cast(CastOp::Zext, x, Ty::I32);
                        for l in (0..4).filter(|&l| dest & lane_bit(l) != 0) {
                            let la = lane_addr(self, l);
                            self.store(la, x);
                        }
                    }
                }
            }
            M::Sqi | M::Sqd => {
                let (lo, hi) = self.vf(t);
                let lanes = self.lanes(lo, hi);
                for l in (0..4).filter(|&l| dest & lane_bit(l) != 0) {
                    let la = lane_addr(self, l);
                    self.store(la, lanes[l]);
                }
            }
            M::Lqi | M::Lqd => {
                let a_hi = self.bin_k32(BinOp::Add, a, 8);
                let lo = self.load(Ty::I64, a);
                let hi = self.load(Ty::I64, a_hi);
                let new = self.lanes(lo, hi);
                let (olo, ohi) = self.vf(t);
                let mut l = self.lanes(olo, ohi);
                for (i, x) in l.iter_mut().enumerate() {
                    if dest & lane_bit(i) != 0 {
                        *x = new[i];
                    }
                }
                let (lo, hi) = self.pack_lanes(l);
                self.set_vf(t, lo, hi);
            }
        }
        if matches!(op, M::Lqi | M::Sqi) && r & 15 != 0 {
            let v = self.vi(r);
            let v = self.b.bin(BinOp::Add, v, one);
            self.set_vi(r, v);
        }
    }

    /// VRNEXT/VRGET/VRINIT/VRXOR; mirrors `interp` (D93).
    fn vu_r(&mut self, op: isa::VuROp, dest: u8, ft: u8, fs: u8, fsf: u8) {
        let rv = self.b.get_reg(crate::VU0_R, Ty::I32);
        match op {
            isa::VuROp::Init | isa::VuROp::Xor => {
                let (lo, hi) = self.vf(fs);
                let x = self.lanes(lo, hi)[fsf as usize & 3];
                let x = self.bin_k32(BinOp::And, x, 0x7F_FFFF);
                let n = if op == isa::VuROp::Xor {
                    let n = self.b.bin(BinOp::Xor, rv, x);
                    self.bin_k32(BinOp::And, n, 0x7F_FFFF)
                } else {
                    x
                };
                self.b.set_reg(crate::VU0_R, n);
            }
            isa::VuROp::Next | isa::VuROp::Get => {
                let rv = if op == isa::VuROp::Next {
                    let b4 = self.bin_k32(BinOp::LShr, rv, 4);
                    let b22 = self.bin_k32(BinOp::LShr, rv, 22);
                    let bit = self.b.bin(BinOp::Xor, b4, b22);
                    let bit = self.bin_k32(BinOp::And, bit, 1);
                    let sh = self.bin_k32(BinOp::Shl, rv, 1);
                    let n = self.or32(sh, bit);
                    let n = self.bin_k32(BinOp::And, n, 0x7F_FFFF);
                    self.b.set_reg(crate::VU0_R, n);
                    n
                } else {
                    rv
                };
                let f = self.bin_k32(BinOp::Or, rv, 0x3F80_0000);
                let (olo, ohi) = self.vf(ft);
                let mut l = self.lanes(olo, ohi);
                for (i, x) in l.iter_mut().enumerate() {
                    if dest & pc_port_ir::ps2vu::lane_bit(i) != 0 {
                        *x = f;
                    }
                }
                let (lo, hi) = self.pack_lanes(l);
                self.set_vf(ft, lo, hi);
            }
        }
    }

    /// Reads `vi{i}` (i16; vi0 reads 0).
    fn vi(&mut self, i: u8) -> Value {
        if i & 15 == 0 {
            self.b.konst(Ty::I16, 0)
        } else {
            self.b.get_reg(crate::vi(i & 15), Ty::I16)
        }
    }
    /// Writes `vi{i}` (writes to vi0 are dropped).
    fn set_vi(&mut self, i: u8, v: Value) {
        if i & 15 != 0 {
            self.b.set_reg(crate::vi(i & 15), v);
        }
    }
    /// `cond ? 1 : 0` as i32.
    fn sel01(&mut self, cond: Value) -> Value {
        let (one, zero) = (self.k32(1), self.k32(0));
        self.b.select(cond, one, zero)
    }
    fn bin_k32(&mut self, op: BinOp, v: Value, k: u32) -> Value {
        let k = self.k32(k);
        self.b.bin(op, v, k)
    }
    /// `(v & 0x7F800000) == 0` as 0/1 (float exponent zero).
    fn exp_zero(&mut self, v: Value) -> Value {
        let e = self.bin_k32(BinOp::And, v, 0x7F80_0000);
        let z = self.k32(0);
        let c = self.b.cmp(Cond::Eq, e, z);
        self.sel01(c)
    }
    /// `v & mask != 0` as 0/1.
    fn any_bits(&mut self, v: Value, mask: u32) -> Value {
        let m = self.bin_k32(BinOp::And, v, mask);
        let z = self.k32(0);
        let c = self.b.cmp(Cond::Ne, m, z);
        self.sel01(c)
    }
    fn or32(&mut self, a: Value, b: Value) -> Value {
        self.b.bin(BinOp::Or, a, b)
    }

    /// MAC flag bits of lane `l` (D54), see `ps2vu::mac_lane`.
    fn mac_lane(&mut self, l: usize, r: Value, ou: Value) -> Value {
        let mut zb_sh = 3 - l as u32;
        let mut sb_sh = zb_sh + 4;
        if self.mutation == Mutation::VuMacSwapZs {
            std::mem::swap(&mut zb_sh, &mut sb_sh);
        }
        let z = self.exp_zero(r);
        let sg = self.bin_k32(BinOp::LShr, r, 31);
        let zb = self.bin_k32(BinOp::Shl, z, zb_sh);
        let sgb = self.bin_k32(BinOp::Shl, sg, sb_sh);
        let u = self.bin_k32(BinOp::And, ou, 1);
        let ub = self.bin_k32(BinOp::Shl, u, 3 - l as u32 + 8);
        let o = self.bin_k32(BinOp::LShr, ou, 1);
        let o = self.bin_k32(BinOp::And, o, 1);
        let ob = self.bin_k32(BinOp::Shl, o, 3 - l as u32 + 12);
        let a = self.or32(zb, sgb);
        let c = self.or32(ub, ob);
        self.or32(a, c)
    }

    /// Writes MAC and the new status for FMAC flags `mac` (`ps2vu::status_fmac`).
    fn set_fmac_flags(&mut self, mac: Value) {
        self.b.set_reg(crate::VU0_MAC, mac);
        let old = self.b.get_reg(crate::VU0_STATUS, Ty::I32);
        let mut n = self.any_bits(mac, 0xF);
        for (k, m) in [(1, 0xF0u32), (2, 0xF00), (3, 0xF000)] {
            let g = self.any_bits(mac, m);
            let g = self.bin_k32(BinOp::Shl, g, k);
            n = self.or32(n, g);
        }
        let keep = self.bin_k32(BinOp::And, old, 0xFF0);
        let mut st = self.or32(keep, n);
        if self.mutation != Mutation::VuDropSticky {
            let sticky = self.bin_k32(BinOp::Shl, n, 6);
            st = self.or32(st, sticky);
        }
        self.b.set_reg(crate::VU0_STATUS, st);
    }

    /// `VuUn`: `ft.dest = op(fs)`; mirrors `interp::vu_unary`.
    fn vu_unary(&mut self, op: isa::VuUnary, dest: u8, ft: u8, fs: u8) {
        use isa::VuUnary as U;
        use pc_port_ir::ps2vu::{lane_bit, FIX_SHIFTS};
        use pc_port_ir::FpOp;
        let (slo, shi) = self.vf(fs);
        let s = self.lanes(slo, shi);
        let (olo, ohi) = self.vf(ft);
        let mut res = self.lanes(olo, ohi);
        for l in 0..4 {
            if dest & lane_bit(l) == 0 {
                continue;
            }
            let x = s[l];
            res[l] = match op {
                U::Move => x,
                U::Mr32 => s[(l + 1) & 3],
                U::Abs => self.bin_k32(BinOp::And, x, 0x7FFF_FFFF),
                U::Itof(n) => {
                    let n = FIX_SHIFTS[n as usize & 3];
                    let f = self.b.fp(FpOp::CvtSW, x, x);
                    if n == 0 {
                        f
                    } else {
                        let k = self.k32((127 - n) << 23);
                        self.b.fp(FpOp::Mul, f, k)
                    }
                }
                U::Ftoi(n) => {
                    let n = FIX_SHIFTS[n as usize & 3];
                    let f = if n == 0 {
                        x
                    } else {
                        let k = self.k32((127 + n) << 23);
                        self.b.fp(FpOp::Mul, x, k)
                    };
                    self.b.fp(FpOp::CvtWS, f, f)
                }
            };
        }
        let (lo, hi) = self.pack_lanes(res);
        self.set_vf(ft, lo, hi);
    }

    /// `VCLIPw.xyz`; mirrors `ps2vu::clip_bits` / `clip_update`.
    fn vu_clip(&mut self, fs: u8, ft: u8) {
        use pc_port_ir::FpOp;
        let (slo, shi) = self.vf(fs);
        let s = self.lanes(slo, shi);
        let (tlo, thi) = self.vf(ft);
        let w = self.lanes(tlo, thi)[3];
        let old = self.b.get_reg(crate::VU0_CLIP, Ty::I32);
        let pos = self.bin_k32(BinOp::And, w, 0x7FFF_FFFF);
        let neg = self.bin_k32(BinOp::Or, pos, 0x8000_0000);
        let mut bits = self.k32(0);
        for (l, &x) in s.iter().enumerate().take(3) {
            let a = self.b.fp(FpOp::CLt, pos, x);
            let a = self.sel01(a);
            let a = self.bin_k32(BinOp::Shl, a, 2 * l as u32);
            let b = self.b.fp(FpOp::CLt, x, neg);
            let b = self.sel01(b);
            let b = self.bin_k32(BinOp::Shl, b, 2 * l as u32 + 1);
            let ab = self.or32(a, b);
            bits = self.or32(bits, ab);
        }
        let sh = self.bin_k32(BinOp::Shl, old, 6);
        let v = self.or32(sh, bits);
        let v = self.bin_k32(BinOp::And, v, crate::VU0_CLIP_MASK);
        self.b.set_reg(crate::VU0_CLIP, v);
    }

    /// `VDIV/VSQRT/VRSQRT`; mirrors `ps2vu::div_unit` + `status_div`.
    fn vu_div(&mut self, op: isa::VuDiv, fs: u8, fsf: u8, ft: u8, ftf: u8) {
        use isa::VuDiv as D;
        use pc_port_ir::FpOp;
        let (slo, shi) = self.vf(fs);
        let s = self.lanes(slo, shi)[fsf as usize & 3];
        let (tlo, thi) = self.vf(ft);
        let t = self.lanes(tlo, thi)[ftf as usize & 3];
        let old = self.b.get_reg(crate::VU0_STATUS, Ty::I32);
        let q = match op {
            D::Div => self.b.fp(FpOp::Div, s, t),
            D::Sqrt => self.b.fp(FpOp::Sqrt, t, t),
            D::Rsqrt => self.b.fp(FpOp::Rsqrt, s, t),
        };
        let zt = self.exp_zero(t);
        let zs = self.exp_zero(s);
        let one = self.k32(1);
        let nzt = self.b.bin(BinOp::Xor, zt, one);
        let nzs = self.b.bin(BinOp::Xor, zs, one);
        let sg = self.bin_k32(BinOp::LShr, t, 31);
        let neg = self.b.bin(BinOp::And, nzt, sg);
        let zz = self.b.bin(BinOp::And, zt, zs);
        let d0 = self.b.bin(BinOp::And, zt, nzs);
        let (inv, d) = match op {
            D::Div => (zz, d0),
            D::Sqrt => (neg, self.k32(0)),
            D::Rsqrt => (self.or32(neg, zz), d0),
        };
        let i4 = self.bin_k32(BinOp::Shl, inv, 4);
        let d5 = self.bin_k32(BinOp::Shl, d, 5);
        let n = self.or32(i4, d5);
        let keep = self.bin_k32(BinOp::And, old, 0xFCF);
        let sticky = self.bin_k32(BinOp::Shl, n, 6);
        let st = self.or32(keep, n);
        let st = self.or32(st, sticky);
        self.b.set_reg(crate::VU0_Q, q);
        self.b.set_reg(crate::VU0_STATUS, st);
    }

    /// CTC2 to control register `rd` (not 31); mirrors `interp::ctc2`.
    fn ctc2(&mut self, rt: u8, rd: u8) {
        let v = self.gpr32(rt);
        match rd {
            0..=15 => {
                let x = self.b.cast(CastOp::Trunc, v, Ty::I16);
                self.set_vi(rd, x);
            }
            16 => {
                let old = self.b.get_reg(crate::VU0_STATUS, Ty::I32);
                let a = self.bin_k32(BinOp::And, old, 0x3F);
                let b = self.bin_k32(BinOp::And, v, 0xFC0);
                let r = self.or32(a, b);
                self.b.set_reg(crate::VU0_STATUS, r);
            }
            18 => {
                let r = self.bin_k32(BinOp::And, v, crate::VU0_CLIP_MASK);
                self.b.set_reg(crate::VU0_CLIP, r);
            }
            20 => {
                let r = self.bin_k32(BinOp::And, v, crate::VU0_R_MASK);
                self.b.set_reg(crate::VU0_R, r);
            }
            21 => self.b.set_reg(crate::VU0_I, v),
            22 => self.b.set_reg(crate::VU0_Q, v),
            27 => {
                let r = self.bin_k32(BinOp::And, v, 0xFFFF);
                self.b.set_reg(crate::VU0_CMSAR0, r);
            }
            _ => {}
        }
    }

    fn and_k(&mut self, v: Value, k: u64) -> Value {
        let k = self.k64(k);
        self.b.bin(BinOp::And, v, k)
    }
    fn shl_k(&mut self, v: Value, n: u64) -> Value {
        let n = self.k64(n);
        self.b.bin(BinOp::Shl, v, n)
    }
    fn lshr_k(&mut self, v: Value, n: u64) -> Value {
        let n = self.k64(n);
        self.b.bin(BinOp::LShr, v, n)
    }
    fn or(&mut self, a: Value, b: Value) -> Value {
        self.b.bin(BinOp::Or, a, b)
    }

    /// One 64-bit half of PMFHL from (l, h) = (LO, HI) or (LO1, HI1); same
    /// formulas as `interp::pmfhl`.
    fn pmfhl_pack(&mut self, fmt: u8, l: Value, h: Value) -> Value {
        match fmt {
            0 => {
                let a = self.and_k(l, 0xFFFF_FFFF);
                let b = self.shl_k(h, 32);
                self.or(a, b)
            }
            1 => {
                let a = self.lshr_k(l, 32);
                let b = self.and_k(h, 0xFFFF_FFFF_0000_0000);
                self.or(a, b)
            }
            2 => {
                // SLW: (h.w0:l.w0) as i64 saturated to i32.
                let a = self.and_k(l, 0xFFFF_FFFF);
                let b = self.and_k(h, 0xFFFF_FFFF);
                let b = self.shl_k(b, 32);
                let v = self.or(a, b);
                self.clamp_k(v, i32::MIN as i64, i32::MAX as i64)
            }
            4 => {
                // SH: sat16 of l.w0, l.w1, h.w0, h.w1.
                let mut acc = self.k64(0);
                for (i, src) in [l, h].into_iter().enumerate() {
                    for j in 0..2u64 {
                        let x = self.lshr_k(src, 32 * j);
                        let x = self.sext_lane(x, 32);
                        let x = self.clamp_k(x, i16::MIN as i64, i16::MAX as i64);
                        let x = self.and_k(x, 0xFFFF);
                        let x = self.shl_k(x, 16 * (2 * i as u64 + j));
                        acc = self.or(acc, x);
                    }
                }
                acc
            }
            _ => {
                let a = self.and_k(l, 0xFFFF);
                let b = self.lshr_k(l, 32);
                let b = self.and_k(b, 0xFFFF);
                let b = self.shl_k(b, 16);
                let c = self.and_k(h, 0xFFFF);
                let c = self.shl_k(c, 32);
                let d = self.lshr_k(h, 32);
                let d = self.and_k(d, 0xFFFF);
                let d = self.shl_k(d, 48);
                let ab = self.or(a, b);
                let cd = self.or(c, d);
                self.or(ab, cd)
            }
        }
    }

    fn pmfhl(&mut self, rd: u8, fmt: u8) {
        if rd == 0 {
            return;
        }
        let (lo, hi) = (self.b.get_reg(LO, Ty::I64), self.b.get_reg(HI, Ty::I64));
        let lo1 = self.b.get_reg(crate::LO1, Ty::I64);
        let hi1 = self.b.get_reg(crate::HI1, Ty::I64);
        let l = self.pmfhl_pack(fmt, lo, hi);
        let h = self.pmfhl_pack(fmt, lo1, hi1);
        self.set_gpr(rd, l);
        self.b.set_reg(crate::gpr_hi(rd), h);
    }

    /// Upper 64 bits of GPR `r` (r0 reads 0).
    fn gpr_hi(&mut self, r: u8) -> Value {
        if r == 0 {
            self.k64(0)
        } else {
            self.b.get_reg(crate::gpr_hi(r), Ty::I64)
        }
    }

    /// MMI lane op (D65): both 64-bit halves, same formulas as `mmi::half`.
    fn mmi(&mut self, op: crate::mmi::Pmmi, rd: u8, rs: u8, rt: u8) {
        if rd == 0 {
            return;
        }
        let (al, bl) = (self.gpr(rs), self.gpr(rt));
        let (ah, bh) = (self.gpr_hi(rs), self.gpr_hi(rt));
        let l = self.mmi_half(op, al, bl);
        let h = self.mmi_half(op, ah, bh);
        self.set_gpr(rd, l);
        self.b.set_reg(crate::gpr_hi(rd), h);
    }

    fn mmi_half(&mut self, op: crate::mmi::Pmmi, a: Value, b: Value) -> Value {
        use crate::mmi::{LaneKind as K, Logic};
        let (kind, bits) = match crate::mmi::shape(op) {
            Ok(s) => s,
            Err(l) => {
                return match l {
                    Logic::And => self.b.bin(BinOp::And, a, b),
                    Logic::Or => self.b.bin(BinOp::Or, a, b),
                    Logic::Xor => self.b.bin(BinOp::Xor, a, b),
                    Logic::Nor => {
                        let o = self.b.bin(BinOp::Or, a, b);
                        self.b.un(UnOp::Not, o)
                    }
                };
            }
        };
        let ty = match bits {
            8 => Ty::I8,
            16 => Ty::I16,
            _ => Ty::I32,
        };
        let mask = u64::MAX >> (64 - bits);
        let mut acc = self.k64(0);
        for k in 0..64 / bits as u64 {
            let s = k * bits as u64;
            let x = self.lshr_k(a, s);
            let x = self.b.cast(CastOp::Trunc, x, ty);
            let y = self.lshr_k(b, s);
            let y = self.b.cast(CastOp::Trunc, y, ty);
            let r = match kind {
                K::Add => self.b.bin(BinOp::Add, x, y),
                K::Sub => self.b.bin(BinOp::Sub, x, y),
                K::AddSat | K::SubSat => {
                    // Exact in 64 bits, then clamp to the lane's signed range.
                    let (sx, sy) = (self.sx64(x), self.sx64(y));
                    let op = if kind == K::AddSat {
                        BinOp::Add
                    } else {
                        BinOp::Sub
                    };
                    let w = self.b.bin(op, sx, sy);
                    let max = self.k64(mask >> 1);
                    let min = self.k64(!(mask >> 1));
                    let gt = self.b.cmp(Cond::Sgt, w, max);
                    let w = self.b.select(gt, max, w);
                    let lt = self.b.cmp(Cond::Slt, w, min);
                    let w = self.b.select(lt, min, w);
                    self.b.cast(CastOp::Trunc, w, ty)
                }
                K::AddUSat => {
                    let (zx, zy) = (self.zx64(x), self.zx64(y));
                    let w = self.b.bin(BinOp::Add, zx, zy);
                    let m = self.k64(mask);
                    let gt = self.b.cmp(Cond::Ugt, w, m);
                    let w = self.b.select(gt, m, w);
                    self.b.cast(CastOp::Trunc, w, ty)
                }
                K::SubUSat => {
                    let d = self.b.bin(BinOp::Sub, x, y);
                    let zero = self.b.konst(ty, 0);
                    let lt = self.b.cmp(Cond::Ult, x, y);
                    self.b.select(lt, zero, d)
                }
                K::Gt | K::Eq => {
                    let c = if kind == K::Gt { Cond::Sgt } else { Cond::Eq };
                    let c = self.b.cmp(c, x, y);
                    let ones = self.b.konst(ty, mask);
                    let zero = self.b.konst(ty, 0);
                    self.b.select(c, ones, zero)
                }
                K::Max | K::Min => {
                    let c = if kind == K::Max { Cond::Sgt } else { Cond::Slt };
                    let c = self.b.cmp(c, x, y);
                    self.b.select(c, x, y)
                }
            };
            let r = self.zx64(r);
            let r = self.shl_k(r, s);
            acc = self.or(acc, r);
        }
        acc
    }

    /// Number of leading bits of the i32 `x` equal to its sign bit, minus 1
    /// (PLZCW lane; branch-free binary search with selects).
    fn lzc_minus1(&mut self, x: Value) -> Value {
        let zero = self.k32(0);
        let neg = self.b.cmp(Cond::Slt, x, zero);
        let inv = self.b.un(UnOp::Not, x);
        let mut v = self.b.select(neg, inv, x);
        // v >= 0 here (bit 31 clear), so its leading-zero count is 1..=32.
        let mut n = self.k32(0);
        for sh in [16u32, 8, 4, 2, 1] {
            // If the top `sh` bits are all zero: count them and shift them out.
            let top = self.k32(32 - sh);
            let t = self.b.bin(BinOp::LShr, v, top);
            let z = self.b.cmp(Cond::Eq, t, zero);
            let shk = self.k32(sh);
            let shifted = self.b.bin(BinOp::Shl, v, shk);
            v = self.b.select(z, shifted, v);
            let n2 = self.b.bin(BinOp::Add, n, shk);
            n = self.b.select(z, n2, n);
        }
        // n = clz(v) for v != 0; v == 0 gives 31 after the search, real 32.
        let is0 = self.b.cmp(Cond::Eq, v, zero);
        let one = self.k32(1);
        let n1 = self.b.bin(BinOp::Add, n, one);
        let n = self.b.select(is0, n1, n);
        self.b.bin(BinOp::Sub, n, one)
    }

    // ---- MMI part 2 (D66): 128-bit values are `[lo, hi]` pairs of i64 ----

    fn xor_k(&mut self, v: Value, k: u64) -> Value {
        let k = self.k64(k);
        self.b.bin(BinOp::Xor, v, k)
    }
    fn ashr_k(&mut self, v: Value, n: u64) -> Value {
        let n = self.k64(n);
        self.b.bin(BinOp::AShr, v, n)
    }
    /// Sign-extends the low `bits` of `v` to 64 bits.
    fn sext_lane(&mut self, v: Value, bits: u64) -> Value {
        if bits == 64 {
            return v;
        }
        let v = self.shl_k(v, 64 - bits);
        self.ashr_k(v, 64 - bits)
    }
    /// Signed clamp of an i64 to `[min, max]`.
    fn clamp_k(&mut self, v: Value, min: i64, max: i64) -> Value {
        let (min, max) = (self.k64(min as u64), self.k64(max as u64));
        let gt = self.b.cmp(Cond::Sgt, v, max);
        let v = self.b.select(gt, max, v);
        let lt = self.b.cmp(Cond::Slt, v, min);
        self.b.select(lt, min, v)
    }
    /// SA = low 32 bits of the (already masked) i64 `v`.
    fn set_sa(&mut self, v: Value) {
        let v = self.lo32(v);
        self.b.set_reg(crate::SA, v);
    }
    fn r128(&mut self, r: u8) -> [Value; 2] {
        [self.gpr(r), self.gpr_hi(r)]
    }
    fn set128(&mut self, rd: u8, v: [Value; 2]) {
        if rd != 0 {
            self.set_gpr(rd, v[0]);
            self.b.set_reg(crate::gpr_hi(rd), v[1]);
        }
    }
    /// The `128 / bits` lanes of `v`, each zero-extended to i64.
    fn lanes_of(&mut self, v: [Value; 2], bits: u64) -> Vec<Value> {
        let mut out = Vec::new();
        for k in 0..128 / bits {
            let (h, s) = ((k * bits / 64) as usize, k * bits % 64);
            let mut x = v[h];
            if s > 0 {
                x = self.lshr_k(x, s);
            }
            if bits < 64 {
                x = self.and_k(x, u64::MAX >> (64 - bits));
            }
            out.push(x);
        }
        out
    }
    /// Packs lanes (lane 0 first; each masked to `bits`) into 128 bits.
    fn build(&mut self, bits: u64, lanes: &[Value]) -> [Value; 2] {
        let mut acc = [self.k64(0), self.k64(0)];
        for (k, &l) in lanes.iter().enumerate() {
            let k = k as u64;
            let (h, s) = ((k * bits / 64) as usize, k * bits % 64);
            let mut x = l;
            if bits < 64 {
                x = self.and_k(x, u64::MAX >> (64 - bits));
            }
            if s > 0 {
                x = self.shl_k(x, s);
            }
            acc[h] = self.or(acc[h], x);
        }
        acc
    }
    /// Result lane j = lane `idx[j]` of `v`.
    fn pick(&mut self, bits: u64, v: [Value; 2], idx: &[usize]) -> [Value; 2] {
        let l = self.lanes_of(v, bits);
        let o: Vec<Value> = idx.iter().map(|&i| l[i]).collect();
        self.build(bits, &o)
    }
    /// `(x >> sh) & mask) << dst`.
    fn bitfield(&mut self, x: Value, sh: u64, mask: u64, dst: u64) -> Value {
        let x = self.lshr_k(x, sh);
        let x = self.and_k(x, mask);
        self.shl_k(x, dst)
    }

    fn pperm(&mut self, op: crate::mmi2::Pperm, rd: u8, rs: u8, rt: u8) {
        use crate::mmi2::Pperm::*;
        if rd == 0 {
            return;
        }
        let (s, t) = (self.r128(rs), self.r128(rt));
        let out = match op {
            Pextlw | Pextlh | Pextlb | Pextuw | Pextuh | Pextub => {
                let (bits, half) = match op {
                    Pextlw => (32, 0),
                    Pextlh => (16, 0),
                    Pextlb => (8, 0),
                    Pextuw => (32, 1),
                    Pextuh => (16, 1),
                    _ => (8, 1),
                };
                let (tl, sl) = (self.lanes_of(t, bits), self.lanes_of(s, bits));
                let n = (64 / bits) as usize;
                let v: Vec<Value> = (0..n)
                    .flat_map(|k| [tl[half * n + k], sl[half * n + k]])
                    .collect();
                self.build(bits, &v)
            }
            Ppacw | Ppach | Ppacb => {
                let bits = match op {
                    Ppacw => 32,
                    Ppach => 16,
                    _ => 8,
                };
                let (tl, sl) = (self.lanes_of(t, bits), self.lanes_of(s, bits));
                let n = (64 / bits) as usize;
                let v: Vec<Value> = (0..n)
                    .map(|k| tl[2 * k])
                    .chain((0..n).map(|k| sl[2 * k]))
                    .collect();
                self.build(bits, &v)
            }
            Pext5 | Ppac5 => {
                let tl = self.lanes_of(t, 32);
                let mut o = Vec::new();
                for &x in &tl {
                    let parts = if op == Pext5 {
                        [(0, 0x1F, 3), (5, 0x1F, 11), (10, 0x1F, 19), (15, 1, 31)]
                    } else {
                        [(3, 0x1F, 0), (11, 0x1F, 5), (19, 0x1F, 10), (31, 1, 15)]
                    };
                    let mut acc = self.k64(0);
                    for (sh, m, d) in parts {
                        let f = self.bitfield(x, sh, m, d);
                        acc = self.or(acc, f);
                    }
                    o.push(acc);
                }
                self.build(32, &o)
            }
            Pinth | Pinteh => {
                let (tl, sl) = (self.lanes_of(t, 16), self.lanes_of(s, 16));
                let v: Vec<Value> = if op == Pinth {
                    (0..4).flat_map(|k| [tl[k], sl[k + 4]]).collect()
                } else {
                    (0..4).flat_map(|k| [tl[2 * k], sl[2 * k]]).collect()
                };
                self.build(16, &v)
            }
            Pcpyld => [t[0], s[0]],
            Pcpyud => [s[1], t[1]],
            Pcpyh => self.pick(16, t, &[0, 0, 0, 0, 4, 4, 4, 4]),
            Pexch => self.pick(16, t, &[0, 2, 1, 3, 4, 6, 5, 7]),
            Pexeh => self.pick(16, t, &[2, 1, 0, 3, 6, 5, 4, 7]),
            Prevh => self.pick(16, t, &[3, 2, 1, 0, 7, 6, 5, 4]),
            Pexcw => self.pick(32, t, &[0, 2, 1, 3]),
            Pexew => self.pick(32, t, &[2, 1, 0, 3]),
            Prot3w => self.pick(32, t, &[1, 2, 0, 3]),
            Pabsw | Pabsh => {
                let bits = if op == Pabsw { 32 } else { 16 };
                let tl = self.lanes_of(t, bits);
                let max = (1i64 << (bits - 1)) - 1;
                let mut o = Vec::new();
                for &x in &tl {
                    let x = self.sext_lane(x, bits);
                    let zero = self.k64(0);
                    let neg = self.b.bin(BinOp::Sub, zero, x);
                    let isn = self.is_neg(x);
                    let a = self.b.select(isn, neg, x);
                    // |MIN| = 2^(bits-1) saturates to the maximum.
                    o.push(self.clamp_k(a, i64::MIN, max));
                }
                self.build(bits, &o)
            }
            Padsbh => {
                let (tl, sl) = (self.lanes_of(t, 16), self.lanes_of(s, 16));
                let o: Vec<Value> = (0..8)
                    .map(|k| {
                        let bop = if k < 4 { BinOp::Sub } else { BinOp::Add };
                        self.b.bin(bop, sl[k], tl[k])
                    })
                    .collect();
                self.build(16, &o)
            }
            Psllvw | Psrlvw | Psravw => {
                let mut o = [self.k64(0); 2];
                for i in 0..2 {
                    let x = self.lo32(t[i]);
                    let sh = self.lo32(s[i]);
                    let m = self.k32(31);
                    let sh = self.b.bin(BinOp::And, sh, m);
                    let bop = match op {
                        Psllvw => BinOp::Shl,
                        Psrlvw => BinOp::LShr,
                        _ => BinOp::AShr,
                    };
                    let r = self.b.bin(bop, x, sh);
                    o[i] = self.sx64(r);
                }
                o
            }
        };
        self.set128(rd, out);
    }

    fn pshift(&mut self, op: crate::mmi2::Pshift, rd: u8, rt: u8, sa: u8) {
        use crate::mmi2::Pshift::*;
        if rd == 0 {
            return;
        }
        let (bits, s) = match op {
            Psllh | Psrlh | Psrah => (16, (sa & 15) as u64),
            _ => (32, (sa & 31) as u64),
        };
        let t = self.r128(rt);
        let tl = self.lanes_of(t, bits);
        let mut o = Vec::new();
        for &x in &tl {
            o.push(match op {
                Psllh | Psllw => self.shl_k(x, s),
                Psrlh | Psrlw => self.lshr_k(x, s),
                _ => {
                    let x = self.sext_lane(x, bits);
                    self.ashr_k(x, s)
                }
            });
        }
        let out = self.build(bits, &o);
        self.set128(rd, out);
    }

    fn philo(&mut self, op: crate::mmi2::Philo, rd: u8, rs: u8, rt: u8) {
        use crate::mmi2::Philo::*;
        let (s, t) = (self.r128(rs), self.r128(rt));
        let lo = [
            self.b.get_reg(LO, Ty::I64),
            self.b.get_reg(crate::LO1, Ty::I64),
        ];
        let hi = [
            self.b.get_reg(HI, Ty::I64),
            self.b.get_reg(crate::HI1, Ty::I64),
        ];
        let (mut nlo, mut nhi) = (lo, hi);
        let mut nrd: Option<[Value; 2]> = None;
        match op {
            Pmfhi => nrd = Some(hi),
            Pmflo => nrd = Some(lo),
            Pmthi => nhi = s,
            Pmtlo => nlo = s,
            Pmultw | Pmultuw | Pmaddw | Pmadduw | Pmsubw => {
                let (sl, tl) = (self.lanes_of(s, 32), self.lanes_of(t, 32));
                let unsigned = matches!(op, Pmultuw | Pmadduw);
                let mut r = [self.k64(0); 2];
                for i in 0..2 {
                    let (mut a, mut b) = (sl[2 * i], tl[2 * i]);
                    if !unsigned {
                        a = self.sext_lane(a, 32);
                        b = self.sext_lane(b, 32);
                    }
                    let prod = self.b.bin(BinOp::Mul, a, b);
                    let res = if matches!(op, Pmaddw | Pmadduw | Pmsubw) {
                        let h = self.and_k(hi[i], 0xFFFF_FFFF);
                        let h = self.shl_k(h, 32);
                        let l = self.and_k(lo[i], 0xFFFF_FFFF);
                        let acc = self.or(h, l);
                        let bop = if op == Pmsubw { BinOp::Sub } else { BinOp::Add };
                        self.b.bin(bop, acc, prod)
                    } else {
                        prod
                    };
                    nlo[i] = self.sext_lane(res, 32);
                    let up = self.lshr_k(res, 32);
                    nhi[i] = self.sext_lane(up, 32);
                    r[i] = res;
                }
                nrd = Some(r);
            }
            Pdivw | Pdivuw => {
                let (sl, tl) = (self.lanes_of(s, 32), self.lanes_of(t, 32));
                for i in 0..2 {
                    let (a, b) = (self.lo32(sl[2 * i]), self.lo32(tl[2 * i]));
                    let (q, r) = self.divrem32(op == Pdivw, a, b);
                    nlo[i] = self.sx64(q);
                    nhi[i] = self.sx64(r);
                }
            }
            Pdivbw => {
                let sl = self.lanes_of(s, 32);
                let b16 = self.b.cast(CastOp::Trunc, t[0], Ty::I16);
                let b = self.b.cast(CastOp::Sext, b16, Ty::I32);
                let (mut ql, mut rl) = (Vec::new(), Vec::new());
                for &x in &sl {
                    let a = self.lo32(x);
                    let (q, r) = self.divrem32(true, a, b);
                    ql.push(self.zx64(q));
                    rl.push(self.zx64(r));
                }
                nlo = self.build(32, &ql);
                nhi = self.build(32, &rl);
            }
            Pmulth | Pmaddh | Pmsubh | Phmadh | Phmsbh => {
                let (sh, th) = (self.lanes_of(s, 16), self.lanes_of(t, 16));
                let mut p = Vec::new();
                for k in 0..8 {
                    let a = self.sext_lane(sh[k], 16);
                    let b = self.sext_lane(th[k], 16);
                    p.push(self.b.bin(BinOp::Mul, a, b));
                }
                let lw = self.lanes_of(lo, 32);
                let hw = self.lanes_of(hi, 32);
                let (mut nlw, mut nhw) = (lw.clone(), hw.clone());
                if matches!(op, Pmulth | Pmaddh | Pmsubh) {
                    for (k, &pk) in p.iter().enumerate() {
                        let in_lo = k % 4 < 2;
                        let j = k / 4 * 2 + k % 2;
                        let old = if in_lo { lw[j] } else { hw[j] };
                        let new = match op {
                            Pmaddh => self.b.bin(BinOp::Add, old, pk),
                            Pmsubh => self.b.bin(BinOp::Sub, old, pk),
                            _ => pk,
                        };
                        if in_lo {
                            nlw[j] = new;
                        } else {
                            nhw[j] = new;
                        }
                    }
                } else {
                    for m in 0..4 {
                        let (a, b) = (p[2 * m + 1], p[2 * m]);
                        let (even, odd) = if op == Phmadh {
                            (self.b.bin(BinOp::Add, a, b), a)
                        } else {
                            (self.b.bin(BinOp::Sub, a, b), self.b.un(UnOp::Not, a))
                        };
                        let dst = if m % 2 == 0 { &mut nlw } else { &mut nhw };
                        let j = m / 2 * 2;
                        dst[j] = even;
                        dst[j + 1] = odd;
                    }
                }
                nlo = self.build(32, &nlw);
                nhi = self.build(32, &nhw);
                nrd = Some(self.build(32, &[nlw[0], nhw[0], nlw[2], nhw[2]]));
            }
        }
        self.b.set_reg(LO, nlo[0]);
        self.b.set_reg(crate::LO1, nlo[1]);
        self.b.set_reg(HI, nhi[0]);
        self.b.set_reg(crate::HI1, nhi[1]);
        if let Some(v) = nrd {
            self.set128(rd, v);
        }
    }

    fn qfsrv(&mut self, rd: u8, rs: u8, rt: u8) {
        if rd == 0 {
            return;
        }
        let (s, t) = (self.r128(rs), self.r128(rt));
        let sa = self.b.get_reg(crate::SA, Ty::I32);
        let n = self.zx64(sa);
        let n = self.and_k(n, 15);
        // 256-bit rs:rt as words w0..w3, shifted right by n bytes: a word
        // shift q (0/1) and a bit shift b (0..=56).
        let q = self.lshr_k(n, 3);
        let q = self.and_k(q, 1);
        let b = self.and_k(n, 7);
        let b = self.shl_k(b, 3);
        let c63 = self.k64(63);
        let inv = self.b.bin(BinOp::Sub, c63, b);
        let w = [t[0], t[1], s[0], s[1]];
        // funnel(x, y) = (x >> b) | (y << (64 - b)), 0 extra term for b = 0.
        let mut f = Vec::new();
        for i in 0..3 {
            let lo = self.b.bin(BinOp::LShr, w[i], b);
            let y = self.shl_k(w[i + 1], 1);
            let hi = self.b.bin(BinOp::Shl, y, inv);
            f.push(self.or(lo, hi));
        }
        let zero = self.k64(0);
        let odd = self.b.cmp(Cond::Ne, q, zero);
        let lo = self.b.select(odd, f[1], f[0]);
        let hi = self.b.select(odd, f[2], f[1]);
        self.set128(rd, [lo, hi]);
    }

    fn pmthl(&mut self, rs: u8) {
        let l = self.gpr(rs);
        let h = if rs == 0 {
            self.k64(0)
        } else {
            self.b.get_reg(crate::gpr_hi(rs), Ty::I64)
        };
        let lh = self.lshr_k(l, 32);
        let hh = self.lshr_k(h, 32);
        for (reg, w) in [(LO, l), (HI, lh), (crate::LO1, h), (crate::HI1, hh)] {
            let old = self.b.get_reg(reg, Ty::I64);
            let keep = self.and_k(old, 0xFFFF_FFFF_0000_0000);
            let low = self.and_k(w, 0xFFFF_FFFF);
            let v = self.or(keep, low);
            self.b.set_reg(reg, v);
        }
    }

    /// LQC2/SQC2: like LQ/SQ, with a VU0 register.
    fn mem_vf(&mut self, op: Mem, ft: u8, base: u8, imm: i16) {
        let ea = self.ea(base, imm);
        let m = self.k32(!15);
        let a = self.b.bin(BinOp::And, ea, m);
        let eight = self.k32(8);
        let a_hi = self.b.bin(BinOp::Add, a, eight);
        if op == Mem::Sqc2 {
            let (lo, hi) = self.vf(ft);
            self.store(a, lo);
            self.store(a_hi, hi);
        } else if ft != 0 {
            let lo = self.load(Ty::I64, a);
            let hi = self.load(Ty::I64, a_hi);
            self.set_vf(ft, lo, hi);
        }
    }

    fn mem(&mut self, op: Mem, rt: u8, base: u8, imm: i16, at: At) {
        if matches!(op, Mem::Lqc2 | Mem::Sqc2) {
            return self.mem_vf(op, rt, base, imm);
        }
        if matches!(op, Mem::Lq | Mem::Sq) {
            return self.mem128(op, rt, base, imm);
        }
        if matches!(op, Mem::Lwl | Mem::Lwr | Mem::Swl | Mem::Swr) {
            return self.mem_unaligned(op, rt, base, imm);
        }
        if matches!(op, Mem::Ldl | Mem::Ldr | Mem::Sdl | Mem::Sdr) {
            return self.mem_unaligned64(op, rt, base, imm);
        }
        let (ty, store) = match op {
            Mem::Lb | Mem::Lbu => (Ty::I8, false),
            Mem::Lh | Mem::Lhu => (Ty::I16, false),
            Mem::Lw | Mem::Lwu => (Ty::I32, false),
            Mem::Ld => (Ty::I64, false),
            Mem::Sb => (Ty::I8, true),
            Mem::Sh => (Ty::I16, true),
            Mem::Sw => (Ty::I32, true),
            Mem::Sd => (Ty::I64, true),
            Mem::Lwl
            | Mem::Lwr
            | Mem::Swl
            | Mem::Swr
            | Mem::Ldl
            | Mem::Ldr
            | Mem::Sdl
            | Mem::Sdr
            | Mem::Lq
            | Mem::Sq
            | Mem::Lqc2
            | Mem::Sqc2 => {
                unreachable!("handled above")
            }
            Mem::Lwc1 => (Ty::I32, false),
            Mem::Swc1 => (Ty::I32, true),
        };
        let size = ty.bytes().expect("sized") as u64;
        if size > 1 {
            let ea = self.ea(base, imm);
            let m = self.k32(size as u32 - 1);
            let low = self.b.bin(BinOp::And, ea, m);
            let zero = self.k32(0);
            let mis = self.b.cmp(Cond::Ne, low, zero);
            self.trap_if(mis, if store { TRAP_ADES } else { TRAP_ADEL }, at);
        }
        let ea = self.ea(base, imm);
        if op == Mem::Swc1 {
            let v = self.b.get_reg(crate::fpr(rt), Ty::I32);
            self.store(ea, v);
        } else if op == Mem::Lwc1 {
            let v = self.load(Ty::I32, ea);
            self.b.set_reg(crate::fpr(rt), v);
        } else if store {
            let v = self.gpr(rt);
            let v = if ty == Ty::I64 {
                v
            } else {
                self.b.cast(CastOp::Trunc, v, ty)
            };
            self.store(ea, v);
        } else {
            if rt == 0 {
                return; // the load has no other effect in this memory model
            }
            let raw = self.load(ty, ea);
            let v = match op {
                Mem::Lb | Mem::Lh | Mem::Lw => self.sx64(raw),
                Mem::Ld => raw,
                _ => self.zx64(raw),
            };
            self.set_gpr(rt, v);
        }
    }

    // ---- FPU -----------------------------------------------------------

    fn fpr_v(&mut self, i: u8) -> Value {
        self.b.get_reg(crate::fpr(i), Ty::I32)
    }

    /// `x` is ±0 (exponent field 0; denormals count as zero).
    fn fzero(&mut self, x: Value) -> Value {
        let m = self.k32(0x7F80_0000);
        let e = self.b.bin(BinOp::And, x, m);
        let z = self.k32(0);
        self.b.cmp(Cond::Eq, e, z)
    }
    /// `c ? bits : 0` (i32).
    fn bits_if(&mut self, c: Value, bits: u32) -> Value {
        let k = self.k32(bits);
        let z = self.k32(0);
        self.b.select(c, k, z)
    }
    /// `ps2float` U/O flags (bit 0 / bit 1) → FCR31 cause | sticky bits.
    fn ou_bits(&mut self, f: Value) -> Value {
        let z = self.k32(0);
        let one = self.k32(1);
        let two = self.k32(2);
        let u = self.b.bin(BinOp::And, f, one);
        let u = self.b.cmp(Cond::Ne, u, z);
        let u = self.bits_if(u, crate::FCR31_FLAG_U);
        let o = self.b.bin(BinOp::And, f, two);
        let o = self.b.cmp(Cond::Ne, o, z);
        let o = self.bits_if(o, crate::FCR31_FLAG_O);
        self.b.bin(BinOp::Or, u, o)
    }
    /// Division-by-zero flags of `a / b`: 0/0 → I, x/0 → D.
    fn div0_bits(&mut self, a: Value, b: Value) -> Value {
        let za = self.fzero(a);
        let zb = self.fzero(b);
        let i = self.bits_if(za, crate::FCR31_FLAG_I);
        let d = self.k32(crate::FCR31_FLAG_D);
        let v = self.b.select(za, i, d);
        let z = self.k32(0);
        self.b.select(zb, v, z)
    }
    /// FCR31 exception flags, exactly as `interp::fpu_flags` (D94).
    fn fpu_flags(&mut self, op: Fpu, a: Value, b: Value, acc: Value) {
        use pc_port_ir::FpOp;
        let sign = |lf: &mut Lifter, x: Value| {
            let k = lf.k32(0x8000_0000);
            lf.b.bin(BinOp::Xor, x, k)
        };
        let neg = |lf: &mut Lifter, x: Value| {
            let n = lf.is_neg(x);
            let z = lf.fzero(x);
            let t = lf.b.konst(Ty::I1, 1);
            let nz = lf.b.bin(BinOp::Xor, z, t);
            lf.b.bin(BinOp::And, n, nz)
        };
        let (clear, bits) = match op {
            Fpu::Add | Fpu::Adda => {
                let f = self.b.fp(FpOp::AddOu, a, b);
                (crate::FCR31_CAUSE_OU, self.ou_bits(f))
            }
            Fpu::Sub | Fpu::Suba => {
                let nb = sign(self, b);
                let f = self.b.fp(FpOp::AddOu, a, nb);
                (crate::FCR31_CAUSE_OU, self.ou_bits(f))
            }
            Fpu::Mul | Fpu::Mula => {
                let f = self.b.fp(FpOp::MulBOu, a, b);
                (crate::FCR31_CAUSE_OU, self.ou_bits(f))
            }
            Fpu::Madd | Fpu::Msub | Fpu::Madda | Fpu::Msuba => {
                let p = self.b.fp(FpOp::MulB, a, b);
                let mf = self.b.fp(FpOp::MulBOu, a, b);
                let p = if matches!(op, Fpu::Msub | Fpu::Msuba) {
                    sign(self, p)
                } else {
                    p
                };
                let af = self.b.fp(FpOp::AddOu, acc, p);
                let one = self.k32(1);
                let two = self.k32(2);
                let mu = self.b.bin(BinOp::And, mf, one);
                let sum = self.b.bin(BinOp::Or, af, mu);
                let mo = self.b.bin(BinOp::And, mf, two);
                let z = self.k32(0);
                let ovf = self.b.cmp(Cond::Ne, mo, z);
                let f = self.b.select(ovf, two, sum);
                (crate::FCR31_CAUSE_OU, self.ou_bits(f))
            }
            Fpu::Div => (crate::FCR31_CAUSE_DI, self.div0_bits(a, b)),
            Fpu::Sqrt => {
                let n = neg(self, b);
                (crate::FCR31_CAUSE_DI, self.bits_if(n, crate::FCR31_FLAG_I))
            }
            Fpu::Rsqrt => {
                let n = neg(self, b);
                let i = self.k32(crate::FCR31_FLAG_I);
                let d = self.div0_bits(a, b);
                (crate::FCR31_CAUSE_DI, self.b.select(n, i, d))
            }
            _ => return,
        };
        let f = self.b.get_reg(crate::FCR31, Ty::I32);
        let m = self.k32(!clear);
        let f = self.b.bin(BinOp::And, f, m);
        let f = self.b.bin(BinOp::Or, f, bits);
        self.b.set_reg(crate::FCR31, f);
    }

    fn fpu(&mut self, op: Fpu, fd: u8, fs: u8, ft: u8) {
        use pc_port_ir::FpOp;
        let fsv = self.fpr_v(fs);
        let ftv = self.fpr_v(ft);
        // ACC and the product are read before any write.
        let acc = self.b.get_reg(crate::FACC, Ty::I32);
        let dst = |lf: &mut Lifter, v: Value| lf.b.set_reg(crate::fpr(fd), v);
        let to_acc = |lf: &mut Lifter, v: Value| lf.b.set_reg(crate::FACC, v);
        self.fpu_flags(op, fsv, ftv, acc);
        match op {
            Fpu::Add => {
                let v = self.b.fp(FpOp::Add, fsv, ftv);
                dst(self, v)
            }
            Fpu::Sub => {
                let v = self.b.fp(FpOp::Sub, fsv, ftv);
                dst(self, v)
            }
            Fpu::Mul => {
                let v = self.b.fp(FpOp::MulB, fsv, ftv);
                dst(self, v)
            }
            Fpu::Div => {
                let v = self.b.fp(FpOp::Div, fsv, ftv);
                dst(self, v)
            }
            Fpu::Sqrt => {
                let v = self.b.fp(FpOp::Sqrt, ftv, ftv);
                dst(self, v)
            }
            Fpu::Abs => {
                let m = self.k32(0x7FFF_FFFF);
                let v = self.b.bin(BinOp::And, fsv, m);
                dst(self, v)
            }
            Fpu::Mov => dst(self, fsv),
            Fpu::Neg => {
                let m = self.k32(0x8000_0000);
                let v = self.b.bin(BinOp::Xor, fsv, m);
                dst(self, v)
            }
            Fpu::Rsqrt => {
                let v = self.b.fp(FpOp::Rsqrt, fsv, ftv);
                dst(self, v)
            }
            Fpu::Adda => {
                let v = self.b.fp(FpOp::Add, fsv, ftv);
                to_acc(self, v)
            }
            Fpu::Suba => {
                let v = self.b.fp(FpOp::Sub, fsv, ftv);
                to_acc(self, v)
            }
            Fpu::Mula => {
                let v = self.b.fp(FpOp::MulB, fsv, ftv);
                to_acc(self, v)
            }
            Fpu::Madd | Fpu::Msub | Fpu::Madda | Fpu::Msuba => {
                let p = self.b.fp(FpOp::MulB, fsv, ftv);
                let sub = matches!(op, Fpu::Msub | Fpu::Msuba);
                let sum = self.b.fp(if sub { FpOp::Sub } else { FpOp::Add }, acc, p);
                // D93: an overflowing product (±max) is the result itself.
                let ou = self.b.fp(FpOp::MulBOu, fsv, ftv);
                let two = self.k32(2);
                let o = self.b.bin(BinOp::And, ou, two);
                let zero = self.k32(0);
                let ovf = self.b.cmp(Cond::Ne, o, zero);
                let pv = if sub {
                    let sign = self.k32(0x8000_0000);
                    self.b.bin(BinOp::Xor, p, sign)
                } else {
                    p
                };
                let v = self.b.select(ovf, pv, sum);
                if matches!(op, Fpu::Madd | Fpu::Msub) {
                    dst(self, v)
                } else {
                    to_acc(self, v)
                }
            }
            Fpu::CvtWS => {
                let v = self.b.fp(FpOp::CvtWS, fsv, fsv);
                dst(self, v)
            }
            Fpu::CvtSW => {
                let v = self.b.fp(FpOp::CvtSW, fsv, fsv);
                dst(self, v)
            }
            Fpu::Max => {
                let v = self.b.fp(FpOp::Max, fsv, ftv);
                dst(self, v)
            }
            Fpu::Min => {
                let v = self.b.fp(FpOp::Min, fsv, ftv);
                dst(self, v)
            }
            Fpu::CF | Fpu::CEq | Fpu::CLt | Fpu::CLe => {
                let c = match op {
                    Fpu::CEq => Some(self.b.fp(FpOp::CEq, fsv, ftv)),
                    Fpu::CLt => Some(self.b.fp(FpOp::CLt, fsv, ftv)),
                    Fpu::CLe => Some(self.b.fp(FpOp::CLe, fsv, ftv)),
                    _ => None,
                };
                let fcr = self.b.get_reg(crate::FCR31, Ty::I32);
                let keep = self.k32(!crate::FCR31_C);
                let cleared = self.b.bin(BinOp::And, fcr, keep);
                let v = match c {
                    Some(c) => {
                        let bit = self.k32(crate::FCR31_C);
                        let set = self.b.bin(BinOp::Or, cleared, bit);
                        self.b.select(c, set, cleared)
                    }
                    None => cleared,
                };
                self.b.set_reg(crate::FCR31, v);
            }
        }
    }

    // ---- branches ----------------------------------------------------

    /// Condition of a conditional branch (`None` for jumps).
    fn branch_cond(&mut self, op: &Op) -> Option<Value> {
        match *op {
            Op::Br2 { op, rs, rt, .. } => {
                let a = self.gpr(rs);
                let b = self.gpr(rt);
                let c = match op {
                    Br2::Beq | Br2::Beql => Cond::Eq,
                    Br2::Bne | Br2::Bnel => Cond::Ne,
                };
                Some(self.b.cmp(c, a, b))
            }
            Op::Br1 { op, rs, .. } => {
                let a = self.gpr(rs);
                let zero = self.k64(0);
                let c = match op {
                    Br1::Blez | Br1::Blezl => Cond::Sle,
                    Br1::Bgtz | Br1::Bgtzl => Cond::Sgt,
                    Br1::Bltz | Br1::Bltzl | Br1::Bltzal | Br1::Bltzall => Cond::Slt,
                    Br1::Bgez | Br1::Bgezl | Br1::Bgezal | Br1::Bgezall => Cond::Sge,
                };
                Some(self.b.cmp(c, a, zero))
            }
            Op::Bc1 { op, .. } => {
                let fcr = self.b.get_reg(crate::FCR31, Ty::I32);
                let bit = self.k32(crate::FCR31_C);
                let m = self.b.bin(BinOp::And, fcr, bit);
                let zero = self.k32(0);
                let c = match op {
                    Bc1::T | Bc1::Tl => Cond::Ne,
                    Bc1::F | Bc1::Fl => Cond::Eq,
                };
                Some(self.b.cmp(c, m, zero))
            }
            Op::Bc0 { op, .. } => {
                // CPCOND (D95): the same two reads as the oracle, PCR first.
                let a = self.k32(crate::DMAC_D_PCR);
                let pcr = self.load(Ty::I32, a);
                let a = self.k32(crate::DMAC_D_STAT);
                let stat = self.load(Ty::I32, a);
                let ones = self.k32(u32::MAX);
                let n = self.b.bin(BinOp::Xor, pcr, ones);
                let x = self.b.bin(BinOp::Or, n, stat);
                let m = self.k32(crate::CPCOND_MASK);
                let x = self.b.bin(BinOp::And, x, m);
                let c = match op {
                    Bc1::T | Bc1::Tl => Cond::Eq,
                    Bc1::F | Bc1::Fl => Cond::Ne,
                };
                Some(self.b.cmp(c, x, m))
            }
            _ => None,
        }
    }

    /// Lifts a branch/jump at `pc` (not in a delay slot) together with its
    /// delay slot and successors. Terminates the current block.
    fn lift_branch(&mut self, op: &Op, pc: u32) -> Result<(), LiftError> {
        let slot = pc.wrapping_add(4);
        let after = pc.wrapping_add(8);
        let (likely, link) = branch_kind(op);

        if self.mutation == Mutation::CondAfterSlot
            && matches!(
                op,
                Op::Br1 { .. } | Op::Br2 { .. } | Op::Bc1 { .. } | Op::Bc0 { .. }
            )
        {
            return self.lift_branch_cond_after_slot(op, pc, link);
        }
        // BC1 quirk (D94): a non-likely BC1T/BC1F with a branch in its slot
        // never takes its own target (condition read but irrelevant).
        let quirk = crate::interp::bc1_slot_quirk(op) && self.branch_at.contains(&slot);

        // 1. Everything the branch reads, before any write.
        let cond = if quirk {
            let f = self.b.konst(Ty::I1, 0);
            Some(f)
        } else {
            self.branch_cond(op)
        };
        let target = match *op {
            Op::Jr { rs } | Op::Jalr { rs, .. } => {
                // The oracle's npc while the slot executes = the target.
                let t = self.gpr32(rs);
                self.b.set_reg(NPC, t);
                Target::Dynamic
            }
            _ => Target::Static(static_target(op, pc).expect("static branch")),
        };
        // 2. Link (at the branch step, before the slot).
        if let Some(r) = link {
            let v = self.k64(crate::interp::sx32(after as u64));
            self.set_gpr(r, v);
        }
        // The branch step is complete (a trapping slot does not undo it).
        self.pending += 1;
        let taken_npc = match target {
            Target::Static(t) => Npc::Const(t),
            Target::Dynamic => Npc::Reg,
        };
        // 3. Successor paths.
        match cond {
            None => self.taken_path(slot, taken_npc, target)?,
            Some(cond) => {
                let tb = self.b.new_block(Some(slot as u64));
                let fb = if likely {
                    self.goto(after)?
                } else {
                    self.b.new_block(Some(slot as u64))
                };
                self.term(Terminator::Branch {
                    cond,
                    then_bb: tb,
                    else_bb: fb,
                });
                self.b.switch_to(tb);
                self.taken_path(slot, taken_npc, target)?;
                if !likely {
                    self.b.switch_to(fb);
                    self.slot_then(slot, Npc::Const(slot.wrapping_add(4)), |lf| lf.goto(after))?;
                }
            }
        }
        Ok(())
    }

    /// A branch/jump at `pc` in the delay slot of a `jr`/`jalr` (the outer
    /// target is in the `npc` register): its own slot is the instruction at
    /// that dynamic address, run through the slot dispatch (D94).
    fn lift_branch_in_dyn_slot(&mut self, op: &Op, pc: u32) -> Result<(), LiftError> {
        let (likely, link) = branch_kind(op);
        let mut cond = self.branch_cond(op);
        let n = self.b.get_reg(NPC, Ty::I32);
        if crate::interp::bc1_slot_quirk(op) {
            // Quirk (D94) with a dynamic slot address: not taken when the
            // slot is one of this function's branches. A slot outside the
            // function is assumed not to be a branch (UNVERIFIED corner).
            let brs: Vec<u32> = self
                .ops
                .iter()
                .filter(|(_, o)| o.is_branch())
                .map(|(&a, _)| a)
                .collect();
            let mut any = self.b.konst(Ty::I1, 0);
            for a in brs {
                let k = self.k32(a);
                let eq = self.b.cmp(Cond::Eq, n, k);
                any = self.b.bin(BinOp::Or, any, eq);
            }
            let t = self.b.konst(Ty::I1, 1);
            let not_br = self.b.bin(BinOp::Xor, any, t);
            let c = cond.expect("BC1 is conditional");
            cond = Some(self.b.bin(BinOp::And, c, not_br));
        }
        let tgt = match *op {
            Op::Jr { rs } | Op::Jalr { rs, .. } => self.gpr32(rs),
            _ => {
                let t = static_target(op, pc).expect("static branch");
                self.k32(t)
            }
        };
        if let Some(r) = link {
            let v = self.k64(crate::interp::sx32(pc.wrapping_add(8) as u64));
            self.set_gpr(r, v);
        }
        self.pending += 1;
        // (new pc, new npc, ds) on each path: with ds = 1 the instruction at
        // the new pc runs as a slot (slot dispatch); ds = 0 is a normal jump
        // to the new pc (ordinary dispatch on `npc`).
        let exit = |lf: &mut Lifter, p: Value, q: Value, ds: bool| {
            if ds {
                lf.b.set_reg(PC, p);
                lf.b.set_reg(NPC, q);
                let d = lf.slot_dispatch();
                lf.term(Terminator::Jump(d));
            } else {
                lf.b.set_reg(NPC, p);
                let d = lf.dispatch();
                lf.term(Terminator::Jump(d));
            }
        };
        match cond {
            None => exit(self, n, tgt, true),
            Some(cond) => {
                let tb = self.b.new_block(Some(pc as u64));
                let fb = self.b.new_block(Some(pc as u64));
                // The clock is flushed once, before the split.
                self.flush_clk();
                self.b.terminate(Terminator::Branch {
                    cond,
                    then_bb: tb,
                    else_bb: fb,
                });
                // IR values are block-local: re-read in each block.
                self.b.switch_to(tb);
                let n = self.b.get_reg(NPC, Ty::I32);
                let t = match *op {
                    Op::Jr { .. } | Op::Jalr { .. } => unreachable!("unconditional"),
                    _ => self.k32(static_target(op, pc).expect("static branch")),
                };
                exit(self, n, t, true);
                self.b.switch_to(fb);
                let n = self.b.get_reg(NPC, Ty::I32);
                let four = self.k32(4);
                let n4 = self.b.bin(BinOp::Add, n, four);
                if likely {
                    let n8 = self.b.bin(BinOp::Add, n4, four);
                    exit(self, n4, n8, false);
                } else {
                    exit(self, n, n4, true);
                }
            }
        }
        Ok(())
    }

    /// Lifts a branch/jump at `pc` that executes as the delay slot of an
    /// outer branch, with the oracle's `npc = n` (D94, classic pc/npc rules):
    /// its own "slot" is the instruction at `n`. Taken: run `n` as a slot
    /// (`npc` = this branch's target), then go to the target. Not taken:
    /// non-likely runs `n` as a slot and continues at `n + 4`; likely skips
    /// `n`. Terminates the current block.
    fn lift_branch_in_slot(&mut self, op: &Op, pc: u32, n: u32) -> Result<(), LiftError> {
        let (likely, link) = branch_kind(op);
        let quirk = crate::interp::bc1_slot_quirk(op) && self.branch_at.contains(&n);
        let cond = if quirk {
            Some(self.b.konst(Ty::I1, 0))
        } else {
            self.branch_cond(op)
        };
        let target = match *op {
            Op::Jr { rs } | Op::Jalr { rs, .. } => {
                let t = self.gpr32(rs);
                self.b.set_reg(NPC, t);
                Target::Dynamic
            }
            _ => Target::Static(static_target(op, pc).expect("static branch")),
        };
        if let Some(r) = link {
            let v = self.k64(crate::interp::sx32(pc.wrapping_add(8) as u64));
            self.set_gpr(r, v);
        }
        self.pending += 1;
        let taken = |lf: &mut Lifter| -> Result<(), LiftError> {
            match target {
                Target::Static(t) => lf.slot_then(n, Npc::Const(t), |lf| lf.edge(t, pc)),
                Target::Dynamic => lf.slot_then(n, Npc::Reg, |lf| Ok(lf.dispatch())),
            }
        };
        let after = n.wrapping_add(4);
        match cond {
            None => taken(self)?,
            Some(cond) => {
                let tb = self.b.new_block(Some(n as u64));
                let fb = if likely {
                    self.goto(after)?
                } else {
                    self.b.new_block(Some(n as u64))
                };
                self.term(Terminator::Branch {
                    cond,
                    then_bb: tb,
                    else_bb: fb,
                });
                self.b.switch_to(tb);
                taken(self)?;
                if !likely {
                    self.b.switch_to(fb);
                    self.slot_then(n, Npc::Const(after), |lf| lf.goto(after))?;
                }
            }
        }
        Ok(())
    }

    fn taken_path(&mut self, slot: u32, npc: Npc, target: Target) -> Result<(), LiftError> {
        let from = slot.wrapping_sub(4);
        let cont = |lf: &mut Lifter| match target {
            Target::Static(t) => lf.edge(t, from),
            Target::Dynamic => Ok(lf.dispatch()),
        };
        if self.mutation == Mutation::DropTakenSlot {
            let t = cont(self)?;
            self.term(Terminator::Jump(t));
            return Ok(());
        }
        self.slot_then(slot, npc, cont)
    }

    /// Lifts the delay slot at `slot` (oracle state `npc`, `ds = 1`) into the
    /// current block, then jumps to `cont`. If the slot is outside the
    /// function, exits with the oracle's state at that point instead.
    fn slot_then(
        &mut self,
        slot: u32,
        npc: Npc,
        cont: impl FnOnce(&mut Lifter) -> Result<BlockId, LiftError>,
    ) -> Result<(), LiftError> {
        let Some(&op) = self.ops.get(&slot) else {
            let e = self.special_exit(slot, npc, true);
            self.term(Terminator::Jump(e));
            return Ok(());
        };
        let at = At {
            pc: slot,
            slot: Some(npc),
        };
        if self.lift_op(&op, at)? {
            self.pending += 1;
            let t = cont(self)?;
            self.term(Terminator::Jump(t));
        }
        Ok(())
    }

    /// Mutation `CondAfterSlot`: deliberately wrong.
    fn lift_branch_cond_after_slot(
        &mut self,
        op: &Op,
        pc: u32,
        link: Option<u8>,
    ) -> Result<(), LiftError> {
        let slot = pc.wrapping_add(4);
        let after = pc.wrapping_add(8);
        let target = static_target(op, pc).expect("static");
        self.pending += 1;
        if let Some(r) = link {
            let v = self.k64(crate::interp::sx32(after as u64));
            self.set_gpr(r, v);
        }
        let cont = self.b.new_block(None);
        self.slot_then(slot, Npc::Const(slot.wrapping_add(4)), |_| Ok(cont))?;
        self.b.switch_to(cont);
        let cond = self.branch_cond(op).expect("conditional");
        let t = self.goto(target)?;
        let f = self.goto(after)?;
        self.term(Terminator::Branch {
            cond,
            then_bb: t,
            else_bb: f,
        });
        Ok(())
    }
}

/// (likely, link register) of a branch/jump.
fn branch_kind(op: &Op) -> (bool, Option<u8>) {
    match *op {
        Op::Br2 { op, .. } => (matches!(op, Br2::Beql | Br2::Bnel), None),
        Op::Br1 { op, .. } => (
            matches!(
                op,
                Br1::Blezl | Br1::Bgtzl | Br1::Bltzl | Br1::Bgezl | Br1::Bltzall | Br1::Bgezall
            ),
            matches!(op, Br1::Bltzal | Br1::Bgezal | Br1::Bltzall | Br1::Bgezall).then_some(31u8),
        ),
        Op::Bc1 { op, .. } | Op::Bc0 { op, .. } => (matches!(op, Bc1::Fl | Bc1::Tl), None),
        Op::J { link, .. } => (false, link.then_some(31u8)),
        Op::Jr { .. } => (false, None),
        Op::Jalr { rd, .. } => (false, Some(rd)),
        _ => unreachable!("not a branch"),
    }
}

/// The oracle's `npc` before the instruction at `at`.
fn at_npc(at: At) -> Npc {
    at.slot.unwrap_or(Npc::Const(at.pc.wrapping_add(4)))
}

/// Right-hand operand of the trapping adds.
#[derive(Clone, Copy)]
enum Rhs {
    Reg(u8),
    Imm(i16),
}
