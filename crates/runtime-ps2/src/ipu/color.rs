// SPDX-License-Identifier: GPL-3.0-or-later
//! IPU colour conversion (D125): YCbCr -> RGB32 (CSC, IDEC), the alpha
//! thresholds of SETTH, RGB32 -> RGB16 with the 4x4 dither, and RGB16 ->
//! 4-bit indices through the VQ CLUT (PACK).
//!
//! Adapted from PCSX2 (GPL-3.0-or-later, master a06903e8, 2026-12-24):
//! the fixed-point CSC of `pcsx2/IPU/yuv2rgb.cpp` (`yuv2rgb_reference`,
//! coefficients 0x95/0xCC/-0x68/-0x32/0x102 in 1/64, round to nearest with
//! a final >> 1), the threshold rule and VQ nearest-colour search of
//! `pcsx2/IPU/IPU_MultiISA.cpp` (`ipu_csc`, `ipu_vq`) and the dither matrix of
//! `pcsx2/IPU/IPUdither.cpp`. PCSX2 documents the CSC as the hardware's
//! integer method; the dither rounding and the VQ tie rule are UNVERIFIED.

use super::mpeg::Mb8;

/// RGBA bytes of a 16x16 macroblock, row-major.
pub type Rgb32 = [[u8; 4]; 256];

/// YCbCr -> RGB32 with alpha 0x80; chroma is replicated over 2x2 pixels.
/// Pixels whose R, G and B are all below `th0` become 0 (transparent black),
/// else all below `th1` get alpha 0x40. `sgn` subtracts 128 (mod 256) from
/// R, G and B (IDEC SGN).
pub fn csc(mb: &Mb8, th0: u32, th1: u32, sgn: bool) -> Rgb32 {
    let mut out = [[0u8; 4]; 256];
    for y in 0..16 {
        for x in 0..16 {
            let c = (y >> 1) * 8 + (x >> 1);
            let lum = (0x95 * (mb.y[y * 16 + x] as i32 - 16).max(0)) >> 6;
            let cr = mb.cr[c] as i32 - 128;
            let cb = mb.cb[c] as i32 - 128;
            let rcr = (0xCC * cr) >> 6;
            let gcr = (-0x68 * cr) >> 6;
            let gcb = (-0x32 * cb) >> 6;
            let bcb = (0x102 * cb) >> 6;
            let ch = |v: i32| ((v + 1) >> 1).clamp(0, 255) as u32;
            let (r, g, b) = (ch(lum + rcr), ch(lum + gcr + gcb), ch(lum + bcb));
            let px = if r < th0 && g < th0 && b < th0 {
                [0, 0, 0, 0]
            } else {
                let a = if r < th1 && g < th1 && b < th1 {
                    0x40
                } else {
                    0x80
                };
                [r as u8, g as u8, b as u8, a]
            };
            out[y * 16 + x] = if sgn {
                [px[0] ^ 0x80, px[1] ^ 0x80, px[2] ^ 0x80, px[3]]
            } else {
                px
            };
        }
    }
    out
}

/// Dither offsets by (row & 3, column & 3).
pub const DITHER: [[i32; 4]; 4] = [
    [-4, 0, -3, 1],
    [2, -2, 3, -1],
    [-3, 1, -4, 0],
    [3, -1, 2, -2],
];

/// RGB32 -> RGB16 (R bits 0..4, G 5..9, B 10..14, A bit 15 = source alpha
/// 0x40), with the dither added before truncation when `dte`.
pub fn rgb16(px: &Rgb32, dte: bool) -> [u16; 256] {
    std::array::from_fn(|i| {
        let d = if dte { DITHER[(i >> 4) & 3][i & 3] } else { 0 };
        let c = |v: u8| ((v as i32 + d).clamp(0, 255) >> 3) as u16;
        let p = px[i];
        c(p[0]) | c(p[1]) << 5 | c(p[2]) << 10 | ((p[3] == 0x40) as u16) << 15
    })
}

/// RGB16 -> 4-bit indices of the nearest CLUT colour (squared distance over
/// the 5-bit R, G, B; the lowest index wins a tie), two pixels per byte, the
/// even pixel in the low nibble.
pub fn vq(px: &[u16; 256], clut: &[u16; 16]) -> [u8; 128] {
    let near = |p: u16| {
        let ch = |v: u16, s: u32| ((v >> s) & 31) as i32;
        let mut best = (i32::MAX, 0u8);
        for (k, &e) in clut.iter().enumerate() {
            let d: i32 = [0, 5, 10]
                .iter()
                .map(|&s| (ch(p, s) - ch(e, s)).pow(2))
                .sum();
            if d < best.0 {
                best = (d, k as u8);
            }
        }
        best.1
    };
    std::array::from_fn(|i| near(px[2 * i + 1]) << 4 | near(px[2 * i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(y: u8, cb: u8, cr: u8) -> Mb8 {
        Mb8 {
            y: [y; 256],
            cb: [cb; 64],
            cr: [cr; 64],
        }
    }

    #[test]
    fn grey_levels_and_extremes() {
        assert_eq!(csc(&flat(16, 128, 128), 0, 0, false)[0], [0, 0, 0, 0x80]);
        assert_eq!(
            csc(&flat(235, 128, 128), 0, 0, false)[0],
            [255, 255, 255, 0x80]
        );
        // Y 126: lum = 0x95 * 110 >> 6 = 256; (256 + 1) >> 1 = 128
        assert_eq!(
            csc(&flat(126, 128, 128), 0, 0, false)[5],
            [128, 128, 128, 0x80]
        );
    }

    #[test]
    fn thresholds_and_sign() {
        let mb = flat(30, 128, 128); // grey 16
        assert_eq!(csc(&mb, 17, 0, false)[0], [0, 0, 0, 0]);
        assert_eq!(csc(&mb, 16, 17, false)[0], [16, 16, 16, 0x40]);
        assert_eq!(csc(&mb, 0, 0, true)[0], [0x90, 0x90, 0x90, 0x80]);
    }

    #[test]
    fn dither_and_pack() {
        let px = [[0x0F, 0x10, 0xFF, 0x40]; 256];
        let p = rgb16(&px, false);
        assert_eq!(p[0], 1 | 2 << 5 | 31 << 10 | 1 << 15);
        let d = rgb16(&px, true);
        // pixel 0: offset -4 -> 0x0B >> 3 = 1, 0x0C >> 3 = 1, 0xFB >> 3 = 31
        assert_eq!(d[0], 1 | 1 << 5 | 31 << 10 | 1 << 15);
        // pixel 3 of row 1: offset -1 ... row 1 column 2: +3 -> 0x12 >> 3 = 2
        assert_eq!(d[16 + 2] & 31, 2);
        let mut clut = [0u16; 16];
        clut[3] = 1 | 2 << 5 | 31 << 10;
        clut[7] = clut[3];
        let ix = vq(&p, &clut);
        assert!(
            ix.iter().all(|&b| b == 0x33),
            "nearest, lowest index on ties"
        );
    }
}
