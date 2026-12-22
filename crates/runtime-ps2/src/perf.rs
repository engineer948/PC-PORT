// SPDX-License-Identifier: GPL-3.0-or-later
//! COP0 performance counters (DECISIONS D95). The CPU core only moves PCCR,
//! PCR0 and PCR1; counting belongs to the runtime, like COP0 Count (D31).
//!
//! Only event 1 (processor cycle) counts, as one per retired instruction;
//! there is no overflow interrupt (UNVERIFIED).

use pc_port_arch_mips::{cop0, COP0_STATUS, PCCR, PCR0, PCR1};
use pc_port_ir::GuestState;

/// PCCR.CTE: counting enabled.
const CTE: u32 = 1 << 31;
/// EVENT value "processor cycle".
const EVENT_CYCLE: u32 = 1;

/// Adds `n` retired instructions to the counters PCCR enables in the current
/// mode (32-bit wrap).
#[inline]
pub fn count(st: &mut GuestState, n: u64) {
    let pccr = st.reg(PCCR) as u32;
    if pccr & CTE == 0 {
        return;
    }
    let status = st.reg(cop0(COP0_STATUS)) as u32;
    // Offset of the current mode's enable bit: EXL, K, S, U.
    let mode = if status & 2 != 0 {
        0
    } else {
        match (status >> 3) & 3 {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => return,
        }
    };
    // (first mode bit, first EVENT bit, counter).
    for (mode_base, event_base, pcr) in [(1, 5, PCR0), (11, 15, PCR1)] {
        if pccr & 1 << (mode_base + mode) != 0 && (pccr >> event_base) & 31 == EVENT_CYCLE {
            let v = (st.reg(pcr) as u32).wrapping_add(n as u32);
            st.regs[pcr.0 as usize] = v as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_arch_mips::MipsArch;
    use pc_port_core::Arch;

    /// PCR0/PCR1 after counting `n` instructions from (10, 20).
    fn run(pccr: u32, status: u32, n: u64) -> (u32, u32) {
        let arch = MipsArch::new();
        let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
        st.set_reg(arch.reg_file(), PCCR, pccr as u64);
        st.set_reg(arch.reg_file(), cop0(COP0_STATUS), status as u64);
        st.set_reg(arch.reg_file(), PCR0, 10);
        st.set_reg(arch.reg_file(), PCR1, 20);
        count(&mut st, n);
        (st.reg(PCR0) as u32, st.reg(PCR1) as u32)
    }

    const ALL0: u32 = 0x1E | EVENT_CYCLE << 5;
    const ALL1: u32 = 0x1E << 10 | EVENT_CYCLE << 15;

    #[test]
    fn enable_and_events() {
        assert_eq!(run(CTE | ALL0 | ALL1, 0, 7), (17, 27));
        assert_eq!(run(ALL0 | ALL1, 0, 7), (10, 20), "CTE clear");
        assert_eq!(run(CTE | ALL0, 0, 7), (17, 20));
        assert_eq!(run(CTE | ALL1, 0, 7), (10, 27));
        // Other events do not count.
        assert_eq!(
            run(CTE | 0x1E | 16 << 5 | 0x1E << 10 | 2 << 15, 0, 7),
            (10, 20)
        );
        // Events without any mode bit.
        assert_eq!(run(CTE | 1 << 5 | 1 << 15, 0, 7), (10, 20));
    }

    #[test]
    fn mode_bits() {
        // (Status, bit of counter 0, bit of counter 1): EXL, K, S, U; EXL wins.
        for (status, b0, b1) in [
            (0b00010, 1, 11),
            (0b10010, 1, 11),
            (0b00000, 2, 12),
            (0b01000, 3, 13),
            (0b10000, 4, 14),
        ] {
            for bit in 1..5 {
                let got = run(CTE | 1 << bit | 1 << 5, status, 1).0;
                assert_eq!(got == 11, bit == b0, "status {status:#b} bit {bit}");
            }
            for bit in 11..15 {
                let got = run(CTE | 1 << bit | 1 << 15, status, 1).1;
                assert_eq!(got == 21, bit == b1, "status {status:#b} bit {bit}");
            }
        }
    }

    #[test]
    fn wraps() {
        assert_eq!(run(CTE | ALL0, 0, u32::MAX as u64).0, 9);
    }
}
