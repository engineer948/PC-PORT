// SPDX-License-Identifier: GPL-3.0-or-later
//! Lower operations, part 1 (D60): decoder cross-check against the EE
//! macro-mode decoder for the shared codes, raw-word decodes, known-value
//! semantics, the pair write order and a load/compute/store microprogram.

use pc_port_arch_mips::isa::{self as ee, Op};
use pc_port_arch_vu::isa::{
    self, arith, decode_lower, encode_upper, Ialu, Lower, Step, VuArith, VuSrc, BIT_E,
};
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;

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

/// Lower word with the 0x40 prefix: special1 funct or special2 code.
fn lw40(code: u32, special2: bool, dest: u32, t: u32, s: u32, d: u32) -> u32 {
    let base = 0x8000_0000 | dest << 21 | t << 16 | s << 11;
    if special2 {
        base | (code >> 2) << 6 | 0x3C | (code & 3)
    } else {
        base | d << 6 | code
    }
}

#[test]
fn shared_codes_match_the_ee_decoder() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut seen = 0;
    for _ in 0..400 {
        let (dest, t, s, d) = (
            rng.next() & 15,
            rng.next() & 31,
            rng.next() & 31,
            rng.next() & 31,
        );
        for (code, sp2) in [
            (0x30, false),
            (0x31, false),
            (0x32, false),
            (0x34, false),
            (0x35, false),
            (0x30, true),
            (0x31, true),
            (0x3C, true),
            (0x3D, true),
        ] {
            let w = lw40(code, sp2, dest, t, s, d);
            if w == isa::LOWER_NOP {
                continue;
            }
            let e = ee::decode(0x4A00_0000 | (w & 0x01FF_FFFF));
            let v = decode_lower(w);
            let ok = match (v, e) {
                (
                    Lower::Ialu { op, id, is, it },
                    Op::VuIalu {
                        op: eop,
                        id: a,
                        is: b,
                        it: c,
                    },
                ) => {
                    let eop = match eop {
                        ee::VuIalu::Add => Ialu::Add,
                        ee::VuIalu::Sub => Ialu::Sub,
                        ee::VuIalu::And => Ialu::And,
                        ee::VuIalu::Or => Ialu::Or,
                    };
                    (op, id, is, it) == (eop, a, b, c)
                }
                (
                    Lower::Iaddi { it, is, imm },
                    Op::VuIaddi {
                        it: a,
                        is: b,
                        imm: c,
                    },
                ) => (it, is, imm) == (a, b, c),
                (
                    Lower::Move { dest, ft, fs },
                    Op::VuUn {
                        op: ee::VuUnary::Move,
                        dest: a,
                        ft: b,
                        fs: c,
                    },
                )
                | (
                    Lower::Mr32 { dest, ft, fs },
                    Op::VuUn {
                        op: ee::VuUnary::Mr32,
                        dest: a,
                        ft: b,
                        fs: c,
                    },
                ) => (dest, ft, fs) == (a, b, c),
                (
                    Lower::Mtir { it, fs, fsf },
                    Op::VuMtir {
                        it: a,
                        fs: b,
                        fsf: c,
                    },
                ) => (it, fs, fsf) == (a, b, c),
                (
                    Lower::Mfir { dest, ft, is },
                    Op::VuMfir {
                        dest: a,
                        ft: b,
                        is: c,
                    },
                ) => (dest, ft, is) == (a, b, c),
                _ => false,
            };
            assert!(ok, "{w:#010x}: vu {v:?} vs ee {e:?}");
            seen += 1;
        }
    }
    assert!(seen > 3000);
}

#[test]
fn raw_words_decode() {
    // LQ.xyzw vf1, 2(vi3): opcode 0 | dest 15 | ft 1 | is 3 | imm 2
    assert_eq!(
        decode_lower(15 << 21 | 1 << 16 | 3 << 11 | 2),
        Lower::Lq {
            dest: 15,
            ft: 1,
            is: 3,
            imm: 2
        }
    );
    // SQ.xy vf4, -1(vi5): opcode 1, fs at 15..11, it at 20..16
    assert_eq!(
        decode_lower(1 << 25 | 12 << 21 | 5 << 16 | 4 << 11 | 0x7FF),
        Lower::Sq {
            dest: 12,
            fs: 4,
            it: 5,
            imm: -1
        }
    );
    // IADDIU vi1, vi2, 0x7FFF: imm bits 14..11 in the dest field
    assert_eq!(
        decode_lower(8 << 25 | 15 << 21 | 1 << 16 | 2 << 11 | 0x7FF),
        Lower::Iaddiu {
            it: 1,
            is: 2,
            imm: 0x7FFF,
            sub: false
        }
    );
    assert_eq!(
        decode_lower(9 << 25 | 1 << 16 | 2 << 11 | 5),
        Lower::Iaddiu {
            it: 1,
            is: 2,
            imm: 5,
            sub: true
        }
    );
    // ILW.y vi1, 3(vi2) / ISW.zw vi1, -4(vi2)
    assert_eq!(
        decode_lower(4 << 25 | 4 << 21 | 1 << 16 | 2 << 11 | 3),
        Lower::Ilw {
            dest: 4,
            it: 1,
            is: 2,
            imm: 3
        }
    );
    assert_eq!(
        decode_lower(5 << 25 | 3 << 21 | 1 << 16 | 2 << 11 | (0x800 - 4)),
        Lower::Isw {
            dest: 3,
            it: 1,
            is: 2,
            imm: -4
        }
    );
    // LQI 0x34, SQI 0x35, LQD 0x36, SQD 0x37, ILWR 0x3E, ISWR 0x3F
    let w = |c| lw40(c, true, 15, 1, 2, 0);
    assert_eq!(
        decode_lower(w(0x34)),
        Lower::Lqx {
            step: Step::PostInc,
            dest: 15,
            ft: 1,
            is: 2
        }
    );
    assert_eq!(
        decode_lower(w(0x35)),
        Lower::Sqx {
            step: Step::PostInc,
            dest: 15,
            fs: 2,
            it: 1
        }
    );
    assert_eq!(
        decode_lower(w(0x36)),
        Lower::Lqx {
            step: Step::PreDec,
            dest: 15,
            ft: 1,
            is: 2
        }
    );
    assert_eq!(
        decode_lower(w(0x37)),
        Lower::Sqx {
            step: Step::PreDec,
            dest: 15,
            fs: 2,
            it: 1
        }
    );
    assert_eq!(
        decode_lower(w(0x3E)),
        Lower::Ilw {
            dest: 15,
            it: 1,
            is: 2,
            imm: 0
        }
    );
    assert_eq!(
        decode_lower(w(0x3F)),
        Lower::Isw {
            dest: 15,
            it: 1,
            is: 2,
            imm: 0
        }
    );
    assert_eq!(decode_lower(isa::LOWER_NOP), Lower::Nop);
    // Not yet implemented: XGKICK (0x6C), ESIN (0x7C), EEXP (0x7E); unused
    // opcode 0x7F.
    for w in [
        lw40(0x6C, true, 0, 0, 1, 0),
        lw40(0x7C, true, 0, 0, 1, 0),
        lw40(0x7E, true, 0, 0, 1, 0),
        0x7F << 25,
    ] {
        assert_eq!(decode_lower(w), Lower::Unimplemented(w));
    }
}

fn run_pairs(v: &mut Vu, pairs: &[(u32, u32)]) -> Stop {
    for (k, &(l, u)) in pairs.iter().enumerate() {
        v.put_pair(8 * k as u32, l, u);
    }
    v.start(0);
    v.run(1000)
}

#[test]
fn integer_alu_and_immediates() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vi[1] = 0xFFFF;
    v.vi[2] = 3;
    let pairs = [
        (lw40(0x30, false, 0, 2, 1, 3), NOP_U), // iadd vi3, vi1, vi2 = 2
        (lw40(0x31, false, 0, 1, 2, 4), NOP_U), // isub vi4, vi2, vi1 = 4
        (lw40(0x34, false, 0, 2, 1, 5), NOP_U), // iand vi5, vi1, vi2 = 3
        (lw40(0x35, false, 0, 2, 0, 6), NOP_U), // ior vi6, vi0, vi2 = 3
        (lw40(0x32, false, 0, 7, 2, 0x10), NOP_U), // iaddi vi7, vi2, -16
        (9 << 25 | 8 << 16 | 2 << 11 | 4, NOP_U), // isubiu vi8, vi2, 4
        (8 << 25 | 15 << 21 | 9 << 16, NOP_U | BIT_E), // iaddiu vi9, vi0, 0x7800
        (lw40(0x30, false, 0, 2, 1, 0), NOP_U), // iadd vi0, ... dropped
    ];
    assert_eq!(run_pairs(&mut v, &pairs), Stop::Ended);
    assert_eq!(&v.vi[3..10], &[2, 4, 3, 3, 0xFFF3, 0xFFFF, 0x7800]);
    assert_eq!(v.vi(0), 0);
}

#[test]
fn loads_stores_with_masks_and_address_updates() {
    let mut v = Vu::new(VuKind::Vu1);
    for (k, x) in [1.0f32, 2.0, 3.0, 4.0].iter().enumerate() {
        v.data_write(0x30 + 4 * k as u32, 4, f(*x) as u128);
    }
    v.vi[1] = 2;
    v.vf[2] = [f(9.0); 4];
    v.vf[5] = [f(5.0), f(6.0), f(7.0), f(8.0)];
    let lqi = |dest, ft, is| lw40(0x34, true, dest, ft, is, 0);
    let pairs = [
        (15 << 21 | 1 << 16 | 1 << 11 | 1, NOP_U), // lq.xyzw vf1, 1(vi1)  → qword 3
        (10 << 21 | 2 << 16 | 1 << 11 | 1, NOP_U), // lq.xz vf2, 1(vi1)
        (lqi(15, 3, 1), NOP_U),                    // lqi vf3, (vi1++) → qword 2 (zeros), vi1 = 3
        (lqi(1, 4, 1), NOP_U),                     // lqi.w vf4, (vi1++) → qword 3 w, vi1 = 4
        (1 << 25 | 6 << 21 | 1 << 16 | 5 << 11 | 0x7FF, NOP_U), // sq.yz vf5, -1(vi1) → qword 3
        (lw40(0x37, true, 8, 1, 5, 0), NOP_U),     // sqd.x vf5, (--vi1) → qword 3, vi1 = 3
        (4 << 25 | 4 << 21 | 6 << 16, NOP_U | BIT_E), // ilw.y vi6, 0(vi0) → qword 0 y
        (5 << 25 | 1 << 21 | 1 << 16 | 0x10, NOP_U), // isw.w vi1, 16(vi0)
    ];
    v.data_write(4, 4, 0xABCD_1234);
    assert_eq!(run_pairs(&mut v, &pairs), Stop::Ended);
    assert_eq!(v.vf[1], [f(1.0), f(2.0), f(3.0), f(4.0)]);
    assert_eq!(v.vf[2], [f(1.0), f(9.0), f(3.0), f(9.0)]);
    assert_eq!(v.vf[3], [0; 4]);
    assert_eq!(v.vf[4], [0, 0, 0, f(4.0)]);
    let q3: Vec<u32> = (0..4)
        .map(|k| v.data_read(0x30 + 4 * k, 4) as u32)
        .collect();
    assert_eq!(q3, [f(5.0), f(6.0), f(7.0), f(4.0)]);
    assert_eq!(v.vi[1], 3);
    assert_eq!(v.vi[6], 0x1234);
    assert_eq!(v.data_read(0x10 * 16 + 12, 4), 3);
    assert_eq!(v.data_read(0x10 * 16, 12), 0);
}

#[test]
fn addresses_wrap_in_data_memory() {
    let mut v = Vu::new(VuKind::Vu0);
    v.vf[1] = [1, 2, 3, 4];
    v.vi[1] = 0xFFFF; // qword 0xFFFF → byte 0xFFFF0 & 0xFFF = 0xFF0
    let sq = 1 << 25 | 15 << 21 | 1 << 16 | 1 << 11;
    assert_eq!(
        run_pairs(&mut v, &[(sq, NOP_U | BIT_E), (isa::LOWER_NOP, NOP_U)]),
        Stop::Ended
    );
    assert_eq!(v.data_read(0xFF0, 16), 1 | 2 << 32 | 3 << 64 | 4 << 96);
}

#[test]
fn moves_and_transfers() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [1, 2, 3, 0x8000_0005];
    v.vi[2] = 0xFFFE;
    let pairs = [
        (lw40(0x30, true, 6, 3, 1, 0), NOP_U),      // move.yz vf3, vf1
        (lw40(0x31, true, 15, 4, 1, 0), NOP_U),     // mr32 vf4, vf1
        (lw40(0x3C, true, 0b0011, 5, 1, 0), NOP_U), // mtir vi5, vf1w (fsf = 3)
        (lw40(0x3D, true, 0b1001, 6, 2, 0), NOP_U | BIT_E), // mfir.xw vf6, vi2
        (isa::LOWER_NOP, NOP_U),
    ];
    assert_eq!(run_pairs(&mut v, &pairs), Stop::Ended);
    assert_eq!(v.vf[3], [0, 2, 3, 0]);
    assert_eq!(v.vf[4], [2, 3, 0x8000_0005, 1]);
    assert_eq!(v.vi[5], 5);
    assert_eq!(v.vf[6], [0xFFFF_FFFE, 0, 0, 0xFFFF_FFFE]);
}

/// Both halves read the pre-pair state; the upper result wins on the same
/// register (D59/D60).
#[test]
fn pair_order_lower_reads_old_upper_wins() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(1.0); 4];
    v.vf[2] = [f(2.0); 4];
    // upper: add vf1, vf1, vf2 (= 3.0); lower: move vf3, vf1 (old 1.0)
    let add = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, 15, 1, 1, 2));
    // second pair: upper add vf4 = vf2 + vf2; lower lq vf4 from memory: upper wins
    let add4 = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, 15, 4, 2, 2));
    v.data_write(0, 16, 0x1111_1111_2222_2222_3333_3333_4444_4444);
    let pairs = [
        (lw40(0x30, true, 15, 3, 1, 0), add),
        (15 << 21 | 4 << 16, add4 | BIT_E),
        (isa::LOWER_NOP, NOP_U),
    ];
    assert_eq!(run_pairs(&mut v, &pairs), Stop::Ended);
    assert_eq!(v.vf[1], [f(3.0); 4]);
    assert_eq!(v.vf[3], [f(1.0); 4]);
    assert_eq!(v.vf[4], [f(4.0); 4]);
}

/// A typical microprogram: load two vectors with LQI, add them, store the
/// sum with SQI, loop-free; checked against plain f32 arithmetic.
#[test]
fn microprogram_load_add_store() {
    let mut v = Vu::new(VuKind::Vu1);
    let a = [1.5f32, -2.0, 0.25, 8.0];
    let b = [0.5f32, 4.0, 0.75, -1.0];
    for k in 0..4 {
        v.data_write(4 * k, 4, f(a[k as usize]) as u128);
        v.data_write(16 + 4 * k, 4, f(b[k as usize]) as u128);
    }
    let lqi = |ft, is| lw40(0x34, true, 15, ft, is, 0);
    let sqi = |fs, it| lw40(0x35, true, 15, it, fs, 0);
    let add = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, 15, 3, 1, 2));
    let pairs = [
        (lqi(1, 1), NOP_U),         // vf1 = q0, vi1 = 1
        (lqi(2, 1), NOP_U),         // vf2 = q1, vi1 = 2
        (isa::LOWER_NOP, add),      // vf3 = vf1 + vf2
        (sqi(3, 1), NOP_U | BIT_E), // q2 = vf3, vi1 = 3
        (isa::LOWER_NOP, NOP_U),
    ];
    assert_eq!(run_pairs(&mut v, &pairs), Stop::Ended);
    for k in 0..4u32 {
        let got = f32::from_bits(v.data_read(32 + 4 * k, 4) as u32);
        assert_eq!(got, a[k as usize] + b[k as usize]);
    }
    assert_eq!(v.vi[1], 3);
}
