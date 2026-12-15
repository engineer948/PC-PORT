// SPDX-License-Identifier: GPL-3.0-or-later
//! The bulk host→local paths (`xfer::image_pixels` row walk,
//! `Gs::gif_qwords` / `Gs::image_qwords`) against the frozen per-pixel /
//! per-qword reference (`xfer::image_pixels_reference`, `Gs::gif_qword` with
//! `set_reference(true)`): identical VRAM, return values, GS state and op
//! record for every format, odd sizes, excess data, split packets, 24-bit
//! data straddling qwords and unknown formats.

use pc_port_gpu_ps2::{mem, reg, xfer, Gs, GsOp, MAX_RECORD};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize]
    }
}

/// The 13 known formats plus one unknown (0x05).
const PSMS: [u8; 14] = [
    0x00, 0x01, 0x02, 0x0A, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x30, 0x31, 0x32, 0x3A, 0x05,
];

fn q(lo: u64, hi: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&lo.to_le_bytes());
    b[8..].copy_from_slice(&hi.to_le_bytes());
    b
}

fn random_regs(r: &mut Rng) -> (u64, u64, u64) {
    let psm = r.pick(&PSMS) as u64;
    let blt = r.pick(&[0u64, 1, 37, 0x3FFF]) << 32 | r.below(12) << 48 | psm << 56;
    let pos = r.below(2048) << 32 | r.below(2048) << 48;
    let rr = r.pick(&[0u64, 1, 3, 17, 64, 4095]).max(r.below(70)) | r.below(70) << 32;
    (blt, pos, rr)
}

#[test]
fn image_pixels_equals_reference() {
    let mut r = Rng(0xD1CE);
    for case in 0..3000 {
        let (blt, pos, rr) = random_regs(&mut r);
        let mut a: Vec<u32> = (0..mem::VRAM_WORDS as u32)
            .map(|k| k.wrapping_mul(0x9E37_79B9))
            .collect();
        let mut b = a.clone();
        let px: Vec<u32> = (0..r.below(600)).map(|_| r.next() as u32).collect();
        let far = r.below(5000);
        let first = r.pick(&[0, 0, 1, far]);
        let x = xfer::image_pixels(&mut a, blt, pos, rr, first, &px);
        let y = xfer::image_pixels_reference(&mut b, blt, pos, rr, first, &px);
        assert_eq!(x, y, "case {case}");
        assert!(a == b, "case {case}: VRAM differs");
    }
}

/// A random packet stream of uploads (A+D set-up, IMAGE data split into
/// several packets) with random chunking of the qword stream.
fn stream(r: &mut Rng) -> Vec<[u8; 16]> {
    let mut s = Vec::new();
    for _ in 0..30 {
        let (blt, pos, rr) = random_regs(r);
        let dir = r.pick(&[0u64, 0, 0, 0, 1, 3]);
        s.push(q(4 | 1 << 60, 0xE));
        s.push(q(blt, reg::BITBLTBUF as u64));
        s.push(q(pos, reg::TRXPOS as u64));
        s.push(q(rr, reg::TRXREG as u64));
        s.push(q(dir, reg::TRXDIR as u64));
        for _ in 0..1 + r.below(3) {
            let n = r.below(90);
            s.push(q(n | 2 << 58, 0));
            for _ in 0..n {
                s.push(q(r.next(), r.next()));
            }
        }
        if r.below(4) == 0 {
            // A PACKED register write between packets of one transfer.
            s.push(q(1 | 1 << 60, 0xE));
            s.push(q(r.next(), reg::TEXA as u64));
        }
    }
    s
}

#[test]
fn gif_qwords_equal_per_qword_reference() {
    let mut r = Rng(0xFEED_F00D);
    for case in 0..40 {
        let s = stream(&mut r);
        let mut a = Gs::default();
        if case % 2 == 0 {
            a.record = Some(Vec::new());
        }
        let mut b = a.clone();
        b.set_reference(true);
        for x in &s {
            b.gif_qword(x);
        }
        let mut i = 0;
        while i < s.len() {
            let n = (1 + r.below(200) as usize).min(s.len() - i);
            a.gif_qwords(&s[i..i + n]);
            i += n;
        }
        assert!(a.vram == b.vram, "case {case}: VRAM differs");
        if a.record != b.record {
            let (ra, rb) = (a.record.as_ref().unwrap(), b.record.as_ref().unwrap());
            let sum = |o: &GsOp| match o {
                GsOp::Image {
                    blt,
                    pos,
                    rr,
                    first,
                    px,
                } => format!("{blt:x} {pos:x} {rr:x} {first} {}", px.len()),
                o => format!("{o:?}"),
            };
            let k = (0..ra.len().min(rb.len())).find(|&k| ra[k] != rb[k]);
            panic!(
                "case {case}: lens {} {} first diff {k:?}: {:?} vs {:?}",
                ra.len(),
                rb.len(),
                k.map(|k| sum(&ra[k])),
                k.map(|k| sum(&rb[k]))
            );
        }
        b.set_reference(false);
        assert!(a == b, "case {case}: GS state differs");
    }
}

/// At the record cap the bulk path falls back to per-qword pushes (each
/// dropped qword counts once in `hw_dropped`).
#[test]
fn image_qwords_at_full_record_match_reference() {
    let mut a = Gs::default();
    a.set_hw_replay(true).unwrap();
    a.record = Some(vec![GsOp::Clut { tex0: 0 }; MAX_RECORD]);
    let mut b = a.clone();
    b.set_reference(true);
    let mut s = vec![
        q(4 | 1 << 60, 0xE),
        q(0x10 << 32 | 1 << 48, reg::BITBLTBUF as u64),
        q(0, reg::TRXPOS as u64),
        q(8 | 8 << 32, reg::TRXREG as u64),
        q(0, reg::TRXDIR as u64),
        q(16 | 2 << 58, 0),
    ];
    s.extend((0..16u64).map(|k| q(k, !k)));
    for x in &s {
        b.gif_qword(x);
    }
    a.gif_qwords(&s);
    assert_eq!(a.hw_dropped, 16);
    b.set_reference(false);
    assert!(a == b);
}
