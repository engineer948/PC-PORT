// SPDX-License-Identifier: GPL-3.0-or-later
//! Orchestrator's core tests for the VU interpreter (D59): I/E bits, vf0,
//! ACC forms, stop reasons. Known values are exact float bit patterns.

use pc_port_arch_vu::isa::{self, arith, encode_upper, Upper, VuArith, VuSrc, BIT_E, BIT_I};
use pc_port_arch_vu::{Stop, Vu, VuKind};

const XYZW: u8 = 0b1111;
const NOP: u32 = 0x0000_02FF;

fn f(x: f32) -> u32 {
    x.to_bits()
}

#[test]
fn loi_then_addi_and_ebit_delay_slot() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(1.0), f(2.0), f(3.0), f(4.0)];
    // pair 0: NOP upper, LOI 0.5 (I bit)
    v.put_pair(0, f(0.5), NOP | BIT_I);
    // pair 1: ADDi.xyzw vf2, vf1, I  — reads I = 0.5 written by pair 0
    let addi = encode_upper(&arith(VuArith::Add, VuSrc::I, false, XYZW, 2, 1, 0));
    v.put_pair(8, isa::LOWER_NOP, addi | BIT_E);
    // pair 2: delay slot of the E bit: MUL.x vf3, vf1, vf1 still executes
    let mul = encode_upper(&arith(VuArith::Mul, VuSrc::Vec, false, 0b1000, 3, 1, 1));
    v.put_pair(16, isa::LOWER_NOP, mul);
    // pair 3: must not execute
    let poison = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, XYZW, 4, 1, 1));
    v.put_pair(24, isa::LOWER_NOP, poison);
    v.start(0);
    assert_eq!(v.run(100), Stop::Ended);
    assert_eq!(v.vf[2], [f(1.5), f(2.5), f(3.5), f(4.5)]);
    assert_eq!(v.vf[3], [f(1.0), 0, 0, 0]);
    assert_eq!(v.vf[4], [0; 4]);
    assert_eq!(v.pc, 24);
    assert!(!v.running);
}

#[test]
fn i_bit_upper_reads_old_i() {
    let mut v = Vu::new(VuKind::Vu1);
    v.i = f(10.0);
    v.vf[1] = [f(1.0); 4];
    let addi = encode_upper(&arith(VuArith::Add, VuSrc::I, false, XYZW, 2, 1, 0));
    v.put_pair(0, f(100.0), addi | BIT_I);
    v.start(0);
    assert_eq!(v.run(1), Stop::StepLimit);
    assert_eq!(v.vf[2], [f(11.0); 4]);
    assert_eq!(v.i, f(100.0));
}

#[test]
fn vf0_reads_constant_and_drops_writes() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[0] = [f(7.0); 4]; // ignored storage
    let add = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, XYZW, 0, 0, 0));
    let add2 = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, XYZW, 5, 0, 0));
    v.put_pair(0, isa::LOWER_NOP, add);
    v.put_pair(8, isa::LOWER_NOP, add2);
    v.start(0);
    v.run(2);
    assert_eq!(v.vf(0), [0, 0, 0, f(1.0)]);
    assert_eq!(v.vf[5], [0, 0, 0, f(2.0)]);
}

#[test]
fn mula_madd_accumulate_and_set_flags() {
    let mut v = Vu::new(VuKind::Vu1);
    v.vf[1] = [f(2.0), f(-3.0), 0, f(1.0)];
    v.vf[2] = [f(4.0); 4];
    let mula = encode_upper(&arith(VuArith::Mul, VuSrc::Bc(0), true, XYZW, 0, 1, 2));
    let madd = encode_upper(&arith(VuArith::Madd, VuSrc::Vec, false, 0b1110, 3, 1, 2));
    v.put_pair(0, isa::LOWER_NOP, mula);
    v.put_pair(8, isa::LOWER_NOP, madd);
    v.start(0);
    v.run(2);
    assert_eq!(v.acc, [f(8.0), f(-12.0), 0, f(4.0)]);
    assert_eq!(v.vf[3], [f(16.0), f(-24.0), 0, 0]);
    // MAC: z lane zero (bit 1), y lane sign (bit 4 + 2); w not in dest.
    assert_eq!(v.mac, 0b10 | 1 << 6);
    // status: Z and S plus sticky copies.
    assert_eq!(v.status, 0b11 | 0b11 << 6);
}

#[test]
fn reserved_and_unimplemented_stop_without_changes() {
    let mut v = Vu::new(VuKind::Vu1);
    v.put_pair(0, isa::LOWER_NOP, 0x0000_0030); // special1 0x30: lower-only code
    v.start(0);
    let before = v.clone();
    assert_eq!(v.run(5), Stop::Reserved { pc: 0, upper: 0x30 });
    assert_eq!(v, before);
    v.put_pair(0, 0x1234_5678, NOP);
    assert_eq!(
        v.run(5),
        Stop::Unimplemented {
            pc: 0,
            lower: 0x1234_5678
        }
    );
}

#[test]
fn pc_and_data_wrap_per_kind() {
    let mut v = Vu::new(VuKind::Vu0);
    assert_eq!(v.micro.len(), 4096);
    v.put_pair(4096 - 8, isa::LOWER_NOP, NOP);
    v.start(4096 - 8);
    v.run(1);
    assert_eq!(v.pc, 0);
    v.data_write(4096 - 2, 4, 0xAABB_CCDD);
    assert_eq!(v.data[4094], 0xDD);
    assert_eq!(v.data[1], 0xAA);
    assert_eq!(v.data_read(4094, 4), 0xAABB_CCDD);
}

#[test]
fn canonical_nop_round_trips() {
    assert_eq!(isa::decode_upper(NOP), Upper::Nop);
    assert_eq!(encode_upper(&Upper::Nop), NOP);
}
