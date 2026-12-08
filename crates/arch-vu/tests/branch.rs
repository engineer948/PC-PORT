// SPDX-License-Identifier: GPL-3.0-or-later
//! Branch and delay-slot core semantics (D61), written by hand from the
//! design: every expectation is a value computed independently of the
//! interpreter (pair counts, link indices).

use pc_port_arch_vu::isa::BIT_E;
use pc_port_arch_vu::{Stop, Vu, VuKind};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;

/// IADDIU vi[it] = vi[is] + imm (imm < 0x800).
fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | it << 16 | is << 11 | imm
}
/// IADDI vi[it] = vi[is] + imm5.
fn iaddi(it: u32, is: u32, imm: i32) -> u32 {
    0x8000_0032 | it << 16 | is << 11 | ((imm as u32) & 31) << 6
}
fn br(op: u32, it: u32, is: u32, off: i32) -> u32 {
    op << 25 | it << 16 | is << 11 | (off as u32 & 0x7FF)
}

fn load(v: &mut Vu, prog: &[(u32, u32)]) {
    for (k, &(l, u)) in prog.iter().enumerate() {
        v.put_pair(8 * k as u32, l, u);
    }
    v.start(0);
}

#[test]
fn ibne_countdown_runs_delay_slot_every_iteration() {
    let mut v = Vu::new(VuKind::Vu1);
    load(
        &mut v,
        &[
            (iaddiu(1, 0, 5), NOP_U),    // 0: vi1 = 5
            (iaddi(1, 1, -1), NOP_U),    // 1: loop: vi1 -= 1
            (br(0x29, 1, 0, -2), NOP_U), // 2: ibne vi1, vi0, loop (pc 8)
            (iaddi(2, 2, 1), NOP_U),     // 3: delay slot: vi2 += 1
            (NOP_L, NOP_U | BIT_E),      // 4: end
            (iaddi(3, 3, 1), NOP_U),     // 5: E delay slot
            (iaddi(4, 4, 1), NOP_U),     // 6: never runs
        ],
    );
    assert_eq!(v.run(1000), Stop::Ended);
    assert_eq!((v.vi[1], v.vi[2], v.vi[3], v.vi[4]), (0, 5, 1, 0));
    assert!(!v.running);
}

#[test]
fn bal_jr_subroutine_and_link_index() {
    let mut v = Vu::new(VuKind::Vu1);
    load(
        &mut v,
        &[
            (br(0x21, 15, 0, 3), NOP_U), // 0: bal vi15, sub (pc 0 + 8 + 24 = 32 → pair 4)
            (iaddi(1, 1, 1), NOP_U),     // 1: delay slot
            (iaddi(2, 2, 1), NOP_U),     // 2: return here (link = 2)
            (NOP_L, NOP_U | BIT_E),      // 3
            (iaddi(3, 3, 7), NOP_U),     // 4: sub
            (br(0x24, 0, 15, 0), NOP_U), // 5: jr vi15
            (iaddi(4, 4, 1), NOP_U),     // 6: delay slot of jr
            (iaddi(5, 5, 1), NOP_U),     // 7: never
        ],
    );
    // Pair 3's E delay slot is pair 4 again (vi3 += 7 twice).
    assert_eq!(v.run(100), Stop::Ended);
    assert_eq!(v.vi[15], 2);
    assert_eq!(
        (v.vi[1], v.vi[2], v.vi[3], v.vi[4], v.vi[5]),
        (1, 1, 14, 1, 0)
    );
}

#[test]
fn branch_in_delay_slot_runs_one_pair_at_first_target() {
    // MIPS-style: b A; b B → executes A once, then continues at B.
    let mut v = Vu::new(VuKind::Vu1);
    load(
        &mut v,
        &[
            (br(0x20, 0, 0, 3), NOP_U),      // 0: b pair 4
            (br(0x20, 0, 0, 5), NOP_U),      // 1: b pair 7 (in the delay slot)
            (iaddi(9, 9, 1), NOP_U),         // 2: never
            (iaddi(9, 9, 1), NOP_U),         // 3: never
            (iaddi(1, 1, 1), NOP_U),         // 4: runs once
            (iaddi(9, 9, 1), NOP_U),         // 5: never
            (iaddi(9, 9, 1), NOP_U),         // 6: never
            (iaddi(2, 2, 1), NOP_U | BIT_E), // 7
            (iaddi(3, 3, 1), NOP_U),         // 8: E delay slot
        ],
    );
    assert_eq!(v.run(100), Stop::Ended);
    assert_eq!((v.vi[1], v.vi[2], v.vi[3], v.vi[9]), (1, 1, 1, 0));
}

#[test]
fn signed_conditions_and_not_taken() {
    // vi1 = -1 (0xFFFF): ibltz taken, ibgez not, iblez taken, ibgtz not.
    for (op, taken) in [(0x2C, true), (0x2F, false), (0x2E, true), (0x2D, false)] {
        let mut v = Vu::new(VuKind::Vu1);
        load(
            &mut v,
            &[
                (iaddi(1, 0, -1), NOP_U),
                (br(op, 0, 1, 2), NOP_U),        // target pair 4
                (NOP_L, NOP_U),                  // delay slot
                (iaddi(2, 0, 1), NOP_U | BIT_E), // 3: not-taken path
                (NOP_L, NOP_U | BIT_E),          // 4 (also 3's delay slot)
                (NOP_L, NOP_U),
            ],
        );
        assert_eq!(v.run(100), Stop::Ended);
        assert_eq!(v.vi[2], u16::from(!taken), "op {op:#x}");
    }
}

#[test]
fn branch_targets_wrap_in_micro_memory() {
    let mut v = Vu::new(VuKind::Vu0); // 4 KiB = 512 pairs
    load(&mut v, &[(br(0x20, 0, 0, -3), NOP_U), (NOP_L, NOP_U)]);
    v.step().unwrap();
    v.step().unwrap();
    // 0 + 8 - 24 = -16 → 4096 - 16.
    assert_eq!(v.pc, 4096 - 16);
}
