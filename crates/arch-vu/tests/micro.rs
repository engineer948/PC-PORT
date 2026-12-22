// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::needless_range_loop)]
//! Micro-mode lower operations of D61 (FDIV/Q, EFU/P, R register, flag ops,
//! XTOP/XITOP) and end-to-end microprograms. Lower words are written by hand
//! from the D61 bit layout (not through the decoder's own helpers); property
//! tests compare against an independent f64 computation / bit-by-bit model.

use pc_port_arch_vu::isa::{arith, encode_upper, Upper, VuArith, VuSrc, BIT_E};
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;

fn f(x: f32) -> u32 {
    x.to_bits()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
}

/// Special2 lower word: prefix 0x40, `f4` = bits 24..21 (dest, or ftf:fsf),
/// code = (bits 10..6) << 2 | (bits 1..0), bits 5..2 = 0b1111.
fn sp2(code: u32, f4: u32, t: u32, s: u32) -> u32 {
    0x8000_0000 | f4 << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
}
/// DIV/SQRT/RSQRT/EFU style word with fsf (bits 22..21) and ftf (24..23).
fn sp2f(code: u32, fsf: u32, ftf: u32, t: u32, s: u32) -> u32 {
    sp2(code, fsf | ftf << 2, t, s)
}
fn flag24(op: u32, imm: u32) -> u32 {
    op << 25 | imm
}
/// imm12 = bit 21 << 11 | bits 10..0; `it` in bits 20..16.
fn flag12(op: u32, it: u32, imm: u32) -> u32 {
    op << 25 | (imm >> 11 & 1) << 21 | it << 16 | (imm & 0x7FF)
}
fn flagm(op: u32, it: u32, is: u32) -> u32 {
    op << 25 | it << 16 | is << 11
}
fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | it << 16 | is << 11 | imm
}
fn iaddi(it: u32, is: u32, imm: i32) -> u32 {
    0x8000_0032 | it << 16 | is << 11 | ((imm as u32) & 31) << 6
}
fn br(op: u32, it: u32, is: u32, off: i32) -> u32 {
    op << 25 | it << 16 | is << 11 | (off as u32 & 0x7FF)
}
fn up(op: VuArith, src: VuSrc, fd: u8, fs: u8, ft: u8) -> u32 {
    encode_upper(&arith(op, src, false, 15, fd, fs, ft))
}

/// Executes one lower word (with a NOP upper) as a single step at pc 0,
/// then a WAITQ pair so that a DIV/SQRT/RSQRT result has reached Q (D95:
/// Q is written 7 or 13 cycles after issue).
fn exec(v: &mut Vu, l: u32) {
    v.put_pair(0, l, NOP_U);
    v.put_pair(8, sp2(WAITQ, 0, 0, 0), NOP_U);
    v.start(0);
    assert_eq!(v.step(), Ok(true));
    assert_eq!(v.step(), Ok(true));
}

/// Loads pairs at 0, appends an E pair plus its delay slot, runs to the end.
fn run(v: &mut Vu, pairs: &[(u32, u32)]) {
    let n = pairs.len() as u32;
    for (k, &(l, u)) in pairs.iter().enumerate() {
        v.put_pair(8 * k as u32, l, u);
    }
    v.put_pair(8 * n, NOP_L, NOP_U | BIT_E);
    v.put_pair(8 * n + 8, NOP_L, NOP_U);
    v.start(0);
    assert_eq!(v.run(10_000), Stop::Ended);
}

type Snap = ([[u32; 4]; 32], [u16; 16], [u32; 4], [u32; 8]);
fn snap(v: &Vu) -> Snap {
    (
        v.vf,
        v.vi,
        v.acc,
        [v.i, v.q, v.p, v.r, v.mac, v.status, v.clip, 0],
    )
}

// ---------------------------------------------------------------- FDIV

const DIV: u32 = 0x38;
const SQRT: u32 = 0x39;
const RSQRT: u32 = 0x3A;
const WAITQ: u32 = 0x3B;

#[test]
fn fdiv_known_values_and_lane_selection() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(99.0), f(1.0), f(77.0), f(8.0)];
    v.vf[2] = [f(55.0), f(66.0), f(4.0), f(16.0)];
    // DIV Q = vf1.y / vf2.z = 1/4
    exec(&mut v, sp2f(DIV, 1, 2, 2, 1));
    assert_eq!(v.q, f(0.25));
    // SQRT Q = sqrt(vf2.w) = 4
    exec(&mut v, sp2f(SQRT, 0, 3, 2, 0));
    assert_eq!(v.q, f(4.0));
    // RSQRT Q = vf1.w / sqrt(vf2.z) = 8 / 2 = 4
    exec(&mut v, sp2f(RSQRT, 3, 2, 2, 1));
    assert_eq!(v.q, f(4.0));
    // DIV with x lanes: 99/55 is not what we asked for above (control)
    exec(&mut v, sp2f(DIV, 3, 3, 2, 1)); // 8 / 16
    assert_eq!(v.q, f(0.5));
    assert_eq!(v.status, 0);
}

#[test]
fn fdiv_status_flags_and_stickies() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [0, f(1.0), 0, f(-4.0)];
    v.vf[2] = [0, f(4.0), 0, 0];
    // 1 / 0 (y / x): max with D + sticky D
    exec(&mut v, sp2f(DIV, 1, 0, 2, 1));
    assert_eq!(v.q, 0x7FFF_FFFF);
    assert_eq!(v.status, 1 << 5 | 1 << 11);
    // 0 / 0 (x / x): I + sticky I; D cleared, sticky D kept
    exec(&mut v, sp2f(DIV, 0, 0, 2, 1));
    assert_eq!(v.status, 1 << 4 | 1 << 10 | 1 << 11);
    // sqrt(-4) -> 2 with I
    v.status = 0;
    exec(&mut v, sp2f(SQRT, 0, 3, 1, 0));
    assert_eq!(v.q, f(2.0));
    assert_eq!(v.status, 1 << 4 | 1 << 10);
    // a clean DIV clears D/I, keeps the stickies
    exec(&mut v, sp2f(DIV, 1, 1, 2, 1)); // 1 / 4
    assert_eq!(v.q, f(0.25));
    assert_eq!(v.status, 1 << 10);
    v.status = 1 << 5 | 1 << 11;
    exec(&mut v, sp2f(DIV, 1, 1, 2, 1));
    assert_eq!(v.status, 1 << 11);
    // the FMAC bits (0..3, 6..9) are kept
    v.status = 0x3CF;
    exec(&mut v, sp2f(DIV, 1, 1, 2, 1));
    assert_eq!(v.status, 0x3CF);
    exec(&mut v, sp2f(DIV, 1, 0, 2, 1));
    assert_eq!(v.status, 0x3CF | 0x20 | 0x800);
    // RSQRT of 0: x / 0 -> D
    v.status = 0;
    exec(&mut v, sp2f(RSQRT, 1, 0, 2, 1));
    assert_eq!(v.status, 1 << 5 | 1 << 11);
}

#[test]
fn q_after_waitq_and_waitq_without_pending_is_a_nop() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(1.0), f(2.0), f(3.0), f(4.0)];
    v.vf[2] = [f(1.0), f(4.0), f(1.0), f(1.0)];
    v.q = f(1.0);
    run(
        &mut v,
        &[
            (sp2f(DIV, 0, 1, 2, 1), NOP_U), // Q = vf1.x / vf2.y = 1/4
            (NOP_L, up(VuArith::Mul, VuSrc::Q, 5, 1, 0)), // old Q (D95)
            (sp2(WAITQ, 0, 0, 0), up(VuArith::Mul, VuSrc::Q, 4, 1, 0)),
        ],
    );
    assert_eq!(v.vf[5], v.vf[1]);
    assert_eq!(v.vf[4], [f(0.25), f(0.5), f(0.75), f(1.0)]);

    let mut w = Vu::new(VuKind::Vu1);
    w.vf[3] = [1, 2, 3, 4];
    w.vi[2] = 9;
    w.q = 0x1234;
    w.p = 0x5678;
    w.status = 0xABC;
    w.mac = 0x1357;
    w.clip = 0x2468;
    w.r = 0x1111;
    w.acc = [5, 6, 7, 8];
    w.i = 0x99;
    let before = snap(&w);
    exec(&mut w, sp2(WAITQ, 0, 0, 0));
    assert_eq!(snap(&w), before);
    exec(&mut w, sp2(0x7B, 0, 0, 0)); // WAITP
    assert_eq!(snap(&w), before);
}

// ----------------------------------------------------------------- EFU

const ESADD: u32 = 0x70;
const ERSADD: u32 = 0x71;
const ELENG: u32 = 0x72;
const ERLENG: u32 = 0x73;
const ESUM: u32 = 0x76;
const ESQRT: u32 = 0x78;
const ERSQRT: u32 = 0x79;
const ERCPR: u32 = 0x7A;
const MFP: u32 = 0x64;

fn efu(v: &mut Vu, code: u32, fs: u32, fsf: u32) -> u32 {
    exec(v, sp2(code, fsf, 0, fs));
    v.p
}

#[test]
fn efu_known_values() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(3.0), f(4.0), f(0.0), f(100.0)];
    v.vf[2] = [f(2.0), f(0.0), f(0.0), f(0.0)];
    v.vf[3] = [f(0.0), f(0.0), f(2.0), f(7.0)];
    v.vf[4] = [f(1.0), f(2.0), f(3.0), f(4.0)];
    v.vf[5] = [f(9.0), f(4.0), f(4.0), f(16.0)];
    assert_eq!(efu(&mut v, ESADD, 1, 0), f(25.0));
    assert_eq!(efu(&mut v, ELENG, 1, 0), f(5.0));
    assert_eq!(efu(&mut v, ERSADD, 2, 0), f(0.25));
    assert_eq!(efu(&mut v, ERLENG, 3, 0), f(0.5));
    assert_eq!(efu(&mut v, ESUM, 4, 0), f(10.0));
    // fsf selects the lane for the scalar forms
    assert_eq!(efu(&mut v, ERCPR, 5, 2), f(0.25)); // 1 / z
    assert_eq!(efu(&mut v, ESQRT, 5, 3), f(4.0)); // sqrt(w)
    assert_eq!(efu(&mut v, ERSQRT, 5, 1), f(0.5)); // 1 / sqrt(y)
    assert_eq!(efu(&mut v, ESQRT, 5, 0), f(3.0)); // x lane too
                                                  // vf0 = (0,0,0,1)
    assert_eq!(efu(&mut v, ESUM, 0, 0), f(1.0));
    assert_eq!(efu(&mut v, ESADD, 0, 0), 0);
    assert_eq!(efu(&mut v, ERSADD, 0, 0), 0x7FFF_FFFF);
}

#[test]
fn mfp_dest_mask_and_waitp() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[6] = [10, 11, 12, 13];
    v.p = f(2.5);
    exec(&mut v, sp2(MFP, 0b0101, 6, 0)); // y and w
    assert_eq!(v.vf[6], [10, f(2.5), 12, f(2.5)]);
    exec(&mut v, sp2(MFP, 0b1000, 6, 0)); // x only
    assert_eq!(v.vf[6], [f(2.5), f(2.5), 12, f(2.5)]);
    // MFP into vf0 is dropped
    exec(&mut v, sp2(MFP, 0b1111, 0, 0));
    assert_eq!(v.vf(0), [0, 0, 0, f(1.0)]);
    let p = v.p;
    exec(&mut v, sp2(0x7B, 0, 0, 0));
    assert_eq!(v.p, p);
}

fn rand_pos(r: &mut Rng) -> f32 {
    // 2^-20 .. 2^20, positive normal
    let e = 107 + r.next() % 41;
    f32::from_bits(e << 23 | (r.next() & 0x7F_FFFF))
}

#[test]
fn efu_random_property_vs_f64() {
    let mut r = Rng(0x1234_5678_9ABC_DEF1);
    let tol = 8.0 * 2f64.powi(-23);
    let mut v = Vu::new(VuKind::Vu1);
    for _ in 0..500 {
        let x: [f32; 4] = std::array::from_fn(|_| rand_pos(&mut r));
        v.vf[1] = x.map(f32::to_bits);
        let d: [f64; 4] = x.map(|a| a as f64);
        let s2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        let l = (r.next() & 3) as usize;
        let cases = [
            (ESADD, 0, s2),
            (ERSADD, 0, 1.0 / s2),
            (ELENG, 0, s2.sqrt()),
            (ERLENG, 0, 1.0 / s2.sqrt()),
            (ESUM, 0, d[0] + d[1] + d[2] + d[3]),
            (ERCPR, l, 1.0 / d[l]),
            (ESQRT, l, d[l].sqrt()),
            (ERSQRT, l, 1.0 / d[l].sqrt()),
        ];
        for (code, fsf, exp) in cases {
            let got = f32::from_bits(efu(&mut v, code, 1, fsf as u32)) as f64;
            let rel = ((got - exp) / exp).abs();
            assert!(
                rel <= tol,
                "code {code:#x} lane {fsf} {x:?}: {got} vs {exp}"
            );
        }
    }
}

// ------------------------------------------------------------- R register

const RNEXT: u32 = 0x40;
const RGET: u32 = 0x41;
const RINIT: u32 = 0x42;
const RXOR: u32 = 0x43;

/// Independent model of the 23-bit shift register: bit-by-bit.
fn rnext_bits(r: u32) -> u32 {
    let mut b: Vec<bool> = (0..23).map(|i| r >> i & 1 == 1).collect();
    let new = b[4] ^ b[22];
    for i in (1..23).rev() {
        b[i] = b[i - 1];
    }
    b[0] = new;
    b.iter().enumerate().map(|(i, &x)| (x as u32) << i).sum()
}

#[test]
fn r_init_get_xor() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [0, 0xABCD_EF12, 0xFFFF_FFFF, 0x0000_00F0];
    v.vf[7] = [1, 2, 3, 4];
    exec(&mut v, sp2(RINIT, 1, 0, 1)); // fsf = y
    assert_eq!(v.r, 0x4D_EF12); // only 23 bits
    exec(&mut v, sp2(RGET, 0b1010, 7, 0)); // x and z
    assert_eq!(v.vf[7], [0x3FCD_EF12, 2, 0x3FCD_EF12, 4]);
    exec(&mut v, sp2(RINIT, 2, 0, 1)); // z lane, all ones
    exec(&mut v, sp2(RGET, 0b0001, 7, 0));
    assert_eq!(v.vf[7][3], 0x3FFF_FFFF);
    exec(&mut v, sp2(RXOR, 3, 0, 1)); // w lane 0xF0
    assert_eq!(v.r, 0x7F_FF0F);
    exec(&mut v, sp2(RXOR, 2, 0, 1)); // x with all ones (23 bits)
    assert_eq!(v.r, 0x7F_FF0F ^ 0x7F_FFFF);
    // RXOR with a lane > 23 bits only uses the low 23 bits
    v.r = 0;
    v.vf[2] = [0x8000_0001, 0, 0, 0];
    exec(&mut v, sp2(RXOR, 0, 0, 2));
    assert_eq!(v.r, 1);
}

#[test]
fn rnext_matches_bitwise_model_and_stays_a_float_in_1_2() {
    let mut v = Vu::new(VuKind::Vu1);
    let mut model = 0x12_3456u32;
    v.vf[1] = [model, 0, 0, 0];
    exec(&mut v, sp2(RINIT, 0, 0, 1));
    assert_eq!(v.r, model);
    for step in 0..50 {
        model = rnext_bits(model);
        exec(&mut v, sp2(RNEXT, 0b1111, 5, 0));
        assert_eq!(v.r, model, "step {step}");
        assert_eq!(v.vf[5], [0x3F80_0000 | model; 4]);
        let x = f32::from_bits(v.vf[5][2]);
        assert!((1.0..2.0).contains(&x));
    }
    // RGET does not advance
    let r = v.r;
    exec(&mut v, sp2(RGET, 0b1111, 5, 0));
    assert_eq!(v.r, r);
    // first steps by hand: only bit 22 set -> bit0 = 1, then 2 bits...
    v.r = 1 << 22;
    exec(&mut v, sp2(RNEXT, 0b1111, 5, 0));
    assert_eq!(v.r, 1);
    v.r = 1 << 4;
    exec(&mut v, sp2(RNEXT, 0b1111, 5, 0));
    assert_eq!(v.r, 1 << 5 | 1);
}

// ---------------------------------------------------------------- flags

fn vi1_after(v: &mut Vu, w: u32) -> u16 {
    v.vi[1] = 0xFFFF;
    exec(v, w);
    v.vi[1]
}

#[test]
fn clip_flag_ops() {
    let mut v = Vu::new(VuKind::Vu1);
    v.clip = 0x12_3456;
    assert_eq!(vi1_after(&mut v, flag24(0x10, 0x12_3456)), 1); // FCEQ
    assert_eq!(vi1_after(&mut v, flag24(0x10, 0x12_3457)), 0);
    v.clip = 0xF0_F0F0;
    assert_eq!(vi1_after(&mut v, flag24(0x12, 0x0F_0F0F)), 0); // FCAND
    assert_eq!(vi1_after(&mut v, flag24(0x12, 0x00_0010)), 1);
    v.clip = 0xFF_FF00;
    assert_eq!(vi1_after(&mut v, flag24(0x13, 0x00_00FF)), 1); // FCOR
    assert_eq!(vi1_after(&mut v, flag24(0x13, 0x00_00FE)), 0);
    assert_eq!(vi1_after(&mut v, flag24(0x13, 0xFF_FFFF)), 1);
    // the write goes to vi1 whatever the (unused) it field holds
    v.vi[2] = 0x55;
    exec(&mut v, flag24(0x10, 0x1F_0000) | 2 << 16); // FCEQ, bits 20..16 are imm
    assert_eq!(v.vi[2], 0x55);
    v.clip = 0x1F_0000;
    assert_eq!(vi1_after(&mut v, flag24(0x10, 0x1F_0000)), 1);
    // FCSET / FCGET
    exec(&mut v, flag24(0x11, 0xAB_CDEF));
    assert_eq!(v.clip, 0xAB_CDEF);
    exec(&mut v, flagm(0x1C, 3, 0));
    assert_eq!(v.vi[3], 0xDEF);
    exec(&mut v, flagm(0x1C, 0, 0)); // vi0 dropped
    assert_eq!(v.vi(0), 0);
}

#[test]
fn status_flag_ops() {
    let mut v = Vu::new(VuKind::Vu1);
    v.status = 0x825;
    exec(&mut v, flag12(0x14, 4, 0x825)); // FSEQ, imm bit 21 = 0x800
    assert_eq!(v.vi[4], 1);
    exec(&mut v, flag12(0x14, 4, 0x025));
    assert_eq!(v.vi[4], 0);
    // raw: bit 21 set, low bits 0x025 -> imm12 = 0x825
    exec(&mut v, 0x14 << 25 | 1 << 21 | 5 << 16 | 0x025);
    assert_eq!(v.vi[5], 1);
    v.status = 0xFFF;
    exec(&mut v, flag12(0x16, 4, 0x800)); // FSAND
    assert_eq!(v.vi[4], 0x800);
    exec(&mut v, flag12(0x16, 4, 0x0F0));
    assert_eq!(v.vi[4], 0x0F0);
    v.status = 0x021;
    exec(&mut v, flag12(0x17, 4, 0x800)); // FSOR
    assert_eq!(v.vi[4], 0x821);
    // FSSET only touches bits 6..11
    v.status = 0;
    exec(&mut v, flag12(0x15, 0, 0xFFF));
    assert_eq!(v.status, 0xFC0);
    v.status = 0xFFF;
    exec(&mut v, flag12(0x15, 0, 0));
    assert_eq!(v.status, 0x03F);
    v.status = 0x03F;
    exec(&mut v, flag12(0x15, 0, 0x800 | 0x0C0));
    assert_eq!(v.status, 0x8FF & 0xFFF);
}

#[test]
fn mac_flag_ops() {
    let mut v = Vu::new(VuKind::Vu1);
    v.mac = 0x1234;
    v.vi[2] = 0x1234;
    exec(&mut v, flagm(0x18, 3, 2)); // FMEQ
    assert_eq!(v.vi[3], 1);
    v.vi[2] = 0x1235;
    exec(&mut v, flagm(0x18, 3, 2));
    assert_eq!(v.vi[3], 0);
    v.mac = 0xF0F0;
    v.vi[2] = 0x0FF0;
    exec(&mut v, flagm(0x1A, 3, 2)); // FMAND
    assert_eq!(v.vi[3], 0x00F0);
    exec(&mut v, flagm(0x1B, 3, 2)); // FMOR
    assert_eq!(v.vi[3], 0xFFF0);
    exec(&mut v, flagm(0x1B, 0, 2)); // vi0 dropped
    assert_eq!(v.vi(0), 0);
}

#[test]
fn flags_produced_by_upper_ops() {
    // SUB giving zero in x and y, negative in z and w.
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(1.0), f(2.0), f(3.0), f(4.0)];
    v.vf[2] = [f(1.0), f(2.0), f(9.0), f(9.0)];
    v.vi[4] = 0xFFFF;
    run(
        &mut v,
        &[
            (NOP_L, up(VuArith::Sub, VuSrc::Vec, 3, 1, 2)),
            (flagm(0x1A, 5, 4), NOP_U),
            (flag12(0x16, 6, 0xFFF), NOP_U), // FSAND vi6 = status & 0xFFF
        ],
    );
    // Z lanes x,y = bits 3,2; S lanes z,w = bits 5,4.
    assert_eq!(v.mac, 0b11_1100);
    assert_eq!(v.vi[5], 0x3C);
    // status: Z (bit 0), S (bit 1) and their stickies (6, 7)
    assert_eq!(v.vi[6], 0b11 | 0b11 << 6);

    // all lanes equal -> all four Z bits
    let mut w = Vu::new(VuKind::Vu1);
    w.vf[1] = [f(1.0), f(2.0), f(3.0), f(4.0)];
    w.vf[2] = w.vf[1];
    w.vi[4] = 0x00FF;
    run(
        &mut w,
        &[
            (NOP_L, up(VuArith::Sub, VuSrc::Vec, 3, 1, 2)),
            (flagm(0x1A, 5, 4), NOP_U),
        ],
    );
    assert_eq!(w.vi[5], 0x0F);
    assert_eq!(w.vf[3], [0; 4]);
}

#[test]
fn clip_then_fcand() {
    // |w| = 2: x = 3 -> +x (bit 0); y = -3 -> -y (bit 3); z = 2 inside.
    for (imm, exp) in [(0x08, 1), (0x01, 1), (0x30, 0), (0x02, 0), (0x09, 1)] {
        let mut v = Vu::new(VuKind::Vu1);
        v.vf[1] = [f(3.0), f(-3.0), f(2.0), 0];
        v.vf[2] = [0, 0, 0, f(2.0)];
        let clip = encode_upper(&Upper::Clip { fs: 1, ft: 2 });
        // FCAND sees the CLIP result 4 pairs later (D93): 3 NOP pairs between.
        run(
            &mut v,
            &[
                (NOP_L, clip),
                (NOP_L, NOP_U),
                (NOP_L, NOP_U),
                (NOP_L, NOP_U),
                (flag24(0x12, imm), NOP_U), // FCAND vi1
            ],
        );
        assert_eq!(v.clip, 9);
        assert_eq!(v.vi[1], exp, "imm {imm:#x}");
    }
}

// -------------------------------------------------------- XTOP / XITOP

#[test]
fn xtop_xitop() {
    let mut v = Vu::new(VuKind::Vu1);
    v.top = 0x7FF;
    v.itop = 0x555;
    exec(&mut v, sp2(0x68, 0, 3, 0));
    assert_eq!(v.vi[3], 0x3FF);
    exec(&mut v, sp2(0x69, 0, 4, 0));
    assert_eq!(v.vi[4], 0x155);
    v.top = 0x123;
    exec(&mut v, sp2(0x68, 0, 5, 0));
    assert_eq!(v.vi[5], 0x123);
    exec(&mut v, sp2(0x68, 0, 0, 0)); // vi0 dropped
    assert_eq!(v.vi(0), 0);
}

// -------------------------------------------------------- microprograms

#[test]
fn program_sum_of_vectors_in_a_loop() {
    for n in [1usize, 2, 7, 20] {
        let mut r = Rng(0xC0FF_EE00 + n as u64);
        let mut v = Vu::new(VuKind::Vu1);
        let mut sum = [0f32; 4];
        for k in 0..n {
            for l in 0..4 {
                let x = (r.next() % 2001) as i32 - 1000;
                sum[l] += x as f32;
                v.data_write(((0x10 + k) * 16 + 4 * l) as u32, 4, f(x as f32) as u128);
            }
        }
        let lqi = sp2(0x34, 15, 2, 1); // lqi.xyzw vf2, (vi1++)
        let sq = 1 << 25 | 15 << 21 | 1 << 11 | 0x3F0; // sq.xyzw vf1, 0x3F0(vi0)
        run(
            &mut v,
            &[
                (iaddiu(1, 0, 0x10), NOP_U),                              // 0
                (iaddiu(2, 0, n as u32), NOP_U),                          // 1
                (lqi, NOP_U),                                             // 2: loop
                (iaddi(2, 2, -1), up(VuArith::Add, VuSrc::Vec, 1, 1, 2)), // 3
                (br(0x29, 0, 2, -3), NOP_U),                              // 4: ibne vi2, vi0, loop
                (NOP_L, NOP_U),                                           // 5: delay slot
                (sq, NOP_U),                                              // 6
            ],
        );
        for l in 0..4 {
            let got = f32::from_bits(v.data_read(0x3F00 + 4 * l as u32, 4) as u32);
            assert_eq!(got, sum[l], "n {n} lane {l}");
        }
        assert_eq!((v.vi[1], v.vi[2]), (0x10 + n as u16, 0));
    }
}

#[test]
fn program_normalize_vector() {
    let mut r = Rng(0xDEAD_BEEF_0BAD_F00D);
    let tol = 12.0 * 2f64.powi(-23);
    for _ in 0..200 {
        let mut v = Vu::new(VuKind::Vu1);
        let x: [f32; 3] = std::array::from_fn(|_| {
            let m = rand_pos(&mut r);
            if r.next() & 1 == 0 {
                -m
            } else {
                m
            }
        });
        v.vf[1] = [f(x[0]), f(x[1]), f(x[2]), 0];
        let sq = 1 << 25 | 15 << 21 | 3 << 11 | 0x3F0; // sq vf3
        run(
            &mut v,
            &[
                (sp2(ERLENG, 0, 0, 1), NOP_U),
                (sp2(MFP, 15, 2, 0), NOP_U),
                (NOP_L, up(VuArith::Mul, VuSrc::Vec, 3, 1, 2)),
                (sq, NOP_U),
            ],
        );
        let d = x.map(|a| a as f64);
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        for l in 0..3 {
            let got = f32::from_bits(v.data_read(0x3F00 + 4 * l as u32, 4) as u32) as f64;
            let exp = d[l] / len;
            assert!(
                ((got - exp) / exp).abs() <= tol,
                "{x:?} lane {l}: {got} vs {exp}"
            );
        }
    }
}

#[test]
fn program_bal_jr_subroutine_called_twice() {
    let mut v = Vu::new(VuKind::Vu1);
    v.put_pair(0, iaddiu(1, 0, 2), NOP_U); // 0
    v.put_pair(8, br(0x21, 15, 0, 6), NOP_U); // 1: bal vi15 -> pair 8
    v.put_pair(16, iaddi(3, 3, 1), NOP_U); // 2: delay slot
    v.put_pair(24, iaddi(1, 1, -1), NOP_U); // 3: return point
    v.put_pair(32, br(0x29, 0, 1, -4), NOP_U); // 4: ibne vi1, vi0 -> pair 1
    v.put_pair(40, iaddi(5, 5, 1), NOP_U); // 5: delay slot
    v.put_pair(48, NOP_L, NOP_U | BIT_E); // 6
    v.put_pair(56, NOP_L, NOP_U); // 7: E delay slot
    v.put_pair(64, iaddi(4, 4, 10), NOP_U); // 8: sub
    v.put_pair(72, 0x24 << 25 | 15 << 11, NOP_U); // 9: jr vi15
    v.put_pair(80, iaddi(6, 6, 1), NOP_U); // 10: delay slot
    v.start(0);
    let mut steps = 0;
    loop {
        steps += 1;
        match v.step() {
            Ok(true) => assert!(steps < 100),
            Ok(false) => break,
            Err(s) => panic!("{s:?}"),
        }
    }
    // per iteration: pairs 1,2,8,9,10,3,4,5 (= 8); plus 0, 6, 7.
    assert_eq!(steps, 2 * 8 + 3);
    assert_eq!(v.vi[15], 3);
    assert_eq!(
        (v.vi[1], v.vi[3], v.vi[4], v.vi[5], v.vi[6]),
        (0, 2, 20, 2, 2)
    );
}
