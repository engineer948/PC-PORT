// SPDX-License-Identifier: GPL-3.0-or-later
//! A minimal ELF32 little-endian MIPS file builder for tests.
//!
//! Layout: ELF header, program headers (one `PT_LOAD` per segment), segment
//! data, `.symtab`, `.strtab`, `.shstrtab`, section header table (last).
//! Section headers: null, one `SHF_ALLOC` section `.seg<i>` per segment, then
//! (only when symbols exist) `.symtab` and `.strtab`, then `.shstrtab`.
//! Symbol names must not contain NUL bytes (they are NUL-terminated).

/// `PF_X`.
pub const PF_X: u32 = 1;
/// `PF_W`.
pub const PF_W: u32 = 2;
/// `PF_R`.
pub const PF_R: u32 = 4;

/// One segment to emit.
#[derive(Clone, Debug)]
pub struct SegSpec {
    pub vaddr: u32,
    pub bytes: Vec<u8>,
    /// `PF_*` flags.
    pub flags: u32,
    /// `p_memsz`; `None` means `bytes.len()`.
    pub memsz: Option<u32>,
}

/// One `STT_FUNC` symbol to emit.
#[derive(Clone, Debug)]
pub struct SymSpec {
    pub name: Vec<u8>,
    pub value: u32,
    pub size: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ElfBuilder {
    pub entry: u32,
    pub segments: Vec<SegSpec>,
    pub symbols: Vec<SymSpec>,
    /// Emit no program headers (forces the section-header fallback).
    pub omit_program_headers: bool,
}

fn align4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}
fn p16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn p32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn place(data: &[u8], out: &mut Vec<u8>) -> u32 {
    align4(out);
    let o = out.len() as u32;
    out.extend_from_slice(data);
    o
}
fn add_name(n: &str, shstr: &mut Vec<u8>) -> u32 {
    let o = shstr.len() as u32;
    shstr.extend_from_slice(n.as_bytes());
    shstr.push(0);
    o
}

impl ElfBuilder {
    pub fn new(entry: u32) -> Self {
        Self {
            entry,
            ..Self::default()
        }
    }

    pub fn segment(mut self, vaddr: u32, bytes: &[u8], flags: u32) -> Self {
        self.segments.push(SegSpec {
            vaddr,
            bytes: bytes.to_vec(),
            flags,
            memsz: None,
        });
        self
    }

    pub fn symbol(mut self, name: &[u8], value: u32, size: u32) -> Self {
        self.symbols.push(SymSpec {
            name: name.to_vec(),
            value,
            size,
        });
        self
    }

    pub fn build(&self) -> Vec<u8> {
        let nseg = self.segments.len();
        let phnum = if self.omit_program_headers { 0 } else { nseg };
        let mut out = vec![0u8; 52 + 32 * phnum];
        let mut seg_off = Vec::new();
        for s in &self.segments {
            seg_off.push(place(&s.bytes, &mut out));
        }
        // Section names and symbol/string tables.
        let mut shstr = vec![0u8];
        let sh_names: Vec<u32> = (0..nseg)
            .map(|i| add_name(&format!(".seg{i}"), &mut shstr))
            .collect();
        let have_syms = !self.symbols.is_empty();
        let (mut symtab, mut strtab) = (Vec::new(), vec![0u8]);
        let (mut n_symtab, mut n_strtab) = (0, 0);
        if have_syms {
            n_symtab = add_name(".symtab", &mut shstr);
            n_strtab = add_name(".strtab", &mut shstr);
            symtab.extend_from_slice(&[0u8; 16]);
            for s in &self.symbols {
                p32(&mut symtab, strtab.len() as u32);
                strtab.extend_from_slice(&s.name);
                strtab.push(0);
                p32(&mut symtab, s.value);
                p32(&mut symtab, s.size);
                symtab.push(0x12); // GLOBAL | FUNC
                symtab.push(0);
                p16(&mut symtab, 1);
            }
        }
        let n_shstr = add_name(".shstrtab", &mut shstr);
        let (symtab_off, strtab_off) = if have_syms {
            (place(&symtab, &mut out), place(&strtab, &mut out))
        } else {
            (0, 0)
        };
        let shstr_off = place(&shstr, &mut out);
        align4(&mut out);
        let shoff = out.len() as u32;

        // (name, type, flags, addr, offset, size, link, info, entsize)
        let mut sh: Vec<[u32; 9]> = vec![[0; 9]];
        for (i, s) in self.segments.iter().enumerate() {
            let mut f = 2; // SHF_ALLOC
            if s.flags & PF_W != 0 {
                f |= 1;
            }
            if s.flags & PF_X != 0 {
                f |= 4;
            }
            let size = s.bytes.len() as u32;
            sh.push([sh_names[i], 1, f, s.vaddr, seg_off[i], size, 0, 0, 0]);
        }
        if have_syms {
            let link = sh.len() as u32 + 1;
            let size = symtab.len() as u32;
            sh.push([n_symtab, 2, 0, 0, symtab_off, size, link, 1, 16]);
            let size = strtab.len() as u32;
            sh.push([n_strtab, 3, 0, 0, strtab_off, size, 0, 0, 0]);
        }
        let shstrndx = sh.len() as u16;
        sh.push([n_shstr, 3, 0, 0, shstr_off, shstr.len() as u32, 0, 0, 0]);
        for h in &sh {
            for w in [h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 0, h[8]] {
                p32(&mut out, w);
            }
        }
        // Program headers.
        for (i, s) in self.segments.iter().enumerate().take(phnum) {
            let mut ph = Vec::new();
            p32(&mut ph, 1); // PT_LOAD
            p32(&mut ph, seg_off[i]);
            p32(&mut ph, s.vaddr);
            p32(&mut ph, s.vaddr);
            p32(&mut ph, s.bytes.len() as u32);
            p32(&mut ph, s.memsz.unwrap_or(s.bytes.len() as u32));
            p32(&mut ph, s.flags);
            p32(&mut ph, 16);
            let b = 52 + 32 * i;
            out[b..b + 32].copy_from_slice(&ph);
        }
        // ELF header.
        let mut h = vec![0x7f, b'E', b'L', b'F', 1, 1, 1, 0];
        h.extend_from_slice(&[0u8; 8]);
        p16(&mut h, 2); // ET_EXEC
        p16(&mut h, 8); // EM_MIPS
        p32(&mut h, 1);
        p32(&mut h, self.entry);
        p32(&mut h, if phnum > 0 { 52 } else { 0 });
        p32(&mut h, shoff);
        p32(&mut h, 0x2000_0000); // e_flags (arbitrary)
        p16(&mut h, 52);
        p16(&mut h, 32);
        p16(&mut h, phnum as u16);
        p16(&mut h, 40);
        p16(&mut h, sh.len() as u16);
        p16(&mut h, shstrndx);
        out[..52].copy_from_slice(&h);
        out
    }
}

/// Convenience: `(vaddr, bytes, flags)` segments and `(name, value, size)`
/// FUNC symbols to a complete ELF32 LE MIPS file.
pub fn build_elf32(
    entry: u32,
    segments: &[(u32, &[u8], u32)],
    symbols: &[(&[u8], u32, u32)],
) -> Vec<u8> {
    let mut b = ElfBuilder::new(entry);
    for &(v, bytes, f) in segments {
        b = b.segment(v, bytes, f);
    }
    for &(n, v, s) in symbols {
        b = b.symbol(n, v, s);
    }
    b.build()
}
