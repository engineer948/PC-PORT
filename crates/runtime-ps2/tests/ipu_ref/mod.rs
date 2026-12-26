// SPDX-License-Identifier: GPL-3.0-or-later
//! Test-side MPEG-2 tools for the IPU tests (D125): a bit writer, an encoder
//! for intra / non-intra macroblocks, and a straightforward oracle decoder
//! written from ISO/IEC 13818-2 (code-string table matching, the 7.4 inverse
//! quantisation formulas, a floating-point IDCT, the IPU's documented CSC
//! constants). Nothing here uses the decoder in `src/ipu`.
#![allow(dead_code)]

pub mod tables;

use tables::*;

/// Zigzag scan order as the standard prints it (figure 7-2): the scan index
/// of each coefficient (row v, column u).
const ZIGZAG_MATRIX: [[u8; 8]; 8] = [
    [0, 1, 5, 6, 14, 15, 27, 28],
    [2, 4, 7, 13, 16, 26, 29, 42],
    [3, 8, 12, 17, 25, 30, 41, 43],
    [9, 11, 18, 24, 31, 40, 44, 53],
    [10, 19, 23, 32, 39, 45, 52, 54],
    [20, 22, 33, 38, 46, 51, 55, 60],
    [21, 34, 37, 47, 50, 56, 59, 61],
    [35, 36, 48, 49, 57, 58, 62, 63],
];
/// Alternate scan (figure 7-3).
const ALT_MATRIX: [[u8; 8]; 8] = [
    [0, 4, 6, 20, 22, 36, 38, 52],
    [1, 5, 7, 21, 23, 37, 39, 53],
    [2, 8, 19, 24, 34, 40, 50, 54],
    [3, 9, 18, 25, 35, 41, 51, 55],
    [10, 17, 26, 30, 42, 46, 56, 60],
    [11, 16, 27, 31, 43, 47, 57, 61],
    [12, 15, 28, 32, 44, 48, 58, 62],
    [13, 14, 29, 33, 45, 49, 59, 63],
];

/// Scan index -> natural index (v * 8 + u).
pub fn scan(alt: bool) -> [usize; 64] {
    let m = if alt { ALT_MATRIX } else { ZIGZAG_MATRIX };
    let mut s = [0; 64];
    for v in 0..8 {
        for u in 0..8 {
            s[m[v][u] as usize] = v * 8 + u;
        }
    }
    s
}

/// The default intra matrix of the standard (6.3.11), natural order.
pub const DEFAULT_INTRA: [u8; 64] = [
    8, 16, 19, 22, 26, 27, 29, 34, 16, 16, 22, 24, 27, 29, 34, 37, 19, 22, 26, 27, 29, 34, 34, 38,
    22, 22, 26, 27, 29, 34, 37, 40, 22, 26, 27, 29, 32, 35, 40, 48, 26, 27, 29, 32, 35, 40, 48, 58,
    26, 27, 29, 34, 38, 46, 56, 69, 27, 29, 35, 38, 46, 56, 69, 83,
];

// ---------------------------------------------------------------- bits

#[derive(Debug, Default, Clone)]
pub struct BitWriter {
    pub bits: Vec<bool>,
}

impl BitWriter {
    pub fn code(&mut self, s: &str) {
        self.bits.extend(s.bytes().map(|c| c == b'1'));
    }
    pub fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.bits.push(v >> i & 1 == 1);
        }
    }
    pub fn align(&mut self) {
        while self.bits.len() % 8 != 0 {
            self.bits.push(false);
        }
    }
    /// Bytes, the last one padded with zero bits.
    pub fn bytes(&self) -> Vec<u8> {
        self.bits
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0u8, |b, (i, &x)| b | (x as u8) << (7 - i))
            })
            .collect()
    }
    /// Appends a byte-aligned start code 00 00 01 `id`.
    pub fn start_code(&mut self, id: u8) {
        self.align();
        self.put(1, 24);
        self.put(id as u32, 8);
    }
}

/// Pads to whole qwords plus `extra` qwords of `fill`.
pub fn qword_pad(mut b: Vec<u8>, extra: usize, fill: u8) -> Vec<u8> {
    while b.len() % 16 != 0 {
        b.push(fill);
    }
    b.extend(std::iter::repeat_n(fill, 16 * extra));
    b
}

pub struct Reader<'a> {
    bytes: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], pos: usize) -> Self {
        Reader { bytes, pos }
    }
    pub fn bit(&mut self) -> u32 {
        let b = self.bytes.get(self.pos / 8).copied().unwrap_or(0);
        self.pos += 1;
        (b >> (7 - (self.pos - 1) % 8) & 1) as u32
    }
    pub fn get(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | self.bit())
    }
    pub fn peek(&self, n: u32) -> u32 {
        let mut r = Reader {
            bytes: self.bytes,
            pos: self.pos,
        };
        r.get(n)
    }
    /// Whether the next bits are the code string `s` (consumed if so).
    pub fn is(&mut self, s: &str) -> bool {
        let mut r = Reader {
            bytes: self.bytes,
            pos: self.pos,
        };
        if s.bytes().all(|c| r.bit() == (c == b'1') as u32) {
            self.pos = r.pos;
            true
        } else {
            false
        }
    }
    /// The entry of `table` whose code comes next (consumed).
    pub fn find<T: Copy>(&mut self, table: &[(&str, T)]) -> Option<T> {
        table.iter().find(|(c, _)| self.is(c)).map(|&(_, v)| v)
    }
}

// ------------------------------------------------------------ encoder

/// Picture parameters shared by encoder and oracle.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cfg {
    pub mpeg1: bool,
    pub ivf: bool,
    pub alt: bool,
    pub idp: u32,
    pub qst: bool,
}

/// Size category of a DC differential.
fn dc_size(d: i32) -> u32 {
    32 - d.unsigned_abs().leading_zeros()
}

/// Writes a DC differential (luma / chroma table).
pub fn put_dc(w: &mut BitWriter, d: i32, chroma: bool) {
    let s = dc_size(d);
    w.code(if chroma { DC_CHROMA } else { DC_LUMA }[s as usize]);
    if s > 0 {
        let v = if d > 0 { d } else { d + (1 << s) - 1 };
        w.put(v as u32, s);
    }
}

/// Writes one (run, level) pair from the table, or as an escape.
fn put_coef(w: &mut BitWriter, cfg: &Cfg, table: &[(&str, u8, u8)], run: u32, level: i32) {
    let mag = level.unsigned_abs();
    if let Some((c, ..)) = table
        .iter()
        .find(|&&(_, r, l)| r as u32 == run && l as u32 == mag)
    {
        w.code(c);
        w.put((level < 0) as u32, 1);
        return;
    }
    w.code("000001");
    w.put(run, 6);
    if cfg.mpeg1 {
        if (-127..=127).contains(&level) {
            w.put(level as u32 & 0xFF, 8);
        } else if level > 0 {
            w.put(0, 8);
            w.put(level as u32, 8);
        } else {
            w.put(0x80, 8);
            w.put((level + 256) as u32, 8);
        }
    } else {
        w.put(level as u32 & 0xFFF, 12);
    }
}

/// Writes the AC part (scan positions `from`..64) of quantised levels `qf`
/// (natural order) and the end of block.
fn put_ac(w: &mut BitWriter, cfg: &Cfg, qf: &[i32; 64], intra: bool) {
    let s = scan(cfg.alt);
    let one = intra && cfg.ivf && !cfg.mpeg1;
    let table: Vec<(&str, u8, u8)> = if one { b15() } else { B14.to_vec() };
    let mut run = 0;
    let mut first = !intra;
    for &j in &s[intra as usize..] {
        let l = qf[j];
        if l == 0 {
            run += 1;
            continue;
        }
        if first && run == 0 && l.abs() == 1 {
            w.code("1"); // first coefficient of a non-intra block
            w.put((l < 0) as u32, 1);
        } else {
            put_coef(w, cfg, &table, run, l);
        }
        first = false;
        run = 0;
    }
    w.code(if one { "0110" } else { "10" });
}

/// One macroblock of an IDEC slice. `blocks[k][0]` is the absolute DC
/// value (dc_dct_pred units), the rest quantised AC levels, natural order.
#[derive(Debug, Clone)]
pub struct Mb {
    pub qsc: Option<u32>,
    pub field_dct: bool,
    pub blocks: [[i32; 64]; 6],
    /// macroblock_address_increment written after this macroblock (0 =
    /// last macroblock of the slice).
    pub incr_after: u32,
}

impl Mb {
    pub fn dc(y: i32, cb: i32, cr: i32) -> Mb {
        let mut blocks = [[0; 64]; 6];
        for (k, b) in blocks.iter_mut().enumerate() {
            b[0] = [y, y, y, y, cb, cr][k];
        }
        Mb {
            qsc: None,
            field_dct: false,
            blocks,
            incr_after: 1,
        }
    }
}

/// Writes 6 intra blocks with DC prediction.
pub fn put_intra_blocks(
    w: &mut BitWriter,
    cfg: &Cfg,
    blocks: &[[i32; 64]; 6],
    pred: &mut [i32; 3],
) {
    for (k, b) in blocks.iter().enumerate() {
        let cc = k.saturating_sub(3);
        put_dc(w, b[0] - pred[cc], k >= 4);
        pred[cc] = b[0];
        put_ac(w, cfg, b, true);
    }
}

/// An IDEC slice: macroblock_type ('1' / '01' + quantiser_scale_code),
/// dct_type when `dtd`, blocks, address increments; then a start code
/// 00 00 01 `end_code` and `tail` bytes.
pub fn idec_slice(cfg: &Cfg, dtd: bool, mbs: &[Mb], end_code: u8, tail: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::default();
    let reset = [128 << cfg.idp; 3];
    let mut pred = reset;
    for (i, m) in mbs.iter().enumerate() {
        match m.qsc {
            Some(q) => {
                w.code("01");
                w.put(q, 5);
            }
            None => w.code("1"),
        }
        if dtd {
            w.put(m.field_dct as u32, 1);
        }
        put_intra_blocks(&mut w, cfg, &m.blocks, &mut pred);
        if i + 1 < mbs.len() {
            let mut inc = m.incr_after.max(1);
            if inc > 1 {
                pred = reset;
            }
            while inc > 33 {
                w.code(MBA_ESCAPE);
                inc -= 33;
            }
            w.code(MBA[inc as usize - 1]);
        }
    }
    w.start_code(end_code);
    let mut b = w.bytes();
    b.extend_from_slice(tail);
    b
}

/// A BDEC macroblock: intra (6 blocks, DC prediction from `pred`) or
/// non-intra (coded_block_pattern + coded blocks).
pub fn bdec_mb(cfg: &Cfg, intra: bool, blocks: &[[i32; 64]; 6], pred: &mut [i32; 3]) -> BitWriter {
    let mut w = BitWriter::default();
    if intra {
        put_intra_blocks(&mut w, cfg, blocks, pred);
    } else {
        let cbp = (0..6).fold(0, |p, k| {
            p | ((blocks[k].iter().any(|&x| x != 0) as u32) << (5 - k))
        });
        let code = CBP.iter().find(|&&(_, p)| p == cbp).unwrap().0;
        w.code(code);
        for b in blocks.iter().filter(|b| b.iter().any(|&x| x != 0)) {
            put_ac(&mut w, cfg, b, false);
        }
    }
    w
}

// ------------------------------------------------------------- oracle

/// cos((2x + 1) k pi / 16) for x, k in 0..8, with C(k) folded in.
fn basis() -> [[f64; 8]; 8] {
    let mut t = [[0.0; 8]; 8];
    for (x, row) in t.iter_mut().enumerate() {
        for (k, v) in row.iter_mut().enumerate() {
            let c = if k == 0 {
                std::f64::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            *v = c * ((2 * x + 1) as f64 * k as f64 * std::f64::consts::PI / 16.0).cos();
        }
    }
    t
}

/// Floating-point 8x8 IDCT (13818-2 A.1), unrounded.
pub fn float_idct_raw(f: &[i32; 64]) -> [f64; 64] {
    let t = basis();
    let mut o = [0f64; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut s = 0.0;
            for v in 0..8 {
                for u in 0..8 {
                    s += t[x][u] * t[y][v] * f[v * 8 + u] as f64;
                }
            }
            o[y * 8 + x] = s / 4.0;
        }
    }
    o
}

/// Floating-point IDCT rounded half up.
pub fn float_idct(f: &[i32; 64]) -> [i32; 64] {
    float_idct_raw(f).map(|v| (v + 0.5).floor() as i32)
}

/// Forward DCT in double precision (for the IEEE 1180 style test).
pub fn float_fdct(p: &[i32; 64]) -> [f64; 64] {
    let t = basis();
    let mut o = [0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut s = 0.0;
            for y in 0..8 {
                for x in 0..8 {
                    s += t[x][u] * t[y][v] * p[y * 8 + x] as f64;
                }
            }
            o[v * 8 + u] = s / 4.0;
        }
    }
    o
}

/// Oracle decoder state for a picture.
#[derive(Debug, Clone)]
pub struct Oracle {
    pub cfg: Cfg,
    pub iq: [u8; 64],
    pub niq: [u8; 64],
}

fn qscale(cfg: &Cfg, code: u32) -> i32 {
    const NL: [i32; 32] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40, 44, 48, 52, 56,
        64, 72, 80, 88, 96, 104, 112,
    ];
    if cfg.qst {
        NL[code as usize & 31]
    } else {
        2 * (code as i32 & 31)
    }
}

impl Oracle {
    pub fn new(cfg: Cfg) -> Oracle {
        Oracle {
            cfg,
            iq: [16; 64],
            niq: [16; 64],
        }
    }

    /// Reads one DCT code: Some((run, level)) or None at end of block.
    fn coef(&self, r: &mut Reader, intra: bool, first: bool) -> Option<(u32, i32)> {
        let one = intra && self.cfg.ivf && !self.cfg.mpeg1;
        if !first && r.is(if one { "0110" } else { "10" }) {
            return None;
        }
        if r.is("000001") {
            let run = r.get(6);
            let level = if self.cfg.mpeg1 {
                let v = r.get(8) as i32;
                match v {
                    0 => r.get(8) as i32,
                    128 => r.get(8) as i32 - 256,
                    v if v > 128 => v - 256,
                    v => v,
                }
            } else {
                let v = r.get(12) as i32;
                if v >= 2048 {
                    v - 4096
                } else {
                    v
                }
            };
            return Some((run, level));
        }
        if first && r.is("1") {
            return Some((0, if r.get(1) == 1 { -1 } else { 1 }));
        }
        let table: Vec<(&str, (u8, u8))> = if one { b15() } else { B14.to_vec() }
            .into_iter()
            .map(|(c, a, b)| (c, (a, b)))
            .collect();
        let (run, l) = r.find(&table).expect("valid DCT code");
        let l = l as i32;
        Some((run as u32, if r.get(1) == 1 { -l } else { l }))
    }

    fn finish_block(&self, f: &mut [i32; 64]) {
        for x in f.iter_mut() {
            *x = (*x).clamp(-2048, 2047);
        }
        if !self.cfg.mpeg1 && f.iter().sum::<i32>() % 2 == 0 {
            f[63] += if f[63] % 2 != 0 { -1 } else { 1 };
        }
    }

    fn oddify(&self, v: i32) -> i32 {
        if self.cfg.mpeg1 && v % 2 == 0 && v != 0 {
            v - v.signum()
        } else {
            v
        }
    }

    /// Intra block: coefficients F (natural order) after 7.4.
    pub fn intra_block(&self, r: &mut Reader, qs: i32, pred: &mut i32, chroma: bool) -> [i32; 64] {
        let table = if chroma { DC_CHROMA } else { DC_LUMA };
        let entries: Vec<(&str, u32)> = table
            .iter()
            .enumerate()
            .map(|(i, c)| (*c, i as u32))
            .collect();
        let size = r.find(&entries).expect("dc size");
        let diff = if size == 0 {
            0
        } else {
            let v = r.get(size) as i32;
            if v < 1 << (size - 1) {
                v - (1 << size) + 1
            } else {
                v
            }
        };
        *pred += diff;
        let mut f = [0i32; 64];
        f[0] = *pred * (8 >> self.cfg.idp);
        let s = scan(self.cfg.alt);
        let mut n = 0usize;
        while let Some((run, level)) = self.coef(r, true, false) {
            n += run as usize + 1;
            if n >= 64 {
                break;
            }
            let j = s[n];
            f[j] = self.oddify((2 * level * self.iq[j] as i32 * qs) / 32);
        }
        self.finish_block(&mut f);
        f
    }

    /// Non-intra block.
    pub fn non_intra_block(&self, r: &mut Reader, qs: i32) -> [i32; 64] {
        let mut f = [0i32; 64];
        let s = scan(self.cfg.alt);
        let mut n: i32 = -1;
        while let Some((run, level)) = self.coef(r, false, n < 0) {
            n += run as i32 + 1;
            if n >= 64 {
                break;
            }
            let j = s[n as usize];
            f[j] = self.oddify(((2 * level + level.signum()) * self.niq[j] as i32 * qs) / 32);
        }
        self.finish_block(&mut f);
        f
    }

    /// 6 intra blocks -> Y 16x16, Cb, Cr (clipped samples).
    pub fn intra_mb(
        &self,
        r: &mut Reader,
        qs: i32,
        pred: &mut [i32; 3],
        field: bool,
    ) -> [i32; 384] {
        let mut out = [0i32; 384];
        for k in 0..6usize {
            let f = self.intra_block(r, qs, &mut pred[k.saturating_sub(3)], k >= 4);
            let s = float_idct(&f);
            place(&mut out, k, &s.map(|v| v.clamp(0, 255)), field);
        }
        out
    }

    /// Coded blocks of a non-intra macroblock -> 16-bit residuals.
    pub fn non_intra_mb(&self, r: &mut Reader, qs: i32, field: bool) -> (u32, [i32; 384]) {
        let entries: Vec<(&str, u32)> = CBP.to_vec();
        let cbp = r.find(&entries).expect("cbp");
        let mut out = [0i32; 384];
        for k in 0..6 {
            if cbp & (0x20 >> k) != 0 {
                let f = self.non_intra_block(r, qs);
                place(&mut out, k, &float_idct(&f), field);
            }
        }
        (cbp, out)
    }
}

/// Stores block `k` of a macroblock (Y blocks 0..3 frame/field, Cb, Cr).
fn place(out: &mut [i32; 384], k: usize, s: &[i32; 64], field: bool) {
    for y in 0..8 {
        for x in 0..8 {
            let at = match k {
                0..=3 => {
                    let row = if field {
                        (k >> 1) + 2 * y
                    } else {
                        (k >> 1) * 8 + y
                    };
                    row * 16 + (k & 1) * 8 + x
                }
                4 => 256 + y * 8 + x,
                _ => 320 + y * 8 + x,
            };
            out[at] = s[y * 8 + x];
        }
    }
}

/// The IPU colour conversion (fixed point: Y gain 149/64, Cr->R 204/64,
/// Cr->G -104/64, Cb->G -50/64, Cb->B 258/64, then (x + 1) / 2 rounded down
/// and clamped), alpha 0x80 / thresholds / SGN as the IPU documents.
pub fn csc_px(y: i32, cb: i32, cr: i32, th0: i32, th1: i32, sgn: bool) -> [u8; 4] {
    let div64 = |v: i32| v.div_euclid(64);
    let l = div64(149 * (y - 16).max(0));
    let r = (l + div64(204 * (cr - 128)) + 1)
        .div_euclid(2)
        .clamp(0, 255);
    let g = (l + div64(-104 * (cr - 128)) + div64(-50 * (cb - 128)) + 1)
        .div_euclid(2)
        .clamp(0, 255);
    let b = (l + div64(258 * (cb - 128)) + 1)
        .div_euclid(2)
        .clamp(0, 255);
    let mut px = if r < th0 && g < th0 && b < th0 {
        [0, 0, 0, 0]
    } else if r < th1 && g < th1 && b < th1 {
        [r as u8, g as u8, b as u8, 0x40]
    } else {
        [r as u8, g as u8, b as u8, 0x80]
    };
    if sgn {
        for c in &mut px[..3] {
            *c ^= 0x80;
        }
    }
    px
}

/// RGB32 bytes of a decoded macroblock (`s` = Y, Cb, Cr samples).
pub fn mb_rgb32(s: &[i32; 384], th0: i32, th1: i32, sgn: bool) -> Vec<u8> {
    let mut o = Vec::with_capacity(1024);
    for y in 0..16 {
        for x in 0..16 {
            let c = (y / 2) * 8 + x / 2;
            o.extend(csc_px(s[y * 16 + x], s[256 + c], s[320 + c], th0, th1, sgn));
        }
    }
    o
}

/// RGB32 bytes -> RGB16 bytes (5:5:5:1, A = alpha 0x40), dithered.
pub fn rgb16(rgb32: &[u8], dte: bool) -> Vec<u8> {
    const D: [[i32; 4]; 4] = [
        [-4, 0, -3, 1],
        [2, -2, 3, -1],
        [-3, 1, -4, 0],
        [3, -1, 2, -2],
    ];
    let mut o = Vec::new();
    for (i, p) in rgb32.chunks(4).enumerate() {
        let d = if dte { D[(i / 16) % 4][i % 4] } else { 0 };
        let c = |v: u8| ((v as i32 + d).clamp(0, 255) / 8) as u16;
        let h = c(p[0]) | c(p[1]) << 5 | c(p[2]) << 10 | ((p[3] == 0x40) as u16) << 15;
        o.extend(h.to_le_bytes());
    }
    o
}

/// Result of an oracle IDEC run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idec {
    /// Output bytes of all macroblocks.
    pub out: Vec<u8>,
    pub scd: bool,
    pub ecd: bool,
    /// Bit position after the command (where IPU_TOP points).
    pub end: usize,
}

/// Options of an IDEC command.
#[derive(Debug, Clone, Copy, Default)]
pub struct IdecOpts {
    pub qsc: u32,
    pub dtd: bool,
    pub sgn: bool,
    pub dte: bool,
    pub rgb16: bool,
    pub th0: i32,
    pub th1: i32,
}

impl Oracle {
    /// Decodes an IDEC slice starting at bit `pos`.
    pub fn idec(&self, bytes: &[u8], pos: usize, o: &IdecOpts) -> Idec {
        let mut r = Reader::new(bytes, pos);
        let reset = [128 << self.cfg.idp; 3];
        let mut pred = reset;
        let mut qs = qscale(&self.cfg, o.qsc);
        let mut out = Vec::new();
        let (mut scd, mut ecd) = (false, false);
        loop {
            let Some(modes) = r.find(MB_I) else {
                ecd = true; // invalid macroblock_type: no start-code search
                return Idec {
                    out,
                    scd,
                    ecd,
                    end: r.pos,
                };
            };
            if modes & QUANT != 0 {
                qs = qscale(&self.cfg, r.get(5));
            }
            let field = o.dtd && r.get(1) == 1;
            let s = self.intra_mb(&mut r, qs, &mut pred, field);
            let rgb = mb_rgb32(&s, o.th0, o.th1, o.sgn);
            out.extend(if o.rgb16 { rgb16(&rgb, o.dte) } else { rgb });
            // address increment(s)
            let mut skipped = 0;
            let mut end = false;
            loop {
                if r.is(MBA_ESCAPE) {
                    skipped += 33;
                    continue;
                }
                if r.is("00000001111") {
                    continue; // stuffing
                }
                let inc: Vec<(&str, u32)> = MBA
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (*c, i as u32))
                    .collect();
                match r.find(&inc) {
                    Some(i) => {
                        skipped += i;
                        break;
                    }
                    None => {
                        end = true;
                        break;
                    }
                }
            }
            if end {
                break;
            }
            if skipped > 0 {
                pred = reset;
            }
        }
        if r.peek(8) == 0 {
            r.pos = r.pos.div_ceil(8) * 8;
            loop {
                match r.peek(24) {
                    0 => r.pos += 8,
                    1 => {
                        scd = true;
                        break;
                    }
                    _ => {
                        ecd = true;
                        break;
                    }
                }
            }
        }
        Idec {
            out,
            scd,
            ecd,
            end: r.pos,
        }
    }
}
