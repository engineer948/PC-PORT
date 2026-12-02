// SPDX-License-Identifier: GPL-3.0-or-later
//! GS local memory layout (D39). PSMCT32/24: pages of 64×32 pixels
//! (2048 words), 32 blocks of 8×8 pixels per page, 4 columns of 8×2 pixels
//! per block. Tables from public GS documentation as remembered — UNVERIFIED.

pub const VRAM_WORDS: usize = 1 << 20; // 4 MiB
pub const PSMCT32: u8 = 0x00;
pub const PSMCT24: u8 = 0x01;
pub const PSMZ32: u8 = 0x30;
pub const PSMZ24: u8 = 0x31;

/// Block number inside a PSMCT32 page, by (block row, block column).
const BLOCK32: [[u32; 8]; 4] = [
    [0, 1, 4, 5, 16, 17, 20, 21],
    [2, 3, 6, 7, 18, 19, 22, 23],
    [8, 9, 12, 13, 24, 25, 28, 29],
    [10, 11, 14, 15, 26, 27, 30, 31],
];
/// Block numbers for the 32-bit Z formats (pages are swizzled differently
/// from colour buffers; UNVERIFIED like the rest of this file).
const BLOCK32Z: [[u32; 8]; 4] = [
    [24, 25, 28, 29, 8, 9, 12, 13],
    [26, 27, 30, 31, 10, 11, 14, 15],
    [16, 17, 20, 21, 0, 1, 4, 5],
    [18, 19, 22, 23, 2, 3, 6, 7],
];
/// Word inside a 16-word column, by (row in column, x in block).
const COLUMN32: [[u32; 8]; 2] = [[0, 1, 4, 5, 8, 9, 12, 13], [2, 3, 6, 7, 10, 11, 14, 15]];

/// Word address of pixel (x, y) in a buffer starting at word `base` with
/// width `bw` × 64 pixels; `None` for unsupported formats.
pub fn addr(psm: u8, base: u32, bw: u32, x: u32, y: u32) -> Option<usize> {
    let table = match psm {
        PSMCT32 | PSMCT24 => &BLOCK32,
        PSMZ32 | PSMZ24 => &BLOCK32Z,
        _ => return None,
    };
    let bw = bw.max(1);
    let page = (y / 32) * bw + x / 64;
    let block = table[((y / 8) % 4) as usize][((x / 8) % 8) as usize];
    let word = ((y % 8) / 2) * 16 + COLUMN32[(y % 2) as usize][(x % 8) as usize];
    let a = base.wrapping_add(page * 2048 + block * 64 + word);
    Some(a as usize & (VRAM_WORDS - 1))
}

/// Writes a pixel; bits set in `mask` keep the old value. PSMCT24 keeps the
/// upper byte.
pub fn write_px(vram: &mut [u32], psm: u8, a: usize, v: u32, mask: u32) {
    let mask = if psm == PSMCT24 {
        mask | 0xFF00_0000
    } else {
        mask
    };
    vram[a] = (vram[a] & mask) | (v & !mask);
}
