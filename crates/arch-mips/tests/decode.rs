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
    // The §4 list: 16 alu3 + 9 shift + 6 shiftv + 9 aluimm + lui + 4 mul + 2 div
    // + 4 hi/lo moves + 19 mem (incl. LWL/LWR/SWL/SWR, LDL/LDR/SDL/SDR) + 4 br2 + 12 br1
    // + j/jal + jr/jalr + syscall/break/sync + pref/cache/ei/di + 6 trap-reg + 6 trap-imm
    // + lq/sq = 111, + mfc0/mtc0 = 113, + lwc1/swc1/mfc1/mtc1 = 117,
    // + lqc2/sqc2/qmfc2/qmtc2 = 121, + mfhi1/mflo1/mthi1/mtlo1/pmfhl.{lw,uw,lh}/pmthl = 129.
    assert_eq!(names.len(), 129, "{names:?}");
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
        0x4600_0000,    // COP1 ADD.S (FPU arithmetic, not yet)
        0xD400_0000,    // LDC1 (opcode 0x35, not on the EE)
        0x4A00_0000,    // COP2 VU0 macro arithmetic (not yet)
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
