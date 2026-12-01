// SPDX-License-Identifier: GPL-3.0-or-later
//! Random program generator for differential fuzzing.
//!
//! Programs use only forward branches (plus branches leaving the code), so
//! every run terminates; loops are covered by hand-written tests. Extra
//! function entries (symbols) are sprinkled in so exits into other functions
//! are exercised too.

use crate::format::ToyLoader;
use crate::isa::{encode, Cc, Op};
use pc_port_core::{CodeImage, Loader, SplitMix64};

fn reg(r: &mut SplitMix64) -> u8 {
    // Mostly a small register set (more data dependencies), r0 included.
    if r.below(4) == 0 {
        r.below(16) as u8
    } else {
        r.below(6) as u8
    }
}

fn imm(r: &mut SplitMix64) -> i16 {
    r.interesting(0xffff) as u16 as i16
}

/// Generates a random toy image with `n` instructions (n >= 2).
pub fn random_image(rng: &mut SplitMix64, n: usize) -> CodeImage {
    random_multi_image(rng, 1, n)
}

/// Generates `k` independent random programs of about `n` instructions laid
/// out back to back, each with a symbol (= function entry). One image with
/// many functions means one C compile for many functions in tests.
pub fn random_multi_image(rng: &mut SplitMix64, k: usize, n: usize) -> CodeImage {
    let code_addr = 4 * rng.below(64) as u32;
    let mut code = Vec::new();
    let mut syms: Vec<(u32, Vec<u8>)> = Vec::new();
    for j in 0..k.max(1) {
        let at = code_addr + 4 * code.len() as u32;
        if j > 0 {
            syms.push((at, format!("prog{j}").into_bytes()));
        }
        code.extend(random_code(rng, n.max(2)));
    }
    for k in 0..rng.below(3) {
        let at = code_addr + 4 * rng.below(code.len() as u64) as u32;
        syms.push((at, format!("f{k}").into_bytes()));
    }
    let sym_refs: Vec<(u32, &[u8])> = syms.iter().map(|(a, n)| (*a, n.as_slice())).collect();
    let bytes = crate::format::write_toy(code_addr, code_addr, &code, &sym_refs, &[]);
    ToyLoader
        .load(&bytes)
        .expect("generator produces valid images")
}

fn random_code(rng: &mut SplitMix64, n: usize) -> Vec<u32> {
    let mut code = Vec::with_capacity(n + 1);
    for i in 0..n {
        let (rd, ra, rb) = (reg(rng), reg(rng), reg(rng));
        let op = match rng.below(17) {
            0 => Op::Li { rd, imm: imm(rng) },
            1 => Op::Add { rd, ra, rb },
            2 => Op::Sub { rd, ra, rb },
            3 => Op::And { rd, ra, rb },
            4 => Op::Xor { rd, ra, rb },
            5 => Op::Shl { rd, ra, rb },
            6 => Op::Shr { rd, ra, rb },
            7 => Op::Addi {
                rd,
                ra,
                imm: imm(rng),
            },
            8 => Op::Ldw {
                rd,
                ra,
                imm: imm(rng),
            },
            9 => Op::Stw {
                rd,
                ra,
                imm: imm(rng),
            },
            10 => Op::Ldb {
                rd,
                ra,
                imm: imm(rng),
            },
            11 | 12 => Op::Cmp { ra, rb },
            13 | 14 => {
                let cc = [Cc::Al, Cc::Eq, Cc::Ne, Cc::Ltu][rng.below(4) as usize];
                // Forward within the program, or (rarely) far away = exit.
                let off = if rng.below(8) == 0 {
                    (1000 + rng.below(1000)) as i16
                } else {
                    rng.below((n - i) as u64) as i16
                };
                Op::B { cc, off }
            }
            15 => Op::Divu { rd, ra, rb },
            _ => match rng.below(10) {
                0 => Op::Illegal(0xff00_0000 | rng.below(1 << 24) as u32),
                1..=3 => Op::Halt,
                _ => Op::Add { rd, ra, rb },
            },
        };
        code.push(encode(&op));
    }
    if rng.below(2) == 0 {
        code.push(encode(&Op::Halt));
    }
    code
}
