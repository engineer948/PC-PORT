// SPDX-License-Identifier: GPL-3.0-or-later
//! Types, register files, the memory model and the concrete guest state.

use serde::Serialize;
use std::fmt;

/// IR value types. Integers only for now; floats/vectors arrive with the
/// first architecture that needs them (see `docs/NEXT.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ty {
    I1,
    I8,
    I16,
    I32,
    I64,
}

impl Ty {
    pub const fn bits(self) -> u32 {
        match self {
            Ty::I1 => 1,
            Ty::I8 => 8,
            Ty::I16 => 16,
            Ty::I32 => 32,
            Ty::I64 => 64,
        }
    }
    /// Size in bytes when stored in memory (`None` for `I1`).
    pub const fn bytes(self) -> Option<u32> {
        match self {
            Ty::I1 => None,
            Ty::I8 => Some(1),
            Ty::I16 => Some(2),
            Ty::I32 => Some(4),
            Ty::I64 => Some(8),
        }
    }
    /// All-ones mask of this width.
    pub const fn mask(self) -> u64 {
        match self {
            Ty::I64 => u64::MAX,
            t => (1u64 << t.bits()) - 1,
        }
    }
    /// The sign bit of this width.
    pub const fn sign_bit(self) -> u64 {
        1u64 << (self.bits() - 1)
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "i{}", self.bits())
    }
}

/// Index of a register in a [`RegFile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct RegId(pub u32);

/// One guest register. Names must be valid C identifiers (`[A-Za-z_][A-Za-z0-9_]*`);
/// they come from our own architecture code, never from a binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegDesc {
    pub name: String,
    pub ty: Ty,
}

/// The guest register file of an architecture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegFile {
    pub regs: Vec<RegDesc>,
    /// The program counter register. `Exit` terminators write it.
    pub pc: RegId,
}

impl RegFile {
    pub fn get(&self, id: RegId) -> &RegDesc {
        &self.regs[id.0 as usize]
    }
    pub fn len(&self) -> usize {
        self.regs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.regs.is_empty()
    }
    pub fn find(&self, name: &str) -> Option<RegId> {
        self.regs
            .iter()
            .position(|r| r.name == name)
            .map(|i| RegId(i as u32))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Endian {
    Little,
    Big,
}

/// Flat guest memory: `size` bytes (a power of two). Byte `i` of an access at
/// address `a` lives at `(a + i) & (size - 1)` — every byte address wraps
/// individually. This is the Phase-0 model; real platforms will add memory
/// maps in the runtime, but the rule "interpreter, IR evaluator and C agree"
/// stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MemModel {
    pub size: u64,
    pub endian: Endian,
}

impl MemModel {
    pub fn new(size: u64, endian: Endian) -> Self {
        assert!(size.is_power_of_two(), "memory size must be a power of two");
        MemModel { size, endian }
    }
    pub fn mask(&self) -> u64 {
        self.size - 1
    }
}

/// Concrete guest state: register values (each masked to its width) and memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestState {
    pub regs: Vec<u64>,
    pub mem: Vec<u8>,
}

impl GuestState {
    pub fn new(rf: &RegFile, mm: &MemModel) -> Self {
        GuestState {
            regs: vec![0; rf.len()],
            mem: vec![0; mm.size as usize],
        }
    }
    pub fn reg(&self, id: RegId) -> u64 {
        self.regs[id.0 as usize]
    }
    /// Writes a register, masking the value to the register's width.
    pub fn set_reg(&mut self, rf: &RegFile, id: RegId, v: u64) {
        self.regs[id.0 as usize] = v & rf.get(id).ty.mask();
    }
    /// Reads `bytes` bytes at `addr` using the memory model's wrap and endianness rules.
    pub fn read(&self, mm: &MemModel, addr: u64, bytes: u32) -> u64 {
        let mask = mm.mask();
        let mut v = 0u64;
        for i in 0..bytes as u64 {
            let b = self.mem[(addr.wrapping_add(i) & mask) as usize] as u64;
            match mm.endian {
                Endian::Big => v = (v << 8) | b,
                Endian::Little => v |= b << (8 * i),
            }
        }
        v
    }
    /// Writes the low `bytes` bytes of `v` at `addr`.
    pub fn write(&mut self, mm: &MemModel, addr: u64, bytes: u32, v: u64) {
        let mask = mm.mask();
        for i in 0..bytes as u64 {
            let shift = match mm.endian {
                Endian::Big => 8 * (bytes as u64 - 1 - i),
                Endian::Little => 8 * i,
            };
            self.mem[(addr.wrapping_add(i) & mask) as usize] = (v >> shift) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks() {
        assert_eq!(Ty::I1.mask(), 1);
        assert_eq!(Ty::I8.mask(), 0xff);
        assert_eq!(Ty::I32.mask(), 0xffff_ffff);
        assert_eq!(Ty::I64.mask(), u64::MAX);
        assert_eq!(Ty::I16.sign_bit(), 0x8000);
    }

    #[test]
    fn memory_endianness_and_wrap() {
        let rf = RegFile {
            regs: vec![],
            pc: RegId(0),
        };
        for endian in [Endian::Big, Endian::Little] {
            let mm = MemModel::new(16, endian);
            let mut s = GuestState::new(&rf, &mm);
            s.write(&mm, 14, 4, 0x1122_3344); // wraps: bytes at 14,15,0,1
            assert_eq!(s.read(&mm, 14, 4), 0x1122_3344);
            let first = if endian == Endian::Big { 0x11 } else { 0x44 };
            assert_eq!(s.mem[14], first);
            assert_eq!(s.read(&mm, 14 + 16 * 1000, 4), 0x1122_3344);
        }
    }
}
