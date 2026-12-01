// SPDX-License-Identifier: GPL-3.0-or-later
//! Library-function HLE (DECISIONS D40): SDK functions that only make sense
//! on real hardware are found by a signature in the loaded program and
//! replaced by a stub (`jr ra; li v0, result`), before the program runs.
//!
//! Rules (D40): only functions whose whole purpose is real-hardware/BIOS
//! specific and whose effect the HLE provides by itself; generic per SDK
//! library, never per game; every patch is listed in the run report.
//!
//! `sbv_patch_enable_lmb` (ps2sdk `sbv` library) scans the IOP BIOS (which
//! does not exist here) and patches its LOADFILE module so that
//! LoadModuleBuffer works over RPC. The HLE IOP serves module loading itself,
//! so the stub returns 0 ("patched"). Signature: the function's 32-word IOP
//! code template (first five words below, facts from ps2sdk's public source,
//! AFL-2.0, matched only — nothing is copied into the program or our output)
//! and the function that loads its address with `lui`/`addiu`.
//!
//! `sbv_patch_disable_prefix_check` (same library) writes a 2-word IOP stub
//! over a BIOS MODLOAD export; the HLE IOP has no such check, so the stub
//! returns 0. Its template (`jr ra; move v0, zero`) is too short to trust on
//! its own, so it is only accepted next to the LMB template (≤ 512 bytes, same
//! library data) or in a function that calls a function also called by the
//! LMB patch (the library's export-table lookup).
//!
//! `sbv_patch_fileio` (same library) patches bugs in the BIOS FILEIO module;
//! the HLE file server has neither the module nor its bugs, so the stub
//! returns 0. Its 20-word template is distinctive on its own (first six
//! words below).

use pc_port_core::CodeImage;

/// One applied stub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibPatch {
    pub name: &'static str,
    /// Entry address of the replaced function.
    pub entry: u32,
}

/// First words of `g_lmb_patch` (IOP code: addiu sp,-40; sw s0; sw ra;
/// move s0,a0; lw a0,0(a0)).
const LMB_TEMPLATE: [u32; 5] = [
    0x27bd_ffd8,
    0xafb0_0018,
    0xafbf_0020,
    0x0080_8021,
    0x8c84_0000,
];

/// `g_patch` of `sbv_patch_disable_prefix_check`.
const PREFIX_TEMPLATE: [u32; 2] = [0x03E0_0008, 0x0000_1021];

/// First words of `g_new_fileio` of `sbv_patch_fileio`.
const FILEIO_TEMPLATE: [u32; 6] = [
    0x0C00_01CE,
    0x0000_0000,
    0x0800_033A,
    0x0000_0000,
    0x27BD_FFF0,
    0xAFBF_0000,
];

/// How far back from the data reference the prologue may be (bytes).
const MAX_FN_BYTES: u32 = 8192;

fn words(seg: &pc_port_core::Segment) -> impl Iterator<Item = (u32, u32)> + '_ {
    seg.bytes.chunks_exact(4).enumerate().map(move |(i, c)| {
        (
            seg.addr as u32 + 4 * i as u32,
            u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
        )
    })
}

fn find_all_data(image: &CodeImage, sig: &[u32]) -> Vec<u32> {
    let bytes: Vec<u8> = sig.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut out = Vec::new();
    for s in &image.segments {
        for (p, w) in s.bytes.windows(bytes.len()).enumerate() {
            if p % 4 == 0 && w == bytes.as_slice() {
                out.push(s.addr as u32 + p as u32);
            }
        }
    }
    out
}

fn find_data(image: &CodeImage, sig: &[u32]) -> Option<u32> {
    find_all_data(image, sig).into_iter().next()
}

/// `jal` targets inside the function starting at `entry` (up to its first
/// `jr ra`, at most `MAX_FN_BYTES`).
fn callees(image: &CodeImage, entry: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut a = entry;
    while a - entry < MAX_FN_BYTES {
        let Some(w) = word_at(image, a) else { break };
        if w >> 26 == 0x03 {
            out.push((a.wrapping_add(4) & 0xF000_0000) | ((w & 0x03FF_FFFF) << 2));
        }
        if w == 0x03E0_0008 {
            break;
        }
        a += 4;
    }
    out
}

/// Address of the first `lui rX, hi` followed (within 12 instructions) by
/// `addiu rY, rX, lo` that forms `target`.
fn find_ref(image: &CodeImage, target: u32) -> Option<u32> {
    let hi = (target.wrapping_add(0x8000) >> 16) & 0xFFFF;
    let lo = target & 0xFFFF;
    for s in image.segments.iter().filter(|s| s.executable) {
        let ws: Vec<(u32, u32)> = words(s).collect();
        for (i, &(a, w)) in ws.iter().enumerate() {
            if w >> 26 != 0x0F || w & 0xFFFF != hi {
                continue;
            }
            let rt = (w >> 16) & 31;
            let hit = ws[i + 1..(i + 13).min(ws.len())]
                .iter()
                .any(|&(_, u)| u >> 26 == 0x09 && (u >> 21) & 31 == rt && u & 0xFFFF == lo);
            if hit {
                return Some(a);
            }
        }
    }
    None
}

fn word_at(image: &CodeImage, a: u32) -> Option<u32> {
    pc_port_arch_mips::isa::fetch(image, a as u64)
}

/// Nearest `addiu sp, sp, -N` at or before `from` that is also a `jal`
/// target (so it really is a function entry).
fn find_entry(image: &CodeImage, from: u32) -> Option<u32> {
    let mut a = from;
    while from - a < MAX_FN_BYTES {
        let w = word_at(image, a)?;
        if w >> 16 == 0x27BD && w & 0x8000 != 0 {
            let jal = 0x0C00_0000 | ((a >> 2) & 0x03FF_FFFF);
            let called = image
                .segments
                .iter()
                .filter(|s| s.executable)
                .any(|s| words(s).any(|(_, w)| w == jal));
            return called.then_some(a);
        }
        a = a.checked_sub(4)?;
    }
    None
}

/// Replaces the first two instructions at `entry` with `jr ra; addiu v0,
/// zero, result` in the image (the runtime loads RAM from it afterwards).
fn stub(image: &mut CodeImage, entry: u32, result: i16) -> bool {
    let code = [0x03E0_0008u32, 0x2402_0000 | result as u16 as u32];
    for s in image.segments.iter_mut() {
        let start = s.addr as u32;
        if entry >= start && entry + 8 <= start + s.bytes.len() as u32 {
            let o = (entry - start) as usize;
            for (i, w) in code.iter().enumerate() {
                s.bytes[o + 4 * i..o + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
            }
            return true;
        }
    }
    false
}

/// Finds and stubs every known hardware-only library function.
pub fn apply(image: &mut CodeImage) -> Vec<LibPatch> {
    let mut out = Vec::new();
    // Standalone signatures (long, distinctive templates).
    if let Some(entry) = find_data(image, &FILEIO_TEMPLATE)
        .and_then(|t| find_ref(image, t))
        .and_then(|r| find_entry(image, r))
    {
        if stub(image, entry, 0) {
            out.push(LibPatch {
                name: "sbv_patch_fileio",
                entry,
            });
        }
    }
    let Some(lmb_table) = find_data(image, &LMB_TEMPLATE) else {
        return out;
    };
    let Some(lmb) = find_ref(image, lmb_table).and_then(|r| find_entry(image, r)) else {
        return out;
    };
    let lmb_callees = callees(image, lmb);
    // Find the prefix-check function before stubbing anything (stubbing
    // rewrites the LMB function's first instructions).
    let prefix = find_all_data(image, &PREFIX_TEMPLATE)
        .into_iter()
        .find_map(|t| {
            let entry = find_ref(image, t).and_then(|r| find_entry(image, r))?;
            let near = t.abs_diff(lmb_table) <= 512;
            let shared = callees(image, entry)
                .iter()
                .any(|c| lmb_callees.contains(c));
            (entry != lmb && (near || shared)).then_some(entry)
        });
    if stub(image, lmb, 0) {
        out.push(LibPatch {
            name: "sbv_patch_enable_lmb",
            entry: lmb,
        });
    }
    if let Some(entry) = prefix {
        if stub(image, entry, 0) {
            out.push(LibPatch {
                name: "sbv_patch_disable_prefix_check",
                entry,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_core::Segment;

    /// Program: [jal f1, nop, jal f2, nop] at 0x1000, f1 (references the LMB
    /// table) at 0x1100, f2 (references the prefix table) at 0x1200; tables
    /// at 0x2000 (LMB) and 0x2100 (prefix, within 512 bytes).
    fn image(with_lmb: bool) -> CodeImage {
        let mut w = vec![0u32; 0x1400 / 4];
        let put = |w: &mut Vec<u32>, a: u32, v: u32| w[(a / 4) as usize] = v;
        put(&mut w, 0x1000, 0x0C00_0000 | (0x1100 >> 2));
        put(&mut w, 0x1008, 0x0C00_0000 | (0x1200 >> 2));
        for (f, table) in [(0x1100, 0x2000u32), (0x1200, 0x2100)] {
            put(&mut w, f, 0x27BD_FFE0); // addiu sp, sp, -32
            put(&mut w, f + 4, 0xAFBF_0010); // sw ra, 16(sp)
            put(&mut w, f + 8, 0x3C02_0000 | (table >> 16)); // lui v0, hi
            put(&mut w, f + 12, 0x2442_0000 | (table & 0xFFFF)); // addiu v0, v0, lo
            put(&mut w, f + 16, 0x03E0_0008); // jr ra
        }
        let mut data = vec![0u32; 0x200 / 4];
        if with_lmb {
            data[..5].copy_from_slice(&LMB_TEMPLATE);
        }
        data[0x40..0x42].copy_from_slice(&PREFIX_TEMPLATE);
        let bytes = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        CodeImage {
            arch: "mips-r5900".into(),
            format: "test".into(),
            entry: 0x1000,
            segments: vec![
                Segment {
                    name: "code".into(),
                    addr: 0,
                    bytes: bytes(&w),
                    executable: true,
                },
                Segment {
                    name: "data".into(),
                    addr: 0x2000,
                    bytes: bytes(&data),
                    executable: false,
                },
            ],
            symbols: vec![],
            strings: vec![],
        }
    }

    #[test]
    fn sbv_functions_are_found_and_stubbed() {
        let mut img = image(true);
        let p = apply(&mut img);
        let names: Vec<_> = p.iter().map(|p| (p.name, p.entry)).collect();
        assert_eq!(
            names,
            [
                ("sbv_patch_enable_lmb", 0x1100),
                ("sbv_patch_disable_prefix_check", 0x1200)
            ]
        );
        assert_eq!(word_at(&img, 0x1100), Some(0x03E0_0008)); // jr ra
        assert_eq!(word_at(&img, 0x1104), Some(0x2402_0000)); // li v0, 0
        assert_eq!(word_at(&img, 0x1108), Some(0x3C02_0000)); // rest untouched
    }

    /// The short prefix template alone is not trusted.
    #[test]
    fn short_template_needs_the_library_context() {
        let mut img = image(false);
        assert!(apply(&mut img).is_empty());
        assert_eq!(word_at(&img, 0x1200), Some(0x27BD_FFE0));
    }
}
