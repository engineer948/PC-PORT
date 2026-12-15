// SPDX-License-Identifier: GPL-3.0-or-later
//! Grouping packed records into dispatches (D86).
//!
//! A chunk's records run in **batches**: one `vkCmdDispatch` per batch and a
//! memory barrier between batches; inside a batch the records run in
//! parallel. Draws that work in pixel space (points, sprites, triangles) are
//! **binned**: one work group per 8×8 screen tile walks the batch's draws
//! that cover the tile in GS order, each invocation on its own pixel, so
//! overlapping draws keep their order for blending, depth and alpha tests
//! without a barrier. A record joins the current batch only when nothing it
//! touches can race with what the batch touches (any [`Access`] pair with a
//! write, see [`conflict`]) and it does not read a CLUT snapshot the batch
//! writes; otherwise a new batch starts.
//!
//! Accesses are pixel rectangles on a surface (format, base, buffer width).
//! Two accesses on the same surface whose rectangles stay inside the
//! surface's page row width ("clean": distinct pixels have distinct fields)
//! overlap only if the rectangles do; anything else is compared by the
//! conservative word interval of the pages the rectangle can touch.

use crate::hwpack::{self, Packed};
use crate::hwpack::{
    F_CLUTLOAD, F_COPY, F_IMAGE, F_PATCH, F_TEX, F_ZTE, F_ZWRITE, KIND_LINE, W_CLUT, W_FBASE,
    W_FBW, W_FLAGS, W_FPSM, W_ORIGIN, W_SC, W_TBASE, W_TBW, W_TH, W_TPSM, W_TW, W_VERT, W_WRAP,
    W_ZBASE, W_ZPSM,
};

const VRAM_WORDS: u64 = 1 << 20;
/// Most records in one batch (bounds the tile lists the shader walks).
const MAX_BATCH: usize = 4096;

/// A pixel layout: format, base (words), buffer width (64-pixel units).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surf {
    pub psm: u32,
    pub base: u32,
    pub bw: u32,
}

/// Inclusive pixel rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Rect {
    fn intersects(&self, o: &Rect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
    fn union(&self, o: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
}

/// What a record reads or writes in VRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub surf: Surf,
    pub rect: Rect,
    pub write: bool,
    /// A binned draw's frame or Z access: pixel (x, y) is always handled by
    /// the same invocation, in GS order.
    pub ordered: bool,
}

/// Page size (pixels) and pages per row of a surface; `None` for formats
/// without a layout.
fn pages(s: &Surf) -> Option<(u32, u32, u32)> {
    let bw = s.bw.max(1);
    let psm = s.psm as u8;
    let half = (bw / 2).max(1);
    match pc_port_gpu_ps2::mem::bpp(psm)? {
        8 if psm == pc_port_gpu_ps2::mem::PSMT8 => Some((128, 64, half)),
        4 if psm == pc_port_gpu_ps2::mem::PSMT4 => Some((128, 128, half)),
        16 => Some((64, 64, bw)),
        _ => Some((64, 32, bw)),
    }
}

/// Word interval [lo, hi) (hi may pass the end of VRAM: it wraps) of the
/// pages `a` can touch; the whole VRAM when unknown or too large.
pub fn interval(a: &Access) -> (u64, u64) {
    let Some((pw, ph, ppr)) = pages(&a.surf) else {
        return (0, VRAM_WORDS);
    };
    let page = |x: u32, y: u32| (y / ph) as u64 * ppr as u64 + (x / pw) as u64;
    let (p0, p1) = (page(a.rect.x0, a.rect.y0), page(a.rect.x1, a.rect.y1));
    let lo = a.surf.base as u64 % VRAM_WORDS + p0 * 2048;
    let hi = a.surf.base as u64 % VRAM_WORDS + (p1 + 1) * 2048;
    if hi - lo >= VRAM_WORDS {
        return (0, VRAM_WORDS);
    }
    (lo % VRAM_WORDS, lo % VRAM_WORDS + (hi - lo))
}

/// Distinct pixels of the rectangle have distinct (word, bits): no column
/// reaches into the next page row and the pages do not wrap onto each other.
fn clean(a: &Access) -> bool {
    let Some((pw, _, ppr)) = pages(&a.surf) else {
        return false;
    };
    let (lo, hi) = interval(a);
    a.rect.x1 < pw * ppr && a.rect.y1 < 2048 && hi - lo < VRAM_WORDS
}

fn intervals_meet((a0, a1): (u64, u64), (b0, b1): (u64, u64)) -> bool {
    [0, VRAM_WORDS, 2 * VRAM_WORDS]
        .iter()
        .any(|&k| a0 + VRAM_WORDS < b1 + k && b0 + k < a1 + VRAM_WORDS)
}

/// Whether `a` and `b` may touch a common VRAM word (field).
pub fn overlap(a: &Access, b: &Access) -> bool {
    if a.surf == b.surf && clean(a) && clean(b) {
        return a.rect.intersects(&b.rect);
    }
    intervals_meet(interval(a), interval(b))
}

/// Whether `a` and `b` cannot run in the same batch.
pub fn conflict(a: &Access, b: &Access) -> bool {
    if !a.write && !b.write {
        return false;
    }
    if a.ordered && b.ordered && a.surf == b.surf && clean(a) && clean(b) {
        return false;
    }
    overlap(a, b)
}

/// Everything batching needs to know about one record.
#[derive(Debug, Clone, Default)]
pub struct Foot {
    pub acc: Vec<Access>,
    /// Must run in a batch of its own (VRAM patches).
    pub alone: bool,
    /// Binned (pixel-space) draw: covers `pixel_rect`.
    pub binned: bool,
    pub pixel_rect: Option<Rect>,
    pub clut_read: Option<u32>,
    pub clut_write: Option<u32>,
}

fn rect(x0: u32, y0: u32, x1: u32, y1: u32) -> Rect {
    Rect { x0, y0, x1, y1 }
}

/// Texel coordinate range [0, max] a wrap mode can produce.
fn tex_max(mode: u32, size: u32, lo: u32, hi: u32) -> u32 {
    match mode {
        0 | 1 => size.max(1) - 1,
        2 => hi,
        _ => lo | hi,
    }
    .min(2047)
}

/// The VRAM footprint of a packed record.
pub fn footprint(p: &Packed) -> Foot {
    let w = &p.words;
    let flags = w[W_FLAGS];
    let mut f = Foot::default();
    if flags & F_PATCH != 0 {
        f.alone = true;
        return f;
    }
    if flags & F_IMAGE != 0 {
        let (n, rw, first) = (w[2], w[8].max(1), w[9]);
        let (r0, r1) = (first / rw, (first + n.max(1) - 1) / rw);
        let (x0, x1) = if r0 == r1 {
            (w[6] + first % rw, w[6] + (first + n.max(1) - 1) % rw)
        } else {
            (w[6], w[6] + rw - 1)
        };
        f.acc.push(Access {
            surf: Surf {
                psm: w[3],
                base: w[4],
                bw: w[5],
            },
            rect: rect(x0, w[7] + r0, x1, w[7] + r1),
            write: true,
            ordered: false,
        });
        return f;
    }
    if flags & F_CLUTLOAD != 0 {
        let cpsm = w[3];
        if pages(&Surf {
            psm: cpsm,
            base: 0,
            bw: 1,
        })
        .is_some()
        {
            let (x1, y1) = if w[5] != 0 { (7, 1) } else { (15, 15) };
            f.acc.push(Access {
                surf: Surf {
                    psm: cpsm,
                    base: w[4],
                    bw: 1,
                },
                rect: rect(0, 0, x1, y1),
                write: false,
                ordered: false,
            });
        }
        f.clut_read = Some(w[1] / 512);
        f.clut_write = Some(w[2] / 512);
        return f;
    }
    if flags & F_COPY != 0 {
        let (cw, ch) = (p.width.max(1), p.height.max(1));
        f.acc.push(Access {
            surf: Surf {
                psm: w[1],
                base: w[2],
                bw: w[3],
            },
            rect: rect(w[4], w[5], w[4] + cw - 1, w[5] + ch - 1),
            write: false,
            ordered: false,
        });
        f.acc.push(Access {
            surf: Surf {
                psm: w[6],
                base: w[7],
                bw: w[8],
            },
            rect: rect(w[9], w[10], w[9] + cw - 1, w[10] + ch - 1),
            write: true,
            ordered: false,
        });
        return f;
    }
    // A draw.
    let line = flags & 3 == KIND_LINE;
    let r = if line {
        let px = |k: usize| {
            let v = |i: usize| ((w[W_VERT + 8 * k + i] as i32 + 8) >> 4).clamp(0, 2047) as u32;
            (v(0), v(1))
        };
        let ((ax, ay), (bx, by)) = (px(0), px(1));
        let sc = |i: usize| w[W_SC + i].min(2047);
        rect(
            ax.min(bx).max(sc(0)),
            ay.min(by).max(sc(2)),
            ax.max(bx).min(sc(1)),
            ay.max(by).min(sc(3)),
        )
    } else {
        rect(
            w[W_ORIGIN],
            w[W_ORIGIN + 1],
            w[W_ORIGIN] + p.width.max(1) - 1,
            w[W_ORIGIN + 1] + p.height.max(1) - 1,
        )
    };
    if r.x1 < r.x0 || r.y1 < r.y0 {
        // Scissored away entirely: nothing is written (still dispatched).
        return f;
    }
    let ordered = !line;
    f.binned = ordered;
    f.pixel_rect = Some(r);
    f.acc.push(Access {
        surf: Surf {
            psm: w[W_FPSM],
            base: w[W_FBASE],
            bw: w[W_FBW],
        },
        rect: r,
        write: true,
        ordered,
    });
    if flags & F_ZTE != 0 {
        f.acc.push(Access {
            surf: Surf {
                psm: w[W_ZPSM],
                base: w[W_ZBASE],
                bw: w[W_FBW],
            },
            rect: r,
            write: flags & F_ZWRITE != 0,
            ordered,
        });
    }
    if flags & F_TEX != 0 {
        let um = tex_max(w[W_WRAP], w[W_TW], w[W_WRAP + 2], w[W_WRAP + 3]);
        let vm = tex_max(w[W_WRAP + 1], w[W_TH], w[W_WRAP + 4], w[W_WRAP + 5]);
        f.acc.push(Access {
            surf: Surf {
                psm: w[W_TPSM],
                base: w[W_TBASE],
                bw: w[W_TBW],
            },
            rect: rect(0, 0, um, vm),
            write: false,
            ordered: false,
        });
        if hwpack::uses_clut(w) {
            f.clut_read = Some(w[W_CLUT]);
        }
    }
    f
}

/// The accesses of the batch being built, merged per (surface, kind).
#[derive(Debug, Default)]
pub struct Batch {
    acc: Vec<Access>,
    clut_writes: Vec<u32>,
    alone: bool,
    pub records: usize,
}

impl Batch {
    /// Whether a record with footprint `f` may join (always, when empty).
    pub fn fits(&self, f: &Foot) -> bool {
        if self.records == 0 {
            return true;
        }
        if self.alone || f.alone || self.records >= MAX_BATCH {
            return false;
        }
        if f.clut_read.is_some_and(|s| self.clut_writes.contains(&s)) {
            return false;
        }
        !f.acc
            .iter()
            .any(|a| self.acc.iter().any(|b| conflict(a, b)))
    }

    pub fn add(&mut self, f: &Foot) {
        self.records += 1;
        self.alone |= f.alone;
        if let Some(s) = f.clut_write {
            self.clut_writes.push(s);
        }
        for a in &f.acc {
            let same =
                |b: &&mut Access| b.surf == a.surf && b.write == a.write && b.ordered == a.ordered;
            match self.acc.iter_mut().find(|b| same(b)) {
                Some(b) => b.rect = b.rect.union(&a.rect),
                None => self.acc.push(*a),
            }
        }
    }
}

/// 2048-word VRAM pages written by a segment (D86): only those are copied
/// back to the host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pages([u64; 8]);

impl Pages {
    pub fn union(&mut self, o: &Pages) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a |= b;
        }
    }

    pub fn all(&mut self) {
        self.0 = [u64::MAX; 8];
    }

    /// Marks every page a record with footprint `f` may write.
    pub fn mark(&mut self, f: &Foot) {
        if f.alone {
            self.all();
            return;
        }
        for a in f.acc.iter().filter(|a| a.write) {
            let (lo, hi) = interval(a);
            for p in lo / 2048..hi.div_ceil(2048) {
                let p = (p % 512) as usize;
                self.0[p / 64] |= 1 << (p % 64);
            }
        }
    }

    /// Word ranges of the marked pages, merged, in address order.
    pub fn ranges(&self) -> Vec<std::ops::Range<usize>> {
        let mut out: Vec<std::ops::Range<usize>> = Vec::new();
        for p in (0..512).filter(|&p| self.0[p / 64] >> (p % 64) & 1 != 0) {
            match out.last_mut() {
                Some(r) if r.end == p * 2048 => r.end += 2048,
                _ => out.push(p * 2048..(p + 1) * 2048),
            }
        }
        out
    }
}

/// Whether a local→local copy may run on the GPU with all pixels in
/// parallel (`hwpack::copy_record`): no coordinate wraps, the destination
/// pixels are distinct and no source word is a destination word.
pub fn gpu_copy_ok(p: &Packed) -> bool {
    let w = &p.words;
    if p.width == 0 || p.height == 0 {
        return true;
    }
    if w[4] + p.width > 2048
        || w[5] + p.height > 2048
        || w[9] + p.width > 2048
        || w[10] + p.height > 2048
    {
        return false;
    }
    let f = footprint(p);
    let (src, dst) = (&f.acc[0], &f.acc[1]);
    clean(dst) && !overlap(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acc(psm: u32, base: u32, bw: u32, r: Rect, write: bool, ordered: bool) -> Access {
        Access {
            surf: Surf { psm, base, bw },
            rect: r,
            write,
            ordered,
        }
    }

    #[test]
    fn same_surface_uses_rectangles() {
        let a = acc(0, 0, 10, rect(0, 0, 7, 7), true, false);
        let b = acc(0, 0, 10, rect(8, 0, 15, 7), true, false);
        assert!(!overlap(&a, &b));
        let c = acc(0, 0, 10, rect(7, 7, 9, 9), true, false);
        assert!(overlap(&a, &c));
        // Ordered draws on one surface never conflict; unordered ones do.
        let (ao, co) = (Access { ordered: true, ..a }, Access { ordered: true, ..c });
        assert!(!conflict(&ao, &co));
        assert!(conflict(&a, &c));
        // Reads never conflict with reads.
        let (ar, cr) = (Access { write: false, ..a }, Access { write: false, ..c });
        assert!(!conflict(&ar, &cr));
    }

    #[test]
    fn other_surfaces_use_page_intervals() {
        // Frame at 0 (640 wide = 10 pages per row), Z at page 0x100.
        let f = acc(0, 0, 10, rect(0, 0, 639, 447), true, true);
        let z = acc(0x31, 0x100 * 2048, 10, rect(0, 0, 639, 447), true, true);
        assert!(!overlap(&f, &z));
        // A texture right after the frame's last page does not meet it ...
        let t = acc(0, 140 * 2048, 4, rect(0, 0, 255, 255), false, false);
        assert!(!overlap(&f, &t));
        // ... one page earlier does.
        let t2 = acc(0, 139 * 2048, 4, rect(0, 0, 0, 0), false, false);
        assert!(overlap(&f, &t2));
        assert!(conflict(&f, &t2));
        // Wrapping at the end of VRAM.
        let hi = acc(0, (1 << 20) - 2048, 1, rect(0, 0, 63, 63), true, false);
        let lo = acc(0, 0, 1, rect(0, 0, 0, 0), false, false);
        assert!(overlap(&hi, &lo));
    }

    #[test]
    fn written_pages_become_merged_ranges() {
        let mut p = Pages::default();
        let f = Foot {
            acc: vec![
                acc(0, 0, 10, rect(0, 0, 639, 63), true, true), // pages 0..20
                acc(0, 40 * 2048, 4, rect(0, 0, 0, 0), false, false), // a read
                acc(0, 511 * 2048, 1, rect(0, 0, 127, 0), true, false), // pages 511, 0 (wrap)
            ],
            ..Foot::default()
        };
        p.mark(&f);
        assert_eq!(p.ranges(), vec![0..20 * 2048, 511 * 2048..512 * 2048]);
        p.all();
        assert_eq!(p.ranges(), vec![0..1 << 20]);
    }

    #[test]
    fn columns_past_the_buffer_width_are_not_clean() {
        // x = 700 on a 640-wide PSMCT32 buffer aliases the next page row.
        let a = acc(0, 0, 10, rect(700, 0, 700, 0), true, true);
        let b = acc(0, 0, 10, rect(0, 32, 0, 32), true, true);
        assert!(!clean(&a));
        assert!(conflict(&a, &b));
    }
}
