// SPDX-License-Identifier: GPL-3.0-or-later
//! Reference interpreter (the oracle). Written to be obviously correct, not
//! fast: plain Rust integer ops straight from the ISA table in `lib.rs`. It
//! deliberately does NOT reuse the IR evaluator's helpers.

use crate::isa::{self, Cc, Op};
use crate::{C, PC, TRAP_FETCH, TRAP_ILLEGAL, Z};
use pc_port_core::{CodeImage, StepResult};
use pc_port_ir::{GuestState, MemModel, RegFile, RegId};

fn r(st: &GuestState, i: u8) -> u32 {
    if i == 0 {
        0
    } else {
        st.regs[i as usize] as u32
    }
}
fn w(st: &mut GuestState, i: u8, v: u32) {
    if i != 0 {
        st.regs[i as usize] = v as u64;
    }
}
fn ea(st: &GuestState, ra: u8, imm: i16) -> u64 {
    r(st, ra).wrapping_add(imm as i32 as u32) as u64
}

pub fn step(rf: &RegFile, mm: &MemModel, image: &CodeImage, st: &mut GuestState) -> StepResult {
    let pc = st.reg(PC) as u32;
    let Some(word) = isa::fetch(image, pc as u64) else {
        return StepResult::Trap(TRAP_FETCH);
    };
    let mut next = pc.wrapping_add(4);
    match isa::decode(word) {
        Op::Halt => return StepResult::Halt,
        Op::Illegal(_) => return StepResult::Trap(TRAP_ILLEGAL),
        Op::Li { rd, imm } => w(st, rd, imm as i32 as u32),
        Op::Add { rd, ra, rb } => w(st, rd, r(st, ra).wrapping_add(r(st, rb))),
        Op::Sub { rd, ra, rb } => w(st, rd, r(st, ra).wrapping_sub(r(st, rb))),
        Op::And { rd, ra, rb } => w(st, rd, r(st, ra) & r(st, rb)),
        Op::Xor { rd, ra, rb } => w(st, rd, r(st, ra) ^ r(st, rb)),
        Op::Shl { rd, ra, rb } => w(st, rd, r(st, ra) << (r(st, rb) & 31)),
        Op::Shr { rd, ra, rb } => w(st, rd, r(st, ra) >> (r(st, rb) & 31)),
        Op::Addi { rd, ra, imm } => w(st, rd, r(st, ra).wrapping_add(imm as i32 as u32)),
        Op::Ldw { rd, ra, imm } => {
            let a = ea(st, ra, imm);
            let v = st.read(mm, a, 4) as u32;
            w(st, rd, v)
        }
        Op::Stw { rd, ra, imm } => {
            let a = ea(st, ra, imm);
            let v = r(st, rd);
            st.write(mm, a, 4, v as u64)
        }
        Op::Ldb { rd, ra, imm } => {
            let a = ea(st, ra, imm);
            let v = st.read(mm, a, 1) as u32;
            w(st, rd, v)
        }
        Op::Cmp { ra, rb } => {
            let (a, b) = (r(st, ra), r(st, rb));
            set(st, rf, Z, (a == b) as u64);
            set(st, rf, C, (a < b) as u64);
        }
        Op::B { cc, off } => {
            let take = match cc {
                Cc::Al => true,
                Cc::Eq => st.reg(Z) != 0,
                Cc::Ne => st.reg(Z) == 0,
                Cc::Ltu => st.reg(C) != 0,
            };
            if take {
                next = isa::branch_target(pc as u64, off) as u32;
            }
        }
        Op::Divu { rd, ra, rb } => {
            let b = r(st, rb);
            w(st, rd, r(st, ra).checked_div(b).unwrap_or(0)) // divu by zero = 0
        }
    }
    st.regs[PC.0 as usize] = next as u64;
    StepResult::Continue
}

fn set(st: &mut GuestState, rf: &RegFile, id: RegId, v: u64) {
    st.set_reg(rf, id, v)
}
