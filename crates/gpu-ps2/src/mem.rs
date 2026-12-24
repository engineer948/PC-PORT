// SPDX-License-Identifier: GPL-3.0-or-later
//! GS local memory layout (D39, D47). Every pixel format maps (x, y) to a bit
//! field inside one 32-bit word: pages of 2048 words, 32 blocks of 64 words
//! per page, 4 columns of 16 words per block.
//!
//! | format family | page | block | per word |
//! |---|---|---|---|
//! | 32-bit (CT32/24, Z32/24, T8H, T4HL/HH) | 64×32 | 8×8 | 1 pixel |
//! | 16-bit (CT16/16S, Z16/16S) | 64×64 | 16×8 | 2 pixels |
//! | PSMT8 | 128×64 | 16×16 | 4 pixels |
//! | PSMT4 | 128×128 | 32×16 | 8 pixels |
//!
//! Block tables and the column swizzle are from public GS documentation as
//! remembered — UNVERIFIED until checked against a hardware capture or a
//! second implementation (LESSONS). The 8- and 4-bit column swizzle is
//! computed (see [`locate`]); `tests/layout.rs` checks it against rows of the
//! remembered tables and checks that every format fills a page exactly once.

pub const VRAM_WORDS: usize = 1 << 20; // 4 MiB
pub const PSMCT32: u8 = 0x00;
pub const PSMCT24: u8 = 0x01;
pub const PSMCT16: u8 = 0x02;
pub const PSMCT16S: u8 = 0x0A;
pub const PSMT8: u8 = 0x13;
pub const PSMT4: u8 = 0x14;
pub const PSMT8H: u8 = 0x1B;
pub const PSMT4HL: u8 = 0x24;
pub const PSMT4HH: u8 = 0x2C;
pub const PSMZ32: u8 = 0x30;
pub const PSMZ24: u8 = 0x31;
pub const PSMZ16: u8 = 0x32;
pub const PSMZ16S: u8 = 0x3A;

/// Block number inside a 32-bit page, by (block row, block column); also
/// PSMT8 (16×16 blocks).
const BLOCK32: [[u32; 8]; 4] = [
    [0, 1, 4, 5, 16, 17, 20, 21],
    [2, 3, 6, 7, 18, 19, 22, 23],
    [8, 9, 12, 13, 24, 25, 28, 29],
    [10, 11, 14, 15, 26, 27, 30, 31],
];
/// Block numbers for the 32-bit Z formats.
const BLOCK32Z: [[u32; 8]; 4] = [
    [24, 25, 28, 29, 8, 9, 12, 13],
    [26, 27, 30, 31, 10, 11, 14, 15],
    [16, 17, 20, 21, 0, 1, 4, 5],
    [18, 19, 22, 23, 2, 3, 6, 7],
];
/// PSMCT16 (also PSMT4, 32×16 blocks).
const BLOCK16: [[u32; 4]; 8] = [
    [0, 2, 8, 10],
    [1, 3, 9, 11],
    [4, 6, 12, 14],
    [5, 7, 13, 15],
    [16, 18, 24, 26],
    [17, 19, 25, 27],
    [20, 22, 28, 30],
    [21, 23, 29, 31],
];
const BLOCK16S: [[u32; 4]; 8] = [
    [0, 2, 16, 18],
    [1, 3, 17, 19],
    [8, 10, 24, 26],
    [9, 11, 25, 27],
    [4, 6, 20, 22],
    [5, 7, 21, 23],
    [12, 14, 28, 30],
    [13, 15, 29, 31],
];
const BLOCK16Z: [[u32; 4]; 8] = [
    [24, 26, 16, 18],
    [25, 27, 17, 19],
    [28, 30, 20, 22],
    [29, 31, 21, 23],
    [8, 10, 0, 2],
    [9, 11, 1, 3],
    [12, 14, 4, 6],
    [13, 15, 5, 7],
];
const BLOCK16SZ: [[u32; 4]; 8] = [
    [24, 26, 8, 10],
    [25, 27, 9, 11],
    [16, 18, 0, 2],
    [17, 19, 1, 3],
    [28, 30, 12, 14],
    [29, 31, 13, 15],
    [20, 22, 4, 6],
    [21, 23, 5, 7],
];
/// Word inside a 16-word column, by (row in column, x in block).
const COLUMN32: [[u32; 8]; 2] = [[0, 1, 4, 5, 8, 9, 12, 13], [2, 3, 6, 7, 10, 11, 14, 15]];

/// Where one pixel lives: `bits` bits at bit `shift` of word `word`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Loc {
    pub word: usize,
    pub shift: u32,
    pub bits: u32,
}

impl Loc {
    /// Mask of the field's value (before shifting).
    pub fn mask(self) -> u32 {
        if self.bits >= 32 {
            u32::MAX
        } else {
            (1 << self.bits) - 1
        }
    }
}

/// Bits per pixel stored in memory, `None` for unknown formats.
pub fn bpp(psm: u8) -> Option<u32> {
    Some(match psm {
        PSMCT32 | PSMZ32 => 32,
        PSMCT24 | PSMZ24 => 24,
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => 16,
        PSMT8 | PSMT8H => 8,
        PSMT4 | PSMT4HL | PSMT4HH => 4,
        _ => return None,
    })
}

/// True for formats whose pixels are CLUT indices.
pub fn indexed(psm: u8) -> bool {
    matches!(psm, PSMT8 | PSMT8H | PSMT4 | PSMT4HL | PSMT4HH)
}

/// Location of pixel (x, y) in a buffer starting at word `base` with width
/// `bw` × 64 pixels; `None` for unsupported formats.
pub fn locate(psm: u8, base: u32, bw: u32, x: u32, y: u32) -> Option<Loc> {
    let bw = bw.max(1);
    // (page width, page height, pages per row, block, word in page, shift, bits)
    let (pw, ph, ppr) = match psm {
        PSMT8 => (128, 64, (bw / 2).max(1)),
        PSMT4 => (128, 128, (bw / 2).max(1)),
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => (64, 64, bw),
        _ => (64, 32, bw),
    };
    let (block, word, shift, bits) = match psm {
        PSMCT32 | PSMCT24 | PSMZ32 | PSMZ24 | PSMT8H | PSMT4HL | PSMT4HH => {
            let table = if matches!(psm, PSMZ32 | PSMZ24) {
                &BLOCK32Z
            } else {
                &BLOCK32
            };
            let block = table[((y / 8) % 4) as usize][((x / 8) % 8) as usize];
            let word = ((y % 8) / 2) * 16 + COLUMN32[(y % 2) as usize][(x % 8) as usize];
            let (shift, bits) = match psm {
                PSMCT24 | PSMZ24 => (0, 24),
                PSMT8H => (24, 8),
                PSMT4HL => (24, 4),
                PSMT4HH => (28, 4),
                _ => (0, 32),
            };
            (block, word, shift, bits)
        }
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => {
            let table = match psm {
                PSMCT16 => &BLOCK16,
                PSMCT16S => &BLOCK16S,
                PSMZ16 => &BLOCK16Z,
                _ => &BLOCK16SZ,
            };
            let block = table[((y / 8) % 8) as usize][((x / 16) % 4) as usize];
            // Pixels x and x + 8 of a block row share a word.
            let word = ((y % 8) / 2) * 16 + COLUMN32[(y % 2) as usize][(x % 8) as usize];
            (block, word, 16 * ((x % 16) / 8), 16)
        }
        PSMT8 | PSMT4 => {
            let (block, bx, bits) = if psm == PSMT8 {
                (
                    BLOCK32[((y / 16) % 4) as usize][((x / 16) % 8) as usize],
                    x % 16,
                    8,
                )
            } else {
                (
                    BLOCK16[((y / 16) % 8) as usize][((x / 32) % 4) as usize],
                    x % 32,
                    4,
                )
            };
            // Column c holds rows 4c..4c+3 of the block. In rows 2-3 of even
            // columns and rows 0-1 of odd columns the two 4-word halves swap.
            let (c, r) = ((y % 16) / 4, y % 4);
            let swap = ((r / 2) ^ (c % 2)) & 1;
            let xx = (bx % 8) ^ (4 * swap);
            let word = c * 16 + COLUMN32[(r % 2) as usize][xx as usize];
            let lane = 2 * (bx / 8) + r / 2;
            (block, word, bits * lane, bits)
        }
        _ => return None,
    };
    let page = (y / ph) * ppr + x / pw;
    let a = base.wrapping_add(page * 2048 + block * 64 + word);
    Some(Loc {
        word: a as usize & (VRAM_WORDS - 1),
        shift,
        bits,
    })
}

/// One cell of a per-format page table: where a pixel inside page 0 lives.
#[derive(Clone, Copy)]
struct Cell {
    word: u16,
    shift: u8,
}

/// Page geometry of `psm`: (page width, page height, pages per row) for a
/// buffer `bw` units wide. Same numbers as [`locate`] uses.
fn page_geometry(psm: u8, bw: u32) -> (u32, u32, u32) {
    let bw = bw.max(1);
    match psm {
        PSMT8 => (128, 64, (bw / 2).max(1)),
        PSMT4 => (128, 128, (bw / 2).max(1)),
        PSMCT16 | PSMCT16S | PSMZ16 | PSMZ16S => (64, 64, bw),
        _ => (64, 32, bw),
    }
}

/// Table of every (x % pw, y % ph) cell of page 0 for `psm`, built once from
/// [`locate`] itself (so it cannot disagree with it).
fn page_table(psm: u8) -> &'static [Cell] {
    use std::sync::OnceLock;
    static TABLES: [OnceLock<Vec<Cell>>; 64] = [const { OnceLock::new() }; 64];
    TABLES[psm as usize & 63].get_or_init(|| {
        let (pw, ph, _) = page_geometry(psm, 1);
        let mut t = Vec::with_capacity((pw * ph) as usize);
        for y in 0..ph {
            for x in 0..pw {
                let l = locate(psm, 0, 1, x, y).expect("supported format");
                t.push(Cell {
                    word: l.word as u16,
                    shift: l.shift as u8,
                });
            }
        }
        t
    })
}

/// [`locate`] for many pixels of one buffer: the format's page layout is
/// looked up in a precomputed table, leaving a few shifts and adds per
/// pixel. `at(x, y)` returns exactly `locate(psm, base, bw, x, y)`
/// (checked exhaustively in the tests).
#[derive(Clone, Copy)]
pub struct Locator {
    cells: &'static [Cell],
    base: u32,
    ppr: u32,
    pw_log: u32,
    ph_log: u32,
    bits: u32,
}

impl Locator {
    /// `None` for formats [`locate`] does not know.
    pub fn new(psm: u8, base: u32, bw: u32) -> Option<Locator> {
        let bits = bpp(psm)?;
        let (pw, ph, ppr) = page_geometry(psm, bw);
        Some(Locator {
            cells: page_table(psm),
            base,
            ppr,
            pw_log: pw.trailing_zeros(),
            ph_log: ph.trailing_zeros(),
            bits,
        })
    }

    /// Whether `other` maps every pixel to the same place (same format
    /// table, field size, base and width).
    pub(crate) fn same_as(&self, other: &Locator) -> bool {
        std::ptr::eq(self.cells, other.cells)
            && (self.base, self.ppr, self.pw_log, self.ph_log, self.bits)
                == (
                    other.base,
                    other.ppr,
                    other.pw_log,
                    other.ph_log,
                    other.bits,
                )
    }

    /// Page number (counted from `base`) of pixel (x, y), as [`Locator::at`]
    /// computes it: (y / page height) · pages per row + x / page width.
    pub(crate) fn page_of(&self, x: u32, y: u32) -> u32 {
        (y >> self.ph_log) * self.ppr + (x >> self.pw_log)
    }

    /// Width in pixels of one row of pages (pages per row × page width):
    /// pixels at x ≥ this alias the next row of pages.
    pub(crate) fn row_width(&self) -> u32 {
        self.ppr << self.pw_log
    }

    /// First VRAM word (unmasked) of the buffer.
    pub(crate) fn base(&self) -> u32 {
        self.base
    }

    /// Same as `locate(psm, base, bw, x, y).unwrap()`.
    #[inline]
    pub fn at(&self, x: u32, y: u32) -> Loc {
        let (pw_mask, ph_mask) = ((1u32 << self.pw_log) - 1, (1u32 << self.ph_log) - 1);
        let page = (y >> self.ph_log) * self.ppr + (x >> self.pw_log);
        let c = self.cells[(((y & ph_mask) << self.pw_log) | (x & pw_mask)) as usize];
        let a = self.base.wrapping_add(page * 2048 + c.word as u32);
        Loc {
            word: a as usize & (VRAM_WORDS - 1),
            shift: c.shift as u32,
            bits: self.bits,
        }
    }
}

/// Word address of pixel (x, y) for formats with one pixel per word
/// (32/24-bit colour and Z, T8H, T4HL/HH); `None` otherwise.
pub fn addr(psm: u8, base: u32, bw: u32, x: u32, y: u32) -> Option<usize> {
    locate(psm, base, bw, x, y)
        .filter(|l| l.bits >= 24 || l.shift >= 24)
        .map(|l| l.word)
}

/// Reads a pixel's raw value.
pub fn read(vram: &[u32], l: Loc) -> u32 {
    (vram[l.word] >> l.shift) & l.mask()
}

/// Writes a pixel's raw value; bits set in `keep` (in the pixel's own
/// format) keep the old value. Bits outside the pixel's field never change
/// (e.g. the upper byte of PSMCT24).
pub fn write(vram: &mut [u32], l: Loc, v: u32, keep: u32) {
    let m = l.mask();
    let old = read(vram, l);
    let new = ((old & keep) | (v & !keep)) & m;
    vram[l.word] = (vram[l.word] & !(m << l.shift)) | (new << l.shift);
}

/// RGBA8 → PSMCT16 (5:5:5:1, alpha bit = a ≥ 0x80).
pub fn pack16(c: [u8; 4]) -> u32 {
    (c[0] as u32 >> 3)
        | (c[1] as u32 >> 3) << 5
        | (c[2] as u32 >> 3) << 10
        | (c[3] as u32 >> 7) << 15
}

/// A 32-bit frame-buffer mask (FBMSK) reduced to PSMCT16 bits.
pub fn mask16(m: u32) -> u32 {
    ((m >> 3) & 0x1F) | ((m >> 11) & 0x1F) << 5 | ((m >> 19) & 0x1F) << 10 | (m >> 31) << 15
}

/// PSMCT16 → RGBA8: colour bits shifted up (no replication); alpha from
/// TEXA: TA1 if the A bit is set, else TA0, or 0 when TEXA.AEM is set and
/// the colour is black.
pub fn expand16(v: u32, texa: u64) -> [u8; 4] {
    let ch = |s: u32| (((v >> s) & 0x1F) << 3) as u8;
    let (r, g, b) = (ch(0), ch(5), ch(10));
    let a = if v & 0x8000 != 0 {
        (texa >> 32) as u8
    } else if (texa >> 15) & 1 == 1 && v & 0x7FFF == 0 {
        0
    } else {
        texa as u8
    };
    [r, g, b, a]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Locator::at` equals `locate` for every supported format over a grid
    /// of buffer bases and widths, including coordinates beyond one page.
    #[test]
    fn locator_matches_locate() {
        let fmts = [
            PSMCT32, PSMCT24, PSMCT16, PSMCT16S, PSMT8, PSMT4, PSMT8H, PSMT4HL, PSMT4HH, PSMZ32,
            PSMZ24, PSMZ16, PSMZ16S,
        ];
        for psm in fmts {
            for (base, bw) in [
                (0, 1),
                (2048 * 3, 10),
                (0xFFFF_F000, 0),
                (777, 33),
                (64, 63),
            ] {
                let l = Locator::new(psm, base, bw).unwrap();
                for y in (0..300).chain([1000, 2047, 4095]) {
                    for x in (0..300).chain([1000, 2047, 4095]) {
                        assert_eq!(Some(l.at(x, y)), locate(psm, base, bw, x, y), "{psm:#x}");
                    }
                }
            }
        }
        assert!(Locator::new(0x05, 0, 1).is_none() && locate(0x05, 0, 1, 0, 0).is_none());
    }
}
