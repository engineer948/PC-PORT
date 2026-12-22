// SPDX-License-Identifier: GPL-3.0-or-later
//! Branches, jumps, delay slots, fetch errors, discovery and the `Arch` glue.

mod common;

use common::*;
use pc_port_arch_mips::isa::*;
use pc_port_arch_mips::{MipsArch, DS, NPC, PC, TRAP_ADEL, TRAP_FETCH, TRAP_SYSCALL};
use pc_port_core::{Arch, StepResult};
use pc_port_ir::{Endian, GuestState, Ty};

fn addiu(rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs,
        imm: imm as u16,
    }
}
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

/// 0x1000: beq a0, a1, 0x100C   (off = (0x100C - 0x1004) / 4 = 2)
/// 0x1004:   addiu a0, a0, 1    (slot modifies a compared register)
/// 0x1008: addiu v0, zero, 1    (fall-through path)
/// 0x100C: addiu v0, zero, 2    (taken path)
fn beq_prog(op: Br2) -> Cpu {
    Cpu::new(&[
        Op::Br2 {
            op,
            rs: A0,
            rt: A1,
            off: 2,
        },
        addiu(A0, A0, 1),
        addiu(V0, ZERO, 1),
        addiu(V0, ZERO, 2),
    ])
}

#[test]
fn beq_taken_slot_modifies_compared_register() {
    let mut c = beq_prog(Br2::Beq);
    c.set(A0, 5).set(A1, 5);
    c.ok(); // condition 5 == 5 evaluated before the slot
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x100C, 1));
    c.ok(); // slot: a0 = 6
    assert_eq!(c.r(A0), 6);
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x100C, 0x1010, 0));
    c.ok();
    assert_eq!(c.r(V0), 2);
}

#[test]
fn beq_not_taken_uses_pre_slot_value() {
    let mut c = beq_prog(Br2::Beq);
    c.set(A0, 5).set(A1, 6); // slot makes a0 == a1, but the condition was 5 != 6
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x1008, 1));
    c.ok(); // the slot still executes
    assert_eq!(c.r(A0), 6);
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1008, 0x100C, 0));
    c.ok();
    assert_eq!(c.r(V0), 1);
}

#[test]
fn bne_both_ways() {
    let mut c = beq_prog(Br2::Bne);
    c.set(A0, 1).set(A1, 2);
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x100C, 1));
    let mut c = beq_prog(Br2::Bne);
    c.set(A0, 2).set(A1, 2);
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x1008, 1));
    // 64-bit compare: 0x1_00000002 != 2
    let mut c = beq_prog(Br2::Bne);
    c.set(A0, 0x1_0000_0002).set(A1, 2);
    c.ok();
    assert_eq!(c.npc(), 0x100C);
}

#[test]
fn likely_not_taken_skips_slot() {
    let mut c = beq_prog(Br2::Beql);
    c.set(A0, 5).set(A1, 6);
    c.ok();
    // Slot nullified: pc = npc + 4 = 0x1008, npc = 0x100C, ds = 0
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1008, 0x100C, 0));
    c.ok();
    assert_eq!(c.r(A0), 5, "slot must not have executed");
    assert_eq!(c.r(V0), 1);

    let mut c = beq_prog(Br2::Bnel);
    c.set(A0, 5).set(A1, 5);
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1008, 0x100C, 0));
}

#[test]
fn likely_taken_executes_slot() {
    let mut c = beq_prog(Br2::Beql);
    c.set(A0, 5).set(A1, 5);
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x100C, 1));
    c.ok();
    assert_eq!(c.r(A0), 6);
    assert_eq!(c.pc(), 0x100C);
}

/// Runs a one-register branch at 0x1000 with off = 3 (target 0x1010) and
/// returns (taken?, nullified?, ra).
fn br1(op: Br1, v: u64) -> (bool, bool, u64) {
    let mut c = Cpu::new(&[Op::Br1 { op, rs: A0, off: 3 }, NOP, NOP, NOP, NOP]);
    c.set(A0, v).set(RA_N, 0xAAAA);
    c.ok();
    let taken = c.npc() == 0x1010;
    let nullified = c.pc() == 0x1008;
    if taken {
        assert_eq!((c.pc(), c.ds()), (0x1004, 1));
    } else if nullified {
        assert_eq!((c.npc(), c.ds()), (0x100C, 0));
    } else {
        assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x1008, 1));
    }
    (taken, nullified, c.r(RA_N))
}

#[test]
fn one_register_branch_conditions() {
    const N: u64 = u64::MAX; // -1
                             // (op, value, taken) — conditions on the signed 64-bit value.
    let table: &[(Br1, u64, bool)] = &[
        (Br1::Blez, N, true),
        (Br1::Blez, 0, true),
        (Br1::Blez, 1, false),
        (Br1::Bgtz, N, false),
        (Br1::Bgtz, 0, false),
        (Br1::Bgtz, 1, true),
        (Br1::Bltz, N, true),
        (Br1::Bltz, 0, false),
        (Br1::Bltz, 1, false),
        (Br1::Bgez, N, false),
        (Br1::Bgez, 0, true),
        (Br1::Bgez, 1, true),
        // 0x80000000 is positive as a 64-bit value.
        (Br1::Bltz, 0x8000_0000, false),
        (Br1::Bgtz, 0x8000_0000, true),
        (Br1::Bltz, 0x8000_0000_0000_0000, true),
    ];
    for &(op, v, t) in table {
        let (taken, nullified, ra) = br1(op, v);
        assert_eq!(taken, t, "{op:?} {v:#x}");
        assert!(!nullified);
        assert_eq!(ra, 0xAAAA, "no link");
    }
    // Likely forms: same conditions, slot nullified when not taken.
    let likely: &[(Br1, u64, bool)] = &[
        (Br1::Blezl, 0, true),
        (Br1::Blezl, 1, false),
        (Br1::Bgtzl, 1, true),
        (Br1::Bgtzl, 0, false),
        (Br1::Bltzl, N, true),
        (Br1::Bltzl, 0, false),
        (Br1::Bgezl, 0, true),
        (Br1::Bgezl, N, false),
    ];
    for &(op, v, t) in likely {
        let (taken, nullified, ra) = br1(op, v);
        assert_eq!((taken, nullified), (t, !t), "{op:?} {v:#x}");
        assert_eq!(ra, 0xAAAA);
    }
}

#[test]
fn and_link_branches_link_unconditionally() {
    // Link = pc + 8 = 0x1008.
    // BGEZAL with -1: not taken, but ra is written; slot executes.
    assert_eq!(br1(Br1::Bgezal, u64::MAX), (false, false, 0x1008));
    assert_eq!(br1(Br1::Bgezal, 0), (true, false, 0x1008));
    assert_eq!(br1(Br1::Bltzal, u64::MAX), (true, false, 0x1008));
    assert_eq!(br1(Br1::Bltzal, 0), (false, false, 0x1008));
    // Likely AL forms: link even when not taken; slot nullified.
    assert_eq!(br1(Br1::Bgezall, u64::MAX), (false, true, 0x1008));
    assert_eq!(br1(Br1::Bgezall, 5), (true, false, 0x1008));
    assert_eq!(br1(Br1::Bltzall, 5), (false, true, 0x1008));
    assert_eq!(br1(Br1::Bltzall, u64::MAX), (true, false, 0x1008));
}

#[test]
fn bltzal_ra_condition_uses_pre_link_value() {
    // bltzal ra, ...: the condition reads ra before the link write.
    let mut c = Cpu::new(&[
        Op::Br1 {
            op: Br1::Bltzal,
            rs: RA_N,
            off: 3,
        },
        NOP,
    ]);
    c.set(RA_N, u64::MAX); // negative → taken; link 0x1008 is positive
    c.ok();
    assert_eq!(c.npc(), 0x1010);
    assert_eq!(c.r(RA_N), 0x1008);
}

#[test]
fn branch_backwards_target() {
    // At 0x1004: bgez zero, off = -2 → 0x1004 + 4 - 8 = 0x1000
    let mut c = Cpu::new(&[
        NOP,
        Op::Br1 {
            op: Br1::Bgez,
            rs: ZERO,
            off: -2,
        },
        NOP,
    ]);
    c.ok();
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1008, 0x1000, 1));
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1000, 0x1004, 0));
}

#[test]
fn j_and_jal() {
    // j 0x2000: index = 0x2000 >> 2 = 0x800; region (0x1004 & 0xF0000000) = 0
    let mut c = Cpu::new(&[
        Op::J {
            link: false,
            index: 0x800,
        },
        NOP,
    ]);
    c.set(RA_N, 0xAAAA);
    c.ok();
    assert_eq!(
        (c.pc(), c.npc(), c.ds(), c.r(RA_N)),
        (0x1004, 0x2000, 1, 0xAAAA)
    );
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x2000, 0x2004, 0));

    let mut c = Cpu::new(&[
        Op::J {
            link: true,
            index: 0x800,
        },
        NOP,
    ]);
    c.ok();
    // ra = 0x1000 + 8
    assert_eq!(
        (c.pc(), c.npc(), c.ds(), c.r(RA_N)),
        (0x1004, 0x2000, 1, 0x1008)
    );
}

#[test]
fn jal_link_is_sign_extended_and_uses_region() {
    // Code at 0x8000_0000 (kseg0-like): jal index 0x10 → (0x80000004 & 0xF0000000) | 0x40
    let arch = MipsArch::new();
    let img = image_at(
        0x8000_0000,
        &[
            Op::J {
                link: true,
                index: 0x10,
            },
            NOP,
        ],
    );
    let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
    st.set_reg(arch.reg_file(), PC, 0x8000_0000);
    arch.sanitize_state(&mut st);
    assert_eq!(arch.step(&img, &mut st), StepResult::Continue);
    assert_eq!(st.reg(NPC), 0x8000_0040);
    // link = sx32(0x80000008)
    assert_eq!(st.regs[31], 0xFFFF_FFFF_8000_0008);
}

#[test]
fn jr_and_jalr() {
    // jr: target = low 32 bits of rs
    let mut c = Cpu::new(&[Op::Jr { rs: T0 }, NOP]);
    c.set(T0, 0xFFFF_FFFF_8000_0000);
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x8000_0000, 1));

    // jalr rd = ra
    let mut c = Cpu::new(&[Op::Jalr { rd: RA_N, rs: T0 }, NOP]);
    c.set(T0, 0x3000);
    c.ok();
    assert_eq!((c.npc(), c.r(RA_N)), (0x3000, 0x1008));

    // jalr t9, t9: target read before the link write
    let t9 = 25;
    let mut c = Cpu::new(&[Op::Jalr { rd: t9, rs: t9 }, NOP]);
    c.set(t9, 0x3000);
    c.ok();
    assert_eq!(c.npc(), 0x3000);
    assert_eq!(c.r(t9), 0x1008);

    // jalr with rd = 0: no link
    let mut c = Cpu::new(&[Op::Jalr { rd: ZERO, rs: T0 }, NOP]);
    c.set(T0, 0x3000);
    c.ok();
    assert_eq!((c.npc(), c.r(ZERO)), (0x3000, 0));
}

#[test]
fn misaligned_jump_target_faults_on_fetch() {
    let mut c = Cpu::new(&[Op::Jr { rs: T0 }, NOP]);
    c.set(T0, 0x1002);
    c.ok(); // jr itself does not fault
    c.ok(); // slot
    assert_eq!(c.pc(), 0x1002);
    c.traps(TRAP_ADEL);
}

#[test]
fn fetch_outside_code() {
    let mut c = Cpu::new(&[
        Op::J {
            link: false,
            index: 0x4000,
        },
        NOP,
    ]);
    c.ok();
    c.ok();
    assert_eq!(c.pc(), 0x1_0000);
    c.traps(TRAP_FETCH);
    // Running off the end of the code.
    let mut c = Cpu::new(&[NOP]);
    c.ok();
    c.traps(TRAP_FETCH);
}

/// D94: a branch in a delay slot is not a trap; classic pc/npc rules. The
/// slot of the inner branch is the instruction at the outer target.
#[test]
fn branch_in_delay_slot_uses_classic_pc_npc() {
    for (slot, taken_target) in [
        (
            Op::Br2 {
                op: Br2::Beq,
                rs: ZERO,
                rt: ZERO,
                off: 5,
            },
            Some(0x1004 + 4 + 20),
        ),
        (
            Op::Br2 {
                op: Br2::Bne,
                rs: ZERO,
                rt: ZERO,
                off: 5,
            },
            None,
        ),
        (
            Op::J {
                link: true,
                index: 0x900,
            },
            Some(0x2400),
        ),
    ] {
        let mut c = Cpu::new(&[
            Op::J {
                link: false,
                index: 0x800,
            },
            slot,
        ]);
        c.ok();
        assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x2000, 1));
        c.ok(); // the inner branch: no trap
        match taken_target {
            // Taken: one instruction at the outer target, then the inner one.
            Some(t) => assert_eq!((c.pc(), c.npc(), c.ds()), (0x2000, t, 1)),
            // Not taken: continue at the outer target (as a slot).
            None => assert_eq!((c.pc(), c.npc(), c.ds()), (0x2000, 0x2004, 1)),
        }
    }
    // A jal in the slot links pc + 8 of itself.
    let mut c = Cpu::new(&[
        Op::J {
            link: false,
            index: 0x800,
        },
        Op::J {
            link: true,
            index: 0x900,
        },
    ]);
    c.ok();
    c.ok();
    assert_eq!(c.r(RA_N), 0x100C);
    // A not-taken likely branch in the slot skips the outer target.
    let mut c = Cpu::new(&[
        Op::J {
            link: false,
            index: 0x800,
        },
        Op::Br2 {
            op: Br2::Bnel,
            rs: ZERO,
            rt: ZERO,
            off: 5,
        },
    ]);
    c.ok();
    c.ok();
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x2004, 0x2008, 0));
}

#[test]
fn trap_in_delay_slot_keeps_slot_state() {
    let mut c = Cpu::new(&[
        Op::J {
            link: false,
            index: 0x800,
        },
        Op::Syscall { code: 0 },
    ]);
    c.ok();
    c.traps(TRAP_SYSCALL);
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x2000, 1));
    // Overflow trap in the slot of a not-taken branch.
    let mut c = Cpu::new(&[
        Op::Br2 {
            op: Br2::Bne,
            rs: ZERO,
            rt: ZERO,
            off: 4,
        },
        Op::Alu3 {
            op: Alu3::Add,
            rd: V0,
            rs: A0,
            rt: A0,
        },
    ]);
    c.set(A0, 0x7FFF_FFFF);
    c.ok();
    c.traps(pc_port_arch_mips::TRAP_OV);
    assert_eq!((c.pc(), c.npc(), c.ds()), (0x1004, 0x1008, 1));
}

#[test]
fn arch_glue() {
    let arch = MipsArch::new();
    assert_eq!(arch.name(), "mips-r5900");
    let rf = arch.reg_file();
    assert_eq!(rf.len(), 233);
    for (i, r) in rf.regs[..32].iter().enumerate() {
        assert_eq!(r.name, format!("r{i}"));
        assert_eq!(r.ty, Ty::I64);
    }
    // r0h..r31h: upper halves of the 128-bit GPRs.
    for (i, r) in rf.regs[37..69].iter().enumerate() {
        assert_eq!(r.name, format!("r{i}h"));
        assert_eq!(r.ty, Ty::I64);
    }
    // c0r0..c0r31: COP0 registers (D31).
    for (i, r) in rf.regs[69..101].iter().enumerate() {
        assert_eq!(r.name, format!("c0r{i}"));
        assert_eq!(r.ty, Ty::I32);
        assert_eq!(pc_port_arch_mips::cop0(i as u8).0 as usize, 69 + i);
    }
    let tail: Vec<(&str, Ty)> = rf.regs[32..37]
        .iter()
        .map(|r| (r.name.as_str(), r.ty))
        .collect();
    assert_eq!(
        tail,
        [
            ("hi", Ty::I64),
            ("lo", Ty::I64),
            ("pc", Ty::I32),
            ("npc", Ty::I32),
            ("ds", Ty::I1)
        ]
    );
    // FPU control/status and accumulator are appended at the end.
    assert_eq!(rf.regs[199].name, "fcr31");
    assert_eq!(rf.regs[200].name, "facc");
    assert_eq!(rf.regs[199].ty, Ty::I32);
    assert_eq!(pc_port_arch_mips::FCR31.0, 199);
    assert_eq!(pc_port_arch_mips::FACC.0, 200);
    // VU0 ACC halves, I and Q (D51).
    let vu: Vec<(&str, Ty)> = rf.regs[201..205]
        .iter()
        .map(|r| (r.name.as_str(), r.ty))
        .collect();
    assert_eq!(
        vu,
        [
            ("vaccl", Ty::I64),
            ("vacch", Ty::I64),
            ("vu0i", Ty::I32),
            ("vu0q", Ty::I32)
        ]
    );
    assert_eq!(pc_port_arch_mips::VACC_LO.0, 201);
    assert_eq!(pc_port_arch_mips::VU0_Q.0, 204);
    // VU0 integer registers vi1..vi15 and status/MAC/clip/R (D54).
    for i in 1..16u8 {
        let id = pc_port_arch_mips::vi(i).0 as usize;
        assert_eq!(id, 204 + i as usize);
        assert_eq!(rf.regs[id].name, format!("vi{i}"));
        assert_eq!(rf.regs[id].ty, Ty::I16);
    }
    for (r, n) in [
        (pc_port_arch_mips::VU0_STATUS, "vu0st"),
        (pc_port_arch_mips::VU0_MAC, "vu0mac"),
        (pc_port_arch_mips::VU0_CLIP, "vu0clip"),
        (pc_port_arch_mips::VU0_R, "vu0r"),
        (pc_port_arch_mips::SA, "sa"),
    ] {
        assert_eq!(rf.regs[r.0 as usize].name, n);
        assert_eq!(rf.regs[r.0 as usize].ty, Ty::I32);
    }
    assert_eq!(rf.pc, PC);
    assert_eq!(arch.mem_model().size, 64 * 1024);
    assert_eq!(arch.mem_model().endian, Endian::Little);

    let mut st = GuestState::new(rf, arch.mem_model());
    st.regs[PC.0 as usize] = 0x1230;
    st.regs[NPC.0 as usize] = 0x9999;
    st.regs[DS.0 as usize] = 1;
    st.regs[0] = 77;
    arch.sanitize_state(&mut st);
    assert_eq!((st.reg(NPC), st.reg(DS), st.regs[0]), (0x1234, 0, 0));

    let img = image_at(BASE, &[Op::Jr { rs: RA_N }, NOP]);
    let insn = arch.decode(&img, BASE).unwrap();
    assert_eq!(insn.text, "jr ra");
    assert_eq!(insn.bytes, vec![0x08, 0x00, 0xE0, 0x03]); // 0x03E00008 little-endian
    assert_eq!(arch.decode(&img, BASE + 4).unwrap().text, "nop");
    assert!(arch.decode(&img, BASE + 8).is_none());
    assert!(arch.decode(&img, BASE + 2).is_none());

    let funcs = arch.discover_functions(&img);
    assert!(arch.lift_function(&img, &funcs[0]).is_ok());
}

#[test]
fn discovery_follows_branches_and_slots() {
    let arch = MipsArch::new();
    // 0x1000: beq a0, zero, 0x1010 (off 3)
    // 0x1004:   nop (slot)
    // 0x1008: jal 0x3000         (call: continues after its slot)
    // 0x100C:   nop (slot)
    // 0x1010: jr ra
    // 0x1014:   nop (slot)
    // 0x1018: nop                (unreachable)
    let img = image_at(
        BASE,
        &[
            Op::Br2 {
                op: Br2::Beq,
                rs: A0,
                rt: ZERO,
                off: 3,
            },
            NOP,
            Op::J {
                link: true,
                index: 0x3000 >> 2,
            },
            NOP,
            Op::Jr { rs: RA_N },
            NOP,
            NOP,
        ],
    );
    let funcs = arch.discover_functions(&img);
    assert_eq!(funcs.len(), 1);
    assert_eq!(funcs[0].entry, BASE);
    assert_eq!(
        funcs[0].insn_addrs,
        vec![0x1000, 0x1004, 0x1008, 0x100C, 0x1010, 0x1014]
    );
}

#[test]
fn discovery_is_budget_bounded() {
    // A long straight line of nops still terminates and is capped.
    let ops = vec![NOP; 30_000];
    let img = image_at(BASE, &ops);
    let funcs = MipsArch::new().discover_functions(&img);
    assert_eq!(funcs.len(), 1);
    assert!(funcs[0].insn_addrs.len() <= pc_port_arch_mips::discover::MAX_FUNCTION_INSNS);
}
