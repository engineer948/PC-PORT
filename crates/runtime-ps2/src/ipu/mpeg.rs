// SPDX-License-Identifier: GPL-3.0-or-later
//! IPU macroblock decoding (D125): DCT coefficient VLC decoding, inverse
//! quantisation, the IDCT and macroblock assembly.
//!
//! The integer IDCT is the libmpeg2 C IDCT ((C) 2000-2002 Michel Lespinasse,
//! (C) 1999-2000 Aaron Holtzman) as carried by PCSX2's
//! `pcsx2/IPU/IPU_MultiISA.cpp` (GPL-2.0-or-later), master a06903e8
//! (2026-12-24), adapted to natural coefficient order (libmpeg2 permutes the
//! scan tables instead). Whether the real IPU's IDCT gives the same results
//! is UNVERIFIED; it meets the IEEE 1180 accuracy rules (`tests/ipu.rs`
//! compares it with a floating-point IDCT).
//!
//! Inverse quantisation follows ISO/IEC 13818-2 7.4 (MPEG-1 rules with
//! IPU_CTRL.MP1): magnitudes are truncated toward zero, the weighting matrix
//! is indexed by the natural coefficient position (also with alternate scan)
//! and MPEG-2 mismatch control toggles F[7][7]. PCSX2 instead rounds negative
//! escape levels down, indexes the matrix by scan position and skips mismatch
//! control; which one the hardware does is UNVERIFIED.

use super::bits::{BitIn, Feed};
use super::vlc::{self, RUN_EOB, RUN_ESCAPE};

/// Zigzag scan: scan position -> natural position (row * 8 + column).
pub const SCAN_ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
/// Alternate scan.
pub const SCAN_ALT: [u8; 64] = [
    0, 8, 16, 24, 1, 9, 2, 10, 17, 25, 32, 40, 48, 56, 57, 49, 41, 33, 26, 18, 3, 11, 4, 12, 19,
    27, 34, 42, 50, 58, 35, 43, 51, 59, 20, 28, 5, 13, 6, 14, 21, 29, 36, 44, 52, 60, 37, 45, 53,
    61, 22, 30, 7, 15, 23, 31, 38, 46, 54, 62, 39, 47, 55, 63,
];
/// quantiser_scale for q_scale_type 1 (table 7-6).
pub const NON_LINEAR_QSCALE: [i32; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64,
    72, 80, 88, 96, 104, 112,
];

/// quantiser_scale of a 5-bit quantiser_scale_code.
pub fn qscale(code: u32, q_scale_type: bool) -> i32 {
    let c = (code & 31) as usize;
    if q_scale_type {
        NON_LINEAR_QSCALE[c]
    } else {
        (c as i32) << 1
    }
}

/// Picture-level decoding parameters (from IPU_CTRL).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Params {
    pub mpeg1: bool,
    /// intra_vlc_format: table B-15 for intra AC coefficients.
    pub ivf: bool,
    pub alt_scan: bool,
    /// intra_dc_precision 0..=2 (8..10 bits).
    pub idp: u32,
    pub q_scale_type: bool,
}

impl Params {
    fn scan(&self) -> &'static [u8; 64] {
        if self.alt_scan {
            &SCAN_ALT
        } else {
            &SCAN_ZIGZAG
        }
    }
}

fn saturate(v: i32) -> i32 {
    v.clamp(-2048, 2047)
}

/// MPEG-2 mismatch control (7.4.4).
fn mismatch(f: &mut [i32; 64]) {
    if f.iter().sum::<i32>() & 1 == 0 {
        f[63] += if f[63] & 1 != 0 { -1 } else { 1 };
    }
}

/// Reads the AC coefficients of a block after `first_pos` (0 for intra
/// blocks, whose DC is read separately; -1 for non-intra blocks) and stores
/// the dequantised values. `rec(level magnitude) -> magnitude` is the
/// inverse quantisation of one coefficient.
fn coefficients(
    b: &mut BitIn,
    feed: &mut dyn Feed,
    p: &Params,
    intra: bool,
    out: &mut [i32; 64],
    rec: &dyn Fn(i32, usize) -> i32,
) -> Option<()> {
    let scan = p.scan();
    let one = intra && p.ivf && !p.mpeg1;
    let mut i: i32 = if intra { 0 } else { -1 };
    loop {
        let c = vlc::dct_code(b, feed, i < 0, one)?;
        if c.run == RUN_EOB {
            b.skip(c.len as u32, feed)?;
            return Some(());
        }
        b.skip(c.len as u32, feed)?;
        let (run, level) = if c.run == RUN_ESCAPE {
            let run = b.get(6, feed)? as i32;
            let level = if p.mpeg1 {
                let v = b.get(8, feed)? as i8 as i32;
                if v & 0x7F == 0 {
                    b.get(8, feed)? as i32 + 2 * v
                } else {
                    v
                }
            } else {
                ((b.get(12, feed)? << 20) as i32) >> 20
            };
            (run, level)
        } else {
            let neg = b.get(1, feed)? == 1;
            let l = c.level as i32;
            (c.run as i32, if neg { -l } else { l })
        };
        i += run + 1;
        if i >= 64 {
            // Corrupt stream: the block ends here (as libmpeg2/PCSX2 do).
            return Some(());
        }
        let j = scan[i as usize] as usize;
        let mut m = rec(level.abs(), j);
        if p.mpeg1 && m & 1 == 0 && m != 0 {
            m -= 1; // MPEG-1 oddification toward zero
        }
        out[j] = saturate(if level < 0 { -m } else { m });
    }
}

/// Decodes one intra block: DC differential against `dc_pred`, AC codes,
/// inverse quantisation with the intra matrix `w` (natural order).
pub fn intra_block(
    b: &mut BitIn,
    feed: &mut dyn Feed,
    p: &Params,
    w: &[u8; 64],
    qs: i32,
    dc_pred: &mut i32,
    chroma: bool,
) -> Option<[i32; 64]> {
    let mut f = [0i32; 64];
    *dc_pred += vlc::dc_diff(b, feed, chroma)?;
    f[0] = saturate(*dc_pred << (3 - p.idp.min(3)));
    coefficients(b, feed, p, true, &mut f, &|l, j| {
        (l * qs * w[j] as i32) / 16
    })?;
    if !p.mpeg1 {
        mismatch(&mut f);
    }
    Some(f)
}

/// Decodes one non-intra (residual) block with the non-intra matrix `w`.
pub fn non_intra_block(
    b: &mut BitIn,
    feed: &mut dyn Feed,
    p: &Params,
    w: &[u8; 64],
    qs: i32,
) -> Option<[i32; 64]> {
    let mut f = [0i32; 64];
    coefficients(b, feed, p, false, &mut f, &|l, j| {
        ((2 * l + 1) * qs * w[j] as i32) / 32
    })?;
    if !p.mpeg1 {
        mismatch(&mut f);
    }
    Some(f)
}

const W1: i64 = 2841; // 2048 * sqrt(2) * cos(1 * pi / 16)
const W2: i64 = 2676;
const W3: i64 = 2408;
const W5: i64 = 1609;
const W6: i64 = 1108;
const W7: i64 = 565;

/// One 8-point pass; `x` in natural order, `bias`/`shift` per pass.
fn idct_1d(x: [i64; 8], row: bool) -> [i16; 8] {
    let (bias, shift) = if row { (128, 8) } else { (65536, 17) };
    let d0 = (x[0] << 11) + bias;
    let d2 = x[4] << 11;
    let (t0, t1) = (d0 + d2, d0 - d2);
    // butterflies: t2 = W6*x6 + W2*x2, t3 = W6*x2 - W2*x6
    let t2 = W6 * x[6] + W2 * x[2];
    let t3 = W6 * x[2] - W2 * x[6];
    let a = [t0 + t2, t1 + t3, t1 - t3, t0 - t2];
    let mut u0 = W7 * x[7] + W1 * x[1];
    let mut u1 = W7 * x[1] - W1 * x[7];
    let u2 = W3 * x[3] + W5 * x[5];
    let u3 = W3 * x[5] - W5 * x[3];
    let b0 = u0 + u2;
    let b3 = u1 + u3;
    u0 -= u2;
    u1 -= u3;
    let (b1, b2) = if row {
        (((u0 + u1) * 181) >> 8, ((u0 - u1) * 181) >> 8)
    } else {
        let (v0, v1) = (u0 >> 8, u1 >> 8);
        ((v0 + v1) * 181, (v0 - v1) * 181)
    };
    let b = [b0, b1, b2, b3];
    let mut o = [0i16; 8];
    for k in 0..4 {
        o[k] = ((a[k] + b[k]) >> shift) as i16;
        o[7 - k] = ((a[k] - b[k]) >> shift) as i16;
    }
    o
}

/// Integer 8x8 IDCT (rows, then columns), natural order in and out.
pub fn idct(f: &[i32; 64]) -> [i16; 64] {
    let mut t = [0i16; 64];
    for r in 0..8 {
        let x: [i64; 8] = std::array::from_fn(|c| f[r * 8 + c] as i64);
        t[r * 8..r * 8 + 8].copy_from_slice(&idct_1d(x, true));
    }
    let mut o = [0i16; 64];
    for c in 0..8 {
        let x: [i64; 8] = std::array::from_fn(|r| t[r * 8 + c] as i64);
        for (r, v) in idct_1d(x, false).into_iter().enumerate() {
            o[r * 8 + c] = v;
        }
    }
    o
}

/// An 8-bit macroblock: Y 16x16, Cb 8x8, Cr 8x8, row-major (the IPU's
/// YCbCr layout for BDEC output and CSC input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mb8 {
    pub y: [u8; 256],
    pub cb: [u8; 64],
    pub cr: [u8; 64],
}

impl Default for Mb8 {
    fn default() -> Self {
        Mb8 {
            y: [0; 256],
            cb: [0; 64],
            cr: [0; 64],
        }
    }
}

/// Index in the 16x16 luma array of pixel (`r`, `c`) of luma block `k`
/// (0..=3), frame or field (`interlaced`) DCT.
pub fn luma_index(k: usize, r: usize, c: usize, interlaced: bool) -> usize {
    let y = if interlaced {
        (k >> 1) + 2 * r
    } else {
        (k >> 1) * 8 + r
    };
    y * 16 + (k & 1) * 8 + c
}

/// Decodes the 6 blocks of an intra macroblock (4 Y, Cb, Cr).
pub fn intra_mb(
    b: &mut BitIn,
    feed: &mut dyn Feed,
    p: &Params,
    w: &[u8; 64],
    qs: i32,
    dc: &mut [i32; 3],
    interlaced: bool,
) -> Option<Mb8> {
    let mut mb = Mb8::default();
    let clip = |v: i16| v.clamp(0, 255) as u8;
    for k in 0..6usize {
        let cc = k.saturating_sub(3);
        let f = intra_block(b, feed, p, w, qs, &mut dc[cc], k >= 4)?;
        let s = idct(&f);
        for r in 0..8 {
            for c in 0..8 {
                let v = clip(s[r * 8 + c]);
                match k {
                    0..4 => mb.y[luma_index(k, r, c, interlaced)] = v,
                    4 => mb.cb[r * 8 + c] = v,
                    _ => mb.cr[r * 8 + c] = v,
                }
            }
        }
    }
    Some(mb)
}

/// Decodes the coded blocks of a non-intra macroblock (`cbp` bit 5 = Y0 ..
/// bit 0 = Cr) into 16-bit residuals: Y 256, Cb 64, Cr 64.
pub fn non_intra_mb(
    b: &mut BitIn,
    feed: &mut dyn Feed,
    p: &Params,
    w: &[u8; 64],
    qs: i32,
    cbp: u32,
    interlaced: bool,
) -> Option<[i16; 384]> {
    let mut out = [0i16; 384];
    for k in 0..6usize {
        if cbp & (0x20 >> k) == 0 {
            continue;
        }
        let s = idct(&non_intra_block(b, feed, p, w, qs)?);
        for r in 0..8 {
            for c in 0..8 {
                let at = match k {
                    0..4 => luma_index(k, r, c, interlaced),
                    4 => 256 + r * 8 + c,
                    _ => 320 + r * 8 + c,
                };
                out[at] = s[r * 8 + c];
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_only_idct_is_rounded_dc_over_8() {
        for dc in [-2048, -1000, -12, -4, 0, 3, 4, 8, 100, 1020, 2047] {
            let mut f = [0; 64];
            f[0] = dc;
            let want = ((dc + 4) as f64 / 8.0).floor() as i16;
            assert!(idct(&f).iter().all(|&v| v == want), "dc {dc}");
        }
    }

    #[test]
    fn scans_are_permutations() {
        for s in [SCAN_ZIGZAG, SCAN_ALT] {
            let mut seen = [false; 64];
            for &j in &s {
                seen[j as usize] = true;
            }
            assert!(seen.iter().all(|&x| x));
        }
    }

    #[test]
    fn mismatch_control_makes_the_sum_odd() {
        let mut f = [0; 64];
        f[0] = 8;
        mismatch(&mut f);
        assert_eq!(f[63], 1);
        f[63] = 3;
        f[0] = 9;
        mismatch(&mut f);
        assert_eq!(f[63], 2);
    }
}
