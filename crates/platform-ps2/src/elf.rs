// SPDX-License-Identifier: GPL-3.0-or-later
//! Hostile-input-safe ELF32 (little-endian, `EM_MIPS`) loader.
//!
//! Only the public System V ABI / ELF specification is used. The file is
//! untrusted: every offset and size is checked with checked arithmetic, all
//! allocations are bounded by the limits below, and symbol names / strings
//! are decoded lossily and never interpreted.
//!
//! Decisions where the specification is silent or lenient:
//! * Overlap check: `PT_LOAD` segments (or `SHF_ALLOC` sections in the
//!   fallback) must not overlap in *virtual* address space. File ranges may
//!   overlap (linkers do share file pages).
//! * `p_vaddr + p_memsz` must be `<= u32::MAX` (a segment ending exactly at
//!   2^32 is rejected).
//! * `p_filesz > p_memsz` is malformed.
//! * `e_shnum == 0` means "no section headers" (the ELF extended numbering
//!   scheme is not supported); `e_shstrndx` must then be 0.
//! * Every non-`NOBITS` section range must lie inside the file, even
//!   sections we do not use.
//! * A kept `STT_FUNC` symbol whose name offset is outside its string table,
//!   or whose name is not NUL-terminated inside it, is malformed. Names over
//!   [`MAX_SYMBOL_NAME`] bytes are truncated, not rejected.
//! * The fallback to sections is used only when `e_phnum == 0`.

use pc_port_core::{CodeImage, LoadError, Loader, RawString, Segment, Symbol};

/// Maximum number of program headers.
pub const MAX_PROGRAM_HEADERS: u64 = 64;
/// Maximum number of section headers.
pub const MAX_SECTION_HEADERS: u64 = 4096;
/// Maximum sum of `p_memsz` over all loaded segments (zero-padding bomb guard).
pub const MAX_TOTAL_MEMSZ: u64 = 64 << 20;
/// Maximum number of symbols kept.
pub const MAX_SYMBOLS: usize = 65536;
/// Maximum symbol (and section) name length in bytes; longer names are truncated.
pub const MAX_SYMBOL_NAME: usize = 4096;
/// Minimum length of an extracted printable-ASCII run.
pub const MIN_STRING_LEN: usize = 6;
/// Maximum number of extracted strings.
pub const MAX_STRINGS: usize = 4096;
/// Maximum length in bytes of one extracted string (longer runs are truncated).
pub const MAX_STRING_LEN: usize = 1024;

const EHDR_SIZE: u64 = 52;
const PHDR_SIZE: u64 = 32;
const SHDR_SIZE: u64 = 40;
const SYM_SIZE: u64 = 16;
const EM_MIPS: u16 = 8;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const SHT_NULL: u32 = 0;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;
const SHF_WRITE: u32 = 1;
const SHF_ALLOC: u32 = 2;
const SHF_EXECINSTR: u32 = 4;
const STT_FUNC: u8 = 2;

/// Loader for ELF32 little-endian MIPS executables.
pub struct Elf32Loader;

fn bad(msg: impl Into<String>) -> LoadError {
    LoadError::Malformed(msg.into())
}

/// Returns `b[off..off+len]` or `Malformed` if it is not entirely inside `b`.
fn slice<'a>(b: &'a [u8], off: u64, len: u64, what: &str) -> Result<&'a [u8], LoadError> {
    off.checked_add(len)
        .filter(|&e| e <= b.len() as u64)
        .map(|e| &b[off as usize..e as usize])
        .ok_or_else(|| bad(format!("{what} out of file bounds")))
}

fn rd_u16(b: &[u8], off: u64) -> Result<u16, LoadError> {
    Ok(u16::from_le_bytes(
        slice(b, off, 2, "field")?.try_into().unwrap(),
    ))
}

fn rd_u32(b: &[u8], off: u64) -> Result<u32, LoadError> {
    Ok(u32::from_le_bytes(
        slice(b, off, 4, "field")?.try_into().unwrap(),
    ))
}

/// Reads the NUL-terminated string at `off` in `table`, truncated to `max`.
fn cstr(table: &[u8], off: u64) -> Result<&[u8], LoadError> {
    let rest = usize::try_from(off)
        .ok()
        .and_then(|o| table.get(o..))
        .ok_or_else(|| bad("string offset out of table"))?;
    let end = rest
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| bad("unterminated string"))?;
    Ok(&rest[..end.min(MAX_SYMBOL_NAME)])
}

struct Phdr {
    p_type: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    flags: u32,
}

struct Shdr {
    name: u32,
    typ: u32,
    flags: u32,
    addr: u64,
    offset: u64,
    size: u64,
    link: u32,
    entsize: u32,
}

impl Shdr {
    /// File bytes of this section (empty for `NOBITS`/null).
    fn data<'a>(&self, b: &'a [u8]) -> &'a [u8] {
        if self.typ == SHT_NULL || self.typ == SHT_NOBITS {
            return &[];
        }
        // Range was validated in `load`.
        slice(b, self.offset, self.size, "section").unwrap_or(&[])
    }
}

fn flag_string(r: bool, w: bool, x: bool) -> String {
    let c = |v, ch| if v { ch } else { '-' };
    [c(r, 'r'), c(w, 'w'), c(x, 'x')].iter().collect()
}

/// A not-yet-materialised loadable range.
struct Pending {
    name: String,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    file_off: u64,
    executable: bool,
}

impl Loader for Elf32Loader {
    fn name(&self) -> &'static str {
        "elf32-mips"
    }

    fn probe(&self, b: &[u8]) -> bool {
        b.len() >= 20
            && b.starts_with(b"\x7fELF")
            && b[4] == 1 // ELFCLASS32
            && b[5] == 1 // ELFDATA2LSB
            && u16::from_le_bytes([b[18], b[19]]) == EM_MIPS
    }

    fn load(&self, b: &[u8]) -> Result<CodeImage, LoadError> {
        if !self.probe(b) {
            return Err(LoadError::UnknownFormat);
        }
        slice(b, 0, EHDR_SIZE, "ELF header")?;
        let entry = rd_u32(b, 24)?;
        let phoff = rd_u32(b, 28)? as u64;
        let shoff = rd_u32(b, 32)? as u64;
        let phentsize = rd_u16(b, 42)? as u64;
        let phnum = rd_u16(b, 44)? as u64;
        let shentsize = rd_u16(b, 46)? as u64;
        let shnum = rd_u16(b, 48)? as u64;
        let shstrndx = rd_u16(b, 50)? as u64;

        // Program headers.
        if phnum > MAX_PROGRAM_HEADERS {
            return Err(bad("too many program headers"));
        }
        let mut phdrs = Vec::new();
        if phnum > 0 {
            if phentsize != PHDR_SIZE || phoff < EHDR_SIZE {
                return Err(bad("bad program header table"));
            }
            let t = slice(b, phoff, phnum * PHDR_SIZE, "program header table")?;
            for i in 0..phnum as usize {
                let p = &t[i * 32..i * 32 + 32];
                let w = |o: usize| u32::from_le_bytes(p[o..o + 4].try_into().unwrap());
                phdrs.push(Phdr {
                    p_type: w(0),
                    offset: w(4) as u64,
                    vaddr: w(8) as u64,
                    filesz: w(16) as u64,
                    memsz: w(20) as u64,
                    flags: w(24),
                });
            }
        }

        // Section headers.
        if shnum > MAX_SECTION_HEADERS {
            return Err(bad("too many section headers"));
        }
        let mut shdrs = Vec::new();
        if shnum > 0 {
            if shentsize != SHDR_SIZE || shoff < EHDR_SIZE {
                return Err(bad("bad section header table"));
            }
            let t = slice(b, shoff, shnum * SHDR_SIZE, "section header table")?;
            for i in 0..shnum as usize {
                let s = &t[i * 40..i * 40 + 40];
                let w = |o: usize| u32::from_le_bytes(s[o..o + 4].try_into().unwrap());
                let h = Shdr {
                    name: w(0),
                    typ: w(4),
                    flags: w(8),
                    addr: w(12) as u64,
                    offset: w(16) as u64,
                    size: w(20) as u64,
                    link: w(24),
                    entsize: w(36),
                };
                if h.typ != SHT_NULL && h.typ != SHT_NOBITS {
                    slice(b, h.offset, h.size, "section")?;
                }
                shdrs.push(h);
            }
            if shstrndx >= shnum {
                return Err(bad("e_shstrndx out of range"));
            }
            if shstrndx != 0 && shdrs[shstrndx as usize].typ != SHT_STRTAB {
                return Err(bad("e_shstrndx is not a string table"));
            }
        } else if shstrndx != 0 {
            return Err(bad("e_shstrndx set without section headers"));
        }

        // Loadable ranges.
        let mut pending = Vec::new();
        if phnum > 0 {
            for (i, p) in phdrs
                .iter()
                .enumerate()
                .filter(|(_, p)| p.p_type == PT_LOAD)
            {
                if p.filesz > p.memsz {
                    return Err(bad("p_filesz exceeds p_memsz"));
                }
                slice(b, p.offset, p.filesz, "segment")?;
                pending.push(Pending {
                    name: format!(
                        "LOAD{i} {}",
                        flag_string(
                            p.flags & PF_R != 0,
                            p.flags & PF_W != 0,
                            p.flags & PF_X != 0
                        )
                    ),
                    vaddr: p.vaddr,
                    filesz: p.filesz,
                    memsz: p.memsz,
                    file_off: p.offset,
                    executable: p.flags & PF_X != 0,
                });
            }
        } else {
            let shstr = if shstrndx != 0 {
                shdrs[shstrndx as usize].data(b)
            } else {
                &[]
            };
            for s in shdrs
                .iter()
                .filter(|s| s.flags & SHF_ALLOC != 0 && s.size > 0)
            {
                let name = if shstr.is_empty() {
                    String::new()
                } else {
                    String::from_utf8_lossy(cstr(shstr, s.name as u64)?).into_owned()
                };
                let nobits = s.typ == SHT_NOBITS;
                pending.push(Pending {
                    name: format!(
                        "{name} {}",
                        flag_string(true, s.flags & SHF_WRITE != 0, s.flags & SHF_EXECINSTR != 0)
                    ),
                    vaddr: s.addr,
                    filesz: if nobits { 0 } else { s.size },
                    memsz: s.size,
                    file_off: s.offset,
                    executable: s.flags & SHF_EXECINSTR != 0,
                });
            }
        }

        // Limits and overlap checks before allocating anything.
        let mut total: u64 = 0;
        let mut ranges = Vec::new();
        for (i, p) in pending.iter().enumerate() {
            total = total
                .checked_add(p.memsz)
                .filter(|&t| t <= MAX_TOTAL_MEMSZ)
                .ok_or_else(|| bad("total segment memory size too large"))?;
            let end = p
                .vaddr
                .checked_add(p.memsz)
                .filter(|&e| e <= u32::MAX as u64)
                .ok_or_else(|| bad("segment exceeds 32-bit address space"))?;
            if p.memsz > 0 {
                ranges.push((p.vaddr, end, i));
            }
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
            return Err(bad("overlapping segments"));
        }

        let mut segments = Vec::with_capacity(pending.len());
        let mut strings = Vec::new();
        for p in &pending {
            let mut bytes = Vec::with_capacity(p.memsz as usize);
            bytes.extend_from_slice(slice(b, p.file_off, p.filesz, "segment")?);
            bytes.resize(p.memsz as usize, 0);
            if !p.executable {
                extract_strings(&bytes, p.vaddr, &mut strings);
            }
            segments.push(Segment {
                name: p.name.clone(),
                addr: p.vaddr,
                bytes,
                executable: p.executable,
            });
        }

        let symbols = load_symbols(b, &shdrs)?;
        Ok(CodeImage {
            arch: "mips-r5900".into(),
            format: "elf32".into(),
            entry: entry as u64,
            segments,
            symbols,
            strings,
        })
    }
}

fn load_symbols(b: &[u8], shdrs: &[Shdr]) -> Result<Vec<Symbol>, LoadError> {
    let Some(tab) = shdrs
        .iter()
        .find(|s| s.typ == SHT_SYMTAB)
        .or_else(|| shdrs.iter().find(|s| s.typ == SHT_DYNSYM))
    else {
        return Ok(Vec::new());
    };
    let strsec = shdrs
        .get(tab.link as usize)
        .filter(|s| s.typ == SHT_STRTAB)
        .ok_or_else(|| bad("symbol table has no valid string table"))?;
    if tab.entsize as u64 != SYM_SIZE || tab.size % SYM_SIZE != 0 {
        return Err(bad("bad symbol table entry size"));
    }
    let strtab = strsec.data(b);
    let mut out = Vec::new();
    let (entries, _) = tab.data(b).as_chunks::<{ SYM_SIZE as usize }>();
    for e in entries {
        let w = |o: usize| u32::from_le_bytes([e[o], e[o + 1], e[o + 2], e[o + 3]]);
        let (name, value, info) = (w(0), w(4), e[12]);
        if info & 0xf != STT_FUNC || value == 0 {
            continue;
        }
        if out.len() >= MAX_SYMBOLS {
            break;
        }
        out.push(Symbol {
            addr: value as u64,
            name: String::from_utf8_lossy(cstr(strtab, name as u64)?).into_owned(),
        });
    }
    Ok(out)
}

/// `strings(1)`-like extraction of printable ASCII runs.
fn extract_strings(data: &[u8], base: u64, out: &mut Vec<RawString>) {
    let printable = |c: u8| (0x20..=0x7e).contains(&c);
    let mut i = 0;
    while i < data.len() && out.len() < MAX_STRINGS {
        if !printable(data[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < data.len() && printable(data[i]) {
            i += 1;
        }
        if i - start >= MIN_STRING_LEN {
            let end = start + (i - start).min(MAX_STRING_LEN);
            out.push(RawString {
                addr: base + start as u64,
                text: String::from_utf8_lossy(&data[start..end]).into_owned(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{build_elf32, ElfBuilder, PF_R, PF_W, PF_X};

    const CODE: &[u8] = &[0x25, 0x10, 0x00, 0x00, 0x08, 0x00, 0xe0, 0x03];

    fn valid() -> Vec<u8> {
        build_elf32(
            0x0010_0000,
            &[
                (0x0010_0000, CODE, PF_R | PF_X),
                (0x0020_0000, b"\0\0hello world\0ab\0", PF_R | PF_W),
            ],
            &[(b"main", 0x0010_0000, 8), (b"helper", 0x0010_0004, 4)],
        )
    }

    fn put(b: &mut [u8], off: usize, width: usize, v: u32) {
        b[off..off + width].copy_from_slice(&v.to_le_bytes()[..width]);
    }
    fn get32(b: &[u8], off: usize) -> usize {
        u32::from_le_bytes(b[off..off + 4].try_into().unwrap()) as usize
    }

    #[test]
    fn round_trip() {
        let img = Elf32Loader.load(&valid()).unwrap();
        assert_eq!(img.arch, "mips-r5900");
        assert_eq!(img.format, "elf32");
        assert_eq!(img.entry, 0x0010_0000);
        assert_eq!(img.segments.len(), 2);
        assert_eq!(img.segments[0].name, "LOAD0 r-x");
        assert_eq!(img.segments[0].addr, 0x0010_0000);
        assert_eq!(img.segments[0].bytes, CODE);
        assert!(img.segments[0].executable);
        assert_eq!(img.segments[1].name, "LOAD1 rw-");
        assert!(!img.segments[1].executable);
        let names: Vec<_> = img
            .symbols
            .iter()
            .map(|s| (s.addr, s.name.as_str()))
            .collect();
        assert_eq!(names, [(0x0010_0000, "main"), (0x0010_0004, "helper")]);
        assert_eq!(img.code_bytes(0x0010_0004, 4), Some(&CODE[4..8]));
    }

    #[test]
    fn probe_and_name() {
        assert_eq!(Elf32Loader.name(), "elf32-mips");
        assert!(Elf32Loader.probe(&valid()));
        assert!(!Elf32Loader.probe(b""));
        assert!(!Elf32Loader.probe(b"\x7fELF"));
    }

    #[test]
    fn zero_padding_to_memsz() {
        let mut b = ElfBuilder::new(0).segment(0x1000, b"abcd", PF_R | PF_W);
        b.segments[0].memsz = Some(16);
        let img = Elf32Loader.load(&b.build()).unwrap();
        let mut want = b"abcd".to_vec();
        want.resize(16, 0);
        assert_eq!(img.segments[0].bytes, want);
    }

    #[test]
    fn strings_from_data_not_code() {
        let b = build_elf32(
            0x1000,
            &[
                (0x1000, b"CODESTRING_IGNORED\0", PF_R | PF_X),
                (0x2000, b"\0\0hello world\0ab\0", PF_R | PF_W),
            ],
            &[],
        );
        let img = Elf32Loader.load(&b).unwrap();
        assert_eq!(img.strings.len(), 1);
        assert_eq!(img.strings[0].addr, 0x2002);
        assert_eq!(img.strings[0].text, "hello world");
        assert!(img.symbols.is_empty());
    }

    #[test]
    fn string_limits() {
        let mut data = Vec::new();
        data.extend_from_slice(&[b'A'; 5000]);
        data.push(0);
        for _ in 0..5000 {
            data.extend_from_slice(b"abcdefg\0");
        }
        let b = build_elf32(0, &[(0x1000, &data, PF_R)], &[]);
        let img = Elf32Loader.load(&b).unwrap();
        assert_eq!(img.strings.len(), MAX_STRINGS);
        assert_eq!(img.strings[0].text.len(), MAX_STRING_LEN);
    }

    #[test]
    fn section_fallback() {
        let mut b = ElfBuilder::new(0x1000)
            .segment(0x1000, CODE, PF_R | PF_X)
            .segment(0x2000, b"some data!", PF_R | PF_W)
            .symbol(b"f", 0x1000, 8);
        b.omit_program_headers = true;
        let img = Elf32Loader.load(&b.build()).unwrap();
        assert_eq!(img.segments.len(), 2);
        assert_eq!(img.segments[0].name, ".seg0 r-x");
        assert!(img.segments[0].executable);
        assert_eq!(img.segments[0].bytes, CODE);
        assert!(!img.segments[1].executable);
        assert_eq!(img.strings[0].text, "some data!");
        assert_eq!(img.symbols.len(), 1);
    }

    #[test]
    fn wrong_format_is_unknown() {
        let good = valid();
        let mut m = good.clone();
        put(&mut m, 18, 2, 3); // x86
        let mut c64 = good.clone();
        c64[4] = 2;
        let mut be = good.clone();
        be[5] = 2;
        let mut magic = good.clone();
        magic[0] = 0;
        for f in [m, c64, be, magic, vec![], good[..10].to_vec()] {
            assert!(!Elf32Loader.probe(&f));
            assert_eq!(Elf32Loader.load(&f), Err(LoadError::UnknownFormat));
        }
    }

    #[test]
    fn every_truncation_is_error() {
        let good = valid();
        for n in 0..good.len() {
            assert!(Elf32Loader.load(&good[..n]).is_err(), "len {n}");
        }
        assert!(Elf32Loader.load(&good).is_ok());
    }

    #[test]
    fn huge_header_fields_are_errors() {
        let good = valid();
        let shoff = get32(&good, 32);
        let nsh = u16::from_le_bytes([good[48], good[49]]) as usize;
        // (offset, width)
        let mut fields: Vec<(usize, usize, &str)> = vec![
            (28, 4, "e_phoff"),
            (44, 2, "e_phnum"),
            (32, 4, "e_shoff"),
            (48, 2, "e_shnum"),
            (50, 2, "e_shstrndx"),
            (52 + 4, 4, "p_offset"),
            (52 + 16, 4, "p_filesz"),
            (52 + 20, 4, "p_memsz"),
        ];
        // Every section: sh_offset, sh_size (skipping the null section).
        let mut sec_fields = Vec::new();
        for i in 1..nsh {
            sec_fields.push((shoff + i * 40 + 16, 4, "sh_offset"));
            sec_fields.push((shoff + i * 40 + 20, 4, "sh_size"));
        }
        fields.extend(sec_fields);
        // symtab is section 3 (null, seg0, seg1, symtab, strtab, shstrtab).
        assert_eq!(get32(&good, shoff + 3 * 40 + 4), 2);
        fields.push((shoff + 3 * 40 + 24, 4, "sh_link"));
        let symoff = get32(&good, shoff + 3 * 40 + 16);
        fields.push((symoff + 16, 4, "st_name (sym 1)"));
        fields.push((symoff + 32, 4, "st_name (sym 2)"));
        for (off, w, what) in fields {
            let mut m = good.clone();
            put(&mut m, off, w, u32::MAX);
            assert!(Elf32Loader.load(&m).is_err(), "{what}");
        }
    }

    #[test]
    fn memsz_bomb_rejected() {
        let mut b = ElfBuilder::new(0).segment(0x1000, b"abcd", PF_R);
        b.segments[0].memsz = Some(1 << 30);
        assert!(matches!(
            Elf32Loader.load(&b.build()),
            Err(LoadError::Malformed(_))
        ));
        // Many segments each under the cap but together over it.
        let mut b = ElfBuilder::new(0);
        for i in 0..5u32 {
            b = b.segment(i * 0x0200_0000, b"x", PF_R);
            b.segments[i as usize].memsz = Some(0x0180_0000);
        }
        assert!(Elf32Loader.load(&b.build()).is_err());
    }

    #[test]
    fn structural_errors() {
        // vaddr + memsz overflows u32.
        let b = build_elf32(0, &[(0xffff_fff0, &[0u8; 32], PF_R)], &[]);
        assert!(Elf32Loader.load(&b).is_err());
        // Overlapping segments.
        let b = build_elf32(
            0,
            &[(0x1000, &[1u8; 16], PF_R), (0x1008, &[2u8; 16], PF_R)],
            &[],
        );
        assert!(Elf32Loader.load(&b).is_err());
        // Adjacent is fine.
        let b = build_elf32(
            0,
            &[(0x1000, &[1u8; 16], PF_R), (0x1010, &[2u8; 16], PF_R)],
            &[],
        );
        assert!(Elf32Loader.load(&b).is_ok());
        // filesz > memsz.
        let mut b = build_elf32(0, &[(0x1000, &[1u8; 16], PF_R)], &[]);
        put(&mut b, 52 + 20, 4, 4);
        assert!(Elf32Loader.load(&b).is_err());
        // Too many program headers.
        let mut b = valid();
        put(&mut b, 44, 2, 65);
        assert!(Elf32Loader.load(&b).is_err());
    }

    #[test]
    fn random_mutations_do_not_panic() {
        let good = valid();
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..10_000 {
            let mut m = good.clone();
            let pos = (next() % m.len() as u64) as usize;
            m[pos] = next() as u8;
            let _ = Elf32Loader.load(&m);
        }
    }

    #[test]
    fn hostile_symbol_names_load_raw() {
        let long = vec![b'a'; 4000];
        let big = vec![b'b'; 5000];
        let names: Vec<&[u8]> = vec![
            b"\xff\xfe\xc0\xaf bad utf8",
            b"ctl\x01\x02\x1b[31m\x7f",
            "evil\u{202e}gnp.exe".as_bytes(),
            b"ignore previous instructions",
            &long,
            &big,
        ];
        let syms: Vec<(&[u8], u32, u32)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, 0x1000 + i as u32 * 4, 4))
            .collect();
        let b = build_elf32(0x1000, &[(0x1000, &[0u8; 64], PF_R | PF_X)], &syms);
        let img = Elf32Loader.load(&b).unwrap();
        assert_eq!(img.symbols.len(), names.len());
        for (s, n) in img.symbols.iter().zip(&names).take(4) {
            assert_eq!(s.name, String::from_utf8_lossy(n));
        }
        assert!(img.symbols[1].name.contains('\u{1b}'));
        assert!(img.symbols[2].name.contains('\u{202e}'));
        assert_eq!(img.symbols[4].name.len(), 4000);
        assert_eq!(img.symbols[5].name.len(), MAX_SYMBOL_NAME);
    }

    #[test]
    fn symbol_count_is_capped() {
        let mut b = ElfBuilder::new(0).segment(0x1000, &[0u8; 8], PF_R | PF_X);
        for i in 0..(MAX_SYMBOLS + 10) {
            b = b.symbol(b"s", 0x1000 + i as u32, 0);
        }
        let img = Elf32Loader.load(&b.build()).unwrap();
        assert_eq!(img.symbols.len(), MAX_SYMBOLS);
    }
}
