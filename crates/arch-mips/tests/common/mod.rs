// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared helpers for the arch-mips integration tests.
#![allow(dead_code)]

use pc_port_arch_mips::isa::{encode, Op};
use pc_port_arch_mips::{MipsArch, DS, HI, LO, NPC, PC};
use pc_port_core::{Arch, CodeImage, Segment, StepResult};
use pc_port_ir::GuestState;

pub const BASE: u64 = 0x1000;

// ABI register numbers used in the tests.
pub const ZERO: u8 = 0;
pub const V0: u8 = 2;
pub const A0: u8 = 4;
pub const A1: u8 = 5;
pub const T0: u8 = 8;
pub const T1: u8 = 9;
pub const T2: u8 = 10;
pub const T3: u8 = 11;
pub const RA_N: u8 = 31;

pub fn image_at(base: u64, ops: &[Op]) -> CodeImage {
    let mut bytes = Vec::new();
    for op in ops {
        bytes.extend_from_slice(&encode(op).to_le_bytes());
    }
    CodeImage {
        arch: "mips-r5900".into(),
        format: "test".into(),
        entry: base,
        segments: vec![Segment {
            name: "code".into(),
            addr: base,
            bytes,
            executable: true,
        }],
        symbols: vec![],
        strings: vec![],
    }
}

pub struct Cpu {
    pub arch: MipsArch,
    pub img: CodeImage,
    pub st: GuestState,
}

impl Cpu {
    /// Program `ops` at [`BASE`], pc = BASE, npc = BASE + 4, ds = 0, all zero.
    pub fn new(ops: &[Op]) -> Self {
        let arch = MipsArch::new();
        let img = image_at(BASE, ops);
        let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
        st.set_reg(arch.reg_file(), PC, BASE);
        arch.sanitize_state(&mut st);
        Cpu { arch, img, st }
    }
    pub fn set(&mut self, r: u8, v: u64) -> &mut Self {
        self.st.regs[r as usize] = v;
        self
    }
    pub fn r(&self, r: u8) -> u64 {
        self.st.regs[r as usize]
    }
    pub fn hi(&self) -> u64 {
        self.st.reg(HI)
    }
    pub fn lo(&self) -> u64 {
        self.st.reg(LO)
    }
    pub fn set_hilo(&mut self, hi: u64, lo: u64) {
        self.st.regs[HI.0 as usize] = hi;
        self.st.regs[LO.0 as usize] = lo;
    }
    pub fn pc(&self) -> u64 {
        self.st.reg(PC)
    }
    pub fn npc(&self) -> u64 {
        self.st.reg(NPC)
    }
    pub fn ds(&self) -> u64 {
        self.st.reg(DS)
    }
    pub fn step(&mut self) -> StepResult {
        self.arch.step(&self.img, &mut self.st)
    }
    /// Steps once and asserts `Continue`.
    pub fn ok(&mut self) {
        assert_eq!(self.step(), StepResult::Continue);
    }
    /// Steps once and asserts `Trap(code)` with the whole state unchanged.
    pub fn traps(&mut self, code: u32) {
        let before = self.st.clone();
        assert_eq!(self.step(), StepResult::Trap(code));
        assert_eq!(self.st, before, "trap modified state");
    }
}

/// Runs a single instruction on registers `init` and returns the CPU after it
/// (asserting `Continue` and a normal advance).
pub fn run1(op: Op, init: &[(u8, u64)]) -> Cpu {
    let mut c = Cpu::new(&[op]);
    for &(r, v) in init {
        c.set(r, v);
    }
    c.ok();
    assert_eq!(c.pc(), BASE + 4);
    assert_eq!(c.npc(), BASE + 8);
    assert_eq!(c.ds(), 0);
    c
}

/// Runs a single instruction that must trap with `code` and leave state unchanged.
pub fn trap1(op: Op, init: &[(u8, u64)], code: u32) {
    let mut c = Cpu::new(&[op]);
    for &(r, v) in init {
        c.set(r, v);
    }
    c.traps(code);
}
