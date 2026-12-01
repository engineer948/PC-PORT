// SPDX-License-Identifier: GPL-3.0-or-later
//! Loaded executables.
//!
//! **All text in a [`CodeImage`] (segment names, symbols, strings) comes from
//! an untrusted binary.** It must never be interpreted as instructions, used as
//! a C identifier/comment, or shown to an AI without going through
//! `pc_port_scan::UntrustedText`.

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Segment {
    /// Untrusted.
    pub name: String,
    pub addr: u64,
    pub bytes: Vec<u8>,
    pub executable: bool,
}

impl Segment {
    pub fn contains(&self, addr: u64, len: u64) -> bool {
        addr >= self.addr
            && addr
                .checked_add(len)
                .is_some_and(|end| end <= self.addr + self.bytes.len() as u64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Symbol {
    pub addr: u64,
    /// Untrusted raw bytes, decoded lossily.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RawString {
    pub addr: u64,
    /// Untrusted.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeImage {
    /// Architecture id, matches [`crate::Arch::name`].
    pub arch: String,
    /// Container format id, e.g. `"toy"`.
    pub format: String,
    pub entry: u64,
    pub segments: Vec<Segment>,
    pub symbols: Vec<Symbol>,
    pub strings: Vec<RawString>,
}

impl CodeImage {
    /// Reads `len` bytes of executable code at `addr`, if fully inside one executable segment.
    pub fn code_bytes(&self, addr: u64, len: u64) -> Option<&[u8]> {
        self.segments.iter().filter(|s| s.executable).find_map(|s| {
            s.contains(addr, len).then(|| {
                let off = (addr - s.addr) as usize;
                &s.bytes[off..off + len as usize]
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error("unrecognized file format")]
    UnknownFormat,
    #[error("malformed file: {0}")]
    Malformed(String),
}
