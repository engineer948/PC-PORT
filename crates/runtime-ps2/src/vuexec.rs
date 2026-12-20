// SPDX-License-Identifier: GPL-3.0-or-later
//! EE-started VU microprograms (serves `TRAP_VU` of the R5900 oracle).
//!
//! **Synchronous model:** `VCALLMS imm`, `VCALLMSR` (VU0) and `CTC2 rt, $31`
//! (CMSAR1, VU1) run the microprogram to its E-bit end *inside* the trapping
//! instruction; the EE continues after it. Real hardware lets the EE run
//! concurrently, but software synchronises by polling VPU_STAT (`CFC2 $29`,
//! bit 0 = VU0 busy, bit 8 = VU1 busy), which therefore always reads 0 here
//! (the oracle returns 0 for every control register it does not model).
//!
//! VU0's VF/VI/ACC/I/Q/R/flags *are* the EE's COP2 macro-mode registers
//! (D35/D51/D54): they are copied into `devices.vu0` before the run and back
//! afterwards. Fields without an EE counterpart (P, TOP/ITOP, micro and data
//! memory) stay in the `Vu`. VU1 is started like VIF1's MSCAL path
//! ([`crate::vif::Vif1::start_vu1_direct`]), without touching TOP/ITOP.

use crate::devices::Devices;
use pc_port_arch_mips::isa::{self, Op};
use pc_port_arch_mips::{
    vf_hi, vf_lo, vi, DS, NPC, PC, VACC_HI, VACC_LO, VU0_CLIP, VU0_CMSAR0, VU0_CMSAR1, VU0_I,
    VU0_MAC, VU0_Q, VU0_R, VU0_STATUS,
};
use pc_port_arch_vu::{Stop, Vu};
use pc_port_core::CodeImage;
use pc_port_ir::{GuestState, RegFile};

/// Step budget (pairs) of one EE-started microprogram.
pub const VU_STEP_BUDGET: u64 = 1_000_000;
/// Outcome trap code: an EE-started microprogram hit a reserved or
/// unimplemented instruction. Running out of budget is not a stop: the unit
/// stays "running" (hardware would too) and the EE continues.
pub const TRAP_VU_STOP: u32 = 0x202;

fn pack(a: [u32; 2]) -> u64 {
    a[0] as u64 | (a[1] as u64) << 32
}

/// COP2 macro registers -> VU0.
pub fn load_vu0(st: &GuestState, vu: &mut Vu) {
    for n in 1..32u8 {
        let (lo, hi) = (st.reg(vf_lo(n)), st.reg(vf_hi(n)));
        vu.vf[n as usize] = [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32];
    }
    for n in 1..16u8 {
        vu.vi[n as usize] = st.reg(vi(n)) as u16;
    }
    let (lo, hi) = (st.reg(VACC_LO), st.reg(VACC_HI));
    vu.acc = [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32];
    vu.i = st.reg(VU0_I) as u32;
    vu.q = st.reg(VU0_Q) as u32;
    vu.r = st.reg(VU0_R) as u32;
    vu.mac = st.reg(VU0_MAC) as u32;
    vu.status = st.reg(VU0_STATUS) as u32;
    vu.clip = st.reg(VU0_CLIP) as u32;
}

/// VU0 -> COP2 macro registers.
pub fn store_vu0(vu: &Vu, st: &mut GuestState, rf: &RegFile) {
    for n in 1..32u8 {
        let v = vu.vf[n as usize];
        st.set_reg(rf, vf_lo(n), pack([v[0], v[1]]));
        st.set_reg(rf, vf_hi(n), pack([v[2], v[3]]));
    }
    for n in 1..16u8 {
        st.set_reg(rf, vi(n), vu.vi[n as usize] as u64);
    }
    st.set_reg(rf, VACC_LO, pack([vu.acc[0], vu.acc[1]]));
    st.set_reg(rf, VACC_HI, pack([vu.acc[2], vu.acc[3]]));
    st.set_reg(rf, VU0_I, vu.i as u64);
    st.set_reg(rf, VU0_Q, vu.q as u64);
    st.set_reg(rf, VU0_R, vu.r as u64);
    st.set_reg(rf, VU0_MAC, vu.mac as u64);
    st.set_reg(rf, VU0_STATUS, vu.status as u64);
    st.set_reg(rf, VU0_CLIP, vu.clip as u64);
}

/// Serves a `TRAP_VU` stop at the current pc. `Ok(())` = the instruction
/// completed (pc advanced); `Err(code)` = stop with that trap code (pc left
/// at the instruction).
pub fn serve(
    image: &CodeImage,
    st: &mut GuestState,
    rf: &RegFile,
    dev: &mut Devices,
) -> Result<(), u32> {
    let pc = st.reg(PC) as u32;
    let op = isa::fetch(image, pc as u64).map(isa::decode);
    match op {
        Some(Op::VuCallms { imm }) => run_vu0(st, rf, dev, imm as u32 * 8)?,
        Some(Op::VuCallmsr) => {
            let a = st.reg(VU0_CMSAR0) as u32 & 0xFFFF;
            run_vu0(st, rf, dev, a * 8)?
        }
        Some(Op::Ctc2 { rt, rd: 31, .. }) => {
            let a = st.reg(pc_port_arch_mips::gpr(rt)) as u32 & 0xFFFF;
            st.set_reg(rf, VU0_CMSAR1, a as u64);
            dev.vif1.vu_stop = None;
            dev.start_vu1(a * 8);
            match dev.vif1.vu_stop.take() {
                None | Some(Stop::Ended | Stop::StepLimit) => {}
                Some(_) => return Err(TRAP_VU_STOP),
            }
        }
        _ => return Err(pc_port_arch_mips::TRAP_VU),
    }
    // Resume like a normal step (also right in a branch delay slot).
    let npc = st.reg(NPC) as u32;
    st.set_reg(rf, PC, npc as u64);
    st.set_reg(rf, NPC, npc.wrapping_add(4) as u64);
    st.set_reg(rf, DS, 0);
    Ok(())
}

fn run_vu0(st: &mut GuestState, rf: &RegFile, dev: &mut Devices, addr: u32) -> Result<(), u32> {
    load_vu0(st, &mut dev.vu0);
    dev.vu0.start(addr);
    let stop = dev.vu0.run(VU_STEP_BUDGET);
    store_vu0(&dev.vu0, st, rf);
    // TPC = pair index where VU0 stopped (after the E-bit delay pair; D93).
    st.set_reg(
        rf,
        pc_port_arch_mips::VU0_TPC,
        ((dev.vu0.pc / 8) & 0xFFFF) as u64,
    );
    match stop {
        // StepLimit: the unit is left "running" and the EE goes on (a test
        // starts VU1 at an empty micro memory, which never ends).
        Stop::Ended | Stop::StepLimit => Ok(()),
        _ => Err(TRAP_VU_STOP),
    }
}
