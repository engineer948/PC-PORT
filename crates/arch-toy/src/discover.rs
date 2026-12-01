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

pub fn discover_from(image: &CodeImage, entry: u64, all_entries: &BTreeSet<u64>) -> FunctionInfo {
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    while let Some(pc) = work.pop() {
        if seen.contains(&pc) || (pc != entry && all_entries.contains(&pc)) {
            continue;
        }
        let Some(word) = isa::fetch(image, pc) else {
            continue;
        };
        seen.insert(pc);
        work.extend(successors(&isa::decode(word), pc));
    }
    FunctionInfo {
        entry,
        insn_addrs: seen.into_iter().collect(),
    }
}

pub fn discover(image: &CodeImage) -> Vec<FunctionInfo> {
    let all = entries(image);
    all.iter().map(|&e| discover_from(image, e, &all)).collect()
}
