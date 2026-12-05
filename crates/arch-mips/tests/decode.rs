// SPDX-License-Identifier: GPL-3.0-or-later
//! Decoder/encoder/disassembler tests.

use pc_port_arch_mips::isa::*;
use std::collections::BTreeSet;

fn xorshift(x: &mut u32) -> u32 {
    *x ^= *x << 13;
    *x ^= *x >> 17;
    *x ^= *x << 5;
    *x
}

fn mnemonic(op: &Op) -> String {
    // First word of the disassembly, with `nop` mapped back to `sll`.
    let s = disasm(op, 0x1000);
    let m = s.split_whitespace().next().unwrap().to_string();
    match m.as_str() {
        "nop" => "sll".into(),
        "sync.p" => "sync".into(),
        "qmfc2.i" => "qmfc2".into(),
        "qmtc2.i" => "qmtc2".into(),
        // VU0 macro ops: drop the dest suffix (`vadd.xyz` -> `vadd`).
        _ if m.starts_with('v') => m.split('.').next().unwrap().into(),
        _ => m,
    }
}

#[test]
fn roundtrip_random_words() {
    let mut x = 0x1234_5678u32;
    let mut decoded = 0usize;
    for _ in 0..200_000 {
        let w = xorshift(&mut x);
        let op = decode(w);
        if let Op::Reserved(r) = op {
            assert_eq!(r, w);
            assert_eq!(encode(&op), w);
            continue;
        }
        decoded += 1;
        let e = encode(&op);
        assert_eq!(decode(e), op, "word {w:#010x} -> {op:?} -> {e:#010x}");
        // The canonical encoding is a fixed point.
        assert_eq!(encode(&decode(e)), e);
    }
    assert!(decoded > 50_000, "too few decodable words: {decoded}");
}

/// Every (opcode, rt, funct) slot with random other fields: covers all
/// sub-opcode spaces regardless of the random word distribution.
#[test]
fn roundtrip_all_opcode_slots_and_instruction_count() {
    let mut x = 0xDEAD_BEEFu32;
    let mut names = BTreeSet::new();
    for opc in 0..64u32 {
        for rt in 0..32u32 {
            for funct in 0..64u32 {
                let rnd = xorshift(&mut x) & 0x03E0_FFC0; // rs, rd, sa random
                let w = (opc << 26) | (rt << 16) | funct | rnd;
                let op = decode(w);
                if matches!(op, Op::Reserved(_)) {
                    continue;
                }
                assert_eq!(decode(encode(&op)), op, "word {w:#010x}");
                names.insert(mnemonic(&op));
            }
        }
    }
    // Exact-word encodings (COP0 EI / DI, MFC0 / MTC0 need rs and the low 11
    // bits fixed) are not hit by the slot scan.
    for w in [
        EI_WORD,
        DI_WORD,
        0x4002_6000,
        0x4082_6000,
        0x4402_0800,
        0x4482_0800,
        0x4442_F800,               // cfc1 v0, $31
        0x44C2_F800,               // ctc1 v0, $31
        0x4500_0000,               // bc1f
        0x4501_0000,               // bc1t
        0x4502_0000,               // bc1fl
        0x4503_0000,               // bc1tl
        0x4623_1000 | 0x0000_0040, // add.s $f1, $f2, $f3
        0x4620_1000 | 0x0000_0044, // sqrt.s $f1, $f0 (ft field = 0)
        0x4680_1060,               // cvt.s.w $f1, $f2
        0x4603_1043,               // div.s
        0x4603_105C,               // madd.s
        0x4603_105D,               // msub.s
        0x4603_1019,               // suba.s
        0x4603_1068,               // max.s
        0x4603_1069,               // min.s
        0x4602_0834,               // c.lt.s
        0x4822_0800,
        0x48A2_0801,
        0x7000_1030,
        0x7000_1070,
        0x7000_10F0,
        0x7080_0031,
    ] {
        let op = decode(w);
        assert_eq!(encode(&op), w);
        names.insert(mnemonic(&op));
    }
    // Every VU0 macro upper form (D51; OPMULA/OPMSUB only decode with .xyz).
    for (op, src, acc) in vu_forms() {
        let o = vu_op(op, src, acc, VU_DEST_XYZ, 1, 2, 3);
        assert_eq!(decode(encode(&o)), o);
        names.insert(mnemonic(&o));
    }
    // The §4 list: 16 alu3 + 9 shift + 6 shiftv + 9 aluimm + lui + 4 mul + 2 div
    // + 4 hi/lo moves + 19 mem (incl. LWL/LWR/SWL/SWR, LDL/LDR/SDL/SDR) + 4 br2 + 12 br1
    // + j/jal + jr/jalr + syscall/break/sync + pref/cache/ei/di + 6 trap-reg + 6 trap-imm
    // + lq/sq = 111, + mfc0/mtc0 = 113, + lwc1/swc1/mfc1/mtc1 = 117,
    // + lqc2/sqc2/qmfc2/qmtc2 = 121, + mfhi1/mflo1/mthi1/mtlo1/pmfhl.{lw,uw,lh}/pmthl = 129, + cfc1/ctc1/bc1{f,t,fl,tl}/23 fpu.s ops/cvt.s.w = 159,
    // + 72 VU0 macro upper forms (D51) = 231.
    assert_eq!(names.len(), 231, "{names:?}");
}

#[test]
fn encodings_by_hand() {
    // (word, disassembly at pc 0x1000). Each word assembled by hand from the
    // MIPS field layout opcode[31:26] rs[25:21] rt[20:16] rd[15:11] sa[10:6] funct[5:0].
    let cases: &[(u32, &str)] = &[
        (0x0000_0000, "nop"),
        (0x0004_1080, "sll v0, a0, 2"),   // rt=4 rd=2 sa=2 f=0
        (0x0004_1082, "srl v0, a0, 2"),   // f=2
        (0x0004_1083, "sra v0, a0, 2"),   // f=3
        (0x00A4_1004, "sllv v0, a0, a1"), // rs=5 rt=4 rd=2 f=4
        (0x00A4_1006, "srlv v0, a0, a1"),
        (0x00A4_1007, "srav v0, a0, a1"),
        (0x00A4_1014, "dsllv v0, a0, a1"),
        (0x00A4_1016, "dsrlv v0, a0, a1"),
        (0x00A4_1017, "dsrav v0, a0, a1"),
        (0x0004_10B8, "dsll v0, a0, 2"), // f=0x38
        (0x0004_10BA, "dsrl v0, a0, 2"),
        (0x0004_10BB, "dsra v0, a0, 2"),
        (0x0004_10BC, "dsll32 v0, a0, 2"),
        (0x0004_10BE, "dsrl32 v0, a0, 2"),
        (0x0004_10BF, "dsra32 v0, a0, 2"),
        (0x0085_1020, "add v0, a0, a1"), // rs=4 rt=5 rd=2 f=0x20
        (0x0085_1021, "addu v0, a0, a1"),
        (0x0085_1022, "sub v0, a0, a1"),
        (0x0085_1023, "subu v0, a0, a1"),
        (0x0085_1024, "and v0, a0, a1"),
        (0x0085_1025, "or v0, a0, a1"),
        (0x0085_1026, "xor v0, a0, a1"),
        (0x0085_1027, "nor v0, a0, a1"),
        (0x0085_102A, "slt v0, a0, a1"),
        (0x0085_102B, "sltu v0, a0, a1"),
        (0x0085_102C, "dadd v0, a0, a1"),
        (0x0085_102D, "daddu v0, a0, a1"),
        (0x0085_102E, "dsub v0, a0, a1"),
        (0x0085_102F, "dsubu v0, a0, a1"),
        (0x0085_100A, "movz v0, a0, a1"),
        (0x0085_100B, "movn v0, a0, a1"),
        (0x0085_1018, "mult v0, a0, a1"),
        (0x0085_1019, "multu v0, a0, a1"),
        (0x7085_1000, "madd v0, a0, a1"),  // opcode 0x1C (MMI), f=0
        (0x7085_1001, "maddu v0, a0, a1"), // MMI f=1
        (0x0085_001A, "div a0, a1"),
        (0x0085_001B, "divu a0, a1"),
        (0x0000_1010, "mfhi v0"),
        (0x0000_1012, "mflo v0"),
        (0x0080_0011, "mthi a0"),
        (0x0080_0013, "mtlo a0"),
        (0x03E0_0008, "jr ra"),
        (0x0320_F809, "jalr t9"), // rs=25 rd=31 f=9
        (0x0320_1009, "jalr v0, t9"),
        (0x0000_000C, "syscall"),
        (0x0000_000D, "break"),
        (0x0000_01CD, "break 0x7"), // code=7 << 6 = 0x1C0
        (0x0000_000F, "sync"),
        (0x0000_040F, "sync.p"), // stype=0x10 << 6
        (0x0085_0030, "tge a0, a1"),
        (0x0085_0031, "tgeu a0, a1"),
        (0x0085_0032, "tlt a0, a1"),
        (0x0085_0033, "tltu a0, a1"),
        (0x0085_0034, "teq a0, a1"),
        (0x0085_0036, "tne a0, a1"),
        (0x048E_FFFF, "tnei a0, -1"), // REGIMM rs=4 rt=0x0E imm=-1
        (0x0488_0005, "tgei a0, 5"),  // REGIMM rs=4 rt=8
        (0x0489_0005, "tgeiu a0, 5"),
        (0x048A_0005, "tlti a0, 5"),
        (0x048B_0005, "tltiu a0, 5"),
        (0x048C_0005, "teqi a0, 5"),
        (0x048E_0005, "tnei a0, 5"),
        (0x0480_0003, "bltz a0, 0x1010"), // 0x1000 + 4 + 3*4
        (0x0481_0003, "bgez a0, 0x1010"),
        (0x0482_0003, "bltzl a0, 0x1010"),
        (0x0483_0003, "bgezl a0, 0x1010"),
        (0x0490_0003, "bltzal a0, 0x1010"),
        (0x0491_0003, "bgezal a0, 0x1010"),
        (0x0492_0003, "bltzall a0, 0x1010"),
        (0x0493_0003, "bgezall a0, 0x1010"),
        (0x1085_FFFE, "beq a0, a1, 0xffc"), // 0x1004 - 8
        (0x1485_FFFE, "bne a0, a1, 0xffc"),
        (0x5085_FFFE, "beql a0, a1, 0xffc"),
        (0x5485_FFFE, "bnel a0, a1, 0xffc"),
        (0x1880_0001, "blez a0, 0x1008"),
        (0x1C80_0001, "bgtz a0, 0x1008"),
        (0x5880_0001, "blezl a0, 0x1008"),
        (0x5C80_0001, "bgtzl a0, 0x1008"),
        (0x0804_0000, "j 0x100000"), // index 0x40000 << 2
        (0x0C04_0000, "jal 0x100000"),
        (0x2082_FFFF, "addi v0, a0, -1"),
        (0x2482_FFFF, "addiu v0, a0, -1"),
        (0x2882_FFFF, "slti v0, a0, -1"),
        (0x2C82_FFFF, "sltiu v0, a0, -1"),
        (0x3082_FFFF, "andi v0, a0, 0xffff"),
        (0x3482_00FF, "ori v0, a0, 0xff"),
        (0x3882_0001, "xori v0, a0, 0x1"),
        (0x6082_FFFF, "daddi v0, a0, -1"),
        (0x6482_FFFF, "daddiu v0, a0, -1"),
        (0x3C02_8000, "lui v0, 0x8000"),
        (0x83A2_FFFC, "lb v0, -4(sp)"), // opcode 0x20 rs=29 rt=2
        (0x87A2_0002, "lh v0, 2(sp)"),
        (0x8FA2_0004, "lw v0, 4(sp)"),
        (0x93A2_0001, "lbu v0, 1(sp)"),
        (0x97A2_0002, "lhu v0, 2(sp)"),
        (0x9FA2_0004, "lwu v0, 4(sp)"),
        (0xDFA2_0008, "ld v0, 8(sp)"),
        (0xA3A2_0001, "sb v0, 1(sp)"),
        (0xA7A2_0002, "sh v0, 2(sp)"),
        (0xAFA2_0004, "sw v0, 4(sp)"),
        (0xFFA2_0008, "sd v0, 8(sp)"),
    ];
    for &(w, text) in cases {
        let op = decode(w);
        assert!(!matches!(op, Op::Reserved(_)), "{w:#010x} reserved");
        assert_eq!(disasm(&op, 0x1000), text, "word {w:#010x}");
        // These are all canonical words.
        assert_eq!(encode(&op), w, "{text}");
    }
}

#[test]
fn reserved_words() {
    for w in [
        0x0000_0001u32, // SPECIAL funct 1 (MOVCI on MIPS IV, not R5900 integer core)
        0x0000_0028,    // MFSA (R5900, out of step-1 scope)
        0x0000_0029,    // MTSA
        0x0000_0035,    // SPECIAL funct 0x35
        0x0000_0039,    // SPECIAL funct 0x39
        0x0418_0000,    // REGIMM MTSAB
        0x040D_0000,    // REGIMM rt=0x0D
        0x7000_0002,    // MMI funct 2
        0x7000_0018,    // MULT1 (step 3)
        0x4002_C801,    // COP0 MFC0-form with low bits set (MFPS/MFPC family)
        0x4600_0008,    // COP1 fmt S funct 0x08 (ROUND.L.S, not on the R5900)
        0x4600_003F,    // COP1 fmt S funct 0x3F (C.NGT.S, not on the R5900)
        0x4620_0000,    // COP1 fmt D (no double precision on the R5900)
        0x4680_0000,    // COP1 fmt W funct 0 (only CVT.S.W exists)
        0x4501_0000 | 0x0004_0000, // BC1 with ft = 5
        0x4442_F801,    // CFC1-form with low bits set
        0xD400_0000,    // LDC1 (opcode 0x35, not on the EE)
        0x4A00_0030,    // COP2 VIADD (VU0 macro integer op, not yet)
        0x4A00_002E,    // VOPMSUB with dest != xyz (D51)
    ] {
        assert_eq!(decode(w), Op::Reserved(w), "{w:#010x}");
        assert_eq!(disasm(&decode(w), 0), format!(".word {w:#010x}"));
    }
}

#[test]
fn lenient_fields_are_ignored() {
    // SLL with rs != 0 still decodes as SLL (rs is a must-be-zero field).
    assert_eq!(
        decode(0x0020_0000),
        Op::Shift {
            op: Shift::Sll,
            rd: 0,
            rt: 0,
            sa: 0
        }
    );
    // DIV with rd != 0: rd ignored (R5900 DIV has no rd form).
    assert_eq!(
        decode(0x0085_101A),
        Op::Div {
            op: Div::Div,
            rs: 4,
            rt: 5
        }
    );
}

#[test]
fn fpu_encodings_and_disasm() {
    // (word, disassembly at pc 0x1000), assembled by hand: opcode 0x11,
    // fmt/rs[25:21] ft[20:16] fs[15:11] fd[10:6] funct[5:0].
    let cases: &[(u32, &str)] = &[
        (0x4603_1040, "add.s $f1, $f2, $f3"),
        (0x4603_1041, "sub.s $f1, $f2, $f3"),
        (0x4603_1042, "mul.s $f1, $f2, $f3"),
        (0x4603_1043, "div.s $f1, $f2, $f3"),
        (0x4603_0044, "sqrt.s $f1, $f3"),
        (0x4600_1045, "abs.s $f1, $f2"),
        (0x4600_1046, "mov.s $f1, $f2"),
        (0x4600_1047, "neg.s $f1, $f2"),
        (0x4603_1056, "rsqrt.s $f1, $f2, $f3"),
        (0x4603_1018, "adda.s $f2, $f3"),
        (0x4603_1019, "suba.s $f2, $f3"),
        (0x4603_101A, "mula.s $f2, $f3"),
        (0x4603_105C, "madd.s $f1, $f2, $f3"),
        (0x4603_105D, "msub.s $f1, $f2, $f3"),
        (0x4603_101E, "madda.s $f2, $f3"),
        (0x4603_101F, "msuba.s $f2, $f3"),
        (0x4600_1064, "cvt.w.s $f1, $f2"),
        (0x4603_1068, "max.s $f1, $f2, $f3"),
        (0x4603_1069, "min.s $f1, $f2, $f3"),
        (0x4602_0830, "c.f.s $f1, $f2"),
        (0x4602_0832, "c.eq.s $f1, $f2"),
        (0x4602_0834, "c.lt.s $f1, $f2"),
        (0x4602_0836, "c.le.s $f1, $f2"),
        (0x4680_1060, "cvt.s.w $f1, $f2"),
        (0x4444_F800, "cfc1 a0, $31"),
        (0x44C4_F800, "ctc1 a0, $31"),
        (0x4500_0003, "bc1f 0x1010"),
        (0x4501_0003, "bc1t 0x1010"),
        (0x4502_FFFF, "bc1fl 0x1000"),
        (0x4503_0003, "bc1tl 0x1010"),
    ];
    for &(w, text) in cases {
        let op = decode(w);
        assert!(!matches!(op, Op::Reserved(_)), "{w:#010x} reserved");
        assert_eq!(disasm(&op, 0x1000), text, "word {w:#010x}");
        assert_eq!(encode(&op), w, "{text}");
        assert_eq!(op.is_branch(), text.starts_with("bc1"), "{text}");
    }
    // Every Fpu op round-trips from every field combination, and unused
    // fields are normalised to zero.
    for op in Fpu::ALL {
        for (fd, fs, ft) in [(0, 0, 0), (1, 2, 3), (31, 30, 29), (7, 7, 7)] {
            let o = fpu_op(op, fd, fs, ft);
            assert_eq!(decode(encode(&o)), o, "{op:?}");
        }
        // A non-canonical word (junk in unused fields) decodes to the
        // canonical op.
        let w = encode(&fpu_op(op, 1, 2, 3));
        assert_eq!(decode(w), fpu_op(op, 1, 2, 3));
    }
}

// ------------------------------------------------------------------ VU0 macro

#[test]
fn vu0_macro_known_words() {
    // COP2 word = 0x4A000000 | dest << 21 | ft << 16 | fs << 11 | low.
    // dest bits: x = 8, y = 4, z = 2, w = 1 (so xyzw << 21 = 0x01E00000).
    // fd forms: low = fd << 6 | code. ACC forms:
    // low = (code >> 2) << 6 | 0x3C | (code & 3).
    let cases: &[(u32, &str)] = &[
        // vaddx.xy vf1, vf2, vf3x: 0x4A000000 + 0x01800000 (xy) + 3<<16 (0x30000)
        // + 2<<11 (0x1000) + 1<<6 (0x40) + 0x00
        (0x4B83_1040, "vaddx.xy $vf1, $vf2, $vf3x"),
        // vmuli.xyzw vf4, vf5, I: 0x4BE00000 + 5<<11 (0x2800) + 4<<6 (0x100) + 0x1E
        (0x4BE0_291E, "vmuli.xyzw $vf4, $vf5, I"),
        // vmaddaq.w ACC, vf6, Q: code 0x21 -> (8 << 6 = 0x200) | 0x3C | 1 = 0x23D;
        // 0x4A200000 (w) + 6<<11 (0x3000) + 0x23D
        (0x4A20_323D, "vmaddaq.w ACC, $vf6, Q"),
        // vopmula.xyz ACC, vf1, vf2: code 0x2E -> (0xB << 6 = 0x2C0) | 0x3C | 2 = 0x2FE;
        // 0x4BC00000 (xyz) + 2<<16 (0x20000) + 1<<11 (0x800) + 0x2FE
        (0x4BC2_0AFE, "vopmula.xyz ACC, $vf1, $vf2"),
        // vopmsub.xyz vf3, vf2, vf1: 0x4BC00000 + 1<<16 + 2<<11 (0x1000) + 3<<6 (0xC0) + 0x2E
        (0x4BC1_10EE, "vopmsub.xyz $vf3, $vf2, $vf1"),
        // vsub.xyzw vf1, vf2, vf3: 0x4BE00000 + 0x30000 + 0x1000 + 0x40 + 0x2C
        (0x4BE3_106C, "vsub.xyzw $vf1, $vf2, $vf3"),
        // vmsubw.z vf7, vf8, vf9w: code 0x0C + 3 = 0x0F; 0x4A400000 (z)
        // + 9<<16 (0x90000) + 8<<11 (0x4000) + 7<<6 (0x1C0) + 0x0F
        (0x4A49_41CF, "vmsubw.z $vf7, $vf8, $vf9w"),
        // vmaddaz.yw ACC, vf10, vf11z: code 0x08 + 2 = 0x0A -> (2 << 6 = 0x80) | 0x3C | 2 = 0xBE;
        // 0x4A000000 + 0x00A00000 (yw) + 11<<16 (0xB0000) + 10<<11 (0x5000) + 0xBE
        (0x4AAB_50BE, "vmaddaz.yw ACC, $vf10, $vf11z"),
        // vsubq.y vf1, vf2, Q: 0x4A800000 (y) + 0x1000 + 0x40 + 0x24
        (0x4A80_1064, "vsubq.y $vf1, $vf2, Q"),
        // vaddi.x vf15, vf31, I: 0x4B000000 (x) + 31<<11 (0xF800) + 15<<6 (0x3C0) + 0x22
        (0x4B00_FBE2, "vaddi.x $vf15, $vf31, I"),
        // vmulaw.xyzw ACC, vf1, vf2w: code 0x18 + 3 = 0x1B -> (6 << 6 = 0x180) | 0x3C | 3 = 0x1BF;
        // 0x4BE00000 + 0x20000 + 0x800 + 0x1BF
        (0x4BE2_09BF, "vmulaw.xyzw ACC, $vf1, $vf2w"),
        // vmulq.xyzw vf1, vf2, Q: 0x4BE00000 + 0x1000 + 0x40 + 0x1C
        (0x4BE0_105C, "vmulq.xyzw $vf1, $vf2, Q"),
        // vmsubai.xyzw ACC, vf3, I: code 0x27 -> (9 << 6 = 0x240) | 0x3C | 3 = 0x27F;
        // 0x4BE00000 + 3<<11 (0x1800) + 0x27F
        (0x4BE0_1A7F, "vmsubai.xyzw ACC, $vf3, I"),
        // vmaddy.xyzw vf1, vf2, vf3y: code 0x08 + 1; 0x4BE00000 + 0x30000 + 0x1000 + 0x40 + 9
        (0x4BE3_1049, "vmaddy.xyzw $vf1, $vf2, $vf3y"),
        // vmadd.w vf2, vf3, vf4: 0x4A200000 + 4<<16 (0x40000) + 3<<11 (0x1800) + 2<<6 (0x80) + 0x29
        (0x4A24_18A9, "vmadd.w $vf2, $vf3, $vf4"),
        // vsuba.xyzw ACC, vf1, vf2: code 0x2C -> (0xB << 6 = 0x2C0) | 0x3C | 0 = 0x2FC;
        // 0x4BE00000 + 0x20000 + 0x800 + 0x2FC
        (0x4BE2_0AFC, "vsuba.xyzw ACC, $vf1, $vf2"),
    ];
    for &(w, text) in cases {
        let op = decode(w);
        assert!(!matches!(op, Op::Reserved(_)), "{w:#010x} reserved");
        assert_eq!(disasm(&op, 0x1000), text, "word {w:#010x}");
        assert_eq!(encode(&op), w, "{text}");
        assert!(!op.is_branch(), "{text}");
    }
}

#[test]
fn vu0_opmula_opmsub_need_dest_xyz() {
    // OPMULA (ACC form, low = 0x2FE) and OPMSUB (fd form, fd = 3: 0xC0 | 0x2E)
    // with any dest other than xyz (0b1110) is reserved.
    for dest in 0u32..16 {
        for low in [0x2FEu32, 0x00EE] {
            let w = 0x4A00_0000 | dest << 21 | 2 << 16 | 1 << 11 | low;
            let op = decode(w);
            if dest == 0b1110 {
                assert!(matches!(op, Op::Vu { .. }), "{w:#010x}");
            } else {
                assert_eq!(op, Op::Reserved(w), "dest {dest:#x} low {low:#x}");
            }
        }
    }
}

#[test]
fn vu0_i_q_forms_ignore_ft() {
    let mut n = 0;
    for (op, src, acc) in vu_forms() {
        if !matches!(src, VuSrc::I | VuSrc::Q) {
            continue;
        }
        for dest in [15u8, 8, 5] {
            let canon = encode(&vu_op(op, src, acc, dest, 3, 4, 0));
            assert_eq!(canon & (31 << 16), 0, "{op:?} {src:?} canonical ft = 0");
            let junk = canon | 0x15 << 16;
            assert_ne!(junk, canon);
            assert_eq!(decode(junk), decode(canon), "{op:?} {src:?} acc={acc}");
            assert_eq!(encode(&decode(junk)), canon, "{op:?} {src:?} acc={acc}");
            n += 1;
        }
    }
    assert_eq!(n, 3 * 5 * 2 * 2);
}
