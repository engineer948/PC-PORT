// SPDX-License-Identifier: GPL-3.0-or-later
//! "Toy": an imaginary 15-instruction CPU that proves the PC-PORT pipeline end
//! to end (loader → decoder → reference interpreter → function discovery →
//! lifter → IR → C → differential tests) before any real console CPU exists.
//!
//! ## ISA
//! - 16 × 32-bit registers `r0..r15`; `r0` reads as 0 and ignores writes.
//! - Flags `z` (equal) and `c` (unsigned less-than), set only by `cmp`.
//! - 32-bit big-endian instruction words: `op[31:24] rd[23:20] ra[19:16]`
//!   then `rb[15:12]` (register forms) or `imm16[15:0]`.
//! - Harvard: code lives in the image's executable segment; data memory is a
//!   separate 4 KiB big-endian space (addresses wrap, see `MemModel`).
//!
//! | op | mnemonic | semantics |
//! |----|----------|-----------|
//! | 00 | `halt` | stop (PC stays at the `halt`) |
//! | 01 | `li rd, simm` | rd = sext(imm16) |
//! | 02 | `add rd, ra, rb` | rd = ra + rb |
//! | 03 | `sub rd, ra, rb` | rd = ra - rb |
//! | 04 | `and rd, ra, rb` | rd = ra & rb |
//! | 05 | `xor rd, ra, rb` | rd = ra ^ rb |
//! | 06 | `shl rd, ra, rb` | rd = ra << (rb & 31) |
//! | 07 | `shr rd, ra, rb` | rd = ra >> (rb & 31) (logical) |
//! | 08 | `addi rd, ra, simm` | rd = ra + sext(imm16) |
//! | 09 | `ldw rd, simm(ra)` | rd = mem32[ra + sext(imm16)] |
//! | 0A | `stw rd, simm(ra)` | mem32[ra + sext(imm16)] = rd |
//! | 0B | `ldb rd, simm(ra)` | rd = zext(mem8[ra + sext(imm16)]) |
//! | 0C | `cmp ra, rb` | z = (ra == rb); c = (ra <u rb) |
//! | 0D | `b{al,eq,ne,ltu} off` | cond in rd field (0..3); target = pc + 4 + sext(imm16)*4 |
//! | 0E | `divu rd, ra, rb` | rd = rb == 0 ? 0 : ra / rb |
//!
//! Anything else (or a branch condition > 3) traps with code
//! [`TRAP_ILLEGAL`] and PC left at the faulting instruction.

pub mod asm;
pub mod discover;
pub mod format;
pub mod fuzz;
pub mod interp;
pub mod isa;
pub mod lift;

use pc_port_core::{Arch, CodeImage, FunctionInfo, Insn, LiftError, StepResult};
use pc_port_ir::{Endian, Function, GuestState, MemModel, RegDesc, RegFile, RegId, Ty};

pub const ARCH_NAME: &str = "toy";
pub const TRAP_ILLEGAL: u32 = 1;
pub const TRAP_FETCH: u32 = 2;
pub const MEM_SIZE: u64 = 4096;

/// Register ids in the [`RegFile`]: r0..r15 = 0..15, then pc, z, c.
pub const PC: RegId = RegId(16);
pub const Z: RegId = RegId(17);
pub const C: RegId = RegId(18);

pub struct ToyArch {
    rf: RegFile,
    mm: MemModel,
}

impl Default for ToyArch {
    fn default() -> Self {
        Self::new()
    }
}

impl ToyArch {
    pub fn new() -> Self {
        let mut regs: Vec<RegDesc> = (0..16)
            .map(|i| RegDesc {
                name: format!("r{i}"),
                ty: Ty::I32,
            })
            .collect();
        regs.push(RegDesc {
            name: "pc".into(),
            ty: Ty::I32,
        });
        regs.push(RegDesc {
            name: "z".into(),
            ty: Ty::I1,
        });
        regs.push(RegDesc {
            name: "c".into(),
            ty: Ty::I1,
        });
        ToyArch {
            rf: RegFile { regs, pc: PC },
            mm: MemModel::new(MEM_SIZE, Endian::Big),
        }
    }
}

impl Arch for ToyArch {
    fn name(&self) -> &'static str {
        ARCH_NAME
    }
    fn reg_file(&self) -> &RegFile {
        &self.rf
    }
    fn mem_model(&self) -> &MemModel {
        &self.mm
    }
    fn decode(&self, image: &CodeImage, addr: u64) -> Option<Insn> {
        let w = isa::fetch(image, addr)?;
        Some(Insn {
            addr,
            size: 4,
            bytes: w.to_be_bytes().to_vec(),
            text: isa::disasm(&isa::decode(w), addr),
        })
    }
    fn discover_functions(&self, image: &CodeImage) -> Vec<FunctionInfo> {
        discover::discover(image)
    }
    fn lift_function(&self, image: &CodeImage, f: &FunctionInfo) -> Result<Function, LiftError> {
        lift::lift(image, f)
    }
    fn step(&self, image: &CodeImage, state: &mut GuestState) -> StepResult {
        interp::step(&self.rf, &self.mm, image, state)
    }
}
