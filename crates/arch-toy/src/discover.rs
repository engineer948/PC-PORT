// SPDX-License-Identifier: GPL-3.0-or-later
//! Function discovery by recursive descent.
//!
//! Entries = image entry point + every symbol address that is a valid
//! instruction address. From each entry we follow fall-through and branch
//! edges; we stop at `halt`, illegal words, addresses outside the code, and
//! other functions' entries (control reaching those = a tail exit).

use crate::isa::{self, Cc, Op};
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

/// Successor addresses of the instruction at `pc` (empty for halt/illegal).
pub fn successors(op: &Op, pc: u64) -> Vec<u64> {
    let fall = (pc as u32).wrapping_add(4) as u64;
    match *op {
        Op::Halt | Op::Illegal(_) => vec![],
        Op::B { cc: Cc::Al, off } => vec![isa::branch_target(pc, off)],
        Op::B { off, .. } => vec![fall, isa::branch_target(pc, off)],
        _ => vec![fall],
    }
}

/// Max instructions in one function.
pub const MAX_FUNCTION_INSNS: usize = 20_000;

/// Walks one function; stops after `budget` instructions (decrementing it).
/// A truncated function is still sound: leaving the instruction set is an exit,
/// for the interpreter and the lifted code alike.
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
        work.extend(successors(&isa::decode(word), pc));
    }
    FunctionInfo {
        entry,
        insn_addrs: seen.into_iter().collect(),
    }
}

/// Discovers all functions. The total work is bounded by a global budget of
/// `4 * code words + 4096` instructions, so hostile images with many entries
/// sharing one large body cannot cause quadratic blow-up.
pub fn discover(image: &CodeImage) -> Vec<FunctionInfo> {
    let all = entries(image);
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
