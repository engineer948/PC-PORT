// SPDX-License-Identifier: GPL-3.0-or-later
//! MIPS R5900 (PS2 Emotion Engine) integer core, step 1 of Phase 1.
//!
//! Normative spec: `docs/ARCH_MIPS.md`. This crate provides the decoder
//! ([`isa`]), the reference interpreter / oracle ([`interp`]), a simple
//! recursive-descent function discovery ([`discover`]), the lifter
//! ([`lift`], machine code → IR) and a random program generator for
//! differential fuzzing ([`fuzz`]).
//!
//! Register file (order = [`RegId`] order): `r0..r31` (i64), `hi`, `lo` (i64),
//! `pc`, `npc` (i32), `ds` (i1, "instruction at `pc` is in a delay slot"), then
//! `r0h..r31h` (i64): the upper halves of the 128-bit R5900 GPRs, then
//! `c0r0..c0r31` (i32): the COP0 (system control) registers (DECISIONS D31), then
//! `f0..f31` (i32 bit patterns): the COP1 (FPU) registers (DECISIONS D34), then
//! `vf0l, vf0h, .., vf31l, vf31h` (i64): the VU0 vector registers as two halves
//! (`l` = x,y lanes, `h` = z,w lanes, D35), then `hi1`, `lo1` (i64): the upper
//! halves of the 128-bit HI/LO (pipeline 1 of the R5900 multiplier, D36),
//! `fcr31`, `facc` (i32, FPU, D49), `vaccl`, `vacch` (i64, VU0 ACC halves) and
//! `vu0i`, `vu0q` (i32, VU0 I/Q, D51), then `vi1..vi15` (i16, VU0 integer
//! registers) and `vu0st`, `vu0mac`, `vu0clip`, `vu0r` (i32: status, MAC,
//! clip flags and R, D54), then `sa` (i32, the SA register as a byte count,
//! D66), then `clk`, `clk_limit` (i64, D83): instructions retired and the
//! clock at which lifted code leaves loops for the runtime (not R5900 state),
//! then `vu0cmsar0`, `vu0cmsar1`, `vu0tpc` (i32, D93), then `pccr`, `pcr0`,
//! `pcr1` (i32, the COP0 performance counters, D95; the core only moves them,
//! the runtime counts).

pub mod discover;
pub mod fuzz;
pub mod interp;
pub mod isa;
pub mod lift;
pub mod mmi;
pub mod mmi2;

use pc_port_core::{Arch, CodeImage, FunctionInfo, Insn, LiftError, StepResult};
use pc_port_ir::{Endian, Function, GuestState, MemModel, RegDesc, RegFile, RegId, Ty};

pub const ARCH_NAME: &str = "mips-r5900";
/// Differential-test memory size (64 KiB, little-endian).
pub const MEM_SIZE: u64 = 64 * 1024;

/// Load/fetch address error (misaligned).
pub const TRAP_ADEL: u32 = 4;
/// Store address error (misaligned).
pub const TRAP_ADES: u32 = 5;
pub const TRAP_SYSCALL: u32 = 8;
pub const TRAP_BREAK: u32 = 9;
/// Reserved / unimplemented instruction.
pub const TRAP_RI: u32 = 10;
/// Signed integer overflow (ADD/SUB/ADDI/DADD/DSUB/DADDI).
pub const TRAP_OV: u32 = 12;
/// Trap instructions (TEQ, TGEI, ...).
pub const TRAP_TR: u32 = 13;
/// Branch/jump in a branch delay slot (our definition).
pub const TRAP_UNPREDICTABLE: u32 = 0x100;
/// Instruction fetch outside the code segments.
pub const TRAP_FETCH: u32 = 0x101;
/// Start of a VU microprogram (VCALLMS/VCALLMSR, CTC2 to CMSAR1): no VU
/// microcode runs yet, so this stops the program visibly (D54).
pub const TRAP_VU: u32 = 0x102;

/// Short human-readable name of a trap code (for run reports).
pub fn trap_name(code: u32) -> Option<&'static str> {
    Some(match code {
        TRAP_ADEL => "address error (load/fetch)",
        TRAP_ADES => "address error (store)",
        TRAP_SYSCALL => "syscall",
        TRAP_BREAK => "break",
        TRAP_RI => "reserved or unimplemented instruction",
        TRAP_OV => "integer overflow",
        TRAP_TR => "trap instruction",
        TRAP_UNPREDICTABLE => "branch in a delay slot",
        TRAP_FETCH => "fetch outside the code",
        TRAP_VU => "VU microprogram start (not implemented yet)",
        _ => return None,
    })
}

/// GPR `i` (0..=31) has register id `i`.
pub const fn gpr(i: u8) -> RegId {
    RegId(i as u32)
}
pub const RA: RegId = RegId(31);
pub const HI: RegId = RegId(32);
pub const LO: RegId = RegId(33);
pub const PC: RegId = RegId(34);
pub const NPC: RegId = RegId(35);
pub const DS: RegId = RegId(36);
/// Upper 64 bits of 128-bit GPR `i` (R5900). Written only by 128-bit
/// instructions (LQ, later MMI); every other instruction leaves them unchanged.
pub const fn gpr_hi(i: u8) -> RegId {
    RegId(37 + i as u32)
}

/// COP0 register `i` (0..=31), e.g. 9 = Count, 12 = Status (32 bits each).
/// Plain storage in the CPU core: only MFC0/MTC0 read/write them; Count does
/// not advance by itself (time belongs to the runtime, DECISIONS D31).
pub const fn cop0(i: u8) -> RegId {
    RegId(69 + i as u32)
}
/// FPU register `i` (0..=31), kept as its 32-bit pattern (D34).
pub const fn fpr(i: u8) -> RegId {
    RegId(101 + i as u32)
}
/// VU0 register `vf{i}`: low half (x | y << 32) and high half (z | w << 32).
pub const fn vf_lo(i: u8) -> RegId {
    RegId(133 + 2 * i as u32)
}
pub const fn vf_hi(i: u8) -> RegId {
    RegId(134 + 2 * i as u32)
}
/// vf0 is hard-wired to (0, 0, 0, 1.0): reads give these, writes are dropped.
pub const VF0_LO: u64 = 0;
pub const VF0_HI: u64 = 0x3F80_0000_0000_0000;
pub const HI1: RegId = RegId(197);
pub const LO1: RegId = RegId(198);
/// FPU control/status register FCR31; bit 23 = condition bit C (set by
/// `c.cond.s`, read by `bc1x`). Other bits are plain storage (CTC1/CFC1).
pub const FCR31: RegId = RegId(199);
/// The FPU accumulator ACC (`adda.s`, `madd.s`, ...), a 32-bit float pattern.
pub const FACC: RegId = RegId(200);
/// VU0 accumulator ACC as two halves like `vf` (D51).
pub const VACC_LO: RegId = RegId(201);
pub const VACC_HI: RegId = RegId(202);
/// VU0 I and Q registers (32-bit float patterns, D51).
pub const VU0_I: RegId = RegId(203);
pub const VU0_Q: RegId = RegId(204);
/// VU0 integer register `vi{i}` (1..=15, 16 bits; vi0 reads 0, D54).
pub const fn vi(i: u8) -> RegId {
    RegId(204 + i as u32)
}
/// VU0 status flag (12 bits), MAC flag (16 bits), clip flag (24 bits) and R
/// register (23 bits) (D54).
pub const VU0_STATUS: RegId = RegId(220);
pub const VU0_MAC: RegId = RegId(221);
pub const VU0_CLIP: RegId = RegId(222);
pub const VU0_R: RegId = RegId(223);
/// The R5900 SA register (QFSRV shift amount), held as a byte count 0..=15
/// (D66).
pub const SA: RegId = RegId(224);
/// Instructions retired (D83): +1 for every completed step of the oracle
/// (a trapping step writes nothing, so it does not count); lifted code adds
/// the same counts. The PS2 runtime keeps its clock here while native code runs.
pub const CLK: RegId = RegId(225);
/// Clock limit for lifted code (D83): at a loop back edge (or a dynamic jump)
/// with `clk >= clk_limit` lifted code exits to the target instead of
/// continuing, so the runtime can deliver interrupts. The oracle never reads
/// it (it has no loops to leave); differential tests keep it at `u64::MAX`.
pub const CLK_LIMIT: RegId = RegId(226);
/// VU0 CMSAR0 (`vi27`, 16 bits): start address (in 8-byte units) used by
/// `VCALLMSR`; plain storage for CTC2/CFC2 register 27.
pub const VU0_CMSAR0: RegId = RegId(227);
/// VU0 CMSAR1 (`vi31`, 16 bits): last VU1 start address; written by the
/// runtime when it serves `CTC2 rt, $31`, read by CFC2 register 31.
pub const VU0_CMSAR1: RegId = RegId(228);
/// VU0 TPC (`vi26`, 16 bits): pair index after the last VU0 microprogram's
/// end (E-bit pair + its delay pair); written by the runtime (D93).
pub const VU0_TPC: RegId = RegId(229);
/// COP0 performance counter control register (D95); holds [`PCCR_MASK`] bits.
pub const PCCR: RegId = RegId(230);
/// COP0 performance counters 0 and 1 (D95).
pub const PCR0: RegId = RegId(231);
pub const PCR1: RegId = RegId(232);
/// The counter MFPC/MTPC register number `reg` selects.
pub const fn pcr(reg: u8) -> RegId {
    if reg & 1 == 0 {
        PCR0
    } else {
        PCR1
    }
}
/// Bits PCCR keeps on a real PS2 (`cpu/ee_cop0/performance`).
pub const PCCR_MASK: u32 = 0x800F_FBFE;
/// DMAC registers whose low 10 bits form CPCOND, the BC0 condition (D95).
pub const DMAC_D_STAT: u32 = 0x1000_E010;
pub const DMAC_D_PCR: u32 = 0x1000_E020;
/// CPCOND = `((!D_PCR | D_STAT) & CPCOND_MASK) == CPCOND_MASK`.
pub const CPCOND_MASK: u32 = 0x3FF;
/// CFC2 `vi19` / `vi24` read constants on a real PS2 (ps2autotests
/// `cpu/vu0_macro/transfer`, D93); writes are ignored.
pub const VU0_CR19_VALUE: u32 = 0x2E30;
pub const VU0_CR24_VALUE: u32 = 0x0C0C;
/// Valid bits of status, MAC, clip and R.
pub const VU0_STATUS_MASK: u32 = 0xFFF;
pub const VU0_MAC_MASK: u32 = 0xFFFF;
pub const VU0_CLIP_MASK: u32 = 0xFF_FFFF;
pub const VU0_R_MASK: u32 = 0x7F_FFFF;
/// FCR31 condition bit.
/// FCR31 cause + sticky bits of the R5900 FPU exception flags (D94): each
/// constant is `cause | sticky` (U 0x4000|0x8, O 0x8000|0x10, D 0x10000|0x20,
/// I 0x20000|0x40), the layout the FCR31 read mask shows.
pub const FCR31_FLAG_U: u32 = 0x4008;
pub const FCR31_FLAG_O: u32 = 0x8010;
pub const FCR31_FLAG_D: u32 = 0x1_0020;
pub const FCR31_FLAG_I: u32 = 0x2_0040;
/// Cause bits cleared by ADD/SUB/MUL/MADD-family ops (O, U) and by
/// DIV/SQRT/RSQRT (D, I) before they set their own (D94).
pub const FCR31_CAUSE_OU: u32 = 0xC000;
pub const FCR31_CAUSE_DI: u32 = 0x3_0000;
pub const FCR31_C: u32 = 1 << 23;
/// FCR0 (implementation/revision) as read by `cfc1 rt, $0` (UNVERIFIED).
pub const FCR0_VALUE: u32 = 0x2E30;
/// FCR31 bits a CFC1 returns (C, cause I/D/O/U, sticky SI/SD/SO/SU) — the
/// rest reads as [`FCR31_READ_ONES`] (real-PS2 output, D93).
pub const FCR31_READ_MASK: u32 = 0x0083_C078;
/// FCR31 bits that always read as 1 (D93).
pub const FCR31_READ_ONES: u32 = 0x0100_0001;
pub const COP0_COUNT: u8 = 9;
pub const COP0_STATUS: u8 = 12;
/// Status.EIE (bit 16), the master interrupt enable that `EI` sets and `DI`
/// clears (D119).
pub const STATUS_EIE: u32 = 0x0001_0000;

/// Float patterns that exercise the FPU edge cases (see `ps2float`).
const INTERESTING_FLOATS: [u32; 16] = [
    0x3F80_0000, // 1.0
    0xBF80_0000, // -1.0
    0x4000_0000, // 2.0
    0x3FC0_0000, // 1.5
    0x4010_0000, // 2.25
    0xC020_0000, // -2.5
    0x7F7F_FFFF, // max normal
    0xFF7F_FFFF, // -max normal
    0x0080_0000, // min normal
    0x007F_FFFF, // denormal
    0x8000_0001, // -denormal
    0x7F80_0000, // exponent 255
    0x4B00_0000, // 2^23
    0x4F00_0000, // 2^31
    0xCF00_0000, // -2^31
    0x3F00_0000, // 0.5
];

pub struct MipsArch {
    rf: RegFile,
    mm: MemModel,
}

impl Default for MipsArch {
    fn default() -> Self {
        Self::new()
    }
}

impl MipsArch {
    pub fn new() -> Self {
        let mut regs: Vec<RegDesc> = (0..32)
            .map(|i| RegDesc {
                name: format!("r{i}"),
                ty: Ty::I64,
            })
            .collect();
        for (name, ty) in [
            ("hi", Ty::I64),
            ("lo", Ty::I64),
            ("pc", Ty::I32),
            ("npc", Ty::I32),
            ("ds", Ty::I1),
        ] {
            regs.push(RegDesc {
                name: name.into(),
                ty,
            });
        }
        for i in 0..32 {
            regs.push(RegDesc {
                name: format!("r{i}h"),
                ty: Ty::I64,
            });
        }
        for i in 0..32 {
            regs.push(RegDesc {
                name: format!("c0r{i}"),
                ty: Ty::I32,
            });
        }
        for i in 0..32 {
            regs.push(RegDesc {
                name: format!("f{i}"),
                ty: Ty::I32,
            });
        }
        for i in 0..32 {
            for h in ["l", "h"] {
                regs.push(RegDesc {
                    name: format!("vf{i}{h}"),
                    ty: Ty::I64,
                });
            }
        }
        for name in ["hi1", "lo1"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I64,
            });
        }
        for name in ["fcr31", "facc"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I32,
            });
        }
        for name in ["vaccl", "vacch"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I64,
            });
        }
        for name in ["vu0i", "vu0q"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I32,
            });
        }
        for i in 1..16 {
            regs.push(RegDesc {
                name: format!("vi{i}"),
                ty: Ty::I16,
            });
        }
        for name in ["vu0st", "vu0mac", "vu0clip", "vu0r", "sa"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I32,
            });
        }
        for name in ["clk", "clk_limit"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I64,
            });
        }
        for name in ["vu0cmsar0", "vu0cmsar1", "vu0tpc", "pccr", "pcr0", "pcr1"] {
            regs.push(RegDesc {
                name: name.into(),
                ty: Ty::I32,
            });
        }
        MipsArch {
            rf: RegFile { regs, pc: PC },
            mm: MemModel::new(MEM_SIZE, Endian::Little),
        }
    }
}

impl Arch for MipsArch {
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
            bytes: w.to_le_bytes().to_vec(),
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
        interp::step(&self.mm, image, state)
    }
    /// `npc = pc + 4`, `ds = 0`; also clears `r0` (hardwired zero), which the
    /// interpreter never reads or writes anyway.
    fn sanitize_state(&self, state: &mut GuestState) {
        let pc = state.reg(PC) as u32;
        state.set_reg(&self.rf, NPC, pc.wrapping_add(4) as u64);
        state.set_reg(&self.rf, DS, 0);
        state.set_reg(&self.rf, gpr(0), 0);
        state.set_reg(&self.rf, gpr_hi(0), 0);
        // Loop exits for the runtime (D83) are not oracle behaviour; their own
        // test (`tests/clock.rs`) compares them with an oracle prefix.
        state.set_reg(&self.rf, CLK_LIMIT, u64::MAX);
        // CPCOND (D95) is rarely true with random memory: make it true in
        // about 1 state in 4 (a deterministic function of D_STAT).
        let word = |mem: &[u8], a: u32| {
            let o = a as usize & (MEM_SIZE as usize - 1);
            u32::from_le_bytes(mem[o..o + 4].try_into().expect("4 bytes"))
        };
        let stat = word(&state.mem, DMAC_D_STAT);
        if (stat ^ (stat >> 13)) & 3 == 0 {
            let pcr = word(&state.mem, DMAC_D_PCR);
            let o = DMAC_D_STAT as usize & (MEM_SIZE as usize - 1);
            let v = stat | (!pcr & CPCOND_MASK);
            state.mem[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        // Random FPU values are mostly garbage patterns, which would make
        // compares almost never true: swap about 1 in 4 for an interesting
        // float (a deterministic function of the random value).
        for r in (0..32).map(fpr).chain([FACC]) {
            let v = state.reg(r) as u32;
            if v != 0 && (v ^ (v >> 13)) & 3 == 0 {
                let t = INTERESTING_FLOATS[((v >> 20) & 15) as usize];
                state.set_reg(&self.rf, r, t as u64);
            }
        }
        // The same for VU0 lanes (vf1..vf31, ACC halves) and I/Q.
        let pick = |v: u32| {
            if v != 0 && (v ^ (v >> 13)) & 3 == 0 {
                INTERESTING_FLOATS[((v >> 20) & 15) as usize]
            } else {
                v
            }
        };
        for r in [VU0_I, VU0_Q] {
            let v = pick(state.reg(r) as u32);
            state.set_reg(&self.rf, r, v as u64);
        }
        // Flag registers only hold their valid bits (D54).
        for (r, m) in [
            (VU0_STATUS, VU0_STATUS_MASK),
            (VU0_MAC, VU0_MAC_MASK),
            (VU0_CLIP, VU0_CLIP_MASK),
            (VU0_R, VU0_R_MASK),
            (VU0_CMSAR0, 0xFFFF),
            (VU0_CMSAR1, 0xFFFF),
            (VU0_TPC, 0xFFFF),
            (PCCR, PCCR_MASK),
            (SA, mmi2::SA_MASK),
        ] {
            let v = state.reg(r) & m as u64;
            state.set_reg(&self.rf, r, v);
        }
        let halves = (1..32)
            .flat_map(|i| [vf_lo(i), vf_hi(i)])
            .chain([VACC_LO, VACC_HI]);
        for r in halves {
            let v = state.reg(r);
            let lo = pick(v as u32) as u64;
            let hi = pick((v >> 32) as u32) as u64;
            state.set_reg(&self.rf, r, lo | hi << 32);
        }
    }
}
