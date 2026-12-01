// SPDX-License-Identifier: GPL-3.0-or-later
//! The toy executable container (`.toy`). All integers big-endian.
//!
//! ```text
//! magic    "PCPTOY01"
//! u32      entry
//! u32      code_addr   (4-aligned)
//! u32      code_len    (multiple of 4, <= 16 MiB)
//! u8[]     code
//! u32      nsyms   (<= 65536), each: u32 addr, u16 len, u8[len] name
//! u32      nstrs   (<= 65536), each: u16 len, u8[len] text
//! ```
//! The loader treats the file as hostile: every length is bounds-checked and
//! names/strings are decoded lossily and never interpreted.

use pc_port_core::{CodeImage, LoadError, Loader, RawString, Segment, Symbol};

pub const MAGIC: &[u8; 8] = b"PCPTOY01";
pub const MAX_CODE: usize = 16 << 20;
pub const MAX_ENTRIES: u32 = 65536;

pub struct ToyLoader;

struct Rd<'a> {
    b: &'a [u8],
    o: usize,
}
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], LoadError> {
        let end = self.o.checked_add(n).filter(|&e| e <= self.b.len());
        let end =
            end.ok_or_else(|| LoadError::Malformed(format!("truncated at offset {}", self.o)))?;
        let s = &self.b[self.o..end];
        self.o = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, LoadError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u16(&mut self) -> Result<u16, LoadError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
}

impl Loader for ToyLoader {
    fn name(&self) -> &'static str {
        "toy"
    }
    fn probe(&self, bytes: &[u8]) -> bool {
        bytes.starts_with(MAGIC)
    }
    fn load(&self, bytes: &[u8]) -> Result<CodeImage, LoadError> {
        if !self.probe(bytes) {
            return Err(LoadError::UnknownFormat);
        }
        let mut r = Rd {
            b: bytes,
            o: MAGIC.len(),
        };
        let entry = r.u32()? as u64;
        let code_addr = r.u32()?;
        let code_len = r.u32()? as usize;
        if code_addr % 4 != 0 || !code_len.is_multiple_of(4) || code_len > MAX_CODE {
            return Err(LoadError::Malformed("bad code segment header".into()));
        }
        if (code_addr as u64) + (code_len as u64) > u32::MAX as u64 + 1 {
            return Err(LoadError::Malformed(
                "code segment exceeds 32-bit space".into(),
            ));
        }
        let code = r.take(code_len)?.to_vec();
        let nsyms = r.u32()?;
        if nsyms > MAX_ENTRIES {
            return Err(LoadError::Malformed("too many symbols".into()));
        }
        let mut symbols = Vec::new();
        for _ in 0..nsyms {
            let addr = r.u32()? as u64;
            let len = r.u16()? as usize;
            let name = String::from_utf8_lossy(r.take(len)?).into_owned();
            symbols.push(Symbol { addr, name });
        }
        let nstrs = r.u32()?;
        if nstrs > MAX_ENTRIES {
            return Err(LoadError::Malformed("too many strings".into()));
        }
        let mut strings = Vec::new();
        for i in 0..nstrs {
            let len = r.u16()? as usize;
            let text = String::from_utf8_lossy(r.take(len)?).into_owned();
            strings.push(RawString {
                addr: i as u64,
                text,
            });
        }
        if r.o != bytes.len() {
            return Err(LoadError::Malformed("trailing bytes".into()));
        }
        Ok(CodeImage {
            arch: crate::ARCH_NAME.into(),
            format: "toy".into(),
            entry,
            segments: vec![Segment {
                name: "code".into(),
                addr: code_addr as u64,
                bytes: code,
                executable: true,
            }],
            symbols,
            strings,
        })
    }
}

/// Serializes a toy image (inverse of [`ToyLoader::load`]). Symbol/string
/// bytes are written as given, so tests can embed hostile content.
pub fn write_toy(
    entry: u32,
    code_addr: u32,
    code: &[u32],
    symbols: &[(u32, &[u8])],
    strings: &[&[u8]],
) -> Vec<u8> {
    let mut o = MAGIC.to_vec();
    o.extend_from_slice(&entry.to_be_bytes());
    o.extend_from_slice(&code_addr.to_be_bytes());
    o.extend_from_slice(&((code.len() * 4) as u32).to_be_bytes());
    for w in code {
        o.extend_from_slice(&w.to_be_bytes());
    }
    o.extend_from_slice(&(symbols.len() as u32).to_be_bytes());
    for (a, n) in symbols {
        o.extend_from_slice(&a.to_be_bytes());
        o.extend_from_slice(&(n.len().min(u16::MAX as usize) as u16).to_be_bytes());
        o.extend_from_slice(&n[..n.len().min(u16::MAX as usize)]);
    }
    o.extend_from_slice(&(strings.len() as u32).to_be_bytes());
    for s in strings {
        o.extend_from_slice(&(s.len().min(u16::MAX as usize) as u16).to_be_bytes());
        o.extend_from_slice(&s[..s.len().min(u16::MAX as usize)]);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_truncation() {
        let bytes = write_toy(4, 0, &[0x0110_0005, 0], &[(4, b"main")], &[b"hello"]);
        let img = ToyLoader.load(&bytes).unwrap();
        assert_eq!(img.entry, 4);
        assert_eq!(img.symbols[0].name, "main");
        assert_eq!(img.strings[0].text, "hello");
        for cut in 0..bytes.len() {
            assert!(ToyLoader.load(&bytes[..cut]).is_err(), "cut {cut}");
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(ToyLoader.load(&extra).is_err());
    }

    #[test]
    fn hostile_lengths() {
        let mut b = MAGIC.to_vec();
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc]);
        assert!(ToyLoader.load(&b).is_err());
    }
}
