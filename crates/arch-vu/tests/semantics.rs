// SPDX-License-Identifier: GPL-3.0-or-later
//! Semantics of the VU upper operations: random differential test against
//! the EE macro-mode oracle (arch-mips), plus independent known values (exact
//! float bit patterns, hand computed) and small microprograms.

use pc_port_arch_mips::{
    vf_hi, vf_lo, MipsArch, NPC, PC, VACC_HI, VACC_LO, VU0_CLIP, VU0_I, VU0_MAC, VU0_Q, VU0_STATUS,
};
use pc_port_arch_vu::isa::{
    self, arith, arith_forms, encode_upper, UnOp, Upper, VuArith, VuSrc, BIT_D, BIT_E, BIT_M,
    BIT_T, DEST_XYZ, LOWER_NOP,
};
use pc_port_arch_vu::{Stop, Vu, VuKind};
use pc_port_core::{Arch, CodeImage, Segment, StepResult};
use pc_port_ir::ps2vu::{from_halves, to_halves};
use pc_port_ir::GuestState;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn u32(&mut self) -> u32 {
        (self.next() >> 32) as u32
    }
    /// A float/int pattern: mostly interesting values, else random bits.
    fn val(&mut self) -> u32 {
        const SPECIAL: [u32; 20] = [
            0,
            0x8000_0000,
            0x3F80_0000,
            0xBF80_0000,
            0x7FFF_FFFF,
            0xFFFF_FFFF,
            0x0000_0001,
            0x0080_0000,
            0x807F_FFFF,
            0x7F80_0000,
            0x4000_0000,
            0xC000_0000,
            0x3F00_0000,
            0x4B00_0000,
            0x0000_0010,
            0x0000_8000,
            0xFFFF_FFF0,
            0x7F7F_FFFF,
            0x3FC0_0000,
            0xBFC0_0000,
        ];
        match self.u32() % 8 {
            0..=3 => SPECIAL[(self.u32() % 20) as usize],
            4 | 5 => {
                // Moderate exponent so sums/products are non-trivial.
                let e = 110 + self.u32() % 40;
                (self.u32() & 0x8000_0000) | e << 23 | (self.u32() & 0x7F_FFFF)
            }
            _ => self.u32(),
        }
    }
    /// A register number: often 0 or a small aliasing set, else any.
    fn reg(&mut self) -> u8 {
        match self.u32() % 4 {
            0 => 0,
            1 => 1 + (self.u32() % 3) as u8,
            _ => (self.u32() % 32) as u8,
        }
    }
    fn vec4(&mut self) -> [u32; 4] {
        [self.val(), self.val(), self.val(), self.val()]
    }
}

const BASE: u64 = 0x1000;

/// Runs EE macro instruction `word` on a fresh state set by `setup`.
fn ee_run(word: u32, s: &Snapshot) -> GuestState {
    let arch = MipsArch::new();
    let img = CodeImage {
        arch: "mips-r5900".into(),
        format: "test".into(),
        entry: BASE,
        segments: vec![Segment {
            name: "code".into(),
            addr: BASE,
            bytes: word.to_le_bytes().to_vec(),
            executable: true,
        }],
        symbols: vec![],
        strings: vec![],
    };
    let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
    st.regs[PC.0 as usize] = BASE;
    st.regs[NPC.0 as usize] = BASE + 4;
    for i in 1..32u8 {
        let (lo, hi) = to_halves(s.vf[i as usize]);
        st.regs[vf_lo(i).0 as usize] = lo;
        st.regs[vf_hi(i).0 as usize] = hi;
    }
    let (lo, hi) = to_halves(s.acc);
    st.regs[VACC_LO.0 as usize] = lo;
    st.regs[VACC_HI.0 as usize] = hi;
    st.regs[VU0_I.0 as usize] = s.i as u64;
    st.regs[VU0_Q.0 as usize] = s.q as u64;
    st.regs[VU0_STATUS.0 as usize] = s.status as u64;
    st.regs[VU0_MAC.0 as usize] = s.mac as u64;
    st.regs[VU0_CLIP.0 as usize] = s.clip as u64;
    assert_eq!(arch.step(&img, &mut st), StepResult::Continue, "{word:#x}");
    st
}

#[derive(Clone)]
struct Snapshot {
    vf: [[u32; 4]; 32],
    acc: [u32; 4],
    i: u32,
    q: u32,
    status: u32,
    mac: u32,
    clip: u32,
}

fn random_snapshot(rng: &mut Rng) -> Snapshot {
    let mut vf = [[0; 4]; 32];
    for v in vf.iter_mut().skip(1) {
        *v = rng.vec4();
    }
    Snapshot {
        vf,
        acc: rng.vec4(),
        i: rng.val(),
        q: rng.val(),
        status: rng.u32() & 0xFFF,
        mac: rng.u32() & 0xFFFF,
        clip: rng.u32() & 0xFF_FFFF,
    }
}

fn vu_from(s: &Snapshot) -> Vu {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf = s.vf;
    v.acc = s.acc;
    v.i = s.i;
    v.q = s.q;
    v.status = s.status;
    v.mac = s.mac;
    v.clip = s.clip;
    v
}

/// One upper op: VU pair vs EE macro word, all visible state compared.
fn diff_one(u: &Upper, rng: &mut Rng, label: &str) {
    let s = random_snapshot(rng);
    let word = encode_upper(u);
    let flags = rng.u32() & (BIT_M | BIT_D | BIT_T); // ignored flag bits
    let mut v = vu_from(&s);
    v.put_pair(0, LOWER_NOP, word | flags);
    v.start(0);
    assert_eq!(v.step(), Ok(true), "{label} {word:#x}");
    let ee = ee_run(0x4A00_0000 | word, &s);
    let ctx = format!("{label} {u:?} word {word:#010x}");
    for i in 1..32u8 {
        let e = from_halves(ee.reg(vf_lo(i)), ee.reg(vf_hi(i)));
        assert_eq!(v.vf[i as usize], e, "vf{i}: {ctx}");
    }
    assert_eq!(v.vf(0), [0, 0, 0, 0x3F80_0000], "vf0 {ctx}");
    assert_eq!(
        v.acc,
        from_halves(ee.reg(VACC_LO), ee.reg(VACC_HI)),
        "acc: {ctx}"
    );
    assert_eq!(v.mac as u64, ee.reg(VU0_MAC), "mac: {ctx}");
    assert_eq!(v.status as u64, ee.reg(VU0_STATUS), "status: {ctx}");
    assert_eq!(v.clip as u64, ee.reg(VU0_CLIP), "clip: {ctx}");
    assert_eq!(v.i as u64, ee.reg(VU0_I), "i: {ctx}");
    assert_eq!(v.q as u64, ee.reg(VU0_Q), "q: {ctx}");
}

const TRIALS: usize = 300;

#[test]
fn differential_arith_forms_vs_ee() {
    let mut rng = Rng(0xD1FF_0001);
    let mut n = 0;
    for (op, src, acc) in arith_forms() {
        for _ in 0..TRIALS {
            let dest = if op == VuArith::Op {
                DEST_XYZ
            } else {
                (rng.u32() & 15) as u8
            };
            let u = arith(op, src, acc, dest, rng.reg(), rng.reg(), rng.reg());
            diff_one(&u, &mut rng, "arith");
            n += 1;
        }
    }
    assert_eq!(n, 84 * TRIALS);
}

#[test]
fn differential_unary_vs_ee() {
    let mut rng = Rng(0xD1FF_0002);
    let mut ops = vec![UnOp::Abs];
    ops.extend((0..4).map(UnOp::Itof));
    ops.extend((0..4).map(UnOp::Ftoi));
    for op in ops {
        for _ in 0..TRIALS {
            let u = Upper::Un {
                op,
                dest: (rng.u32() & 15) as u8,
                ft: rng.reg(),
                fs: rng.reg(),
            };
            diff_one(&u, &mut rng, "unary");
        }
    }
}

#[test]
fn differential_clip_and_nop_vs_ee() {
    let mut rng = Rng(0xD1FF_0003);
    for _ in 0..TRIALS * 2 {
        let u = Upper::Clip {
            fs: rng.reg(),
            ft: rng.reg(),
        };
        diff_one(&u, &mut rng, "clip");
    }
    for _ in 0..20 {
        diff_one(&Upper::Nop, &mut rng, "nop");
    }
}

// ---------------------------------------------------------------------------
// Independent known values (hand computed).

const XYZW: u8 = 0b1111;

fn f(x: f32) -> u32 {
    x.to_bits()
}
fn fv(a: f32, b: f32, c: f32, d: f32) -> [u32; 4] {
    [f(a), f(b), f(c), f(d)]
}

/// Runs one upper word on a prepared Vu.
fn run_upper(v: &mut Vu, u: Upper) {
    v.put_pair(0, LOWER_NOP, encode_upper(&u));
    v.start(0);
    assert_eq!(v.step(), Ok(true));
}

fn un(op: UnOp, dest: u8, ft: u8, fs: u8) -> Upper {
    Upper::Un { op, dest, ft, fs }
}

#[test]
fn cross_product_opmula_opmsub() {
    // a = (1,2,3), b = (4,5,6); a x b = (2*6-3*5, 3*4-1*6, 1*5-2*4) = (-3, 6, -3).
    // OPMULA acc = (a.y*b.z, a.z*b.x, a.x*b.y) = (12, 12, 5);
    // OPMSUB d = acc - (b.y*a.z, b.z*a.x, b.x*a.y) = (12-15, 12-6, 5-8).
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, 2.0, 3.0, 9.0);
    v.vf[2] = fv(4.0, 5.0, 6.0, 9.0);
    v.vf[3] = fv(0.0, 0.0, 0.0, 7.0);
    v.put_pair(
        0,
        LOWER_NOP,
        encode_upper(&arith(VuArith::Op, VuSrc::Vec, true, DEST_XYZ, 0, 1, 2)),
    );
    v.put_pair(
        8,
        LOWER_NOP,
        encode_upper(&arith(VuArith::Op, VuSrc::Vec, false, DEST_XYZ, 3, 2, 1)),
    );
    v.start(0);
    v.run(2);
    assert_eq!(v.acc[..3], [f(12.0), f(12.0), f(5.0)]);
    assert_eq!(v.vf[3], fv(-3.0, 6.0, -3.0, 7.0));
}

#[test]
fn max_min_with_i() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, -5.0, 3.0, -0.5);
    v.i = f(2.0);
    run_upper(&mut v, arith(VuArith::Max, VuSrc::I, false, XYZW, 2, 1, 0));
    assert_eq!(v.vf[2], fv(2.0, 2.0, 3.0, 2.0));
    v.i = f(0.5);
    v.put_pair(
        0,
        LOWER_NOP,
        encode_upper(&arith(VuArith::Min, VuSrc::I, false, XYZW, 3, 1, 0)),
    );
    v.start(0);
    v.step().unwrap();
    assert_eq!(v.vf[3], fv(0.5, -5.0, 0.5, -0.5));
}

#[test]
fn mul_q_with_mask_keeps_old_lanes() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(2.0, 4.0, -6.0, 8.0);
    v.vf[2] = fv(9.0, 9.0, 9.0, 9.0);
    v.q = f(0.5);
    // dest = x|z (0b1010): (2*.5, keep, -6*.5, keep)
    run_upper(
        &mut v,
        arith(VuArith::Mul, VuSrc::Q, false, 0b1010, 2, 1, 0),
    );
    assert_eq!(v.vf[2], fv(1.0, 9.0, -3.0, 9.0));
}

#[test]
fn add_broadcast_w_lane() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, 2.0, 3.0, 4.0);
    v.vf[2] = fv(10.0, 20.0, 30.0, 40.0);
    v.vf[3] = fv(0.0, 0.0, 0.0, 7.0);
    // ADDw.xyz vf3, vf1, vf2w = (1+40, 2+40, 3+40), w untouched.
    run_upper(
        &mut v,
        arith(VuArith::Add, VuSrc::Bc(3), false, DEST_XYZ, 3, 1, 2),
    );
    assert_eq!(v.vf[3], fv(41.0, 42.0, 43.0, 7.0));
}

#[test]
fn int_float_conversions() {
    let mut v = Vu::new(VuKind::Vu1);
    // ITOF4 of 0x10 = 16 / 16 = 1.0; ITOF0 of 3; ITOF12 of 0x1000; ITOF15 of 0x8000.
    v.vf[1] = [0x10, 3, 0x1000, 0x8000];
    run_upper(&mut v, un(UnOp::Itof(1), XYZW, 2, 1));
    assert_eq!(v.vf[2], [f(1.0), f(3.0 / 16.0), f(256.0), f(2048.0)]);
    run_upper(&mut v, un(UnOp::Itof(0), XYZW, 2, 1));
    assert_eq!(v.vf[2], [f(16.0), f(3.0), f(4096.0), f(32768.0)]);
    run_upper(&mut v, un(UnOp::Itof(2), XYZW, 2, 1));
    assert_eq!(v.vf[2][2], f(1.0));
    run_upper(&mut v, un(UnOp::Itof(3), XYZW, 2, 1));
    assert_eq!(v.vf[2][3], f(1.0));
    // Negative integer: -16 >> 4 = -1.0.
    v.vf[1] = [(-16i32) as u32, 0, 0, 0];
    run_upper(&mut v, un(UnOp::Itof(1), XYZW, 2, 1));
    assert_eq!(v.vf[2][0], f(-1.0));

    // FTOI0 truncates toward zero: -1.5 -> -1, 1.5 -> 1, 0.99 -> 0.
    v.vf[1] = fv(-1.5, 1.5, 0.99, -0.99);
    run_upper(&mut v, un(UnOp::Ftoi(0), XYZW, 3, 1));
    assert_eq!(v.vf[3], [0xFFFF_FFFF, 1, 0, 0]);
    // FTOI4 of 1.5 = 24; FTOI12 of 1.0 = 4096; FTOI15 of 0.5 = 16384.
    v.vf[1] = fv(1.5, 1.0, 0.5, -1.0);
    run_upper(&mut v, un(UnOp::Ftoi(1), XYZW, 3, 1));
    assert_eq!(v.vf[3], [24, 16, 8, (-16i32) as u32]);
    run_upper(&mut v, un(UnOp::Ftoi(2), XYZW, 3, 1));
    assert_eq!(v.vf[3][1], 4096);
    run_upper(&mut v, un(UnOp::Ftoi(3), XYZW, 3, 1));
    assert_eq!(v.vf[3][2], 16384);
}

#[test]
fn ftoi_saturates() {
    let mut v = Vu::new(VuKind::Vu1);
    // 0x7FFFFFFF is the largest float (exponent 255 is normal): saturates.
    // 0xFFFFFFFF is the most negative one: saturates to i32::MIN.
    v.vf[1] = [0x7FFF_FFFF, 0xFFFF_FFFF, f(3.0e9), f(-3.0e9)];
    run_upper(&mut v, un(UnOp::Ftoi(0), XYZW, 2, 1));
    assert_eq!(
        v.vf[2],
        [0x7FFF_FFFF, 0x8000_0000, 0x7FFF_FFFF, 0x8000_0000]
    );
    run_upper(&mut v, un(UnOp::Ftoi(3), XYZW, 2, 1));
    assert_eq!(
        v.vf[2],
        [0x7FFF_FFFF, 0x8000_0000, 0x7FFF_FFFF, 0x8000_0000]
    );
}

#[test]
fn abs_clears_sign() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(-2.0), f(2.0), 0x8000_0000, 0xFFFF_FFFF];
    v.vf[2] = [1, 1, 1, 1];
    run_upper(&mut v, un(UnOp::Abs, 0b1110, 2, 1));
    assert_eq!(v.vf[2], [f(2.0), f(2.0), 0, 1]);
}

#[test]
fn clip_bits_and_history_shift() {
    let mut v = Vu::new(VuKind::Vu1);
    // fs = (2, -2, 0.5), |w| = 1: +x (bit 0) and -y (bit 3) = 0b1001.
    v.vf[1] = fv(2.0, -2.0, 0.5, 0.0);
    v.vf[2] = fv(0.0, 0.0, 0.0, 1.0);
    run_upper(&mut v, Upper::Clip { fs: 1, ft: 2 });
    assert_eq!(v.clip, 0b1001);
    // fs = (0.5, 0.5, 2): +z (bit 4) = 0x10; the previous judgement moves up 6.
    v.vf[1] = fv(0.5, 0.5, 2.0, 0.0);
    v.put_pair(0, LOWER_NOP, encode_upper(&Upper::Clip { fs: 1, ft: 2 }));
    v.start(0);
    v.step().unwrap();
    assert_eq!(v.clip, 0b1001 << 6 | 0x10);
    assert_eq!(v.clip, 0x250);
    // Nothing outside the box: all new bits zero, history shifts again.
    v.vf[1] = fv(0.5, 0.5, 0.5, 0.0);
    v.put_pair(0, LOWER_NOP, encode_upper(&Upper::Clip { fs: 1, ft: 2 }));
    v.start(0);
    v.step().unwrap();
    assert_eq!(v.clip, 0x250 << 6);
    // The sign of ft.w is ignored (|w|), and -z is bit 5.
    v.clip = 0;
    v.vf[1] = fv(0.0, 0.0, -2.0, 0.0);
    v.vf[2] = fv(0.0, 0.0, 0.0, -1.0);
    v.put_pair(0, LOWER_NOP, encode_upper(&Upper::Clip { fs: 1, ft: 2 }));
    v.start(0);
    v.step().unwrap();
    assert_eq!(v.clip, 0x20);
}

#[test]
fn acc_forms_do_not_touch_vf_and_set_flags() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, 2.0, 3.0, 4.0);
    v.vf[2] = fv(0.5, 0.5, 0.5, 0.5);
    run_upper(
        &mut v,
        arith(VuArith::Add, VuSrc::Vec, true, 0b0101, 9, 1, 2),
    );
    assert_eq!(v.acc, [0, f(2.5), 0, f(4.5)]);
    assert_eq!(v.vf[9], [0; 4]);
    // MAX does not change MAC/status.
    v.mac = 0x1234;
    v.status = 0x2A;
    run_upper(
        &mut v,
        arith(VuArith::Max, VuSrc::Vec, false, XYZW, 5, 1, 2),
    );
    assert_eq!((v.mac, v.status), (0x1234, 0x2A));
}

/// Stores `pairs` (upper words, lower NOP) from address 0, followed by a
/// poison pair that must never execute.
fn load(v: &mut Vu, uppers: &[u32]) {
    for (k, &u) in uppers.iter().enumerate() {
        v.put_pair(8 * k as u32, LOWER_NOP, u);
    }
    // Poison: ADD vf31 = vf1 + vf1.
    let poison = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, XYZW, 31, 1, 1));
    v.put_pair(8 * uppers.len() as u32, LOWER_NOP, poison);
}

#[test]
fn microprogram_matrix_times_vector() {
    // Columns c0..c3 in vf1..vf4, vector in vf5 = (2, 3, 4, 1).
    // result = 2*c0 + 3*c1 + 4*c2 + 1*c3:
    //   x = 2*1 + 3*0 + 4*1 + 10 = 16     y = 2*2 + 3*1 + 4*1 + 20 = 31
    //   z = 2*0 + 3*3 + 4*1 + 30 = 43     w = 0 + 0 + 0 + 1 = 1
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, 2.0, 0.0, 0.0);
    v.vf[2] = fv(0.0, 1.0, 3.0, 0.0);
    v.vf[3] = fv(1.0, 1.0, 1.0, 0.0);
    v.vf[4] = fv(10.0, 20.0, 30.0, 1.0);
    v.vf[5] = fv(2.0, 3.0, 4.0, 1.0);
    let e = |op, src, acc, fd, fs, ft| encode_upper(&arith(op, src, acc, XYZW, fd, fs, ft));
    let prog = [
        e(VuArith::Mul, VuSrc::Bc(0), true, 0, 1, 5),
        e(VuArith::Madd, VuSrc::Bc(1), true, 0, 2, 5),
        e(VuArith::Madd, VuSrc::Bc(2), true, 0, 3, 5),
        e(VuArith::Madd, VuSrc::Bc(3), false, 6, 4, 5) | BIT_E,
        isa::encode_upper(&Upper::Nop), // E-bit delay slot
    ];
    load(&mut v, &prog);
    v.start(0);
    assert_eq!(v.run(100), Stop::Ended);
    assert_eq!(v.vf[6], fv(16.0, 31.0, 43.0, 1.0));
    assert_eq!(v.vf[31], [0; 4], "pair after the delay slot executed");
    assert_eq!(v.pc, 40);
    assert!(!v.running);
}

#[test]
fn microprogram_dot_product() {
    // a = (1,2,3), b = (4,5,6): MUL vf3 = (4, 10, 18); then
    // x = 4 + 10 (ADDy.x), x = 14 + 18 (ADDz.x) = 32 = a . b.
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(1.0, 2.0, 3.0, 0.0);
    v.vf[2] = fv(4.0, 5.0, 6.0, 0.0);
    let mul = encode_upper(&arith(VuArith::Mul, VuSrc::Vec, false, XYZW, 3, 1, 2));
    let a1 = encode_upper(&arith(VuArith::Add, VuSrc::Bc(1), false, 0b1000, 4, 3, 3));
    let a2 = encode_upper(&arith(VuArith::Add, VuSrc::Bc(2), false, 0b1000, 4, 4, 3));
    load(
        &mut v,
        &[mul, a1, a2 | BIT_E, isa::encode_upper(&Upper::Nop)],
    );
    v.start(0);
    assert_eq!(v.run(100), Stop::Ended);
    assert_eq!(v.vf[3][..3], [f(4.0), f(10.0), f(18.0)]);
    assert_eq!(v.vf[4], [f(32.0), 0, 0, 0]);
    assert_eq!(v.vf[31], [0; 4]);
}

/// Real-PS2 `vu/upper/clip` "Multi test" (ps2autotests, D93): CLIP results
/// chain at once, but FCGET sees each one only 4 pairs later.
#[test]
fn clip_flag_reaches_fcget_four_pairs_later() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = fv(2.0, 2.0, 2.0, 0.0); // +x +y +z vs |vf0.w| = 1 -> 0x15
    v.vf[2] = fv(-2.0, -2.0, -2.0, 0.0); // -x -y -z -> 0x2A
    let fcget = |it: u32| 0x3800_0000 | it << 16;
    let clip = |fs: u8| encode_upper(&Upper::Clip { fs, ft: 0 });
    let nop = encode_upper(&Upper::Nop);
    let prog = [
        (fcget(1), clip(1)),
        (fcget(2), clip(2)),
        (fcget(3), nop),
        (fcget(4), nop),
        (fcget(5), nop),
        (fcget(6), nop),
        (fcget(7), nop | pc_port_arch_vu::isa::BIT_E),
        (LOWER_NOP, nop),
    ];
    for (k, &(l, u)) in prog.iter().enumerate() {
        v.put_pair(k as u32 * 8, l, u);
    }
    v.start(0);
    assert_eq!(v.run(100), pc_port_arch_vu::Stop::Ended);
    let got: Vec<u16> = (1..=7).map(|n| v.vi[n]).collect();
    assert_eq!(got, [0, 0, 0, 0, 0x15, 0x56A, 0x56A]);
    assert_eq!(v.clip, 0x56A, "the live value chains immediately");
}
