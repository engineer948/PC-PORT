// SPDX-License-Identifier: GPL-3.0-or-later
//! Block engine (D112): straight-line runs of micro memory with their
//! pipeline timing resolved ahead of execution.
//!
//! A block is a run of pairs that starts at one pc and ends after a branch
//! or jump and its delay slot, after the pair that follows an E bit, before
//! a pair that stops the unit, or at [`MAX_PAIRS`]. Inside a block the pc
//! sequence is fixed, so executing it needs no fetch, no decode check and no
//! pc/npc bookkeeping per pair; only the operations themselves run.
//!
//! The D95 stall rules depend only on the issue cycles of earlier pairs.
//! Within a block those are static except for the state the block is
//! entered with: vf lanes still in an FMAC latency window (only lanes read
//! by the first three pairs can stall: a pending write lands at most 3
//! cycles after the entry cycle) and a pending FDIV result. That relative
//! entry state is the block's [`Key`]; for each key seen, the timing is
//! simulated once with the exact rules of `Vu::issue` and the result
//! compiled into a list of [`Op`]s: the pair handlers of the decode cache
//! (D105) plus timing ops that set the clock where a handler reads it
//! (DIV, CLIP, the clip-flag ops), land the pending Q before the pair the
//! interpreter lands it at, and write the final clock and vf ready cycles.
//! The result is the state `Vu::step` leaves after the same pairs, field
//! for field (`fast_vs_reference` / `block_vs_reference` check it).
//!
//! The raw words of every pair are kept and compared with micro memory once
//! per `Vu::run` call before a block is used (the VU itself cannot write
//! micro memory, so a block validated in this run stays valid until the run
//! returns), so MPG, EE stores and DMA need no invalidation hook.

use super::fast::{self, Dec};
use super::{Vu, FMAC_LATENCY};
use crate::isa::{self, FlagOp, Lower, Upper};

/// Longest block in pairs.
pub(super) const MAX_PAIRS: usize = 96;
/// Most timing variants kept per block (beyond that the block runs pair by
/// pair through the interpreter for the new entry states).
const MAX_VARIANTS: usize = 8;
/// Most vf lanes the entry key can describe.
const MAX_KEY_LANES: usize = 28;

/// The relative entry timing a block's schedule depends on (see the module
/// comment): 2 bits per key lane (`ready - cycle`, 0..=3) and 5 bits for the
/// pending Q (0 none, else `ready - cycle + 1`, saturated).
type Key = u64;

/// One step of a compiled block: a handler, its decoded pair and one
/// argument (the pair's pc for control flow, the I immediate, a clock
/// delta). One indirect call per step, no dispatch on a step kind.
#[derive(Clone, Copy)]
struct Op {
    f: OpFn,
    x: u32,
    d: Dec,
}

type OpFn = fn(&mut Vu, &Op);

impl Op {
    fn new(f: OpFn, x: u32, d: &Dec) -> Op {
        Op { f, x, d: *d }
    }
}

// Upper halves: the decode cache handlers (D105), called directly so they
// inline into one step function each.

fn op_fmac<const O: u8, const S: u8, const ACC: bool>(v: &mut Vu, op: &Op) {
    fast::up_fmac::<O, S, ACC>(v, &op.d);
}

fn op_up_generic(v: &mut Vu, op: &Op) {
    fast::up_generic(v, &op.d);
}

fn op_un(v: &mut Vu, op: &Op) {
    fast::up_un(v, &op.d);
}

fn op_clip(v: &mut Vu, op: &Op) {
    fast::up_clip(v, &op.d);
}

/// The step of upper operation `u` (`None` for NOP).
fn up_op(u: &Upper) -> Option<OpFn> {
    Some(match *u {
        Upper::Arith { op, src, acc, .. } => {
            let s = match src {
                isa::VuSrc::Vec => 0,
                isa::VuSrc::Bc(_) => 1,
                isa::VuSrc::I => 2,
                isa::VuSrc::Q => 3,
            };
            macro_rules! forms {
                ($o:literal) => {
                    match (s, acc) {
                        (0, false) => op_fmac::<$o, 0, false>,
                        (1, false) => op_fmac::<$o, 1, false>,
                        (2, false) => op_fmac::<$o, 2, false>,
                        (3, false) => op_fmac::<$o, 3, false>,
                        (0, true) => op_fmac::<$o, 0, true>,
                        (1, true) => op_fmac::<$o, 1, true>,
                        (2, true) => op_fmac::<$o, 2, true>,
                        _ => op_fmac::<$o, 3, true>,
                    }
                };
            }
            use pc_port_ir::ps2vu::VuArith as A;
            match op {
                A::Add => forms!(0),
                A::Sub => forms!(1),
                A::Mul => forms!(2),
                A::Madd => forms!(3),
                A::Msub => forms!(4),
                A::Max => forms!(5),
                A::Min => forms!(6),
                A::Op => op_up_generic,
            }
        }
        Upper::Un { .. } => op_un,
        Upper::Clip { .. } => op_clip,
        Upper::Nop | Upper::Reserved(_) => return None,
    })
}

// Lower halves. Only branches and jumps use the pc (link value, target);
// they leave the pc of the pair after the delay slot in `npc` (the target
// when taken), which `run_block` turns into the exit pc / npc.

macro_rules! lo_steps {
    ($($name:ident => $h:path),* $(,)?) => {
        $(fn $name(v: &mut Vu, op: &Op) {
            $h(v, &op.d, 0);
        })*
    };
}

lo_steps! {
    op_lq => fast::lo_lq,
    op_sq => fast::lo_sq,
    op_lqx => fast::lo_lqx,
    op_sqx => fast::lo_sqx,
    op_iaddiu => fast::lo_iaddiu,
    op_iaddi => fast::lo_iaddi,
    op_isw => fast::lo_isw,
    op_div_keep_status => fast::lo_div_keep_status,
    op_lo_generic => fast::lo_generic,
}

/// A branch or jump at pc `op.x`.
fn op_branch(v: &mut Vu, op: &Op) {
    let mask = v.pc_mask();
    let after = op.x.wrapping_add(16) & mask;
    let t = (op.d.lo)(v, &op.d, op.x);
    v.npc = t.unwrap_or(after);
}

/// A pair of the general effect path at pc `op.x` (see `Vu::exec`).
fn op_general(v: &mut Vu, op: &Op) {
    let effect = v.upper(op.d.upper);
    if let Some(l) = op.d.lower {
        let t = v.lower(l, op.x);
        if matches!(l, Lower::Branch { .. } | Lower::Jump { .. }) {
            v.npc = t.unwrap_or(op.x.wrapping_add(16) & v.pc_mask());
        }
    }
    v.apply(effect);
}

/// The step of the lower operation of `d` (`None` for NOP / I bit).
fn lo_op(d: &Dec) -> Option<OpFn> {
    let l = d.lower?;
    // DIV next to a flag-setting FMAC keeps the status (as the decode
    // cache chose it).
    if matches!(l, Lower::Div { .. }) && fast::order(&d.upper, Some(&l)).1 {
        return Some(op_div_keep_status);
    }
    Some(match l {
        Lower::Lq { .. } => op_lq,
        Lower::Sq { .. } => op_sq,
        Lower::Lqx { .. } => op_lqx,
        Lower::Sqx { .. } => op_sqx,
        Lower::Iaddiu { .. } => op_iaddiu,
        Lower::Iaddi { .. } => op_iaddi,
        Lower::Isw { .. } => op_isw,
        Lower::Branch { .. } | Lower::Jump { .. } => op_branch,
        _ => op_lo_generic,
    })
}

/// I-bit immediate write.
fn op_set_i(v: &mut Vu, op: &Op) {
    v.i = op.x;
}

/// The next pair touches the clock-dependent state (DIV, CLIP, clip-flag
/// ops): advance the clock by `op.x` to its issue cycle and let due clip
/// results land, as `Vu::issue` does.
fn op_clock(v: &mut Vu, op: &Op) {
    v.cycle += op.x as u64;
    if !v.clip_q.is_empty() {
        v.clip_tick();
    }
}

/// The pending FDIV result lands (before the next pair's handlers).
fn op_land_q(v: &mut Vu, _: &Op) {
    if let Some((_, q)) = v.q_pending.take() {
        v.q = q;
    }
}

/// One compiled timing variant.
struct Variant {
    key: Key,
    ops: Vec<Op>,
    /// Issue offset of the last pair (the clock at exit is entry + this + 1).
    last: u64,
    /// Final vf ready cycles: (register, lane mask x = 8, entry offset).
    ready: Vec<(u8, u8, u64)>,
}

/// A decoded block.
pub(super) struct Block {
    /// Raw pairs (lower | upper << 32) it was built from.
    raw: Vec<u64>,
    decs: Vec<Dec>,
    /// Byte pc of the first pair.
    start: u32,
    /// Byte mask of micro memory.
    mem_mask: u32,
    /// Index of the pair holding the branch or jump, if any (the last or
    /// the second-to-last pair).
    branch_at: Option<usize>,
    /// The last pair follows an E-bit pair: the program ends after it.
    ends: bool,
    /// The last pair has the E bit itself (its successor could not join
    /// the block): `end_pending` is set on exit.
    e_last: bool,
    /// Entry key lanes: (register, lane 0 = x).
    key_lanes: Vec<(u8, u8)>,
    variants: Vec<Variant>,
    /// `BlockCache::epoch` of the last raw-word check.
    checked: u64,
}

/// Blocks by start pair, host-side state of [`Vu`] (ignored by `==`).
#[derive(Default)]
pub(super) struct BlockCache {
    /// One slot per pair of micro memory.
    map: Vec<Option<Box<Block>>>,
    /// Incremented by every `Vu::run`.
    epoch: u64,
    /// Test statistics: pairs executed in blocks, timing variants compiled.
    pub(super) pairs_run: u64,
    pub(super) variants: u64,
    /// Variants for an entry state with pending latencies (key != 0).
    pub(super) keyed: u64,
}

impl Clone for BlockCache {
    /// A clone starts empty: the blocks rebuild on use.
    fn clone(&self) -> Self {
        BlockCache::default()
    }
}

impl BlockCache {
    /// A new `Vu::run` call: blocks must be checked against micro memory
    /// again before use.
    pub(super) fn begin_run(&mut self, pairs: usize) {
        if self.map.len() != pairs {
            self.map = (0..pairs).map(|_| None).collect();
        }
        self.epoch += 1;
    }

    /// Runs the block starting at the unit's pc if one of at least two
    /// pairs starts there and fits the remaining budget `left`: the exit
    /// and the pairs it ran. `None` (or `Exit::Declined`): step a pair.
    pub(super) fn run(&mut self, v: &mut Vu, cache: &mut [Dec], left: u64) -> Option<(Exit, u64)> {
        let pc = v.pc;
        let slot = (pc as usize >> 3) & (self.map.len() - 1);
        let epoch = self.epoch;
        let ok = match &mut self.map[slot] {
            Some(b) if b.checked == epoch => true,
            Some(b) if raw_matches(v, b) => {
                b.checked = epoch;
                true
            }
            _ => false,
        };
        if !ok {
            let mut b = build(v, cache, pc);
            b.checked = epoch;
            self.map[slot] = Some(Box::new(b));
        }
        let b = self.map[slot].as_deref_mut().unwrap();
        let n = b.decs.len() as u64;
        if n < 2 || n > left {
            return None;
        }
        let nv = b.variants.len();
        let exit = v.run_block(b);
        if b.variants.len() != nv {
            self.variants += 1;
            self.keyed += (b.variants[nv].key != 0) as u64;
        }
        if !matches!(exit, Exit::Declined) {
            self.pairs_run += n;
        }
        Some((exit, n))
    }
}

/// The raw pair at byte pc `pc`.
fn raw_at(v: &Vu, pc: u32) -> u64 {
    let a = (pc as usize & !7) & (v.micro.len() - 1);
    u64::from_le_bytes(v.micro[a..a + 8].try_into().unwrap())
}

/// Whether micro memory still holds the pairs `b` was built from.
fn raw_matches(v: &Vu, b: &Block) -> bool {
    let mut pc = b.start;
    for &r in &b.raw {
        if raw_at(v, pc) != r {
            return false;
        }
        pc = v.next_pc(pc);
    }
    true
}

/// Whether the decoded pair changes control flow.
fn is_branch(d: &Dec) -> bool {
    matches!(d.lower, Some(Lower::Branch { .. } | Lower::Jump { .. }))
}

/// Builds the block starting at `pc`. Its `raw` covers every pair it
/// decoded (including a stopping pair it ended before), so a rewrite of any
/// of them rebuilds it.
fn build(v: &Vu, cache: &mut [Dec], pc: u32) -> Block {
    let mut b = Block {
        raw: Vec::new(),
        decs: Vec::new(),
        start: pc,
        mem_mask: v.pc_mask(),
        branch_at: None,
        ends: false,
        e_last: false,
        key_lanes: Vec::new(),
        variants: Vec::new(),
        checked: 0,
    };
    let mut at = pc;
    // Set by a branch or an E bit: the next pair (delay slot, or the last
    // pair of the program) is the block's last one.
    let mut tail = false;
    // When the block has to end before that next pair (length limit, a
    // stopping pair, a branch in the delay slot) the branch is the last pair
    // (`run_block` sets npc to its target) and an E bit only sets
    // `end_pending` (`e_last`), like the interpreter between two steps.
    while b.decs.len() < MAX_PAIRS {
        let raw = raw_at(v, at);
        let slot = (at as usize >> 3) & (cache.len() - 1);
        if cache[slot].raw != raw {
            cache[slot] = Dec::decode(v.kind, raw);
        }
        let d = cache[slot];
        b.raw.push(raw);
        if d.kind != fast::Kind::Run || (tail && is_branch(&d)) {
            break;
        }
        let k = b.decs.len();
        b.decs.push(d);
        if tail {
            if b.e_last {
                b.e_last = false;
                b.ends = true;
            } else if (d.raw >> 32) as u32 & isa::BIT_E != 0 {
                // E bit in a delay slot: the pair at the target ends it.
                b.e_last = true;
            }
            break;
        }
        if is_branch(&d) {
            b.branch_at = Some(k);
            tail = true;
        }
        if (d.raw >> 32) as u32 & isa::BIT_E != 0 {
            b.e_last = true;
            tail = true;
        }
        at = v.next_pc(at);
    }
    b.key_lanes = key_lanes(&b.decs);
    b
}

/// The vf lanes whose entry ready cycle can delay the block: read by one of
/// the first three pairs before any pair of the block writes them.
fn key_lanes(decs: &[Dec]) -> Vec<(u8, u8)> {
    let mut written = [0u8; 32];
    let mut out = Vec::new();
    for d in decs.iter().take(3) {
        for &(r, m) in &d.t.reads[..d.t.nreads as usize] {
            for l in 0..4u8 {
                let bit = 8 >> l;
                if m & bit != 0 && written[r as usize] & bit == 0 && !out.contains(&(r, l)) {
                    out.push((r, l));
                }
            }
        }
        for &(r, m) in &d.t.writes[..d.t.nwrites as usize] {
            written[r as usize] |= m;
        }
    }
    out
}

/// The key of the unit's current entry state for `b`; `None` when it cannot
/// be described.
fn key_of(v: &Vu, b: &Block) -> Option<Key> {
    if b.key_lanes.len() > MAX_KEY_LANES {
        return None;
    }
    let c = v.cycle;
    let mut k: Key = match v.q_pending {
        None => 0,
        Some((ready, _)) => ready.saturating_sub(c).min(30) + 1,
    };
    for (n, &(r, l)) in b.key_lanes.iter().enumerate() {
        let rel = v.vf_ready[r as usize][l as usize].saturating_sub(c).min(3);
        k |= rel << (5 + 2 * n);
    }
    Some(k)
}

/// Simulates the timing of `b` from the entry state `key` (the rules of
/// `Vu::issue` and the write loop of `Vu::exec`) and compiles the variant.
fn compile(b: &Block, key: Key) -> Variant {
    // Entry cycle of the simulation: high enough that "0" means "long ago".
    const BASE: u64 = 1 << 8;
    let mut ready = [[0u64; 4]; 32];
    for (n, &(r, l)) in b.key_lanes.iter().enumerate() {
        ready[r as usize][l as usize] = BASE + ((key >> (5 + 2 * n)) & 3);
    }
    let mut q_ready = match key & 31 {
        0 => None,
        q => Some(BASE + q - 1),
    };
    let mut cycle = BASE;
    let mut ops = Vec::with_capacity(b.decs.len() * 2 + 4);
    let mut issue_at = vec![0u64; b.decs.len()];
    let mut pc = b.start;
    // Issue offset the clock was last set to by an `op_clock` step.
    let mut clock = 0u64;
    for (k, d) in b.decs.iter().enumerate() {
        let t = &d.t;
        let mut at = cycle;
        for &(r, m) in &t.reads[..t.nreads as usize] {
            for (l, &x) in ready[r as usize].iter().enumerate() {
                if m & (8 >> l) != 0 {
                    at = at.max(x);
                }
            }
        }
        if let Some(qr) = q_ready {
            if t.waits_q {
                at = at.max(qr);
            }
            if qr <= at {
                ops.push(Op::new(op_land_q, 0, d));
                q_ready = None;
            }
        }
        cycle = at;
        issue_at[k] = at - BASE;
        if uses_clock(d) {
            let off = at - BASE;
            ops.push(Op::new(op_clock, (off - clock) as u32, d));
            clock = off;
        }
        let pc_m = pc & b.mem_mask;
        let up = up_op(&d.upper).map(|f| Op::new(f, pc_m, d));
        let lo = lo_op(d).map(|f| Op::new(f, pc_m, d));
        match d.order {
            fast::Order::UpperFirst => ops.extend(up.into_iter().chain(lo)),
            fast::Order::LowerFirst => ops.extend(lo.into_iter().chain(up)),
            fast::Order::General => ops.push(Op::new(op_general, pc_m, d)),
        }
        if let Some(Lower::Div { op, .. }) = d.lower {
            q_ready = Some(at + super::fdiv_latency(op));
        }
        for &(r, m) in &t.writes[..t.nwrites as usize] {
            for (l, x) in ready[r as usize].iter_mut().enumerate() {
                if m & (8 >> l) != 0 {
                    *x = at + FMAC_LATENCY;
                }
            }
        }
        cycle += 1;
        let uw = (d.raw >> 32) as u32;
        if uw & isa::BIT_I != 0 {
            ops.push(Op::new(op_set_i, d.raw as u32, d));
        }
        pc = pc.wrapping_add(8);
    }
    // Final ready cycles of the lanes this block wrote (last writer wins).
    let mut last_w = [[None::<u64>; 4]; 32];
    for (k, d) in b.decs.iter().enumerate() {
        for &(r, m) in &d.t.writes[..d.t.nwrites as usize] {
            for (l, w) in last_w[r as usize].iter_mut().enumerate() {
                if m & (8 >> l) != 0 {
                    *w = Some(issue_at[k] + FMAC_LATENCY);
                }
            }
        }
    }
    let mut fin = Vec::new();
    for (r, lanes) in last_w.iter().enumerate() {
        for (l, w) in lanes.iter().enumerate() {
            if let Some(off) = *w {
                match fin
                    .iter_mut()
                    .find(|e: &&mut (u8, u8, u64)| e.0 == r as u8 && e.2 == off)
                {
                    Some(e) => e.1 |= 8 >> l,
                    None => fin.push((r as u8, 8 >> l, off)),
                }
            }
        }
    }
    Variant {
        key,
        ops,
        last: *issue_at.last().unwrap_or(&0),
        ready: fin,
    }
}

/// Whether the pair's handlers read the clock or the clip pipeline (DIV
/// starts the FDIV timer; CLIP and the clip-flag ops use the clip queue).
fn uses_clock(d: &Dec) -> bool {
    matches!(d.upper, Upper::Clip { .. })
        || matches!(
            d.lower,
            Some(Lower::Div { .. })
                | Some(Lower::Flag {
                    op: FlagOp::Fcset | FlagOp::Fceq | FlagOp::Fcand | FlagOp::Fcor | FlagOp::Fcget,
                    ..
                })
        )
}

/// How a block run ended.
pub(super) enum Exit {
    Continue,
    /// The program ended (E bit) with the last pair of the block.
    Ended,
    /// The entry state cannot be handled by a block: step the pair instead.
    Declined,
}

impl Vu {
    /// Runs block `b` from the current state (`pc == b.start`, `npc` the
    /// next pair, no end pending). Same final state as `Vu::step` over the
    /// block's pairs.
    pub(super) fn run_block(&mut self, b: &mut Block) -> Exit {
        let Some(key) = key_of(self, b) else {
            return Exit::Declined;
        };
        let vi = match b.variants.iter().position(|x| x.key == key) {
            Some(i) => i,
            None => {
                if b.variants.len() >= MAX_VARIANTS {
                    return Exit::Declined;
                }
                let var = compile(b, key);
                b.variants.push(var);
                b.variants.len() - 1
            }
        };
        let var = &b.variants[vi];
        let base = self.cycle;
        for op in &var.ops {
            (op.f)(self, op);
        }
        // The interpreter lets due clip results land at every issue: the
        // last one is the last pair's.
        self.cycle = base + var.last;
        if !self.clip_q.is_empty() {
            self.clip_tick();
        }
        self.cycle += 1;
        for &(r, m, off) in &var.ready {
            let lanes = &mut self.vf_ready[r as usize];
            for (l, x) in lanes.iter_mut().enumerate() {
                if m & (8 >> l) != 0 {
                    *x = base + off;
                }
            }
        }
        // pc / npc as the interpreter leaves them.
        let mask = self.pc_mask();
        let n = b.decs.len();
        let end = b.start.wrapping_add(8 * n as u32) & mask;
        // A branch step left the pc after its delay slot in `npc`.
        match b.branch_at {
            Some(k) if k + 1 == n => self.pc = end,
            Some(_) => {
                self.pc = self.npc;
                self.npc = self.next_pc(self.pc);
            }
            None => {
                self.pc = end;
                self.npc = self.next_pc(end);
            }
        }
        if b.ends {
            self.running = false;
            self.drain_pipeline();
            return Exit::Ended;
        }
        if b.e_last {
            self.end_pending = true;
        }
        Exit::Continue
    }

    fn pc_mask(&self) -> u32 {
        self.micro.len() as u32 - 1
    }
}
