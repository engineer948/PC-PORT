// SPDX-License-Identifier: GPL-3.0-or-later
//! The EFU against real-PS2 output (D99): every line of ps2autotests
//! `vu/lower/efu` (`tests/vu/lower/efu.expected`, ISC licence, commit
//! 97469ff; see CREDITS.md). The test there loads a vector into VF01, issues
//! the op (scalar forms read lane z), WAITP, MFP.xyzw VF02 and prints VF02.x.
//! The same three-instruction program runs here on both interpreters (the
//! fast one and the frozen reference).

use pc_port_arch_vu::isa::BIT_E;
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const WAITP: u32 = 0x7B;
const MFP: u32 = 0x64;

/// Special2 lower word: `f4` = bits 24..21 (dest, or ftf:fsf).
fn sp2(code: u32, f4: u32, t: u32, s: u32) -> u32 {
    0x8000_0000 | f4 << 21 | t << 16 | s << 11 | (code >> 2) << 6 | 0x3C | (code & 3)
}

/// The test's input vectors (efu.cpp `C_*`), in its order.
const INPUTS: [(&str, [u32; 4]); 16] = [
    ("ZERO", [0; 4]),
    ("NEGZERO", [0x8000_0000; 4]),
    ("MAX", [0x7FFF_FFFF; 4]),
    ("MIN", [0xFFFF_FFFF; 4]),
    ("MAX_MANTISSA", [0x3FFF_FFFF; 4]),
    ("MAX_EXP", [0x7F80_0001; 4]),
    ("MIN_EXP", [0x0000_0001; 4]),
    ("ONE", [0x3F80_0000; 4]),
    ("NEGONE", [0xBF80_0000; 4]),
    ("GARBAGE1", [0x0000_1337; 4]),
    ("GARBAGE2", [0xDEAD_BEEF; 4]),
    (
        "INCREASING",
        [0x3F80_0000, 0x4000_0000, 0x4040_0000, 0x4080_0000],
    ),
    (
        "DECREASING",
        [0x4080_0000, 0x4040_0000, 0x4000_0000, 0x3F80_0000],
    ),
    ("PI_OVER2", [0x3FC9_0FDB; 4]),
    ("PI", [0x4049_0FDB; 4]),
    ("3PI_OVER2", [0x4096_CBE4; 4]),
];

/// (op, special2 code, scalar form, real-PS2 P per input).
#[rustfmt::skip]
const EXPECTED: [(&str, u32, bool, [u32; 16]); 13] = [
    ("EATAN", 0x7D, true, [0x33E60000, 0x33E60000, 0x3FC90FD9, 0x3FC90FD9, 0x3F8DB70B, 0x3FC90FD9, 0x33E60000, 0x3F490FDA, 0xFFC90FD7, 0x33E60000, 0x3FC90FD9, 0x3F9FE0BA, 0x3F8DB70B, 0x3F807F4C, 0x3FA19DC4, 0x3FAE4BE7]),
    ("EATANxy", 0x74, false, [0x7FC90FD7, 0xFFC90FD7, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA, 0x7FC90FD7, 0x3F490FDA, 0x3F490FDA, 0x7FC90FD7, 0x3F490FDA, 0x3F8DB70B, 0x3F24BC7D, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA]),
    ("EATANxz", 0x75, false, [0x7FC90FD7, 0xFFC90FD7, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA, 0x7FC90FD7, 0x3F490FDA, 0x3F490FDA, 0x7FC90FD7, 0x3F490FDA, 0x3F9FE0BA, 0x3EED6339, 0x3F490FDA, 0x3F490FDA, 0x3F490FDA]),
    ("EEXP", 0x7E, true, [0x3F800000, 0x3F800000, 0x00000000, 0x00000000, 0x3E0A9554, 0x00000000, 0x3F800000, 0x3EBC5ABF, 0x402DF0AA, 0x3F800000, 0x00000000, 0x3D4BED7F, 0x3E0A9554, 0x3E54DE73, 0x3D310121, 0x3C132F25]),
    ("ELENG", 0x72, false, [0x00000000, 0x00000000, 0x5FB504F3, 0x5FB504F3, 0x405DB3D6, 0x5FB504F3, 0x00000000, 0x3FDDB3D7, 0x3FDDB3D7, 0x00000000, 0x5F1677E2, 0x406F7750, 0x40AC5345, 0x402E1FEF, 0x40AE1FEF, 0x410297F3]),
    ("ERCPR", 0x7A, true, [0x7FFFFFFF, 0xFFFFFFFF, 0x00000000, 0x80000000, 0x3F000001, 0x00000000, 0x7FFFFFFF, 0x3F800000, 0xBF800000, 0x7FFFFFFF, 0xA03C98EB, 0x3EAAAAAB, 0x3F000000, 0x3F22F983, 0x3EA2F983, 0x3E594CB0]),
    ("ERLENG", 0x73, false, [0x7FFFFFFF, 0x7FFFFFFF, 0x1F3504F3, 0x1F3504F3, 0x3E93CD3B, 0x1F3504F3, 0x7FFFFFFF, 0x3F13CD3A, 0x3F13CD3A, 0x7FFFFFFF, 0x1FD9C601, 0x3E88D677, 0x3E3E26EB, 0x3EBC2FDA, 0x3E3C2FDA, 0x3DFAEA7A]),
    ("ERSADD", 0x71, false, [0x7FFFFFFF, 0x7FFFFFFF, 0x00000000, 0x00000000, 0x3DAAAAAC, 0x00000000, 0x7FFFFFFF, 0x3EAAAAAB, 0x3EAAAAAB, 0x7FFFFFFF, 0x00000000, 0x3D924925, 0x3D0D3DCB, 0x3E0A5652, 0x3D0A5652, 0x3C75EECB]),
    ("ERSQRT", 0x79, true, [0x7FFFFFFF, 0x7FFFFFFF, 0x1F3504F3, 0x1F3504F3, 0x3F3504F3, 0x1F800000, 0x7FFFFFFF, 0x3F800000, 0x3F800000, 0x7FFFFFFF, 0x2FDBBAAC, 0x3F13CD3A, 0x3F3504F3, 0x3F4C4229, 0x3F106EBB, 0x3EEBDB7A]),
    ("ESADD", 0x70, false, [0x00000000, 0x00000000, 0x7FFFFFFF, 0x7FFFFFFF, 0x413FFFFE, 0x7FFFFFFF, 0x00000000, 0x40400000, 0x40400000, 0x00000000, 0x7EB0E16B, 0x41600000, 0x41E80000, 0x40ECDED9, 0x41ECDED9, 0x42853D5A]),
    ("ESIN", 0x7C, true, [0x00000000, 0x00000000, 0x7FD76AA2, 0xFFD76AA2, 0x3F68C816, 0x7F2ED54B, 0x00000000, 0x3F576AA4, 0xBF576AA4, 0x00000000, 0x7EA2556C, 0x3E126230, 0x3F68C815, 0x3F800000, 0x3B565DE0, 0xBF1A9934]),
    ("ESQRT", 0x78, true, [0x00000000, 0x00000000, 0x5FB504F3, 0x5FB504F3, 0x3FB504F3, 0x5F800000, 0x00000000, 0x3F800000, 0x3F800000, 0x00000000, 0x4F152108, 0x3FDDB3D7, 0x3FB504F3, 0x3FA06C99, 0x3FE2DFC4, 0x400AEE73]),
    ("ESUM", 0x76, false, [0x00000000, 0x80000000, 0x7FFFFFFF, 0xFFFFFFFF, 0x40FFFFFE, 0x7FFFFFFF, 0x00000000, 0x40800000, 0xC0800000, 0x00000000, 0xDFADBEEE, 0x41200000, 0x41200000, 0x40C90FDA, 0x41490FDA, 0x4196CBE4]),
];

/// The efu.cpp program: op (scalar forms with fsf = z, encoded like the
/// test's assembler: ftf = x, ft = vf0; vector forms with its dest bits),
/// WAITP, MFP.xyzw vf2, end. Returns VF02.x.
fn run(code: u32, scalar: bool, input: [u32; 4], reference: bool) -> u32 {
    let f4 = if scalar {
        2 // fsf = z
    } else {
        match code {
            0x74 => 0b1100, // EATANxy: DEST_XY
            0x75 => 0b1010, // EATANxz: DEST_X | DEST_Z
            0x76 => 0b1111, // ESUM: DEST_XYZW
            _ => 0b1110,    // DEST_XYZ
        }
    };
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = input;
    let prog = [
        (sp2(code, f4, 0, 1), NOP_U),
        (sp2(WAITP, 0, 0, 0), NOP_U),
        (sp2(MFP, 0b1111, 2, 0), NOP_U | BIT_E),
        (NOP_L, NOP_U),
    ];
    for (k, &(l, u)) in prog.iter().enumerate() {
        v.put_pair(8 * k as u32, l, u);
    }
    v.start(0);
    let stop = if reference {
        v.run_reference(100)
    } else {
        v.run(100)
    };
    assert_eq!(stop, Stop::Ended);
    v.vf[2][0]
}

#[test]
fn efu_matches_real_ps2_bit_for_bit() {
    let mut bad = Vec::new();
    for &(op, code, scalar, ref exp) in &EXPECTED {
        for (&(name, input), &e) in INPUTS.iter().zip(exp) {
            for reference in [false, true] {
                let got = run(code, scalar, input, reference);
                if got != e {
                    bad.push(format!(
                        "{op} CVF_{name} (reference: {reference}): {got:08x} vs {e:08x}"
                    ));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

/// Scalar forms read only lane fsf; EATANxy/xz read (x, y) / (x, z).
#[test]
fn efu_lane_selection() {
    let one = 0x3F80_0000;
    let v = [0x4080_0000, 0x4040_0000, one, 0x4000_0000];
    for fsf in 0..4 {
        let mut w = [0x7F7F_FFFF; 4];
        w[fsf] = one;
        // ESIN(1) = 0x3F576AA4 whatever the other lanes hold.
        let mut u = Vu::new(VuKind::Vu1);
        u.vf[1] = w;
        u.put_pair(0, sp2(0x7C, fsf as u32, 0, 1), NOP_U | BIT_E);
        u.put_pair(8, NOP_L, NOP_U);
        u.start(0);
        assert_eq!(u.run(10), Stop::Ended);
        assert_eq!(u.p, 0x3F57_6AA4, "lane {fsf}");
    }
    // atan(3/4) and atan(1/4) from the same vector.
    assert_eq!(run(0x74, false, v, false), 0x3F24_BC7D);
    assert_eq!(
        run(0x75, false, v, true),
        run(0x75, false, [v[0], 0, one, 0], false)
    );
}
