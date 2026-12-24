// SPDX-License-Identifier: GPL-3.0-or-later
//! The block engine of `Vu::run` (D112: straight-line runs with the D95
//! timing resolved per entry state) against the reference interpreter
//! (`Vu::run_reference`): random looping programs, run with random step
//! budgets (so runs stop inside blocks and resume), must leave identical
//! state after every run, also when micro memory is rewritten between runs.

mod gen;

use gen::*;
use pc_port_arch_vu::isa::{self, arith_forms, encode_upper, Upper};
use pc_port_arch_vu::{Stop, Vu, VuKind};

/// Loop counter registers: the random generators keep their register
/// fields in vi0..vi7 (IALU destinations aside), so loops mostly terminate.
const COUNTERS: [u8; 2] = [12, 13];

fn isubiu(t: u8, s: u8, imm: u32) -> u32 {
    0x09 << 25 | (t as u32) << 16 | (s as u32) << 11 | (imm & 0x7FF)
}

fn ibgtz(s: u8, off: i32) -> u32 {
    0x2D << 25 | (s as u32) << 11 | (off as u32 & 0x7FF)
}

/// Which body generator a program uses.
#[derive(Clone, Copy, Debug)]
enum Body {
    /// `lower_word` / `upper_word`: every implemented family.
    Any,
    /// FDIV, WAITQ, vf movers and Q readers on few registers (stalls).
    Pipeline,
    /// Both halves on vf0..vf3 / vi0..vi3 (half orders, flags, clip).
    Shared,
}

fn body_pair(r: &mut Rng, body: Body, forms: &[(isa::VuArith, isa::VuSrc, bool)]) -> (u32, u32) {
    match body {
        Body::Any => (lower_word(r), upper_word(r, forms)),
        Body::Pipeline => (pipeline_lower(r), pipeline_upper(r)),
        Body::Shared => (shared_lower(r), shared_upper(r, forms)),
    }
}

/// A random program of `n` pairs at pair 0 with up to three counted loops
/// (ISUBIU counter, IBGTZ back, delay slot) and an E-bit pair at the end.
fn looping_program(
    r: &mut Rng,
    v: &mut Vu,
    n: u32,
    body: Body,
    forms: &[(isa::VuArith, isa::VuSrc, bool)],
) {
    for p in 0..n {
        let (l, u) = body_pair(r, body, forms);
        v.put_pair(8 * p, l, u);
    }
    for _ in 0..r.below(4) {
        let c = COUNTERS[r.below(2) as usize];
        let end = 4 + r.below(n as u64 - 6) as u32;
        let len = 1 + r.below(end as u64) as u32;
        let (_, u) = v.fetch(8 * (end - 1));
        v.put_pair(
            8 * (end - 1),
            isubiu(c, c, 1),
            u & !isa::BIT_I & !isa::BIT_E,
        );
        let (_, u) = v.fetch(8 * end);
        v.put_pair(
            8 * end,
            ibgtz(c, -(len as i32) - 1),
            u & !isa::BIT_I & !isa::BIT_E,
        );
        v.vi[c as usize] = r.below(6) as u16;
    }
    let (l, _) = v.fetch(8 * (n - 1));
    v.put_pair(8 * (n - 1), l, encode_upper(&Upper::Nop) | isa::BIT_E);
}

/// Runs `a` (blocks) and `b` (reference) with the same budgets until the
/// program ends or `rounds` runs; states must match after every run.
fn run_both(r: &mut Rng, a: &mut Vu, b: &mut Vu, rounds: usize, what: &str) {
    for round in 0..rounds {
        let budget = match r.below(4) {
            0 => 1 + r.below(8),
            1 => 1 + r.below(64),
            _ => 1 + r.below(600),
        };
        let (x, y) = (a.run(budget), b.run_reference(budget));
        assert_eq!(x, y, "{what} round {round} budget {budget}");
        assert_eq!(a, b, "{what} round {round} budget {budget}");
        if x != Stop::StepLimit {
            break;
        }
    }
}

#[test]
fn block_runs_equal_reference_on_random_looping_programs() {
    let forms = arith_forms();
    let mut r = Rng(0xD112_B10C_0000_0001);
    let mut block_pairs = 0;
    let mut variants = 0;
    let mut keyed = 0;
    let mut all = 0;
    for case in 0..3000 {
        let kind = if case % 4 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let body = [Body::Any, Body::Pipeline, Body::Shared][case % 3];
        let mut a = random_vu(&mut r, kind);
        if matches!(body, Body::Shared) {
            a.status = r.next() as u32 & 0xFFF;
            a.mac = r.next() as u32 & 0xFFFF;
            a.clip = r.next() as u32 & 0xFF_FFFF;
        }
        let n = 8 + r.below(56) as u32;
        looping_program(&mut r, &mut a, n, body, &forms);
        a.start(8 * r.below(4) as u32);
        let mut b = a.clone();
        run_both(&mut r, &mut a, &mut b, 12, &format!("case {case} {body:?}"));
        let (p, v, k) = a.block_stats();
        block_pairs += p;
        variants += v;
        keyed += k;
        all += a.cycles();
    }
    eprintln!("pairs in blocks {block_pairs}, cycles {all}, variants {variants}, keyed {keyed}");
    // The generators must really run blocks, also entered with latencies
    // pending (vf lanes in the FMAC window, a Q in flight).
    assert!(
        block_pairs > 500_000,
        "pairs in blocks {block_pairs} of ~{all}"
    );
    assert!(variants > 5_000, "variants {variants}");
    assert!(keyed > 1_000, "keyed variants {keyed}");
}

/// Micro memory rewritten between runs (MPG, EE stores, DMA write it
/// directly): blocks built from the old words must not run, also when the
/// unit stopped inside a block on the step budget and resumes.
#[test]
fn rewritten_micro_memory_rebuilds_blocks() {
    let forms = arith_forms();
    let mut r = Rng(0xD112_0BAD_C0DE);
    let mut block_pairs = 0;
    for case in 0..800 {
        let kind = if case % 4 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        let n = 12 + r.below(40) as u32;
        let body = [Body::Any, Body::Pipeline, Body::Shared][case % 3];
        looping_program(&mut r, &mut a, n, body, &forms);
        let mut b = a.clone();
        for round in 0..5 {
            if round % 2 == 0 || !a.running {
                let pc = 8 * r.below(4) as u32;
                a.start(pc);
                b.start(pc);
            }
            let budget = 1 + r.below(200);
            let (x, y) = (a.run(budget), b.run_reference(budget));
            assert_eq!(x, y, "case {case} round {round}");
            assert_eq!(a, b, "case {case} round {round}");
            // Rewrite a few pairs, as raw bytes in one unit and through
            // put_pair in the other.
            for _ in 0..1 + r.below(4) {
                let p = 8 * r.below(n as u64) as u32;
                let (l, u) = body_pair(&mut r, body, &forms);
                a.micro[p as usize..p as usize + 4].copy_from_slice(&l.to_le_bytes());
                a.micro[p as usize + 4..p as usize + 8].copy_from_slice(&u.to_le_bytes());
                b.put_pair(p, l, u);
            }
        }
        block_pairs += a.block_stats().0;
    }
    assert!(block_pairs > 30_000, "pairs in blocks {block_pairs}");
}

/// Hand-placed control-flow corner cases: E bit in a delay slot, a branch
/// in a delay slot, an E bit before a reserved pair, JR/JALR, a block that
/// wraps around the end of micro memory, budgets ending exactly at block
/// boundaries.
#[test]
fn block_control_flow_corner_cases() {
    let forms = arith_forms();
    let nop_u = encode_upper(&Upper::Nop);
    let b_always = |off: i32| 0x20u32 << 25 | (off as u32 & 0x7FF);
    let jr = |s: u8| 0x24u32 << 25 | (s as u32) << 11;
    let jalr = |t: u8, s: u8| 0x25u32 << 25 | (t as u32) << 16 | (s as u32) << 11;
    let mut r = Rng(0xC0_4E4);
    for case in 0..400 {
        let kind = if case % 2 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        let pairs = (a.micro.len() / 8) as u32;
        // Random straight-line filler everywhere the corner case does not
        // write (a short program at the end of micro memory that wraps).
        let base = match r.below(3) {
            0 => pairs - 1 - r.below(6) as u32,
            _ => r.below(8) as u32,
        };
        for k in 0..24 {
            let (l, u) = body_pair(&mut r, Body::Any, &forms);
            a.put_pair(8 * ((base + k) % pairs), l, u & !isa::BIT_E);
        }
        let at = |k: u32| 8 * ((base + k) % pairs);
        let (l3, u3) = (a.fetch(at(3)).0, a.fetch(at(3)).1 & !isa::BIT_E);
        match case % 6 {
            // E bit in the delay slot of a taken branch.
            0 => {
                a.put_pair(at(2), b_always(4), nop_u);
                a.put_pair(at(3), l3, u3 | isa::BIT_E);
            }
            // A branch in the delay slot of a branch.
            1 => {
                a.put_pair(at(2), b_always(5), nop_u);
                a.put_pair(at(3), b_always(-3), u3);
            }
            // E bit, then a reserved upper word.
            2 => {
                a.put_pair(at(2), l3, nop_u | isa::BIT_E);
                a.put_pair(
                    at(3),
                    isa::LOWER_NOP,
                    0x7FFF_FFFF & !isa::BIT_I & !isa::BIT_E,
                );
            }
            // JR to a random pair, JALR with link.
            3 => {
                a.vi[5] = ((base + 9) % pairs) as u16;
                a.put_pair(at(2), jr(5), nop_u);
            }
            4 => {
                a.vi[6] = ((base + 11) % pairs) as u16;
                a.put_pair(at(2), jalr(6, 6), nop_u);
            }
            // E bit on the branch pair itself.
            _ => {
                a.put_pair(at(2), b_always(2), nop_u | isa::BIT_E);
            }
        }
        // A plain end somewhere after the targets.
        let (l, _) = a.fetch(at(20));
        a.put_pair(at(20), l, nop_u | isa::BIT_E);
        a.start(at(0));
        let mut b = a.clone();
        // Budgets 1, 2, 3, ... hit every boundary.
        for budget in 1..40u64 {
            let (x, y) = (a.run(budget), b.run_reference(budget));
            assert_eq!(x, y, "case {case} budget {budget}");
            assert_eq!(a, b, "case {case} budget {budget}");
            if x != Stop::StepLimit {
                break;
            }
        }
    }
}
