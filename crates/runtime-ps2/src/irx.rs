// SPDX-License-Identifier: GPL-3.0-or-later
//! IRX loader (DECISIONS D104): parses an IOP relocatable module, places it
//! at a load address and relocates it, and finds its import tables.
//!
//! An IRX is an ELF32 little-endian MIPS file with `e_type` 0xFF80 (or
//! 0xFF81), a `PT_SCE_IOPMOD` (0x70000080) program header holding the module
//! info (`module`, `start`, `gp`, text/data/bss sizes, version, name at +26)
//! and one `PT_LOAD` segment linked at address 0. `SHT_REL` sections hold the
//! relocations (`R_MIPS_32`, `R_MIPS_26`, `R_MIPS_HI16`/`R_MIPS_LO16` pairs,
//! `R_MIPS_GPREL16`); every one is relative to the load base. Import tables
//! live in `.text`: `0x41E00000`, 0, version, 8-byte library name, then
//! two-word stubs `jr ra` + `addiu $0,$0,N`, ended by two zero words.
//!
//! Layout facts are from ps2sdk's public `irx.h` and the ELF/MIPS ABI
//! documents (ps2sdk is AFL-2.0: facts only, no code copied; CREDITS.md).
//! **The input is untrusted**: every size and offset is bounded; a hostile
//! file gives an [`IrxError`], never a panic or an out-of-bounds access.

/// Program header type of the module info segment.
pub const PT_SCE_IOPMOD: u32 = 0x7000_0080;
const PT_LOAD: u32 = 1;
/// `e_type` of an IRX (and of the older "IOPRELEXEC2" variant).
pub const ET_IRX: u16 = 0xFF80;
pub const ET_IRX2: u16 = 0xFF81;
const EM_MIPS: u16 = 8;
const SHT_REL: u32 = 9;
const SHT_RELA: u32 = 4;
/// First word of an import / export table.
pub const IMPORT_MAGIC: u32 = 0x41E0_0000;
pub const EXPORT_MAGIC: u32 = 0x41C0_0000;
/// `jr ra` and the high half of `addiu $0, $0, N` in an import stub.
pub const STUB_JR_RA: u32 = 0x03E0_0008;
pub const STUB_ADDIU_HI: u32 = 0x2400_0000;

pub const R_MIPS_NONE: u8 = 0;
pub const R_MIPS_32: u8 = 2;
pub const R_MIPS_26: u8 = 4;
pub const R_MIPS_HI16: u8 = 5;
pub const R_MIPS_LO16: u8 = 6;
pub const R_MIPS_GPREL16: u8 = 7;

/// Largest module image (text + data + bss) accepted: the IOP heap is
/// about 1.6 MiB.
pub const MAX_MODULE_SIZE: u32 = 0x18_0000;
/// Longest module name kept.
pub const MAX_NAME: usize = 64;
const MAX_PHNUM: usize = 16;
const MAX_SHNUM: usize = 256;
const MAX_RELOCS: usize = 1 << 18;
const MAX_IMPORT_TABLES: usize = 128;
const MAX_STUBS_PER_TABLE: usize = 1024;

/// Why an IRX was refused (our own static text, safe to show).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrxError(pub &'static str);

impl std::fmt::Display for IrxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// A parsed, not yet relocated module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Irx {
    /// Module name. **Untrusted binary-derived bytes** (capped at [`MAX_NAME`]).
    pub name: Vec<u8>,
    pub version: u16,
    /// Entry point and `gp`, as offsets from the load base.
    pub entry: u32,
    pub gp: u32,
    pub text_size: u32,
    /// The module image (`mem_size` bytes: file bytes, zeroed bss).
    pub image: Vec<u8>,
    /// Relocations: (offset from the base, type), in file order.
    pub relocs: Vec<(u32, u8)>,
}

/// One import stub: its address, library name (8 bytes, NUL padded) and
/// function number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Import {
    pub stub: u32,
    pub lib: [u8; 8],
    pub fno: u16,
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o.checked_add(2)?)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o.checked_add(4)?)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// `bytes[off .. off + len]`, or an error naming `what`.
fn range<'a>(
    bytes: &'a [u8],
    off: u32,
    len: u32,
    what: &'static str,
) -> Result<&'a [u8], IrxError> {
    let start = off as usize;
    let end = start.checked_add(len as usize).ok_or(IrxError(what))?;
    bytes.get(start..end).ok_or(IrxError(what))
}

/// Parses an IRX file (`bytes` may extend past the file's end, e.g. a
/// buffer in IOP RAM: only what the headers point at is read).
pub fn parse(bytes: &[u8]) -> Result<Irx, IrxError> {
    let short = IrxError("file too short");
    if bytes.len() < 52 || bytes[..4] != *b"\x7fELF" {
        return Err(IrxError("not an ELF file"));
    }
    if bytes[4] != 1 || bytes[5] != 1 {
        return Err(IrxError("not ELF32 little-endian"));
    }
    let e_type = u16_at(bytes, 16).ok_or(short)?;
    if e_type != ET_IRX && e_type != ET_IRX2 {
        return Err(IrxError("not an IRX (e_type)"));
    }
    if u16_at(bytes, 18).ok_or(short)? != EM_MIPS {
        return Err(IrxError("not a MIPS file"));
    }
    let phoff = u32_at(bytes, 28).ok_or(short)?;
    let shoff = u32_at(bytes, 32).ok_or(short)?;
    let phentsize = u16_at(bytes, 42).ok_or(short)? as u32;
    let phnum = u16_at(bytes, 44).ok_or(short)? as usize;
    let shentsize = u16_at(bytes, 46).ok_or(short)? as u32;
    let shnum = u16_at(bytes, 48).ok_or(short)? as usize;
    if phnum == 0 || phnum > MAX_PHNUM || phentsize < 32 {
        return Err(IrxError("bad program header table"));
    }
    let ph_table = range(
        bytes,
        phoff,
        phentsize * phnum as u32,
        "program headers out of range",
    )?;
    let mut iopmod = None;
    let mut load = None;
    for i in 0..phnum {
        let ph = &ph_table[i * phentsize as usize..];
        let w = |k: usize| u32_at(ph, 4 * k).unwrap_or(0);
        match w(0) {
            PT_SCE_IOPMOD if iopmod.is_none() => iopmod = Some((w(1), w(4))),
            // p_offset, p_vaddr, p_filesz, p_memsz
            PT_LOAD if load.is_none() => load = Some((w(1), w(2), w(4), w(5))),
            _ => {}
        }
    }
    let (mod_off, mod_size) = iopmod.ok_or(IrxError("no PT_SCE_IOPMOD header"))?;
    let info = range(bytes, mod_off, 26, "module info out of range")?;
    let iw = |k: usize| u32_at(info, 4 * k).unwrap_or(0);
    let (entry, gp, text, data, bss) = (iw(1), iw(2), iw(3), iw(4), iw(5));
    let version = u16_at(info, 24).unwrap_or(0);
    let name_room = (mod_size.saturating_sub(26) as usize).min(MAX_NAME);
    let name: Vec<u8> = bytes
        .iter()
        .skip(mod_off as usize + 26)
        .take(name_room)
        .copied()
        .take_while(|&b| b != 0)
        .collect();
    let (off, vaddr, filesz, memsz) = load.ok_or(IrxError("no PT_LOAD segment"))?;
    if filesz > memsz {
        return Err(IrxError("segment file size exceeds memory size"));
    }
    let seg_end = vaddr.checked_add(memsz);
    let sizes = text.checked_add(data).and_then(|s| s.checked_add(bss));
    let (Some(seg_end), Some(sizes)) = (seg_end, sizes) else {
        return Err(IrxError("module size overflows"));
    };
    let mem_size = seg_end.max(sizes);
    if mem_size == 0 || mem_size > MAX_MODULE_SIZE {
        return Err(IrxError("module size out of range"));
    }
    if text > mem_size || entry >= text || !entry.is_multiple_of(4) {
        return Err(IrxError("entry point outside the text"));
    }
    let file = range(bytes, off, filesz, "segment out of range")?;
    let mut image = vec![0u8; mem_size as usize];
    image[vaddr as usize..vaddr as usize + filesz as usize].copy_from_slice(file);

    let mut relocs = Vec::new();
    if shnum > 0 {
        if shnum > MAX_SHNUM || shentsize < 40 {
            return Err(IrxError("bad section header table"));
        }
        let sh_table = range(
            bytes,
            shoff,
            shentsize * shnum as u32,
            "section headers out of range",
        )?;
        for i in 0..shnum {
            let sh = &sh_table[i * shentsize as usize..];
            let w = |k: usize| u32_at(sh, 4 * k).unwrap_or(0);
            match w(1) {
                SHT_RELA => return Err(IrxError("RELA relocations are not supported")),
                SHT_REL => {
                    let ent = match w(9) {
                        0 | 8 => 8,
                        _ => return Err(IrxError("bad relocation entry size")),
                    };
                    let table = range(bytes, w(4), w(5), "relocations out of range")?;
                    if relocs.len() + table.len() / ent > MAX_RELOCS {
                        return Err(IrxError("too many relocations"));
                    }
                    for r in table.chunks_exact(ent) {
                        let at = u32_at(r, 0).unwrap_or(0);
                        let ty = u32_at(r, 4).unwrap_or(0) as u8;
                        if at.checked_add(4).is_none_or(|e| e > mem_size) {
                            return Err(IrxError("relocation outside the module"));
                        }
                        relocs.push((at, ty));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(Irx {
        name,
        version,
        entry,
        gp,
        text_size: text,
        image,
        relocs,
    })
}

impl Irx {
    /// The module image relocated to `base`.
    pub fn relocate(&self, base: u32) -> Result<Vec<u8>, IrxError> {
        let mut m = self.image.clone();
        let mut hi: Vec<usize> = Vec::new();
        for &(at, ty) in &self.relocs {
            let o = at as usize;
            // In range: checked by `parse`.
            let w = u32_at(&m, o).ok_or(IrxError("relocation outside the module"))?;
            if ty != R_MIPS_32 && ty != R_MIPS_NONE && !o.is_multiple_of(4) {
                return Err(IrxError("misaligned instruction relocation"));
            }
            match ty {
                R_MIPS_NONE | R_MIPS_GPREL16 => {} // gp moves with the module
                R_MIPS_32 => put32(&mut m, o, w.wrapping_add(base)),
                R_MIPS_26 => {
                    let target = ((w & 0x03FF_FFFF) << 2).wrapping_add(base);
                    put32(&mut m, o, (w & 0xFC00_0000) | ((target >> 2) & 0x03FF_FFFF));
                }
                R_MIPS_HI16 => {
                    if hi.len() >= MAX_RELOCS {
                        return Err(IrxError("too many HI16 relocations"));
                    }
                    hi.push(o);
                }
                R_MIPS_LO16 => {
                    // Every pending HI16 pairs with this LO16: the carry from
                    // the low half goes into the high half.
                    let lo = (w & 0xFFFF) as i16 as i32 as u32;
                    for h in hi.drain(..) {
                        let hw = u32_at(&m, h).unwrap_or(0);
                        let v = ((hw & 0xFFFF) << 16).wrapping_add(lo).wrapping_add(base);
                        let high = (v.wrapping_add(0x8000) >> 16) & 0xFFFF;
                        put32(&mut m, h, (hw & 0xFFFF_0000) | high);
                    }
                    let low = (w & 0xFFFF).wrapping_add(base) & 0xFFFF;
                    put32(&mut m, o, (w & 0xFFFF_0000) | low);
                }
                _ => return Err(IrxError("unsupported relocation type")),
            }
        }
        if !hi.is_empty() {
            return Err(IrxError("HI16 relocation without a LO16"));
        }
        Ok(m)
    }
}

/// Import stubs in a module's text (`text` placed at `base`).
pub fn find_imports(text: &[u8], base: u32) -> Vec<Import> {
    let mut out = Vec::new();
    let word = |o: usize| u32_at(text, o).unwrap_or(0);
    let mut tables = 0;
    let mut o = 0;
    while o + 20 <= text.len() && tables < MAX_IMPORT_TABLES {
        if word(o) != IMPORT_MAGIC || word(o + 4) != 0 {
            o += 4;
            continue;
        }
        tables += 1;
        let mut lib = [0u8; 8];
        lib.copy_from_slice(&text[o + 12..o + 20]);
        let mut s = o + 20;
        let mut n = 0;
        while s + 8 <= text.len() && n < MAX_STUBS_PER_TABLE {
            let (a, b) = (word(s), word(s + 4));
            if a != STUB_JR_RA || b & 0xFFFF_0000 != STUB_ADDIU_HI {
                break; // the 0,0 terminator (or a malformed stub)
            }
            out.push(Import {
                stub: base.wrapping_add(s as u32),
                lib,
                fno: (b & 0xFFFF) as u16,
            });
            s += 8;
            n += 1;
        }
        o = s;
    }
    out
}

/// A library name (8 bytes, NUL padded) as text for reports.
pub fn lib_name(lib: &[u8; 8]) -> String {
    let end = lib.iter().position(|&b| b == 0).unwrap_or(8);
    String::from_utf8_lossy(&lib[..end]).into_owned()
}

/// Packs a library name for lookups (`b"sysclib"` → NUL-padded 8 bytes).
pub const fn lib_key(name: &[u8]) -> [u8; 8] {
    let mut k = [0u8; 8];
    let mut i = 0;
    while i < name.len() && i < 8 {
        k[i] = name[i];
        i += 1;
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_platform_ps2::testutil::{build_irx, irx_import_table, IrxSpec};

    fn spec() -> IrxSpec {
        IrxSpec {
            name: b"testmod".to_vec(),
            version: 0x0102,
            text: vec![0; 8],
            data: vec![],
            bss: 0,
            entry: 0,
            gp: 0x10,
            relocs: vec![],
        }
    }

    #[test]
    fn parses_module_info_and_zeroes_bss() {
        let mut s = spec();
        s.text = vec![0x1111_1111, 0x2222_2222, 0, 0];
        s.data = vec![9, 8, 7, 6];
        s.bss = 0x20;
        s.entry = 4;
        let irx = parse(&build_irx(&s)).unwrap();
        assert_eq!(irx.name, b"testmod");
        assert_eq!((irx.version, irx.entry, irx.gp), (0x0102, 4, 0x10));
        assert_eq!(irx.text_size, 16);
        assert_eq!(irx.image.len(), 16 + 4 + 0x20);
        assert_eq!(&irx.image[16..20], &[9, 8, 7, 6]);
        assert!(irx.image[20..].iter().all(|&b| b == 0));
    }

    /// Each relocation type, including the HI16/LO16 carry (a negative low
    /// half borrows from the high half) and two HI16s sharing one LO16.
    #[test]
    fn relocations_of_every_type() {
        let mut s = spec();
        s.text = vec![
            0x0000_0100, // 0: R_MIPS_32 (data word)
            0x0C00_0010, // 4: jal 0x40 → R_MIPS_26
            0x3C04_0001, // 8: lui a0, 0x0001  (HI16)
            0x3C05_0001, // 12: lui a1, 0x0001 (HI16, same LO16)
            0x2484_9000, // 16: addiu a0, a0, -0x7000 (LO16)
            0x8F82_0010, // 20: lw v0, 0x10(gp) (GPREL16)
            0x2484_0004, // 24: addiu a0, 4 (lone LO16)
            0,
        ];
        s.relocs = vec![
            (0, R_MIPS_32),
            (4, R_MIPS_26),
            (8, R_MIPS_HI16),
            (12, R_MIPS_HI16),
            (16, R_MIPS_LO16),
            (20, R_MIPS_GPREL16),
            (24, R_MIPS_LO16),
        ];
        let irx = parse(&build_irx(&s)).unwrap();
        let base = 0x0003_7800;
        let m = irx.relocate(base).unwrap();
        let w = |o: usize| u32_at(&m, o).unwrap();
        assert_eq!(w(0), 0x100 + base);
        assert_eq!(w(4), 0x0C00_0000 | ((0x40 + base) >> 2));
        // 0x0001_0000 - 0x7000 + 0x37800 = 0x40800: hi 0x0004, lo 0x0800.
        assert_eq!(w(8), 0x3C04_0004);
        assert_eq!(w(12), 0x3C05_0004);
        assert_eq!(w(16), 0x2484_0800);
        assert_eq!(w(20), 0x8F82_0010);
        assert_eq!(w(24), 0x2484_7804);
        // A low half that becomes negative carries into the high half:
        // 0x0001_0000 + 0x7FF0 + 0x10 = 0x1_8000 → hi 0x0002, lo 0x8000.
        let mut s2 = spec();
        s2.text = vec![0x3C04_0001, 0x2484_7FF0];
        s2.relocs = vec![(0, R_MIPS_HI16), (4, R_MIPS_LO16)];
        let m = parse(&build_irx(&s2)).unwrap().relocate(0x10).unwrap();
        assert_eq!(u32_at(&m, 0).unwrap(), 0x3C04_0002);
        assert_eq!(u32_at(&m, 4).unwrap(), 0x2484_8000);
    }

    #[test]
    fn unsupported_and_unpaired_relocations_are_errors() {
        let mut s = spec();
        s.relocs = vec![(0, 3)]; // R_MIPS_REL32
        assert!(parse(&build_irx(&s)).unwrap().relocate(0x1000).is_err());
        s.relocs = vec![(0, R_MIPS_HI16)];
        assert!(parse(&build_irx(&s)).unwrap().relocate(0x1000).is_err());
        s.relocs = vec![(2, R_MIPS_26)];
        assert!(parse(&build_irx(&s)).unwrap().relocate(0x1000).is_err());
    }

    /// Hostile headers: every variant is refused with an error, no panic.
    #[test]
    fn hostile_headers_are_refused() {
        let good = build_irx(&spec());
        assert!(parse(&good).is_ok());
        let patch = |at: usize, bytes: &[u8]| {
            let mut v = good.clone();
            v[at..at + bytes.len()].copy_from_slice(bytes);
            v
        };
        let phoff = u32_at(&good, 28).unwrap() as usize;
        let shoff = u32_at(&good, 32).unwrap() as usize;
        // ph[0] = iopmod, ph[1] = load (build_irx's order).
        let load = phoff + 32;
        let iopmod_off = u32_at(&good, phoff + 4).unwrap() as usize;
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("truncated", good[..40].to_vec()),
            ("bad magic", patch(0, b"\x7fELG")),
            ("64-bit", patch(4, &[2])),
            ("big endian", patch(5, &[2])),
            ("plain exec", patch(16, &2u16.to_le_bytes())),
            ("not mips", patch(18, &3u16.to_le_bytes())),
            ("phoff huge", patch(28, &u32::MAX.to_le_bytes())),
            ("phnum 0", patch(44, &0u16.to_le_bytes())),
            ("phnum huge", patch(44, &0xFFFFu16.to_le_bytes())),
            ("phentsize small", patch(42, &8u16.to_le_bytes())),
            ("no iopmod", patch(phoff, &1u32.to_le_bytes())),
            (
                "iopmod off",
                patch(phoff + 4, &0xFFFF_FFF0u32.to_le_bytes()),
            ),
            ("no load", patch(load, &6u32.to_le_bytes())),
            (
                "load offset",
                patch(load + 4, &0x7FFF_FFFFu32.to_le_bytes()),
            ),
            ("filesz > memsz", patch(load + 16, &0x1000u32.to_le_bytes())),
            (
                "vaddr overflow",
                patch(load + 8, &0xFFFF_FFF0u32.to_le_bytes()),
            ),
            (
                "memsz huge",
                patch(load + 20, &0x4000_0000u32.to_le_bytes()),
            ),
            (
                "text huge",
                patch(iopmod_off + 12, &0x4000_0000u32.to_le_bytes()),
            ),
            ("sizes overflow", {
                let mut v = patch(iopmod_off + 16, &u32::MAX.to_le_bytes());
                v[iopmod_off + 20..iopmod_off + 24].copy_from_slice(&u32::MAX.to_le_bytes());
                v
            }),
            (
                "entry outside",
                patch(iopmod_off + 4, &0x1000u32.to_le_bytes()),
            ),
            (
                "entry misaligned",
                patch(iopmod_off + 4, &2u32.to_le_bytes()),
            ),
            ("shoff huge", patch(32, &0xFFFF_FF00u32.to_le_bytes())),
            ("shentsize small", patch(46, &4u16.to_le_bytes())),
            ("shnum huge", patch(48, &0x7FFFu16.to_le_bytes())),
            ("rela", {
                // Turn the first section (null) into a RELA section.
                patch(shoff + 4, &SHT_RELA.to_le_bytes())
            }),
        ];
        for (what, bytes) in cases {
            assert!(parse(&bytes).is_err(), "{what} was accepted");
        }
        // A relocation pointing outside the module.
        let mut s = spec();
        s.relocs = vec![(0x1000, R_MIPS_32)];
        assert!(parse(&build_irx(&s)).is_err());
        // Random byte flips never panic.
        let mut x = 0x1234_5678u32;
        for _ in 0..2000 {
            let mut v = good.clone();
            for _ in 0..4 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let i = x as usize % v.len();
                v[i] = (x >> 8) as u8;
            }
            if let Ok(irx) = parse(&v) {
                let _ = irx.relocate(x & 0x1F_FFF0);
            }
        }
    }

    #[test]
    fn import_tables_are_found() {
        let mut text = vec![0u32; 2];
        text.extend(irx_import_table(b"sysclib", &[12, 27]));
        text.extend(irx_import_table(b"thbase", &[4]));
        text.push(0x1234);
        let bytes: Vec<u8> = text.iter().flat_map(|w| w.to_le_bytes()).collect();
        let imps = find_imports(&bytes, 0x4000);
        assert_eq!(imps.len(), 3);
        assert_eq!(imps[0].stub, 0x4000 + 8 + 20);
        assert_eq!(
            (lib_name(&imps[0].lib).as_str(), imps[0].fno),
            ("sysclib", 12)
        );
        assert_eq!((imps[1].stub, imps[1].fno), (0x4000 + 8 + 28, 27));
        assert_eq!(imps[2].lib, lib_key(b"thbase"));
        assert_eq!(imps[2].fno, 4);
        // A truncated table at the end of the text is harmless.
        let cut = &bytes[..bytes.len() - 30];
        assert!(find_imports(cut, 0).len() <= 3);
    }
}
