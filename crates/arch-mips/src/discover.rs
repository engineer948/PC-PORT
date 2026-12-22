// SPDX-License-Identifier: GPL-3.0-or-later
//! Function discovery by recursive descent (preliminary; `docs/ARCH_MIPS.md` §5).
//!
//! Entries = image entry point + symbol addresses that are valid instruction
//! addresses. From each entry we follow fall-through and branch edges. A
//! branch's delay slot always belongs to the branch's function. Calls (`jal`,
//! `jalr`, `bltzal`/`bgezal` and their likely forms) continue after the delay
//! slot; their targets are not followed. `jr` ends the path. Paths also stop
//! at reserved words, addresses outside the code and other functions' entries.

use crate::isa::{self, Br1, Br2, Op};
use pc_port_core::{CodeImage, FunctionInfo};
use std::collections::BTreeSet;

pub fn entries(image: &CodeImage) -> BTreeSet<u64> {
    let mut e = BTreeSet::new();
    for a in std::iter::once(image.entry).chain(image.symbols.iter().map(|s| s.addr)) {
        if isa::fetch(image, a).is_some() {
            e.insert(a);
        }
    }
    e
}

/// Control-flow summary of the instruction at `pc`:
/// (has a delay slot, successor addresses after the instruction/slot).
pub fn successors(op: &Op, pc: u32) -> (bool, Vec<u64>) {
    let fall = pc.wrapping_add(4) as u64;
    let after_slot = pc.wrapping_add(8) as u64;
    match *op {
        Op::Reserved(_) => (false, vec![]),
        Op::Br2 { op, rs, rt, off } => {
            let t = isa::branch_target(pc, off) as u64;
            // `beq x, x` is unconditional.
            if matches!(op, Br2::Beq | Br2::Beql) && rs == rt {
                (true, vec![t])
            } else {
                (true, vec![after_slot, t])
            }
        }
        Op::Br1 { op, rs, off } => {
            let t = isa::branch_target(pc, off) as u64;
            match op {
                Br1::Bltzal | Br1::Bgezal | Br1::Bltzall | Br1::Bgezall => (true, vec![after_slot]),
                Br1::Bgez | Br1::Bgezl if rs == 0 => (true, vec![t]),
                _ => (true, vec![after_slot, t]),
            }
        }
        Op::Bc1 { off, .. } | Op::Bc0 { off, .. } => {
            let t = isa::branch_target(pc, off) as u64;
            (true, vec![after_slot, t])
        }
        Op::J { link: false, index } => (true, vec![isa::jump_target(pc, index) as u64]),
        Op::J { link: true, .. } | Op::Jalr { .. } => (true, vec![after_slot]),
        Op::Jr { .. } => (true, vec![]),
        _ => (false, vec![fall]),
    }
}

/// Max instructions in one function.
pub const MAX_FUNCTION_INSNS: usize = 20_000;

/// Walks one function; stops after `budget` instructions (decrementing it).
/// A truncated function is still sound: leaving the instruction set is an exit.
pub fn discover_from(
    image: &CodeImage,
    entry: u64,
    all_entries: &BTreeSet<u64>,
    budget: &mut usize,
) -> FunctionInfo {
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    while let Some(pc) = work.pop() {
        if *budget == 0 || seen.len() >= MAX_FUNCTION_INSNS {
            break;
        }
        if seen.contains(&pc) || (pc != entry && all_entries.contains(&pc)) {
            continue;
        }
        let Some(word) = isa::fetch(image, pc) else {
            continue;
        };
        seen.insert(pc);
        *budget -= 1;
        let (has_slot, succ) = successors(&isa::decode(word), pc as u32);
        if has_slot {
            // The delay slot belongs to this function (even if another entry).
            let slot = (pc as u32).wrapping_add(4) as u64;
            let slot_word = isa::fetch(image, slot);
            if slot_word.is_some_and(|w| isa::decode(w).is_branch()) {
                // A branch in the slot (D94) is walked like any branch; a
                // chain may also continue right after this branch's targets.
                work.push(slot);
                work.extend(succ.iter().map(|&t| (t as u32).wrapping_add(4) as u64));
            } else if *budget > 0 && slot_word.is_some() && seen.insert(slot) {
                *budget -= 1;
            }
        }
        work.extend(succ);
    }
    FunctionInfo {
        entry,
        insn_addrs: seen.into_iter().collect(),
    }
}

/// Discovers all functions. Total work is bounded by a global budget of
/// `4 * code words + 4096` instructions.
pub fn discover(image: &CodeImage) -> Vec<FunctionInfo> {
    discover_with_entries(image, &BTreeSet::new())
}

/// [`discover`] with additional entry addresses (e.g. call return sites for
/// a native build). Extra entries that are not instruction addresses are
/// ignored. Every entry also bounds the other functions (paths stop there).
pub fn discover_with_entries(image: &CodeImage, extra: &BTreeSet<u64>) -> Vec<FunctionInfo> {
    let mut all = entries(image);
    all.extend(
        extra
            .iter()
            .copied()
            .filter(|&a| isa::fetch(image, a).is_some()),
    );
    let words: usize = image
        .segments
        .iter()
        .filter(|s| s.executable)
        .map(|s| s.bytes.len() / 4)
        .sum();
    let mut budget = words.saturating_mul(4).saturating_add(4096);
    all.iter()
        .map(|&e| discover_from(image, e, &all, &mut budget))
        .filter(|f| !f.insn_addrs.is_empty())
        .collect()
}
