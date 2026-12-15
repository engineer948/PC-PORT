// SPDX-License-Identifier: GPL-3.0-or-later
//! VRAM transfers and CLUT loads as free functions over a VRAM slice (D72),
//! shared by the software renderer ([`crate::Gs`]) and by anything replaying
//! a recorded [`crate::GsOp`] stream over its own VRAM copy (the Vulkan
//! compute rasterizer), so both apply byte-identical memory changes.
//! Behaviour as described in D47 (CLUT) and D48 (copies) — UNVERIFIED.

use crate::{bits, mem};

/// Outcome of [`local_copy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyResult {
    /// Copied; `mixed_size` when source and destination pixel sizes differ
    /// (raw values copied anyway, D48).
    Copied { mixed_size: bool },
    /// Nothing copied: source and/or destination format unknown.
    UnknownFormats([Option<u8>; 2]),
}

/// CSM1 CLUT load from `vram` into `clut` (512 entries) for TEX0 value `t0`
/// (the caller has decided that the load happens: CLD, CSM1). PSMT4 → 8×2
/// entries at CSA × 16; PSMT8 → 16×16 entries with index bits 3 and 4
/// swapped. Returns an unknown CLUT format (its entries load as 0).
pub fn load_clut(vram: &[u32], clut: &mut [u32], t0: u64) -> Option<u8> {
    let psm = bits(t0, 20, 6) as u8;
    let cbp = bits(t0, 37, 14) as u32;
    let cpsm = bits(t0, 51, 4) as u8;
    let t4 = mem::bpp(psm) == Some(4);
    let (n, off) = if t4 {
        (16, bits(t0, 56, 5) as usize * 16)
    } else {
        (256, 0)
    };
    let mut unknown = None;
    for i in 0..n {
        let (x, y) = if t4 {
            (i % 8, i / 8)
        } else {
            let p = (i & 0xE7) | ((i & 0x08) << 1) | ((i & 0x10) >> 1);
            (p % 16, p / 16)
        };
        let v = match cpsm {
            mem::PSMCT32 | mem::PSMCT16 | mem::PSMCT16S => {
                let l = mem::locate(cpsm, cbp * 64, 1, x as u32, y as u32)
                    .expect("colour formats always have a layout");
                mem::read(vram, l)
            }
            other => {
                unknown = Some(other);
                0
            }
        };
        clut[(off + i) & 511] = v;
    }
    unknown
}

/// Local→local transfer (TRXDIR 2, D48) with BITBLTBUF `blt`, TRXPOS `pos`,
/// TRXREG `rr`: copies the rectangle pixel by pixel in the order TRXPOS.DIR
/// gives (0: top-left first, 1: bottom-left, 2: top-right, 3: bottom-right),
/// so overlapping copies behave as the order implies. Coordinates wrap at
/// 2048; the destination keeps bits outside its field.
pub fn local_copy(vram: &mut [u32], blt: u64, pos: u64, rr: u64) -> CopyResult {
    let (sbp, sbw, spsm) = (
        bits(blt, 0, 14) as u32 * 64,
        bits(blt, 16, 6) as u32,
        bits(blt, 24, 6) as u8,
    );
    let (dbp, dbw, dpsm) = (
        bits(blt, 32, 14) as u32 * 64,
        bits(blt, 48, 6) as u32,
        bits(blt, 56, 6) as u8,
    );
    let (Some(sb), Some(db)) = (mem::bpp(spsm), mem::bpp(dpsm)) else {
        let unknown = |p: u8| mem::bpp(p).is_none().then_some(p);
        return CopyResult::UnknownFormats([unknown(spsm), unknown(dpsm)]);
    };
    let (sx, sy) = (bits(pos, 0, 11) as u32, bits(pos, 16, 11) as u32);
    let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
    let dir = bits(pos, 59, 2);
    let (w, h) = (bits(rr, 0, 12) as u32, bits(rr, 32, 12) as u32);
    for j in 0..h {
        let y = if dir & 1 != 0 { h - 1 - j } else { j };
        for i in 0..w {
            let x = if dir & 2 != 0 { w - 1 - i } else { i };
            let src = mem::locate(spsm, sbp, sbw, (sx + x) & 0x7FF, (sy + y) & 0x7FF);
            let dst = mem::locate(dpsm, dbp, dbw, (dx + x) & 0x7FF, (dy + y) & 0x7FF);
            if let (Some(s), Some(d)) = (src, dst) {
                let v = mem::read(vram, s);
                mem::write(vram, d, v, 0);
            }
        }
    }
    CopyResult::Copied {
        mixed_size: sb != db,
    }
}

/// Host→local pixels: writes `px` (raw values in the destination format) as
/// pixels `first..` of the BITBLTBUF/TRXPOS/TRXREG transfer, row by row from
/// (DSAX, DSAY); pixels past TRXREG's width × height are dropped. Returns
/// the transfer's new pixel count. Unknown destination formats write nothing.
///
/// Walks whole row segments with a [`mem::Locator`] (equal to
/// [`mem::locate`] by test) and stores 32-bit pixels as whole words; same
/// result as [`image_pixels_reference`].
pub fn image_pixels(vram: &mut [u32], blt: u64, pos: u64, rr: u64, first: u64, px: &[u32]) -> u64 {
    let (dbp, dbw, dpsm) = (
        bits(blt, 32, 14) as u32,
        bits(blt, 48, 6) as u32,
        bits(blt, 56, 6) as u8,
    );
    let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
    let (w, h) = (bits(rr, 0, 12).max(1), bits(rr, 32, 12));
    let total = w * h;
    if first >= total {
        return first;
    }
    let n = (px.len() as u64).min(total - first);
    let Some(loc) = mem::Locator::new(dpsm, dbp * 64, dbw) else {
        // Unknown format: nothing written, the cursor still advances.
        return first + n;
    };
    let mut i = first;
    let mut src = &px[..n as usize];
    while !src.is_empty() {
        let (x0, y) = ((i % w) as u32, dy + (i / w) as u32);
        let run = ((w - x0 as u64) as usize).min(src.len());
        let (row, rest) = src.split_at(run);
        let x = dx + x0;
        let l0 = loc.at(x, y);
        if l0.bits == 32 {
            for (k, &p) in row.iter().enumerate() {
                vram[loc.at(x + k as u32, y).word] = p;
            }
        } else {
            for (k, &p) in row.iter().enumerate() {
                let l = loc.at(x + k as u32, y);
                let m = l.mask();
                vram[l.word] = (vram[l.word] & !(m << l.shift)) | ((p & m) << l.shift);
            }
        }
        i += run as u64;
        src = rest;
    }
    i
}

/// Frozen pre-speed-up [`image_pixels`] (one `locate` per pixel), kept as the
/// test oracle: both must leave identical VRAM and return the same count.
///
/// Host→local pixels: writes `px` (raw values in the destination format) as
/// pixels `first..` of the BITBLTBUF/TRXPOS/TRXREG transfer, row by row from
/// (DSAX, DSAY); pixels past TRXREG's width × height are dropped. Returns
/// the transfer's new pixel count. Unknown destination formats write nothing.
#[doc(hidden)]
pub fn image_pixels_reference(
    vram: &mut [u32],
    blt: u64,
    pos: u64,
    rr: u64,
    first: u64,
    px: &[u32],
) -> u64 {
    let (dbp, dbw, dpsm) = (
        bits(blt, 32, 14) as u32,
        bits(blt, 48, 6) as u32,
        bits(blt, 56, 6) as u8,
    );
    let (dx, dy) = (bits(pos, 32, 11) as u32, bits(pos, 48, 11) as u32);
    let (w, h) = (bits(rr, 0, 12).max(1), bits(rr, 32, 12));
    let mut i = first;
    for &p in px {
        if i >= w * h {
            break;
        }
        let (x, y) = (dx + (i % w) as u32, dy + (i / w) as u32);
        if let Some(l) = mem::locate(dpsm, dbp * 64, dbw, x, y) {
            mem::write(vram, l, p, 0);
        }
        i += 1;
    }
    i
}
