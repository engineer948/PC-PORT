// SPDX-License-Identifier: GPL-3.0-or-later
//! Instruction encoding, decoding and disassembly.

use pc_port_core::CodeImage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cc {
    Al,
    Eq,
    Ne,
    Ltu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Halt,
    Li { rd: u8, imm: i16 },
    Add { rd: u8, ra: u8, rb: u8 },
    Sub { rd: u8, ra: u8, rb: u8 },
    And { rd: u8, ra: u8, rb: u8 },
    Xor { rd: u8, ra: u8, rb: u8 },
    Shl { rd: u8, ra: u8, rb: u8 },
    Shr { rd: u8, ra: u8, rb: u8 },
    Addi { rd: u8, ra: u8, imm: i16 },
    Ldw { rd: u8, ra: u8, imm: i16 },
    Stw { rd: u8, ra: u8, imm: i16 },
    Ldb { rd: u8, ra: u8, imm: i16 },
    Cmp { ra: u8, rb: u8 },
    B { cc: Cc, off: i16 },
    Divu { rd: u8, ra: u8, rb: u8 },
    Illegal(u32),
}

pub fn decode(w: u32) -> Op {
    let op = (w >> 24) as u8;
    let rd = ((w >> 20) & 15) as u8;
    let ra = ((w >> 16) & 15) as u8;
    let rb = ((w >> 12) & 15) as u8;
    let imm = w as u16 as i16;
    match op {
        0x00 => Op::Halt,
        0x01 => Op::Li { rd, imm },
        0x02 => Op::Add { rd, ra, rb },
        0x03 => Op::Sub { rd, ra, rb },
        0x04 => Op::And { rd, ra, rb },
        0x05 => Op::Xor { rd, ra, rb },
        0x06 => Op::Shl { rd, ra, rb },
        0x07 => Op::Shr { rd, ra, rb },
        0x08 => Op::Addi { rd, ra, imm },
        0x09 => Op::Ldw { rd, ra, imm },
        0x0A => Op::Stw { rd, ra, imm },
        0x0B => Op::Ldb { rd, ra, imm },
        0x0C => Op::Cmp { ra, rb },
        0x0D => match rd {
            0 => Op::B {
                cc: Cc::Al,
                off: imm,
            },
            1 => Op::B {
                cc: Cc::Eq,
                off: imm,
            },
            2 => Op::B {
                cc: Cc::Ne,
                off: imm,
            },
            3 => Op::B {
                cc: Cc::Ltu,
                off: imm,
            },
            _ => Op::Illegal(w),
        },
        0x0E => Op::Divu { rd, ra, rb },
        _ => Op::Illegal(w),
    }
}

fn rr(op: u32, rd: u8, ra: u8, rb: u8) -> u32 {
    (op << 24) | ((rd as u32 & 15) << 20) | ((ra as u32 & 15) << 16) | ((rb as u32 & 15) << 12)
}
fn ri(op: u32, rd: u8, ra: u8, imm: i16) -> u32 {
    (op << 24) | ((rd as u32 & 15) << 20) | ((ra as u32 & 15) << 16) | imm as u16 as u32
}

pub fn encode(op: &Op) -> u32 {
    match *op {
        Op::Halt => 0,
        Op::Li { rd, imm } => ri(0x01, rd, 0, imm),
        Op::Add { rd, ra, rb } => rr(0x02, rd, ra, rb),
        Op::Sub { rd, ra, rb } => rr(0x03, rd, ra, rb),
        Op::And { rd, ra, rb } => rr(0x04, rd, ra, rb),
        Op::Xor { rd, ra, rb } => rr(0x05, rd, ra, rb),
        Op::Shl { rd, ra, rb } => rr(0x06, rd, ra, rb),
        Op::Shr { rd, ra, rb } => rr(0x07, rd, ra, rb),
        Op::Addi { rd, ra, imm } => ri(0x08, rd, ra, imm),
        Op::Ldw { rd, ra, imm } => ri(0x09, rd, ra, imm),
        Op::Stw { rd, ra, imm } => ri(0x0A, rd, ra, imm),
        Op::Ldb { rd, ra, imm } => ri(0x0B, rd, ra, imm),
        Op::Cmp { ra, rb } => rr(0x0C, 0, ra, rb),
        Op::B { cc, off } => {
            let c = match cc {
                Cc::Al => 0,
                Cc::Eq => 1,
                Cc::Ne => 2,
                Cc::Ltu => 3,
            };
            ri(0x0D, c, 0, off)
        }
        Op::Divu { rd, ra, rb } => rr(0x0E, rd, ra, rb),
        Op::Illegal(w) => w,
    }
}

/// Branch target of a `b*` at `pc`.
pub fn branch_target(pc: u64, off: i16) -> u64 {
    (pc as u32)
        .wrapping_add(4)
        .wrapping_add((off as i32 as u32).wrapping_mul(4)) as u64
}

/// Fetches the instruction word at `addr` (must be 4-aligned and inside code).
pub fn fetch(image: &CodeImage, addr: u64) -> Option<u32> {
    if !addr.is_multiple_of(4) {
        return None;
    }
    image
        .code_bytes(addr, 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn disasm(op: &Op, pc: u64) -> String {
    match *op {
        Op::Halt => "halt".into(),
        Op::Li { rd, imm } => format!("li r{rd}, {imm}"),
        Op::Add { rd, ra, rb } => format!("add r{rd}, r{ra}, r{rb}"),
        Op::Sub { rd, ra, rb } => format!("sub r{rd}, r{ra}, r{rb}"),
        Op::And { rd, ra, rb } => format!("and r{rd}, r{ra}, r{rb}"),
        Op::Xor { rd, ra, rb } => format!("xor r{rd}, r{ra}, r{rb}"),
        Op::Shl { rd, ra, rb } => format!("shl r{rd}, r{ra}, r{rb}"),
        Op::Shr { rd, ra, rb } => format!("shr r{rd}, r{ra}, r{rb}"),
        Op::Addi { rd, ra, imm } => format!("addi r{rd}, r{ra}, {imm}"),
        Op::Ldw { rd, ra, imm } => format!("ldw r{rd}, {imm}(r{ra})"),
        Op::Stw { rd, ra, imm } => format!("stw r{rd}, {imm}(r{ra})"),
        Op::Ldb { rd, ra, imm } => format!("ldb r{rd}, {imm}(r{ra})"),
        Op::Cmp { ra, rb } => format!("cmp r{ra}, r{rb}"),
        Op::B { cc, off } => {
            let m = match cc {
                Cc::Al => "b",
                Cc::Eq => "beq",
                Cc::Ne => "bne",
                Cc::Ltu => "bltu",
            };
            format!("{m} {:#x}", branch_target(pc, off))
        }
        Op::Divu { rd, ra, rb } => format!("divu r{rd}, r{ra}, r{rb}"),
        Op::Illegal(w) => format!(".word {w:#010x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_all_words_sample() {
        // Every decodable word re-encodes to itself modulo ignored fields.
        let mut x = 0x1234_5678u32;
        for _ in 0..100_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let op = decode(x);
            assert_eq!(decode(encode(&op)), op);
        }
    }

    #[test]
    fn branch_targets() {
        assert_eq!(branch_target(0x10, -1), 0x10);
        assert_eq!(branch_target(0x10, 0), 0x14);
        assert_eq!(branch_target(0x0, -2), 0xffff_fffc);
    }
}
