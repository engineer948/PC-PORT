// SPDX-License-Identifier: GPL-3.0-or-later
//! D95 pipeline timing with known values from real-PS2 output
//! (ps2autotests `vu/lower/fdivdelay.expected`, built from source, D93).
//! Each program below is the one `fdivdelay.cpp` assembles (prologue
//! `DIV Q, vf0w/vf0w; WAITQ; I = 4.0; MULi.w vf16`, then the case), and the
//! expected Q seen by each `MULq vfN` is transcribed from the hardware
//! output, not from the implementation. Both interpreters (fast and
//! reference) must give the hardware values. Lower words are written by
//! hand from the D61 layout.

use pc_port_arch_vu::isa::{arith, encode_upper, Upper, VuArith, VuSrc, BIT_E, BIT_I};
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const DIV: u32 = 0x38;
const SQRT: u32 = 0x39;
const RSQRT: u32 = 0x3A;
const WAITQ: u32 = 0x3B;
/// Field index of w in fsf/ftf.
const W: u32 = 3;

fn f(x: f32) -> u32 {
    x.to_bits()
}

/// Special2 lower word with fsf (bits 22..21) and ftf (24..23).
fn sp2f(code: u32, fsf: u32, ftf: u32, t: u32, s: u32) -> u32 {
    0x8000_0000 | (fsf | ftf << 2) << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
}

/// The FDIV operation under test, as `fdivdelay.cpp` uses it:
/// DIV Q = vf0.w / ft.w, SQRT Q = sqrt(ft.w), RSQRT Q = vf0.w / sqrt(ft.w).
#[derive(Clone, Copy, Debug)]
enum Fdiv {
    Div,
    Sqrt,
    Rsqrt,
}

impl Fdiv {
    fn word(self, ft: u32) -> u32 {
        match self {
            Fdiv::Div => sp2f(DIV, W, W, ft, 0),
            Fdiv::Sqrt => sp2f(SQRT, 0, W, ft, 0),
            Fdiv::Rsqrt => sp2f(RSQRT, W, W, ft, 0),
        }
    }
    /// Q of the op on vf16.w = 4.0 and vf17.w = 16.0 (hardware values).
    fn results(self) -> (f32, f32) {
        match self {
            Fdiv::Div => (0.25, 0.0625),
            Fdiv::Sqrt => (2.0, 4.0),
            Fdiv::Rsqrt => (0.5, 0.25),
        }
    }
}

fn waitq() -> u32 {
    sp2f(WAITQ, 0, 0, 0, 0)
}
/// MULq.xyzw vfN, vf0, Q.
fn mulq(n: u8) -> u32 {
    encode_upper(&arith(VuArith::Mul, VuSrc::Q, false, 15, n, 0, 0))
}
/// MULi.w vfN, vf0, I.
fn muli_w(n: u8) -> u32 {
    encode_upper(&arith(VuArith::Mul, VuSrc::I, false, 1, n, 0, 0))
}
/// MADD.xyzw vf30, vf23, vf0 (an FMAC write of vf30).
fn madd_vf30() -> u32 {
    encode_upper(&arith(VuArith::Madd, VuSrc::Vec, false, 15, 30, 23, 0))
}
/// CLIPw.xyz vf30, vf30 (reads vf30: stalls until the MADD result).
fn clip_vf30() -> u32 {
    encode_upper(&Upper::Clip { fs: 30, ft: 30 })
}
/// IBLTZ vi0, back to pair `target` from pair `at` (never taken).
fn ibltz_vi0(at: i32, target: i32) -> u32 {
    0x2C << 25 | ((target - at - 1) as u32 & 0x7FF)
}

/// Prologue of every case: Q = 1.0, then vf16.w = 4.0 (and vf17.w = 16.0
/// when `two`), exactly as `fdivdelay.cpp` writes it.
fn prologue(two: bool) -> Vec<(u32, u32)> {
    let mut p = vec![
        (sp2f(DIV, W, W, 0, 0), NOP_U), // Q = vf0.w / vf0.w = 1.0
        (waitq(), NOP_U),
        (f(4.0), NOP_U | BIT_I),
    ];
    if two {
        p.push((f(16.0), muli_w(16) | BIT_I));
        p.push((NOP_L, muli_w(17)));
    } else {
        p.push((NOP_L, muli_w(16)));
    }
    p
}

/// Runs `pairs` plus the E pair and its delay slot from pair 0 on a fresh
/// VU0 (the test runs on VU0) with the fast or the reference interpreter.
fn run(pairs: &[(u32, u32)], reference: bool) -> Vu {
    let mut v = Vu::new(VuKind::Vu0);
    // Q starts as garbage: the prologue must set it.
    v.q = 0x7F12_3456;
    let n = pairs.len() as u32;
    for (k, &(l, u)) in pairs.iter().enumerate() {
        v.put_pair(8 * k as u32, l, u);
    }
    v.put_pair(8 * n, NOP_L, NOP_U | BIT_E);
    v.put_pair(8 * n + 8, NOP_L, NOP_U);
    v.start(0);
    let stop = if reference {
        v.run_reference(10_000)
    } else {
        v.run(10_000)
    };
    assert_eq!(stop, Stop::Ended);
    v
}

/// vfN.w for N = 1..=count (the value of Q each MULq saw).
fn qs(v: &Vu, count: usize) -> Vec<f32> {
    (1..=count).map(|n| f32::from_bits(v.vf[n][3])).collect()
}

/// `count` values: `a` for the first `k`, then `b`.
fn split(count: usize, k: usize, a: f32, b: f32) -> Vec<f32> {
    (0..count).map(|i| if i < k { a } else { b }).collect()
}

/// Checks a case on both interpreters.
fn check(name: &str, pairs: &[(u32, u32)], count: usize, want: &[f32]) {
    for reference in [false, true] {
        let v = run(pairs, reference);
        assert_eq!(qs(&v, count), want, "{name} (reference: {reference})");
    }
}

const OPS: [Fdiv; 3] = [Fdiv::Div, Fdiv::Sqrt, Fdiv::Rsqrt];

/// Hardware: number of MULq pairs right after the op that still see the
/// old Q ("single delayed": DIV/SQRT VF01..VF06 = 1.0, VF07 new; RSQRT
/// VF01..VF12 = 1.0, VF13 new). So Q is visible 7 / 13 cycles after issue.
fn old_q_pairs(op: Fdiv) -> usize {
    match op {
        Fdiv::Div | Fdiv::Sqrt => 6,
        Fdiv::Rsqrt => 12,
    }
}

#[test]
fn single_delayed_q_latency() {
    for op in OPS {
        let mut p = prologue(false);
        p.push((op.word(16), NOP_U));
        p.extend((1..=14).map(|n| (NOP_L, mulq(n))));
        let (r, _) = op.results();
        check(
            &format!("{op:?} single delayed"),
            &p,
            14,
            &split(14, old_q_pairs(op), 1.0, r),
        );
    }
}

#[test]
fn second_fdiv_op_stalls_until_the_first_result() {
    // "multiple delayed (1)": op a; op b; MULq VF01..VF14. Hardware:
    // DIV/SQRT VF01..VF06 = a, VF07+ = b; RSQRT VF01..VF12 = a, VF13+ = b.
    // The second op issues when the first result lands (7 / 13 cycles).
    for op in OPS {
        let mut p = prologue(true);
        p.push((op.word(16), NOP_U));
        p.push((op.word(17), NOP_U));
        p.extend((1..=14).map(|n| (NOP_L, mulq(n))));
        let (a, b) = op.results();
        check(
            &format!("{op:?} multiple delayed (1)"),
            &p,
            14,
            &split(14, old_q_pairs(op), a, b),
        );
    }
    // "multiple delayed (2)": op a; MULq VF01; op b; MULq VF02..VF14.
    // Hardware: VF01 = 1.0; DIV/SQRT VF02..VF07 = a, VF08+ = b; RSQRT
    // VF02..VF13 = a, VF14 = b.
    for op in OPS {
        let mut p = prologue(true);
        p.push((op.word(16), NOP_U));
        p.push((NOP_L, mulq(1)));
        p.push((op.word(17), NOP_U));
        p.extend((2..=14).map(|n| (NOP_L, mulq(n))));
        let (a, b) = op.results();
        let mut want = vec![1.0];
        want.extend(split(13, old_q_pairs(op), a, b));
        check(&format!("{op:?} multiple delayed (2)"), &p, 14, &want);
    }
}

#[test]
fn waitq_stalls_the_whole_pair_until_q() {
    // "single waitq": (MULq VF01 | op), (MULq VF02 | WAITQ), MULq VF03.
    // Hardware: VF01 = 1.0 (same pair as the op), VF02 = VF03 = result.
    for op in OPS {
        let mut p = prologue(false);
        p.push((op.word(16), mulq(1)));
        p.push((waitq(), mulq(2)));
        p.push((NOP_L, mulq(3)));
        let (r, _) = op.results();
        check(&format!("{op:?} single waitq"), &p, 3, &[1.0, r, r]);
    }
    // "multiple waitq": the same twice. Hardware: VF04 (same pair as the
    // second op) still sees the first result, VF05/VF06 the second.
    for op in OPS {
        let mut p = prologue(true);
        p.push((op.word(16), mulq(1)));
        p.push((waitq(), mulq(2)));
        p.push((NOP_L, mulq(3)));
        p.push((op.word(17), mulq(4)));
        p.push((waitq(), mulq(5)));
        p.push((NOP_L, mulq(6)));
        let (a, b) = op.results();
        check(
            &format!("{op:?} multiple waitq"),
            &p,
            6,
            &[1.0, a, a, a, b, b],
        );
    }
}

#[test]
fn fmac_stall_cycles_count_towards_q_latency() {
    // "stalled (n)": op; MADD vf30; n x MULq vf0; CLIP vf30, vf30; MULq
    // VF01..VF14. CLIP waits for vf30 (FMAC latency 4: issues 4 cycles after
    // the MADD whatever n is), so VF01 issues 5 cycles after the op for all
    // n. Hardware for n = 0, 1, 2: DIV/SQRT VF01 = 1.0, VF02+ = result;
    // RSQRT VF01..VF07 = 1.0, VF08+ = result. Counting pairs instead of
    // cycles would give VF06/VF07 (n = 0) as the first new value.
    for op in OPS {
        let first_new = match op {
            Fdiv::Div | Fdiv::Sqrt => 1,
            Fdiv::Rsqrt => 7,
        };
        let (r, _) = op.results();
        for n in 0..3 {
            let mut p = prologue(false);
            p.push((op.word(16), NOP_U));
            p.push((NOP_L, madd_vf30()));
            p.extend((0..n).map(|_| (NOP_L, mulq(0))));
            p.push((NOP_L, clip_vf30()));
            p.extend((1..=14).map(|k| (NOP_L, mulq(k))));
            check(
                &format!("{op:?} stalled ({n})"),
                &p,
                14,
                &split(14, first_new, 1.0, r),
            );
        }
        // "stalled with branch": the MADD pair carries a not-taken IBLTZ;
        // same hardware values as "stalled (0)".
        let mut p = prologue(false);
        let at = p.len() as i32;
        p.push((op.word(16), NOP_U));
        p.push((ibltz_vi0(at + 1, at), madd_vf30()));
        p.push((NOP_L, clip_vf30()));
        p.extend((1..=14).map(|k| (NOP_L, mulq(k))));
        check(
            &format!("{op:?} stalled with branch"),
            &p,
            14,
            &split(14, first_new, 1.0, r),
        );
    }
}

#[test]
fn pending_q_is_written_when_the_program_ends() {
    // The EE reads Q after the microprogram: a DIV right before the end
    // must have landed (UNVERIFIED on hardware in this exact form, but the
    // FDIV unit needs at most 13 cycles and the EE cannot read sooner).
    for reference in [false, true] {
        let mut p = prologue(false);
        p.push((Fdiv::Rsqrt.word(16), NOP_U));
        let v = run(&p, reference);
        assert_eq!(v.q, f(0.5), "reference: {reference}");
        assert_eq!(v.q_in_flight(), None);
    }
}

#[test]
fn stall_cycles_advance_the_clock() {
    // MADD vf30 at cycle c, CLIP vf30 issues at c + 4: 3 stall cycles.
    let p = [(NOP_L, madd_vf30()), (NOP_L, clip_vf30())];
    for reference in [false, true] {
        let mut v = Vu::new(VuKind::Vu0);
        for (k, &(l, u)) in p.iter().enumerate() {
            v.put_pair(8 * k as u32, l, u);
        }
        v.start(0);
        let step = |v: &mut Vu| {
            if reference {
                v.step_reference()
            } else {
                v.step()
            }
        };
        assert_eq!(step(&mut v), Ok(true));
        assert_eq!(v.cycles(), 1);
        assert_eq!(step(&mut v), Ok(true));
        assert_eq!(v.cycles(), 5, "reference: {reference}");
    }
}
