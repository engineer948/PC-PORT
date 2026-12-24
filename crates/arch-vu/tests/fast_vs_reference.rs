// SPDX-License-Identifier: GPL-3.0-or-later
//! The fast interpreter (decode cache, fused lane flags, slice loads/stores)
//! against the frozen pre-speed-up copy (`Vu::step_reference`): random
//! programs from random register/memory states must leave identical state
//! after every pair, also when micro memory is rewritten between runs.

mod gen;

use gen::*;
use pc_port_arch_vu::isa::arith_forms;
use pc_port_arch_vu::VuKind;

#[test]
fn fast_step_equals_reference_on_random_programs() {
    let forms = arith_forms();
    let mut r = Rng(0x0123_4567_89AB_CDEF);
    let mut steps = 0u64;
    for case in 0..600 {
        let kind = if case % 5 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        program(&mut r, &mut a, 64, &forms);
        let start = 8 * r.below(64) as u32;
        a.start(start);
        let mut b = a.clone();
        for _ in 0..400 {
            let (x, y) = (a.step(), b.step_reference());
            assert_eq!(x, y, "case {case}");
            assert_eq!(a, b, "case {case}");
            steps += 1;
            if x != Ok(true) {
                break;
            }
        }
    }
    assert!(steps > 20_000, "{steps}");
}

/// The decode cache must notice a rewritten pair (MPG over a cached
/// program, or an EE store into micro memory) without any invalidation.
#[test]
fn rewritten_micro_memory_is_decoded_again() {
    let forms = arith_forms();
    let mut r = Rng(42);
    for _ in 0..50 {
        let mut a = random_vu(&mut r, VuKind::Vu1);
        program(&mut r, &mut a, 32, &forms);
        let mut b = a.clone();
        for round in 0..4 {
            a.start(0);
            b.start(0);
            assert_eq!(a.run(200), b.run_reference(200), "round {round}");
            assert_eq!(a, b);
            // Rewrite a few pairs in place, both through put_pair and raw
            // bytes (like the VIF MPG path does).
            for _ in 0..4 {
                let p = 8 * r.below(32) as u32;
                let (l, u) = (lower_word(&mut r), upper_word(&mut r, &forms));
                a.put_pair(p, l, u);
                b.micro[p as usize..p as usize + 4].copy_from_slice(&l.to_le_bytes());
                b.micro[p as usize + 4..p as usize + 8].copy_from_slice(&u.to_le_bytes());
            }
        }
    }
}

/// D95 timing: random hazard-dense programs, fast vs reference after every
/// pair (the state includes the cycle clock, the pending Q and the per-lane
/// vf ready cycles), and through `run` with a budget that ends mid-program.
#[test]
fn pipeline_timing_matches_reference_on_hazard_dense_programs() {
    let mut r = Rng(0xD95_D95_D95);
    let (mut stalls, mut q_landed) = (0u64, 0u64);
    for case in 0..800 {
        let kind = if case % 3 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        for p in 0..48 {
            let (l, u) = (pipeline_lower(&mut r), pipeline_upper(&mut r));
            a.put_pair(8 * p, l, u);
        }
        a.start(8 * r.below(8) as u32);
        let mut b = a.clone();
        for _ in 0..200 {
            let (c0, q0) = (a.cycles(), a.q_in_flight());
            let (x, y) = (a.step(), b.step_reference());
            assert_eq!(x, y, "case {case}");
            assert_eq!(a, b, "case {case}");
            stalls += a.cycles() - c0 - 1;
            if q0.is_some() && a.q_in_flight().is_none() {
                q_landed += 1;
            }
            if x != Ok(true) {
                break;
            }
        }
        // Resume through `run` in small budgets (state carried across calls).
        let mut c = a.clone();
        let mut d = a.clone();
        if c.running {
            for _ in 0..4 {
                let (x, y) = (c.run(7), d.run_reference(7));
                assert_eq!(x, y, "case {case} run");
                assert_eq!(c, d, "case {case} run");
            }
        }
    }
    // The generator must really exercise the timing paths.
    assert!(stalls > 20_000, "stall cycles {stalls}");
    assert!(q_landed > 2_000, "pending Q results written {q_landed}");
}

/// D105: pairs whose halves read and write the same registers and flags
/// run in every handler order (upper first, lower first, the general
/// effect path, upper first with DIV's status write dropped); fast and
/// reference must match after every pair and through `run`.
#[test]
fn half_orders_match_reference_on_shared_registers() {
    use pc_port_arch_vu::interp::pair_order;
    let forms = arith_forms();
    let mut r = Rng(0xD105_0D3E_A5ED_0001);
    let mut seen = std::collections::HashMap::<&str, u64>::new();
    let mut steps = 0u64;
    for case in 0..1500 {
        let kind = if case % 4 == 0 {
            VuKind::Vu0
        } else {
            VuKind::Vu1
        };
        let mut a = random_vu(&mut r, kind);
        for x in a.vi.iter_mut() {
            *x = r.below(8) as u16;
        }
        a.status = r.next() as u32 & 0xFFF;
        a.mac = r.next() as u32 & 0xFFFF;
        a.clip = r.next() as u32 & 0xFF_FFFF;
        for p in 0..40 {
            let (l, u) = (shared_lower(&mut r), shared_upper(&mut r, &forms));
            *seen.entry(pair_order(kind, l, u)).or_default() += 1;
            a.put_pair(8 * p, l, u);
        }
        a.start(8 * r.below(8) as u32);
        let mut b = a.clone();
        let mut c = a.clone();
        for _ in 0..300 {
            let (x, y) = (a.step(), b.step_reference());
            assert_eq!(x, y, "case {case}");
            assert_eq!(a, b, "case {case}");
            steps += 1;
            if x != Ok(true) {
                break;
            }
        }
        let mut d = c.clone();
        assert_eq!(c.run(300), d.run_reference(300), "case {case} run");
        assert_eq!(c, d, "case {case} run");
    }
    assert!(steps > 100_000, "{steps}");
    for k in ["upper-first", "lower-first", "general", "upper-first-div"] {
        assert!(seen.get(k).copied().unwrap_or(0) > 500, "{k}: {seen:?}");
    }
}
