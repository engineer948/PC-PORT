// SPDX-License-Identifier: GPL-3.0-or-later
//! XGKICK (D63): raw-word decode, GIF packet copy semantics, disassembly.
//! Words are written by hand from the layout: special2 prefix bit 31, `is`
//! bits 15..11, code 0x6C -> (0x6C >> 2) << 6 | 0x3C = 0x6FC in the low 11 bits.

use pc_port_arch_vu::disasm::lower_text;
use pc_port_arch_vu::isa::{decode_lower, Lower, BIT_E};
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;

fn xgkick(is: u32) -> u32 {
    0x8000_06FC | is << 11
}
fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | it << 16 | is << 11 | imm
}

#[test]
fn decode_raw_words() {
    assert_eq!(decode_lower(0x8000_06FC | 5 << 11), Lower::Xgkick { is: 5 });
    assert_eq!(decode_lower(0x8000_06FC), Lower::Xgkick { is: 0 });
    assert_eq!(decode_lower(0x8000_7EFC), Lower::Xgkick { is: 15 });
    // Neighbours are not confused with it.
    assert_eq!(
        decode_lower(0x8002_06BC),
        Lower::Xtop { it: 2, itop: false }
    );
    assert_eq!(decode_lower(0x8002_06BD), Lower::Xtop { it: 2, itop: true });
    assert!(matches!(decode_lower(0x8000_06FD), Lower::Unimplemented(_)));
    assert!(matches!(decode_lower(0x8000_07FC), Lower::Unimplemented(_)));
}

#[test]
fn disasm() {
    assert_eq!(
        lower_text(&decode_lower(0x8000_06FC | 5 << 11)),
        "xgkick vi5"
    );
}

fn tag(nloop: u64, eop: bool, flg: u64, nreg: u64) -> [u8; 16] {
    let lo = nloop | (eop as u64) << 15 | flg << 58 | nreg << 60;
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b
}
fn qw(n: u8) -> [u8; 16] {
    [n; 16]
}
fn put(v: &mut Vu, q: usize, d: [u8; 16]) {
    v.data[q * 16..q * 16 + 16].copy_from_slice(&d);
}

/// Runs `vi1 = imm; xgkick vi1; <E pair>` and returns the unit.
fn kick(kind: VuKind, setup: impl FnOnce(&mut Vu), imm: u32) -> (Vu, Stop) {
    let mut v = Vu::new(kind);
    setup(&mut v);
    v.put_pair(0, iaddiu(1, 0, imm), NOP_U);
    v.put_pair(8, xgkick(1), NOP_U);
    v.put_pair(16, NOP_L, NOP_U | BIT_E);
    v.put_pair(24, NOP_L, NOP_U);
    v.start(0);
    let s = v.run(1000);
    (v, s)
}
fn kick1(setup: impl FnOnce(&mut Vu), imm: u32) -> Vec<[u8; 16]> {
    let (v, s) = kick(VuKind::Vu1, setup, imm);
    assert_eq!(s, Stop::Ended);
    v.gif_out
}

#[test]
fn packed() {
    let out = kick1(
        |v| {
            put(v, 4, tag(1, true, 0, 3));
            for i in 0..4 {
                put(v, 5 + i, qw(0x10 + i as u8));
            }
        },
        4,
    );
    assert_eq!(out, vec![tag(1, true, 0, 3), qw(0x10), qw(0x11), qw(0x12)]);
}

#[test]
fn reglist_odd_rounds_up() {
    let out = kick1(
        |v| {
            put(v, 0, tag(3, true, 1, 1));
            for i in 1..5 {
                put(v, i, qw(i as u8));
            }
        },
        0,
    );
    assert_eq!(out, vec![tag(3, true, 1, 1), qw(1), qw(2)]);
}

#[test]
fn image_and_flg3() {
    for flg in [2, 3] {
        let out = kick1(
            |v| {
                put(v, 0, tag(5, true, flg, 7));
                for i in 1..8 {
                    put(v, i, qw(i as u8));
                }
            },
            0,
        );
        assert_eq!(out.len(), 6, "flg {flg}");
        assert_eq!(out[5], qw(5));
    }
}

#[test]
fn two_tags_stop_after_eop() {
    let out = kick1(
        |v| {
            put(v, 8, tag(1, false, 0, 1));
            put(v, 9, qw(0xA1));
            put(v, 10, tag(2, true, 2, 1));
            put(v, 11, qw(0xB1));
            put(v, 12, qw(0xB2));
            put(v, 13, qw(0xEE)); // must not be copied
        },
        8,
    );
    assert_eq!(
        out,
        vec![
            tag(1, false, 0, 1),
            qw(0xA1),
            tag(2, true, 2, 1),
            qw(0xB1),
            qw(0xB2)
        ]
    );
}

#[test]
fn address_wraps() {
    let out = kick1(
        |v| {
            put(v, 1023, tag(1, false, 0, 1));
            put(v, 0, qw(0xC1));
            put(v, 1, tag(1, true, 2, 1));
            put(v, 2, qw(0xC2));
        },
        1023,
    );
    assert_eq!(
        out,
        vec![tag(1, false, 0, 1), qw(0xC1), tag(1, true, 2, 1), qw(0xC2)]
    );
}

#[test]
fn nreg_zero_is_sixteen() {
    let out = kick1(
        |v| {
            put(v, 0, tag(2, true, 0, 0));
            for i in 1..40 {
                put(v, i, qw(i as u8));
            }
        },
        0,
    );
    assert_eq!(out.len(), 1 + 32);
    assert_eq!(out[32], qw(32));
}

#[test]
fn cap_1024_on_empty_tag_chain() {
    // Memory is all zero: NLOOP 0, EOP 0 tags forever.
    let out = kick1(|_| {}, 0);
    assert_eq!(out.len(), 1024);
}

#[test]
fn address_high_bits_ignored() {
    let out = kick1(
        |v| {
            put(v, 5, tag(1, true, 2, 1));
            put(v, 6, qw(0x77));
        },
        0x7C05,
    );
    assert_eq!(out, vec![tag(1, true, 2, 1), qw(0x77)]);
}

#[test]
fn vu0_unimplemented() {
    let (v, s) = kick(
        VuKind::Vu0,
        |v| {
            put(v, 0, tag(1, true, 2, 1));
        },
        0,
    );
    assert_eq!(
        s,
        Stop::Unimplemented {
            pc: 8,
            lower: xgkick(1)
        }
    );
    assert!(v.gif_out.is_empty());
}
