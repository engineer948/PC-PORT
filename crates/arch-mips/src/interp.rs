// SPDX-License-Identifier: GPL-3.0-or-later
//! Reference interpreter (the oracle) for the R5900 integer core, exactly per
//! `docs/ARCH_MIPS.md` §3–§4. Written to be obviously correct, not fast: plain
//! Rust integer ops. It deliberately does NOT reuse the IR evaluator.
//!
//! Every instruction first computes everything that can trap and only then
//! writes state, so a trap leaves the state untouched.

use crate::isa::{
    self, Alu3, AluImm, Bc1, Br1, Br2, Div, Fpu, Mem, Mul, Op, Shift, ShiftV, TrapI, TrapR,
};
use crate::{
    DS, HI, HI1, LO, LO1, NPC, PC, RA, TRAP_ADEL, TRAP_ADES, TRAP_BREAK, TRAP_FETCH, TRAP_OV,
    TRAP_RI, TRAP_SYSCALL, TRAP_TR,
};
use pc_port_core::{CodeImage, StepResult};
use pc_port_ir::{GuestState, MemModel};

/// Sign-extends the low 32 bits of `x` to 64 bits.
pub fn sx32(x: u64) -> u64 {
    x as u32 as i32 as i64 as u64
}

/// Reads GPR `i` (r0 always reads 0).
fn gpr(st: &GuestState, i: u8) -> u64 {
    if i == 0 {
        0
    } else {
        st.regs[i as usize]
    }
}

/// Reads the upper 64 bits of 128-bit GPR `i` (r0 reads 0).
fn gpr_hi(st: &GuestState, i: u8) -> u64 {
    if i == 0 {
        0
    } else {
        st.regs[crate::gpr_hi(i).0 as usize]
    }
}

/// Reads VU0 register `vf{i}` as (low, high) halves; vf0 is constant.
fn vf(st: &GuestState, i: u8) -> (u64, u64) {
    if i == 0 {
        (crate::VF0_LO, crate::VF0_HI)
    } else {
        (st.reg(crate::vf_lo(i)), st.reg(crate::vf_hi(i)))
    }
}

/// Writes VU0 register `vf{i}` (writes to vf0 are ignored).
fn set_vf(st: &mut GuestState, i: u8, lo: u64, hi: u64) {
    if i != 0 {
        st.regs[crate::vf_lo(i).0 as usize] = lo;
        st.regs[crate::vf_hi(i).0 as usize] = hi;
    }
}

/// Reads VU0 integer register `vi{i}` (vi0 reads 0).
fn vi(st: &GuestState, i: u8) -> u16 {
    if i & 15 == 0 {
        0
    } else {
        st.reg(crate::vi(i & 15)) as u16
    }
}

/// Writes `vi{i}` (writes to vi0 are dropped).
fn set_vi(st: &mut GuestState, i: u8, v: u16) {
    if i & 15 != 0 {
        st.regs[crate::vi(i & 15).0 as usize] = v as u64;
    }
}

/// CFC2: value of VU0 control register `rd` (D54).
fn cfc2_value(st: &GuestState, rd: u8) -> u32 {
    match rd {
        0..=15 => vi(st, rd) as u32,
        16 => st.reg(crate::VU0_STATUS) as u32,
        17 => st.reg(crate::VU0_MAC) as u32,
        18 => st.reg(crate::VU0_CLIP) as u32,
        20 => st.reg(crate::VU0_R) as u32,
        21 => st.reg(crate::VU0_I) as u32,
        22 => st.reg(crate::VU0_Q) as u32,
        19 => crate::VU0_CR19_VALUE,
        24 => crate::VU0_CR24_VALUE,
        26 => st.reg(crate::VU0_TPC) as u32,
        27 => st.reg(crate::VU0_CMSAR0) as u32,
        31 => st.reg(crate::VU0_CMSAR1) as u32,
        _ => 0,
    }
}

/// CTC2 to control register `rd` (not 31, which traps; D54).
fn ctc2(st: &mut GuestState, rd: u8, v: u32) {
    let put = |st: &mut GuestState, r: pc_port_ir::RegId, v: u32| st.regs[r.0 as usize] = v as u64;
    match rd {
        0..=15 => set_vi(st, rd, v as u16),
        16 => {
            let old = st.reg(crate::VU0_STATUS) as u32;
            put(st, crate::VU0_STATUS, (old & 0x3F) | (v & 0xFC0));
        }
        18 => put(st, crate::VU0_CLIP, v & crate::VU0_CLIP_MASK),
        20 => put(st, crate::VU0_R, v & crate::VU0_R_MASK),
        21 => put(st, crate::VU0_I, v),
        22 => put(st, crate::VU0_Q, v),
        27 => put(st, crate::VU0_CMSAR0, v & 0xFFFF),
        _ => {}
    }
}

/// VU0 move/convert `ft.dest = op(fs)` (D54).
fn vu_unary(st: &mut GuestState, op: isa::VuUnary, dest: u8, ft: u8, fs: u8) {
    use pc_port_ir::ps2vu as vu;
    let (lo, hi) = vf(st, fs);
    let s = vu::from_halves(lo, hi);
    let r: vu::Vec4 = match op {
        isa::VuUnary::Move => s,
        isa::VuUnary::Mr32 => [s[1], s[2], s[3], s[0]],
        isa::VuUnary::Abs => s.map(|x| x & 0x7FFF_FFFF),
        isa::VuUnary::Itof(n) => s.map(|x| vu::itof(x, vu::FIX_SHIFTS[n as usize & 3])),
        isa::VuUnary::Ftoi(n) => s.map(|x| vu::ftoi(x, vu::FIX_SHIFTS[n as usize & 3])),
    };
    let (olo, ohi) = vf(st, ft);
    let (lo, hi) = vu::to_halves(vu::merge(vu::from_halves(olo, ohi), r, dest));
    set_vf(st, ft, lo, hi);
}

/// PMFHL: packs (low 64, high 64) of the result from LO/HI and LO1/HI1.
/// LW: low words; UW: upper words; LH: the low halfword of each word;
/// SLW/SH: saturated (D66, `mmi2::pmfhl_sat`).
pub fn pmfhl(fmt: u8, lo: u64, hi: u64, lo1: u64, hi1: u64) -> (u64, u64) {
    let pack = |l: u64, h: u64| -> u64 {
        match fmt {
            2 | 4 => crate::mmi2::pmfhl_sat(fmt, l, h),
            0 => (l & 0xFFFF_FFFF) | (h << 32),
            1 => (l >> 32) | (h & 0xFFFF_FFFF_0000_0000),
            _ => {
                (l & 0xFFFF)
                    | ((l >> 32) & 0xFFFF) << 16
                    | (h & 0xFFFF) << 32
                    | ((h >> 32) & 0xFFFF) << 48
            }
        }
    };
    (pack(lo, hi), pack(lo1, hi1))
}

/// Writes GPR `i` (writes to r0 are ignored).
fn set_gpr(st: &mut GuestState, i: u8, v: u64) {
    if i != 0 {
        st.regs[i as usize] = v;
    }
}

/// The 128-bit GPR `i` (r0 reads 0).
fn gpr128(st: &GuestState, i: u8) -> u128 {
    gpr(st, i) as u128 | (gpr_hi(st, i) as u128) << 64
}

/// Writes all 128 bits of GPR `i` (r0: nothing).
fn set_gpr128(st: &mut GuestState, i: u8, v: u128) {
    if i != 0 {
        set_gpr(st, i, v as u64);
        st.regs[crate::gpr_hi(i).0 as usize] = (v >> 64) as u64;
    }
}

fn set(st: &mut GuestState, id: pc_port_ir::RegId, v: u64) {
    st.regs[id.0 as usize] = v;
}

/// Normal sequential advance: `pc = npc; npc = npc + 4; ds = 0`.
fn advance(st: &mut GuestState) {
    tick(st);
    let npc = st.reg(NPC) as u32;
    set(st, PC, npc as u64);
    set(st, NPC, npc.wrapping_add(4) as u64);
    set(st, DS, 0);
}

/// One completed step: `clk += 1` (D83).
fn tick(st: &mut GuestState) {
    let c = crate::CLK.0 as usize;
    st.regs[c] = st.regs[c].wrapping_add(1);
}

/// Memory-mapped devices (e.g. PS2 hardware registers, scratchpad). The
/// interpreter asks the bus first for every data access; addresses it does not
/// claim go to guest RAM. Device accesses are not part of the differential
/// tests (the IR/C layers have no bus), see DECISIONS D38.
pub trait Bus {
    /// `Some(value)` if `addr` (a 32-bit guest address) belongs to a device.
    fn read(&mut self, mem: &mut [u8], addr: u32, bytes: u32) -> Option<u64>;
    /// `true` if `addr` belongs to a device (the write was handled). `mem` is
    /// guest RAM, e.g. for DMA.
    fn write(&mut self, mem: &mut [u8], addr: u32, bytes: u32, v: u64) -> bool;
}

/// A bus without devices: every access goes to RAM.
pub struct NoBus;
impl Bus for NoBus {
    fn read(&mut self, _: &mut [u8], _: u32, _: u32) -> Option<u64> {
        None
    }
    fn write(&mut self, _: &mut [u8], _: u32, _: u32, _: u64) -> bool {
        false
    }
}

struct MemBus<'a> {
    mm: &'a MemModel,
    bus: &'a mut dyn Bus,
}

impl MemBus<'_> {
    fn read(&mut self, st: &mut GuestState, a: u64, n: u32) -> u64 {
        match self.bus.read(&mut st.mem, a as u32, n) {
            Some(v) => v,
            None => st.read(self.mm, a, n),
        }
    }
    fn write(&mut self, st: &mut GuestState, a: u64, n: u32, v: u64) {
        if !self.bus.write(&mut st.mem, a as u32, n, v) {
            st.write(self.mm, a, n, v);
        }
    }
}

pub fn step(mm: &MemModel, image: &CodeImage, st: &mut GuestState) -> StepResult {
    step_bus(mm, image, st, &mut NoBus)
}

/// [`step`] with memory-mapped devices.
pub fn step_bus(
    mm: &MemModel,
    image: &CodeImage,
    st: &mut GuestState,
    bus: &mut dyn Bus,
) -> StepResult {
    let pc = st.reg(PC) as u32;
    if !pc.is_multiple_of(4) {
        return StepResult::Trap(TRAP_ADEL);
    }
    let Some(word) = isa::fetch(image, pc as u64) else {
        return StepResult::Trap(TRAP_FETCH);
    };
    let op = isa::decode(word);
    if op == Op::Eret {
        eret(st);
        return StepResult::Continue;
    }
    if op.is_branch() {
        // A branch in a delay slot is not a trap on the R5900 (D94): the
        // classic pc/npc rules below give the real-PS2 results.
        return branch(image, &mut MemBus { mm, bus }, st, pc, &op);
    }
    match exec(&mut MemBus { mm, bus }, st, &op) {
        Ok(()) => {
            advance(st);
            StepResult::Continue
        }
        Err(code) => StepResult::Trap(code),
    }
}

/// `ERET` (D102): no delay slot, jumps at once.
fn eret(st: &mut GuestState) {
    let status = crate::cop0(12);
    let s = st.reg(status);
    let (target, s) = if s & 4 != 0 {
        (st.reg(crate::cop0(30)), s & !4)
    } else {
        (st.reg(crate::cop0(14)), s & !2)
    };
    let t = target as u32;
    set(st, status, s);
    set(st, PC, t as u64);
    set(st, NPC, t.wrapping_add(4) as u64);
    set(st, DS, 0);
}

/// Executes a non-branch instruction. `Err(code)` = trap, nothing written.
fn exec(m: &mut MemBus, st: &mut GuestState, op: &Op) -> Result<(), u32> {
    match *op {
        Op::Alu3 { op, rd, rs, rt } => {
            let a = gpr(st, rs);
            let b = gpr(st, rt);
            let v = match op {
                Alu3::Add => {
                    let r = (a as i32).checked_add(b as i32).ok_or(TRAP_OV)?;
                    r as i64 as u64
                }
                Alu3::Addu => sx32((a as u32).wrapping_add(b as u32) as u64),
                Alu3::Sub => {
                    let r = (a as i32).checked_sub(b as i32).ok_or(TRAP_OV)?;
                    r as i64 as u64
                }
                Alu3::Subu => sx32((a as u32).wrapping_sub(b as u32) as u64),
                Alu3::And => a & b,
                Alu3::Or => a | b,
                Alu3::Xor => a ^ b,
                Alu3::Nor => !(a | b),
                Alu3::Slt => ((a as i64) < (b as i64)) as u64,
                Alu3::Sltu => (a < b) as u64,
                Alu3::Dadd => (a as i64).checked_add(b as i64).ok_or(TRAP_OV)? as u64,
                Alu3::Daddu => a.wrapping_add(b),
                Alu3::Dsub => (a as i64).checked_sub(b as i64).ok_or(TRAP_OV)? as u64,
                Alu3::Dsubu => a.wrapping_sub(b),
                Alu3::Movz => {
                    if b == 0 {
                        set_gpr(st, rd, a);
                    }
                    return Ok(());
                }
                Alu3::Movn => {
                    if b != 0 {
                        set_gpr(st, rd, a);
                    }
                    return Ok(());
                }
            };
            set_gpr(st, rd, v);
        }
        Op::Shift { op, rd, rt, sa } => {
            let x = gpr(st, rt);
            let sa = sa as u32;
            let v = match op {
                Shift::Sll => sx32(((x as u32) << sa) as u64),
                Shift::Srl => sx32(((x as u32) >> sa) as u64),
                Shift::Sra => ((x as u32 as i32) >> sa) as i64 as u64,
                Shift::Dsll => x << sa,
                Shift::Dsrl => x >> sa,
                Shift::Dsra => ((x as i64) >> sa) as u64,
                Shift::Dsll32 => x << (sa + 32),
                Shift::Dsrl32 => x >> (sa + 32),
                Shift::Dsra32 => ((x as i64) >> (sa + 32)) as u64,
            };
            set_gpr(st, rd, v);
        }
        Op::ShiftV { op, rd, rt, rs } => {
            let x = gpr(st, rt);
            let s = gpr(st, rs);
            let v = match op {
                ShiftV::Sllv => sx32(((x as u32) << (s & 31)) as u64),
                ShiftV::Srlv => sx32(((x as u32) >> (s & 31)) as u64),
                ShiftV::Srav => ((x as u32 as i32) >> (s & 31)) as i64 as u64,
                ShiftV::Dsllv => x << (s & 63),
                ShiftV::Dsrlv => x >> (s & 63),
                ShiftV::Dsrav => ((x as i64) >> (s & 63)) as u64,
            };
            set_gpr(st, rd, v);
        }
        Op::AluImm { op, rt, rs, imm } => {
            let a = gpr(st, rs);
            let sext = imm as i16 as i64 as u64;
            let zext = imm as u64;
            let v = match op {
                AluImm::Addi => {
                    let r = (a as i32).checked_add(imm as i16 as i32).ok_or(TRAP_OV)?;
                    r as i64 as u64
                }
                AluImm::Addiu => sx32((a as u32).wrapping_add(sext as u32) as u64),
                AluImm::Slti => ((a as i64) < (sext as i64)) as u64,
                AluImm::Sltiu => (a < sext) as u64,
                AluImm::Andi => a & zext,
                AluImm::Ori => a | zext,
                AluImm::Xori => a ^ zext,
                AluImm::Daddi => (a as i64).checked_add(sext as i64).ok_or(TRAP_OV)? as u64,
                AluImm::Daddiu => a.wrapping_add(sext),
            };
            set_gpr(st, rt, v);
        }
        Op::Lui { rt, imm } => set_gpr(st, rt, sx32((imm as u64) << 16)),
        Op::Mul { op, rd, rs, rt } => {
            let (op, p1) = op.split();
            let (hi_r, lo_r) = if p1 { (HI1, LO1) } else { (HI, LO) };
            let a = gpr(st, rs) as u32;
            let b = gpr(st, rt) as u32;
            let product: u64 = match op {
                Mul::Mult | Mul::Madd => ((a as i32 as i64) * (b as i32 as i64)) as u64,
                _ => (a as u64) * (b as u64),
            };
            let result = match op {
                Mul::Madd | Mul::Maddu => {
                    let acc = ((st.reg(hi_r) as u32 as u64) << 32) | (st.reg(lo_r) as u32 as u64);
                    acc.wrapping_add(product)
                }
                _ => product,
            };
            let lo = sx32(result);
            let hi = sx32(result >> 32);
            set(st, lo_r, lo);
            set(st, hi_r, hi);
            set_gpr(st, rd, lo);
        }
        Op::Div { op, rs, rt } => {
            let (op, p1) = op.split();
            let (hi_r, lo_r) = if p1 { (HI1, LO1) } else { (HI, LO) };
            let (a, b) = (gpr(st, rs) as u32, gpr(st, rt) as u32);
            // Divide-by-zero results UNVERIFIED (docs/ARCH_MIPS.md §4).
            let (q, r) = if op == Div::Div {
                let (q, r) = crate::mmi2::sdiv32(a as i32, b as i32);
                (q as u32, r as u32)
            } else {
                crate::mmi2::udiv32(a, b)
            };
            set(st, lo_r, q as i32 as i64 as u64);
            set(st, hi_r, r as i32 as i64 as u64);
        }
        Op::Pperm { op, rd, rs, rt } => {
            let v = crate::mmi2::perm(op, gpr128(st, rs), gpr128(st, rt));
            set_gpr128(st, rd, v);
        }
        Op::Pshift { op, rd, rt, sa } => {
            let v = crate::mmi2::shift(op, gpr128(st, rt), sa);
            set_gpr128(st, rd, v);
        }
        Op::Philo { op, rd, rs, rt } => {
            let lo = st.reg(LO) as u128 | (st.reg(LO1) as u128) << 64;
            let hi = st.reg(HI) as u128 | (st.reg(HI1) as u128) << 64;
            let r = crate::mmi2::hilo(op, gpr128(st, rs), gpr128(st, rt), lo, hi);
            st.regs[LO.0 as usize] = r.lo as u64;
            st.regs[LO1.0 as usize] = (r.lo >> 64) as u64;
            st.regs[HI.0 as usize] = r.hi as u64;
            st.regs[HI1.0 as usize] = (r.hi >> 64) as u64;
            if let Some(v) = r.rd {
                set_gpr128(st, rd, v);
            }
        }
        Op::Qfsrv { rd, rs, rt } => {
            let sa = st.reg(crate::SA) as u32;
            let v = crate::mmi2::qfsrv(gpr128(st, rs), gpr128(st, rt), sa);
            set_gpr128(st, rd, v);
        }
        Op::Mfsa { rd } => set_gpr(st, rd, st.reg(crate::SA) & crate::mmi2::SA_MASK as u64),
        Op::Mtsa { rs } => set(st, crate::SA, gpr(st, rs) & crate::mmi2::SA_MASK as u64),
        Op::Mtsab { rs, imm } => set(st, crate::SA, crate::mmi2::mtsab(gpr(st, rs), imm) as u64),
        Op::Mtsah { rs, imm } => set(st, crate::SA, crate::mmi2::mtsah(gpr(st, rs), imm) as u64),
        Op::Mfhi1 { rd } => set_gpr(st, rd, st.reg(HI1)),
        Op::Mflo1 { rd } => set_gpr(st, rd, st.reg(LO1)),
        Op::Mthi1 { rs } => st.regs[HI1.0 as usize] = gpr(st, rs),
        Op::Mtlo1 { rs } => st.regs[LO1.0 as usize] = gpr(st, rs),
        Op::Pmfhl { rd, fmt } => {
            let (l, h) = pmfhl(fmt, st.reg(LO), st.reg(HI), st.reg(LO1), st.reg(HI1));
            if rd != 0 {
                set_gpr(st, rd, l);
                st.regs[crate::gpr_hi(rd).0 as usize] = h;
            }
        }
        Op::Mmi { op, rd, rs, rt } => {
            let l = crate::mmi::half(op, gpr(st, rs), gpr(st, rt));
            let h = crate::mmi::half(op, gpr_hi(st, rs), gpr_hi(st, rt));
            if rd != 0 {
                set_gpr(st, rd, l);
                st.regs[crate::gpr_hi(rd).0 as usize] = h;
            }
        }
        Op::Plzcw { rd, rs } => set_gpr(st, rd, crate::mmi::plzcw(gpr(st, rs))),
        Op::Pmthl { rs } => {
            // LW: word 0 → LO[31:0], 1 → HI[31:0], 2 → LO1[31:0], 3 → HI1[31:0];
            // the upper words of LO/HI/LO1/HI1 are kept.
            let (l, h) = (gpr(st, rs), gpr_hi(st, rs));
            let put = |old: u64, w: u64| (old & 0xFFFF_FFFF_0000_0000) | (w & 0xFFFF_FFFF);
            st.regs[LO.0 as usize] = put(st.reg(LO), l);
            st.regs[HI.0 as usize] = put(st.reg(HI), l >> 32);
            st.regs[LO1.0 as usize] = put(st.reg(LO1), h);
            st.regs[HI1.0 as usize] = put(st.reg(HI1), h >> 32);
        }
        Op::Mfc1 { rt, fs } => {
            let v = st.reg(crate::fpr(fs));
            set_gpr(st, rt, sx32(v));
        }
        Op::Cfc1 { rt, fs } => {
            // D93: fs 0..15 read FCR0, 16..31 read FCR31 (masked).
            let v = if fs < 16 {
                crate::FCR0_VALUE
            } else {
                st.reg(crate::FCR31) as u32 & crate::FCR31_READ_MASK | crate::FCR31_READ_ONES
            };
            set_gpr(st, rt, sx32(v as u64));
        }
        Op::Ctc1 { rt, fs } => {
            if fs >= 16 {
                set(st, crate::FCR31, gpr(st, rt) as u32 as u64);
            }
        }
        Op::Fpu { op, fd, fs, ft } => fpu(st, op, fd, fs, ft),
        Op::Vu {
            op,
            src,
            acc,
            dest,
            fd,
            fs,
            ft,
        } => vu_upper(st, op, src, acc, dest, fd, fs, ft),
        Op::VuUn { op, dest, ft, fs } => vu_unary(st, op, dest, ft, fs),
        Op::VuClip { fs, ft } => {
            use pc_port_ir::ps2vu as vu;
            let (lo, hi) = vf(st, fs);
            let w = vf(st, ft).1 >> 32;
            let bits = vu::clip_bits(vu::from_halves(lo, hi), w as u32);
            let c = vu::clip_update(st.reg(crate::VU0_CLIP) as u32, bits);
            set(st, crate::VU0_CLIP, c as u64);
        }
        Op::VuDiv {
            op,
            fs,
            fsf,
            ft,
            ftf,
        } => {
            use pc_port_ir::ps2vu as vu;
            let s = vu::from_halves(vf(st, fs).0, vf(st, fs).1)[fsf as usize & 3];
            let t = vu::from_halves(vf(st, ft).0, vf(st, ft).1)[ftf as usize & 3];
            let (q, inv, d) = vu::div_unit(op, s, t);
            set(st, crate::VU0_Q, q as u64);
            let stv = vu::status_div(st.reg(crate::VU0_STATUS) as u32, inv, d);
            set(st, crate::VU0_STATUS, stv as u64);
        }
        Op::VuNop { .. } => {}
        Op::VuMtir { it, fs, fsf } => {
            let (lo, hi) = vf(st, fs);
            let lane = pc_port_ir::ps2vu::from_halves(lo, hi)[fsf as usize & 3];
            set_vi(st, it, lane as u16);
        }
        Op::VuMfir { dest, ft, is } => {
            use pc_port_ir::ps2vu as vu;
            let v = vi(st, is) as i16 as i32 as u32;
            let (lo, hi) = vf(st, ft);
            let (lo, hi) = vu::to_halves(vu::merge(vu::from_halves(lo, hi), [v; 4], dest));
            set_vf(st, ft, lo, hi);
        }
        Op::VuMem {
            op,
            dest,
            vf: t,
            vi: r,
        } => {
            use isa::VuMemOp as M;
            // Pre-decrement (LQD/SQD) before the access, post-increment
            // (LQI/SQI) after it; register 0 never changes (D93).
            if matches!(op, M::Lqd | M::Sqd) && r & 15 != 0 {
                let v = vi(st, r).wrapping_sub(1);
                set_vi(st, r, v);
            }
            let a = (isa::VU0_MEM_BASE + ((vi(st, r) as u32 * 16) & 0xFFF)) as u64;
            match op {
                M::Ilwr | M::Iswr => {
                    if let Some(l) = (0..4).find(|&l| dest & pc_port_ir::ps2vu::lane_bit(l) != 0) {
                        if op == M::Ilwr {
                            let w = m.read(st, a + 4 * l as u64, 4);
                            set_vi(st, t, w as u16);
                        } else {
                            let v = vi(st, t) as u64;
                            for l in (0..4).filter(|&l| dest & pc_port_ir::ps2vu::lane_bit(l) != 0)
                            {
                                m.write(st, a + 4 * l as u64, 4, v);
                            }
                        }
                    }
                }
                M::Sqi | M::Sqd => {
                    let (lo, hi) = vf(st, t);
                    let v = pc_port_ir::ps2vu::from_halves(lo, hi);
                    for l in (0..4).filter(|&l| dest & pc_port_ir::ps2vu::lane_bit(l) != 0) {
                        m.write(st, a + 4 * l as u64, 4, v[l] as u64);
                    }
                }
                M::Lqi | M::Lqd => {
                    let (lo, hi) = (m.read(st, a, 8), m.read(st, a + 8, 8));
                    let (olo, ohi) = vf(st, t);
                    let (lo, hi) = pc_port_ir::ps2vu::to_halves(pc_port_ir::ps2vu::merge(
                        pc_port_ir::ps2vu::from_halves(olo, ohi),
                        pc_port_ir::ps2vu::from_halves(lo, hi),
                        dest,
                    ));
                    set_vf(st, t, lo, hi);
                }
            }
            if matches!(op, M::Lqi | M::Sqi) && r & 15 != 0 {
                let v = vi(st, r).wrapping_add(1);
                set_vi(st, r, v);
            }
        }
        Op::VuR {
            op,
            dest,
            ft,
            fs,
            fsf,
        } => {
            use pc_port_ir::ps2vu as vu;
            let rv = st.reg(crate::VU0_R) as u32;
            let (lo, hi) = vf(st, fs);
            let x = vu::from_halves(lo, hi)[fsf as usize & 3] & 0x7F_FFFF;
            match op {
                isa::VuROp::Init => st.regs[crate::VU0_R.0 as usize] = x as u64,
                isa::VuROp::Xor => st.regs[crate::VU0_R.0 as usize] = ((rv ^ x) & 0x7F_FFFF) as u64,
                isa::VuROp::Next | isa::VuROp::Get => {
                    let rv = if op == isa::VuROp::Next {
                        let n = isa::vu_rnext(rv);
                        st.regs[crate::VU0_R.0 as usize] = n as u64;
                        n
                    } else {
                        rv
                    };
                    let f = 0x3F80_0000 | rv;
                    let (olo, ohi) = vf(st, ft);
                    let (lo, hi) =
                        vu::to_halves(vu::merge(vu::from_halves(olo, ohi), [f; 4], dest));
                    set_vf(st, ft, lo, hi);
                }
            }
        }
        Op::VuIalu { op, id, is, it } => {
            let (a, b) = (vi(st, is), vi(st, it));
            let r = match op {
                isa::VuIalu::Add => a.wrapping_add(b),
                isa::VuIalu::Sub => a.wrapping_sub(b),
                isa::VuIalu::And => a & b,
                isa::VuIalu::Or => a | b,
            };
            set_vi(st, id, r);
        }
        Op::VuIaddi { it, is, imm } => {
            let r = vi(st, is).wrapping_add(imm as i16 as u16);
            set_vi(st, it, r);
        }
        Op::VuCallms { .. } | Op::VuCallmsr => return Err(crate::TRAP_VU),
        Op::Cfc2 { rt, rd, .. } => {
            let v = cfc2_value(st, rd);
            set_gpr(st, rt, sx32(v as u64));
        }
        Op::Ctc2 { rt, rd, .. } => {
            if rd == 31 {
                return Err(crate::TRAP_VU);
            }
            ctc2(st, rd, gpr(st, rt) as u32);
        }
        Op::Mtc1 { rt, fs } => {
            let v = gpr(st, rt) as u32 as u64;
            st.regs[crate::fpr(fs).0 as usize] = v;
        }
        Op::Mfc0 { rt, rd } => {
            // Count is the instruction clock including this step (D106).
            let v = if rd == crate::COP0_COUNT {
                st.reg(crate::CLK).wrapping_add(1)
            } else {
                st.reg(crate::cop0(rd))
            };
            set_gpr(st, rt, sx32(v));
        }
        Op::Mtc0 { rt, rd } => {
            let v = gpr(st, rt) as u32 as u64;
            st.regs[crate::cop0(rd).0 as usize] = v;
        }
        Op::Mfps { rt, .. } => {
            let v = st.reg(crate::PCCR);
            set_gpr(st, rt, sx32(v));
        }
        Op::Mtps { rt, reg } => {
            if reg == 0 {
                let v = gpr(st, rt) as u32 & crate::PCCR_MASK;
                st.regs[crate::PCCR.0 as usize] = v as u64;
            }
        }
        Op::Mfpc { rt, reg } => {
            let v = st.reg(crate::pcr(reg));
            set_gpr(st, rt, sx32(v));
        }
        Op::Mtpc { rt, reg } => {
            let v = gpr(st, rt) as u32 as u64;
            st.regs[crate::pcr(reg).0 as usize] = v;
        }
        Op::Mfhi { rd } => {
            let v = st.reg(HI);
            set_gpr(st, rd, v);
        }
        Op::Mflo { rd } => {
            let v = st.reg(LO);
            set_gpr(st, rd, v);
        }
        Op::Mthi { rs } => {
            let v = gpr(st, rs);
            set(st, HI, v);
        }
        Op::Mtlo { rs } => {
            let v = gpr(st, rs);
            set(st, LO, v);
        }
        Op::Mem {
            op: op @ (Mem::Lwl | Mem::Lwr | Mem::Swl | Mem::Swr),
            rt,
            base,
            imm,
        } => {
            // Unaligned word access on the aligned word containing `ea`;
            // never traps. `b` = byte offset in the word (little-endian).
            let ea = (gpr(st, base) as u32).wrapping_add(imm as i32 as u32);
            let aligned = (ea & !3) as u64;
            let b = ea & 3;
            let w = m.read(st, aligned, 4) as u32;
            let r = gpr(st, rt);
            let r32 = r as u32;
            match op {
                Mem::Lwl => {
                    // Bytes ea..=aligned become the high end of rt.
                    let sh = (3 - b) * 8;
                    let keep = ((1u64 << sh) - 1) as u32;
                    set_gpr(st, rt, sx32(((r32 & keep) | (w << sh)) as u64));
                }
                Mem::Lwr => {
                    // Bytes ea..=aligned+3 become the low end of rt.
                    let sh = b * 8;
                    let keep = !(u32::MAX >> sh);
                    let merged = (r32 & keep) | (w >> sh);
                    // Full word: sign-extend; partial: upper half unchanged
                    // (R5900 as observed by PCSX2; UNVERIFIED on hardware).
                    let v = if b == 0 {
                        sx32(merged as u64)
                    } else {
                        (r & 0xFFFF_FFFF_0000_0000) | merged as u64
                    };
                    set_gpr(st, rt, v);
                }
                Mem::Swl => {
                    let sh = (3 - b) * 8;
                    let keep = !(u32::MAX >> sh);
                    m.write(st, aligned, 4, ((w & keep) | (r32 >> sh)) as u64);
                }
                _ => {
                    // SWR
                    let sh = b * 8;
                    let keep = ((1u64 << sh) - 1) as u32;
                    m.write(st, aligned, 4, ((w & keep) | (r32 << sh)) as u64);
                }
            }
        }
        Op::Mem {
            op: op @ (Mem::Lqc2 | Mem::Sqc2),
            rt,
            base,
            imm,
        } => {
            let a = ((gpr(st, base) as u32).wrapping_add(imm as i32 as u32) & !15) as u64;
            if op == Mem::Sqc2 {
                let (lo, hi) = vf(st, rt);
                m.write(st, a, 8, lo);
                m.write(st, a + 8, 8, hi);
            } else {
                let (lo, hi) = (m.read(st, a, 8), m.read(st, a + 8, 8));
                set_vf(st, rt, lo, hi);
            }
        }
        Op::Qmfc2 { rt, fd, .. } => {
            let (lo, hi) = vf(st, fd);
            if rt != 0 {
                set_gpr(st, rt, lo);
                st.regs[crate::gpr_hi(rt).0 as usize] = hi;
            }
        }
        Op::Qmtc2 { rt, fd, .. } => {
            let (lo, hi) = (gpr(st, rt), gpr_hi(st, rt));
            set_vf(st, fd, lo, hi);
        }
        Op::Mem {
            op: op @ (Mem::Lq | Mem::Sq),
            rt,
            base,
            imm,
        } => {
            // 128-bit access; the low 4 address bits are ignored (no trap).
            let ea = (gpr(st, base) as u32).wrapping_add(imm as i32 as u32) & !15;
            let a = ea as u64;
            if op == Mem::Sq {
                let (lo, hi) = (gpr(st, rt), gpr_hi(st, rt));
                m.write(st, a, 8, lo);
                m.write(st, a + 8, 8, hi);
            } else if rt != 0 {
                let lo = m.read(st, a, 8);
                let hi = m.read(st, a + 8, 8);
                set_gpr(st, rt, lo);
                st.regs[crate::gpr_hi(rt).0 as usize] = hi;
            }
        }
        Op::Mem {
            op: op @ (Mem::Ldl | Mem::Ldr | Mem::Sdl | Mem::Sdr),
            rt,
            base,
            imm,
        } => {
            // Unaligned doubleword access on the aligned doubleword
            // containing `ea`; never traps. Same formulas as LWL/LWR/SWL/SWR
            // with 8 bytes (no sign extension: the result is 64-bit).
            let ea = (gpr(st, base) as u32).wrapping_add(imm as i32 as u32);
            let aligned = (ea & !7) as u64;
            let b = (ea & 7) as u64;
            let d = m.read(st, aligned, 8);
            let r = gpr(st, rt);
            let hi_sh = (7 - b) * 8; // bytes ea..=aligned → top of rt
            let lo_sh = b * 8; // bytes ea..=aligned+7 → bottom of rt
            match op {
                Mem::Ldl => set_gpr(st, rt, (r & ((1u64 << hi_sh) - 1)) | (d << hi_sh)),
                Mem::Ldr => set_gpr(st, rt, (r & !(u64::MAX >> lo_sh)) | (d >> lo_sh)),
                Mem::Sdl => m.write(st, aligned, 8, (d & !(u64::MAX >> hi_sh)) | (r >> hi_sh)),
                _ => m.write(st, aligned, 8, (d & ((1u64 << lo_sh) - 1)) | (r << lo_sh)),
            }
        }
        Op::Mem { op, rt, base, imm } => {
            // Effective address: low 32 bits of base + sext(imm).
            let ea = (gpr(st, base) as u32).wrapping_add(imm as i32 as u32);
            let (size, store) = match op {
                Mem::Lb | Mem::Lbu => (1u32, false),
                Mem::Lh | Mem::Lhu => (2, false),
                Mem::Lw | Mem::Lwu => (4, false),
                Mem::Ld => (8, false),
                Mem::Sb => (1, true),
                Mem::Sh => (2, true),
                Mem::Sw => (4, true),
                Mem::Sd => (8, true),
                Mem::Lwl
                | Mem::Lwr
                | Mem::Swl
                | Mem::Swr
                | Mem::Ldl
                | Mem::Ldr
                | Mem::Sdl
                | Mem::Sdr
                | Mem::Lq
                | Mem::Sq
                | Mem::Lqc2
                | Mem::Sqc2 => {
                    unreachable!("handled above")
                }
                Mem::Lwc1 => (4, false),
                Mem::Swc1 => (4, true),
            };
            if !ea.is_multiple_of(size) {
                return Err(if store { TRAP_ADES } else { TRAP_ADEL });
            }
            let addr = ea as u64;
            if op == Mem::Swc1 {
                let v = st.reg(crate::fpr(rt));
                m.write(st, addr, 4, v);
            } else if op == Mem::Lwc1 {
                let v = m.read(st, addr, 4);
                st.regs[crate::fpr(rt).0 as usize] = v;
            } else if store {
                let v = gpr(st, rt);
                m.write(st, addr, size, v);
            } else {
                let raw = m.read(st, addr, size);
                let v = match op {
                    Mem::Lb => raw as u8 as i8 as i64 as u64,
                    Mem::Lh => raw as u16 as i16 as i64 as u64,
                    Mem::Lw => sx32(raw),
                    // LBU / LHU / LWU / LD: raw is already zero-extended.
                    _ => raw,
                };
                set_gpr(st, rt, v);
            }
        }
        Op::Syscall { .. } => return Err(TRAP_SYSCALL),
        Op::Break { .. } => return Err(TRAP_BREAK),
        // No caches are modelled (DECISIONS D27).
        Op::Sync { .. } | Op::NoEffect { .. } => {}
        // EI / DI set / clear Status.EIE (D119). UNVERIFIED corner: in user
        // mode without Status.EDI the R5900 raises Coprocessor Unusable;
        // here they always work (programs start with EDI set).
        Op::Ei | Op::Di => {
            let r = crate::cop0(crate::COP0_STATUS);
            let s = st.reg(r) as u32;
            let s = if *op == Op::Ei {
                s | crate::STATUS_EIE
            } else {
                s & !crate::STATUS_EIE
            };
            st.regs[r.0 as usize] = s as u64;
        }
        Op::TrapR { op, rs, rt, .. } => {
            let a = gpr(st, rs);
            let b = gpr(st, rt);
            let hit = match op {
                TrapR::Tge => (a as i64) >= (b as i64),
                TrapR::Tgeu => a >= b,
                TrapR::Tlt => (a as i64) < (b as i64),
                TrapR::Tltu => a < b,
                TrapR::Teq => a == b,
                TrapR::Tne => a != b,
            };
            if hit {
                return Err(TRAP_TR);
            }
        }
        Op::TrapI { op, rs, imm } => {
            let a = gpr(st, rs);
            let b = imm as i64 as u64;
            let hit = match op {
                TrapI::Tgei => (a as i64) >= (b as i64),
                TrapI::Tgeiu => a >= b,
                TrapI::Tlti => (a as i64) < (b as i64),
                TrapI::Tltiu => a < b,
                TrapI::Teqi => a == b,
                TrapI::Tnei => a != b,
            };
            if hit {
                return Err(TRAP_TR);
            }
        }
        Op::Reserved(_) => return Err(TRAP_RI),
        Op::Eret => unreachable!("handled in step_bus"),
        Op::Br2 { .. }
        | Op::Br1 { .. }
        | Op::Bc1 { .. }
        | Op::Bc0 { .. }
        | Op::J { .. }
        | Op::Jr { .. }
        | Op::Jalr { .. } => {
            unreachable!("branches are handled by `branch`")
        }
    }
    Ok(())
}

/// MADD/MSUB(A): `acc ± fs·ft`; an overflowing product (±max) is the result
/// itself, the accumulator is not added (real-PS2 output, D93).
fn madd(acc: u32, a: u32, b: u32, sub: bool) -> u32 {
    use pc_port_ir::ps2float as pf;
    let (p, f) = pf::mul_booth_flags(a, b);
    if f & pf::FLAG_O != 0 {
        if sub {
            p ^ 0x8000_0000
        } else {
            p
        }
    } else if sub {
        pf::sub(acc, p)
    } else {
        pf::add(acc, p)
    }
}

/// FCR31 exception flags of an FPU op (D94): `(cause bits cleared, bits
/// set)` — `None` for ops that leave the flags alone. Real-PS2 data
/// (ps2autotests `cpu/ee_fpu/fcr`): 0/0 and sqrt(-1) set I, 1/0 sets D, an
/// overflowing ADD/MUL sets O; DIV never sets U. UNVERIFIED (our rules):
/// ADD/SUB/MUL/MADD-family set U when a non-zero result flushes to zero
/// (`ps2float` pack step); RSQRT follows DIV on its divisor and SQRT on its
/// root; each op clears only its own cause pair, sticky bits stay.
pub fn fpu_flags(op: Fpu, a: u32, b: u32, acc: u32) -> Option<(u32, u32)> {
    use crate::{
        FCR31_CAUSE_DI, FCR31_CAUSE_OU, FCR31_FLAG_D, FCR31_FLAG_I, FCR31_FLAG_O, FCR31_FLAG_U,
    };
    use pc_port_ir::ps2float as pf;
    let zero = |x: u32| x & 0x7F80_0000 == 0;
    let neg = |x: u32| x & 0x8000_0000 != 0 && !zero(x);
    let ou = |f: u32| {
        (if f & pf::FLAG_U != 0 { FCR31_FLAG_U } else { 0 })
            | (if f & pf::FLAG_O != 0 { FCR31_FLAG_O } else { 0 })
    };
    let div0 = |a: u32, b: u32| match (zero(b), zero(a)) {
        (true, true) => FCR31_FLAG_I,
        (true, false) => FCR31_FLAG_D,
        _ => 0,
    };
    Some(match op {
        Fpu::Add | Fpu::Adda => (FCR31_CAUSE_OU, ou(pf::add_flags(a, b).1)),
        Fpu::Sub | Fpu::Suba => (FCR31_CAUSE_OU, ou(pf::add_flags(a, b ^ 0x8000_0000).1)),
        Fpu::Mul | Fpu::Mula => (FCR31_CAUSE_OU, ou(pf::mul_booth_flags(a, b).1)),
        Fpu::Madd | Fpu::Msub | Fpu::Madda | Fpu::Msuba => {
            let (p, mf) = pf::mul_booth_flags(a, b);
            let f = if mf & pf::FLAG_O != 0 {
                pf::FLAG_O
            } else {
                let sub = matches!(op, Fpu::Msub | Fpu::Msuba);
                let p = if sub { p ^ 0x8000_0000 } else { p };
                pf::add_flags(acc, p).1 | (mf & pf::FLAG_U)
            };
            (FCR31_CAUSE_OU, ou(f))
        }
        Fpu::Div => (FCR31_CAUSE_DI, div0(a, b)),
        Fpu::Sqrt => (FCR31_CAUSE_DI, if neg(b) { FCR31_FLAG_I } else { 0 }),
        Fpu::Rsqrt => (
            FCR31_CAUSE_DI,
            if neg(b) { FCR31_FLAG_I } else { div0(a, b) },
        ),
        _ => return None,
    })
}

/// FPU arithmetic on bit patterns (`pc_port_ir::ps2float`).
fn fpu(st: &mut GuestState, op: Fpu, fd: u8, fs: u8, ft: u8) {
    use pc_port_ir::ps2float as pf;
    let a = st.reg(crate::fpr(fs)) as u32;
    let b = st.reg(crate::fpr(ft)) as u32;
    let acc = st.reg(crate::FACC) as u32;
    let dst = |st: &mut GuestState, v: u32| set(st, crate::fpr(fd), v as u64);
    let set_acc = |st: &mut GuestState, v: u32| set(st, crate::FACC, v as u64);
    let set_c = |st: &mut GuestState, c: bool| {
        let f = st.reg(crate::FCR31) as u32 & !crate::FCR31_C;
        set(
            st,
            crate::FCR31,
            (f | if c { crate::FCR31_C } else { 0 }) as u64,
        );
    };
    if let Some((clear, bits)) = fpu_flags(op, a, b, acc) {
        let f = st.reg(crate::FCR31) as u32;
        set(st, crate::FCR31, ((f & !clear) | bits) as u64);
    }
    match op {
        Fpu::Add => dst(st, pf::add(a, b)),
        Fpu::Sub => dst(st, pf::sub(a, b)),
        Fpu::Mul => dst(st, pf::mul_booth(a, b)),
        Fpu::Div => dst(st, pf::div(a, b)),
        Fpu::Sqrt => dst(st, pf::sqrt(b)),
        Fpu::Abs => dst(st, a & 0x7FFF_FFFF),
        Fpu::Mov => dst(st, a),
        Fpu::Neg => dst(st, a ^ 0x8000_0000),
        Fpu::Rsqrt => dst(st, pf::rsqrt(a, b)),
        Fpu::Adda => set_acc(st, pf::add(a, b)),
        Fpu::Suba => set_acc(st, pf::sub(a, b)),
        Fpu::Mula => set_acc(st, pf::mul_booth(a, b)),
        Fpu::Madd => dst(st, madd(acc, a, b, false)),
        Fpu::Msub => dst(st, madd(acc, a, b, true)),
        Fpu::Madda => set_acc(st, madd(acc, a, b, false)),
        Fpu::Msuba => set_acc(st, madd(acc, a, b, true)),
        Fpu::CvtWS => dst(st, pf::cvt_w_s(a)),
        Fpu::CvtSW => dst(st, pf::cvt_s_w(a)),
        Fpu::Max => dst(st, pf::max(a, b)),
        Fpu::Min => dst(st, pf::min(a, b)),
        Fpu::CF => set_c(st, false),
        Fpu::CEq => set_c(st, pf::c_eq(a, b)),
        Fpu::CLt => set_c(st, pf::c_lt(a, b)),
        Fpu::CLe => set_c(st, pf::c_le(a, b)),
    }
}

/// True for the non-likely BC1T/BC1F: when such a branch is taken and its
/// delay slot holds a branch, the R5900 ignores it (acts as not taken; D94).
/// Real-PS2 data: `bc1t; bc1t; bc1t; bc1t; nop` (all taken) ends at the
/// fourth target, while the same chain of `beq` or `bc1tl` ends at the second
/// (classic pc/npc). Only BC1-in-BC1 was measured; the rule for other slot
/// branches is our generalisation (UNVERIFIED).
pub fn bc1_slot_quirk(op: &Op) -> bool {
    matches!(
        op,
        Op::Bc1 {
            op: Bc1::T | Bc1::F,
            ..
        }
    )
}

/// The instruction at `addr` is a branch/jump (false if there is no code).
pub fn slot_is_branch(image: &CodeImage, addr: u32) -> bool {
    isa::fetch(image, addr as u64).is_some_and(|w| isa::decode(w).is_branch())
}

/// VU0 macro-mode upper operation (`pc_port_ir::ps2vu`, D51).
#[allow(clippy::too_many_arguments)]
fn vu_upper(
    st: &mut GuestState,
    op: isa::VuArith,
    src: isa::VuSrc,
    to_acc: bool,
    dest: u8,
    fd: u8,
    fs: u8,
    ft: u8,
) {
    use pc_port_ir::ps2vu as vu;
    let lanes = |(lo, hi): (u64, u64)| vu::from_halves(lo, hi);
    let s = lanes(vf(st, fs));
    let t = lanes(vf(st, ft));
    let acc = vu::from_halves(st.reg(crate::VACC_LO), st.reg(crate::VACC_HI));
    let i = st.reg(crate::VU0_I) as u32;
    let q = st.reg(crate::VU0_Q) as u32;
    let (r, mac) = vu::compute_flags(op, src, to_acc, dest, s, t, acc, i, q);
    if op.sets_flags() {
        set(st, crate::VU0_MAC, mac as u64);
        let stv = vu::status_fmac(st.reg(crate::VU0_STATUS) as u32, mac);
        set(st, crate::VU0_STATUS, stv as u64);
    }
    if to_acc {
        let (lo, hi) = vu::to_halves(vu::merge(acc, r, dest));
        set(st, crate::VACC_LO, lo);
        set(st, crate::VACC_HI, hi);
    } else {
        let (lo, hi) = vu::to_halves(vu::merge(lanes(vf(st, fd)), r, dest));
        set_vf(st, fd, lo, hi);
    }
}

/// Executes a branch/jump at `pc`, also one in a delay slot (D94: classic
/// pc/npc rules — the slot of a branch at `pc` is the instruction at `npc`,
/// so a taken branch in the slot of a taken branch runs one instruction at the
/// outer target and then goes to its own target; ps2autotests
/// `cpu/ee/branchdelay`). Quirk measured on a real PS2 (`cpu/ee_fpu/
/// branchdelay`): a taken non-likely BC1T/BC1F whose slot holds a branch acts
/// as not taken, see [`bc1_slot_quirk`].
fn branch(image: &CodeImage, m: &mut MemBus, st: &mut GuestState, pc: u32, op: &Op) -> StepResult {
    // Link value: pc + 8, sign-extended to 64 bits.
    let link_val = sx32(pc.wrapping_add(8) as u64);
    // (taken, target, likely, link register or None)
    let (taken, target, likely, link): (bool, u32, bool, Option<u8>) = match *op {
        Op::Br2 { op, rs, rt, off } => {
            let a = gpr(st, rs);
            let b = gpr(st, rt);
            let (cond, likely) = match op {
                Br2::Beq => (a == b, false),
                Br2::Bne => (a != b, false),
                Br2::Beql => (a == b, true),
                Br2::Bnel => (a != b, true),
            };
            (cond, isa::branch_target(pc, off), likely, None)
        }
        Op::Br1 { op, rs, off } => {
            let a = gpr(st, rs) as i64;
            let (cond, likely, link) = match op {
                Br1::Blez => (a <= 0, false, false),
                Br1::Bgtz => (a > 0, false, false),
                Br1::Bltz => (a < 0, false, false),
                Br1::Bgez => (a >= 0, false, false),
                Br1::Bltzal => (a < 0, false, true),
                Br1::Bgezal => (a >= 0, false, true),
                Br1::Blezl => (a <= 0, true, false),
                Br1::Bgtzl => (a > 0, true, false),
                Br1::Bltzl => (a < 0, true, false),
                Br1::Bgezl => (a >= 0, true, false),
                Br1::Bltzall => (a < 0, true, true),
                Br1::Bgezall => (a >= 0, true, true),
            };
            let link = link.then_some(RA.0 as u8);
            (cond, isa::branch_target(pc, off), likely, link)
        }
        Op::Bc1 { op, off } => {
            let c = st.reg(crate::FCR31) as u32 & crate::FCR31_C != 0;
            let (cond, likely) = match op {
                Bc1::F => (!c, false),
                Bc1::T => (c, false),
                Bc1::Fl => (!c, true),
                Bc1::Tl => (c, true),
            };
            (cond, isa::branch_target(pc, off), likely, None)
        }
        Op::Bc0 { op, off } => {
            // CPCOND, read from the DMAC registers (D95): PCR first.
            let pcr = m.read(st, crate::DMAC_D_PCR as u64, 4) as u32;
            let stat = m.read(st, crate::DMAC_D_STAT as u64, 4) as u32;
            let c = (!pcr | stat) & crate::CPCOND_MASK == crate::CPCOND_MASK;
            let (cond, likely) = match op {
                Bc1::F => (!c, false),
                Bc1::T => (c, false),
                Bc1::Fl => (!c, true),
                Bc1::Tl => (c, true),
            };
            (cond, isa::branch_target(pc, off), likely, None)
        }
        Op::J { link, index } => (
            true,
            isa::jump_target(pc, index),
            false,
            link.then_some(RA.0 as u8),
        ),
        Op::Jr { rs } => (true, gpr(st, rs) as u32, false, None),
        // Target read before the link write (matters when rd == rs).
        Op::Jalr { rd, rs } => (true, gpr(st, rs) as u32, false, Some(rd)),
        _ => unreachable!("not a branch"),
    };
    if let Some(r) = link {
        set_gpr(st, r, link_val);
    }
    let npc = st.reg(NPC) as u32;
    let taken = taken && !(bc1_slot_quirk(op) && slot_is_branch(image, npc));
    if taken {
        set(st, PC, npc as u64);
        set(st, NPC, target as u64);
        set(st, DS, 1);
    } else if likely {
        // Delay slot nullified.
        let new_pc = npc.wrapping_add(4);
        set(st, PC, new_pc as u64);
        set(st, NPC, new_pc.wrapping_add(4) as u64);
        set(st, DS, 0);
    } else {
        set(st, PC, npc as u64);
        set(st, NPC, npc.wrapping_add(4) as u64);
        set(st, DS, 1);
    }
    tick(st);
    StepResult::Continue
}
