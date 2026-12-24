// SPDX-License-Identifier: GPL-3.0-or-later
//! A synthetic TyraCraft-like VSync driven through `Devices` like a real
//! game: VIF1 chain DMA (TTE) with STCYCL/UNPACK (V2-16, masked V4-8, V3-32,
//! V4-32), MSCAL of a VU1 microprogram that transforms vertices
//! (MULAx/MADDAy/MADDAz/MADDw, DIV/Q, ITOF/FTOI, integer loop counter, IBNE)
//! and XGKICKs a PACKED tri-strip, plus GIF PATH3 IMAGE uploads (256×256
//! PSMCT32, 64×64 PSMT8, 16×16 CLUTs) through ref chains. The GS runs in
//! record-only mode (D82, the Vulkan renderer's setting).
//!
//! `vsync_workload_bench` (ignored, run with `--release -- --ignored
//! --nocapture`) prints wall times per VSync with and without `--profile`.
//! `vsync_workload_fast_paths_equal_reference` runs the workload once on the
//! frozen reference paths (`Devices::reference_paths`) and once on the fast
//! paths and compares every device state word for word.

use pc_port_arch_mips::interp::Bus;
use pc_port_arch_vu::isa::{self, VuArith, VuSrc};
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_GIF, DMA_VIF1};
use std::time::{Duration, Instant};

const MEM: usize = 32 << 20;
const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;
const X: u8 = 8;
const Y: u8 = 4;
const Z: u8 = 2;
const XYZW: u8 = 15;

/// Vertices per microprogram batch and batches per VIF1 DMA kick.
const VERTS: u32 = 40;
const BATCHES_PER_KICK: usize = 8;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
fn up(op: VuArith, src: VuSrc, acc: bool, dest: u8, fd: u8, fs: u8, ft: u8) -> u32 {
    isa::encode_upper(&isa::arith(op, src, acc, dest, fd, fs, ft))
}
fn un(op: isa::UnOp, dest: u8, ft: u8, fs: u8) -> u32 {
    isa::encode_upper(&isa::Upper::Un { op, dest, ft, fs })
}
fn special2(dest: u8, t: u32, s: u32, c: u32) -> u32 {
    0x40 << 25 | (dest as u32) << 21 | t << 16 | s << 11 | (c >> 2) << 6 | 0x3C | (c & 3)
}
fn lq(dest: u8, ft: u32, is: u32, imm: u32) -> u32 {
    (dest as u32) << 21 | ft << 16 | is << 11 | (imm & 0x7FF)
}
fn sq(dest: u8, fs: u32, it: u32, imm: u32) -> u32 {
    0x01 << 25 | (dest as u32) << 21 | it << 16 | fs << 11 | (imm & 0x7FF)
}
fn ilw(dest: u8, it: u32, is: u32, imm: u32) -> u32 {
    0x04 << 25 | (dest as u32) << 21 | it << 16 | is << 11 | (imm & 0x7FF)
}
fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | (imm >> 11) << 21 | it << 16 | is << 11 | (imm & 0x7FF)
}
fn iaddi(it: u32, is: u32, imm: i32) -> u32 {
    0x40 << 25 | it << 16 | is << 11 | ((imm as u32) & 31) << 6 | 0x32
}
fn iand(id: u32, is: u32, it: u32) -> u32 {
    0x40 << 25 | it << 16 | is << 11 | id << 6 | 0x34
}
fn ibne(it: u32, is: u32, off: i32) -> u32 {
    0x29 << 25 | it << 16 | is << 11 | (off as u32 & 0x7FF)
}

/// Matrix rows live at this VU1 qword (outside both double buffers).
const MATRIX_AT: u32 = 0x3F0;

/// The transform microprogram as (lower, upper) pairs. Buffer at TOP:
/// qword 0 = GIF tag (NLOOP = vertex count), then per vertex ST (V2-16
/// ints), RGBA (V4-8, w from ROW), position (V3-32 floats); rewritten in
/// place to ST·Q (z = Q), RGBA, XYZ2 (12.4) and kicked.
fn program() -> Vec<(u32, u32)> {
    use isa::UnOp::{Ftoi, Itof};
    use VuArith::{Add, Madd, Mul};
    let mut p = vec![
        (special2(0, 2, 0, 0x68), NOP_U), // XTOP vi2
        (lq(XYZW, 4, 0, MATRIX_AT), NOP_U),
        (lq(XYZW, 5, 0, MATRIX_AT + 1), NOP_U),
        (lq(XYZW, 6, 0, MATRIX_AT + 2), NOP_U),
        (lq(XYZW, 7, 0, MATRIX_AT + 3), NOP_U),
        (ilw(X, 3, 2, 0), NOP_U),      // vi3 = NLOOP | EOP
        (iaddiu(5, 0, 0x7FFF), NOP_U), // vi5 = 0x7FFF
        (iand(3, 3, 5), NOP_U),        // vi3 = NLOOP
        (iaddiu(4, 2, 1), NOP_U),      // vi4 = first vertex
    ];
    let loop_at = p.len() as i32;
    p.extend([
        (lq(X | Y | Z, 1, 4, 2), NOP_U),
        (
            lq(X | Y, 2, 4, 0),
            up(Mul, VuSrc::Bc(0), true, XYZW, 0, 4, 1),
        ),
        (NOP_L, up(Madd, VuSrc::Bc(1), true, XYZW, 0, 5, 1)),
        (NOP_L, up(Madd, VuSrc::Bc(2), true, XYZW, 0, 6, 1)),
        (NOP_L, up(Madd, VuSrc::Bc(3), false, XYZW, 3, 7, 0)),
        (
            0x40 << 25 | 3 << 23 | 3 << 21 | 3 << 16 | (0x38 >> 2) << 6 | 0x3C, // DIV Q, vf0w, vf3w
            un(Itof(1), X | Y, 2, 2),
        ),
        (
            special2(0, 0, 0, 0x3B),
            up(Mul, VuSrc::Q, false, X | Y | Z, 3, 3, 0),
        ), // WAITQ
        (NOP_L, up(Mul, VuSrc::Q, false, X | Y, 2, 2, 0)),
        (NOP_L, un(Ftoi(1), X | Y | Z, 3, 3)),
        (sq(X | Y | Z, 3, 4, 2), up(Add, VuSrc::Q, false, Z, 2, 0, 0)),
        (sq(X | Y | Z, 2, 4, 0), NOP_U),
        (iaddi(3, 3, -1), NOP_U),
        (iaddiu(4, 4, 3), NOP_U),
    ]);
    let here = p.len() as i32;
    p.push((ibne(3, 0, loop_at - (here + 1)), NOP_U));
    p.push((NOP_L, NOP_U)); // delay slot
    p.push((special2(0, 0, 2, 0x6C), NOP_U | BIT_E)); // XGKICK vi2
    p.push((NOP_L, NOP_U));
    p
}

/// Deterministic xorshift.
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
}

fn f(x: f32) -> u32 {
    x.to_bits()
}

/// One batch of VIF codes + data (whole qwords).
fn batch(r: &mut Rng) -> Vec<u32> {
    let flg = 0x8000;
    let mut w = vec![code(0x01, 0, 1 << 8 | 3)]; // STCYCL CL 3 WL 1
                                                 // ST: V2-16 signed at +1, +4, ...
    w.push(code(0x65, VERTS, flg | 1));
    for _ in 0..VERTS {
        w.push((r.below(4096) as u32) << 16 | r.below(4096) as u32);
    }
    // RGBA: V4-8 unsigned, masked (w from ROW) at +2, +5, ...
    w.extend([code(0x20, 0, 0), 1 << 6]); // STMASK: w ← ROW
    w.push(code(0x7E, VERTS, flg | 0x4000 | 2));
    for _ in 0..VERTS {
        w.push(r.next() as u32);
    }
    // Position: V3-32 floats at +3, +6, ...
    w.push(code(0x68, VERTS, flg | 3));
    for _ in 0..VERTS {
        w.extend([
            f(r.below(400) as f32 - 200.0 + 0.25),
            f(r.below(300) as f32 - 150.0 + 0.5),
            f(r.below(100) as f32 + 0.125),
        ]);
    }
    // GIF tag template: V4-32 at +0 with CL = WL = 1.
    w.push(code(0x01, 0, 1 << 8 | 1));
    w.push(code(0x6C, 1, flg));
    let tag: u64 = VERTS as u64 | 1 << 15 | 1 << 46 | (4 | 1 << 3 | 1 << 4) << 47 | 3 << 60;
    let regs: u64 = 0x512; // ST, RGBAQ, XYZ2
    w.extend([tag as u32, (tag >> 32) as u32, regs as u32, 0]);
    w.push(code(0x14, 0, 0)); // MSCAL 0
    while !w.len().is_multiple_of(4) {
        w.push(0);
    }
    w
}

/// The per-frame setup words: MPG, matrix, ROW, BASE/OFFSET.
fn setup_words() -> Vec<u32> {
    let mut w = vec![code(0x03, 0, 0), code(0x02, 0, 0x100)]; // BASE 0, OFFSET 0x100
    w.extend([code(0x30, 0, 0), 0, 0, 0, 0x80]); // STROW (alpha 0x80)
    w.push(code(0x01, 0, 1 << 8 | 1));
    w.push(code(0x6C, 4, MATRIX_AT));
    let m = [
        [1.0f32, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.01],
        [2048.0, 2048.0, 0.0, 1.0],
    ];
    for row in m {
        w.extend(row.map(f));
    }
    while w.len() % 2 == 0 {
        w.push(0);
    }
    let prog = program();
    w.push(code(0x4A, prog.len() as u32, 0));
    for (l, u) in prog {
        w.extend([l, u]);
    }
    while !w.len().is_multiple_of(4) {
        w.push(0);
    }
    w
}

fn put_words(mem: &mut [u8], at: usize, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        mem[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
}

fn put_q(mem: &mut [u8], at: usize, lo: u64, hi: u64) {
    mem[at..at + 8].copy_from_slice(&lo.to_le_bytes());
    mem[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
}

/// A DMA chain tag (+ two VIFcodes in its upper half for TTE).
fn tag(qwc: u32, id: u64, addr: u32, vif: [u32; 2]) -> (u64, u64) {
    (
        qwc as u64 | id << 28 | (addr as u64) << 32,
        vif[0] as u64 | (vif[1] as u64) << 32,
    )
}

/// A texture upload: BITBLTBUF/TRXPOS/TRXREG/TRXDIR + IMAGE of `bytes`.
struct Upload {
    dbp: u64,
    dbw: u64,
    psm: u64,
    w: u64,
    h: u64,
    data_at: u32,
    qwords: u32,
}

/// The whole frame laid out in guest memory: chain addresses to kick.
struct Frame {
    vif_chains: Vec<u32>,
    gif_chains: Vec<u32>,
}

/// Builds `frames` distinct frames into `mem` (data generated once).
fn build(mem: &mut [u8], frames: usize, batches: usize, seed: u64) -> Vec<Frame> {
    let mut r = Rng(seed);
    let mut at = 0x10_0000usize;
    let mut alloc = |n: usize| {
        let a = at;
        at += n.div_ceil(16) * 16;
        assert!(at < MEM);
        a
    };
    // Textures shared by all frames (uploaded every frame like a streamer).
    let mut uploads = Vec::new();
    let mut tex = |dbp, dbw, psm, w: u64, h: u64, bpp: u64, r: &mut Rng| {
        let bytes = (w * h * bpp / 8) as usize;
        let a = alloc(bytes);
        for i in (0..bytes).step_by(8) {
            mem[a + i..a + i + 8].copy_from_slice(&r.next().to_le_bytes());
        }
        uploads.push(Upload {
            dbp,
            dbw,
            psm,
            w,
            h,
            data_at: a as u32,
            qwords: (bytes / 16) as u32,
        });
    };
    for k in 0..7 {
        tex(0x1000 + k * 0x400, 4, 0x00, 256, 256, 32, &mut r);
    }
    for k in 0..64 {
        tex(0x2C00 + k * 0x20, 2, 0x13, 64, 64, 8, &mut r);
    }
    for k in 0..64 {
        tex(0x3400 + k * 4, 1, 0x00, 16, 16, 32, &mut r);
    }
    let setup = setup_words();
    let mut out = Vec::new();
    for _ in 0..frames {
        // VIF1: first kick = setup, then kicks of BATCHES_PER_KICK batches.
        let mut vif_chains = Vec::new();
        let mut pending: Vec<Vec<u32>> = vec![setup.clone()];
        let mut left = batches;
        loop {
            let n = left.min(BATCHES_PER_KICK);
            for _ in 0..n {
                pending.push(batch(&mut r));
            }
            left -= n;
            // Chain: cnt tags carrying each block, NOP VIFcodes in the tag
            // (TTE), last tag `end` with no data.
            let size: usize = pending.iter().map(|b| 16 + b.len() * 4).sum::<usize>() + 16;
            let base = alloc(size);
            let mut p = base;
            for b in pending.drain(..) {
                let (lo, hi) = tag((b.len() / 4) as u32, 1, 0, [0, 0]);
                put_q(mem, p, lo, hi);
                put_words(mem, p + 16, &b);
                p += 16 + b.len() * 4;
            }
            let (lo, hi) = tag(0, 7, 0, [0, 0]);
            put_q(mem, p, lo, hi);
            vif_chains.push(base as u32);
            if left == 0 {
                break;
            }
        }
        // GIF: per upload a chain cnt(header) → ref(data) → end.
        let mut gif_chains = Vec::new();
        for u in &uploads {
            let base = alloc(16 * 10);
            let (lo, hi) = tag(6, 1, 0, [0, 0]);
            put_q(mem, base, lo, hi);
            put_q(mem, base + 16, 4 | 1 << 60, 0xE); // A+D × 4
            put_q(
                mem,
                base + 32,
                u.dbp << 32 | u.dbw << 48 | u.psm << 56,
                0x50,
            );
            put_q(mem, base + 48, 0, 0x51); // TRXPOS
            put_q(mem, base + 64, u.w | u.h << 32, 0x52);
            put_q(mem, base + 80, 0, 0x53); // TRXDIR host→local
            put_q(mem, base + 96, u.qwords as u64 | 1 << 15 | 2 << 58, 0); // IMAGE
            let (lo, hi) = tag(u.qwords, 3, u.data_at, [0, 0]);
            put_q(mem, base + 112, lo, hi);
            let (lo, hi) = tag(0, 7, 0, [0, 0]);
            put_q(mem, base + 128, lo, hi);
            gif_chains.push(base as u32);
        }
        out.push(Frame {
            vif_chains,
            gif_chains,
        });
    }
    out
}

/// Kicks one chain DMA on `ch` (CHCR: STR | chain | DIR | TTE for VIF1).
fn kick(d: &mut Devices, mem: &mut [u8], ch: usize, tadr: u32) {
    let b = DMA_CHANNELS[ch];
    d.write(mem, b + 0x20, 4, 0);
    d.write(mem, b + 0x30, 4, tadr as u64);
    let tte = if ch == DMA_VIF1 { 1 << 6 } else { 0 };
    d.write(mem, b, 4, 0x105 | tte);
}

/// Runs one frame; the GS record is taken at the end (a GPU flush, D82).
fn run_frame(d: &mut Devices, mem: &mut [u8], fr: &Frame) -> usize {
    // Interleave like a game: geometry, a few uploads, geometry, ...
    let per = fr.gif_chains.len().div_ceil(fr.vif_chains.len());
    let mut g = fr.gif_chains.iter();
    for &v in &fr.vif_chains {
        kick(d, mem, DMA_VIF1, v);
        for &t in g.by_ref().take(per) {
            kick(d, mem, DMA_GIF, t);
        }
    }
    for &t in g {
        kick(d, mem, DMA_GIF, t);
    }
    let rec = d.gs.lock().record.replace(Vec::new()).unwrap_or_default();
    rec.len()
}

fn devices(reference: bool) -> Devices {
    let mut d = Devices::default();
    d.gs.lock().set_hw_replay(true).unwrap();
    d.reference_paths(reference);
    d
}

#[test]
fn vsync_workload_fast_paths_equal_reference() {
    let mut mem = vec![0u8; MEM];
    let frames = build(&mut mem, 2, 12, 0x5EED);
    let mut a = devices(true);
    let mut b = devices(false);
    let (mut ma, mut mb) = (mem.clone(), mem);
    for fr in &frames {
        // Compare the GS record of every frame too (record-only GS).
        for &v in &fr.vif_chains {
            kick(&mut a, &mut ma, DMA_VIF1, v);
            kick(&mut b, &mut mb, DMA_VIF1, v);
        }
        for &t in &fr.gif_chains {
            kick(&mut a, &mut ma, DMA_GIF, t);
            kick(&mut b, &mut mb, DMA_GIF, t);
        }
        assert_eq!(a.gs.lock().record, b.gs.lock().record, "GS record");
        assert!(a.gs.lock().record.as_ref().unwrap().len() > 100);
        a.gs.lock().record = Some(Vec::new());
        b.gs.lock().record = Some(Vec::new());
    }
    assert_eq!(a.vif1.vu_stop, None);
    assert!(a.vif1.stopped.is_none() && a.vif1.vu_runs >= 24);
    assert!(a.gs.lock().prims_drawn > 900, "{}", a.gs.lock().prims_drawn);
    assert_eq!(a.vu1, b.vu1, "VU1 state");
    assert_eq!(a.gs.lock().vram, b.gs.lock().vram, "VRAM");
    assert_eq!(a.gif_log, b.gif_log, "GIF log");
    b.reference_paths(true);
    assert!(a == b, "device state");
    assert_eq!(ma, mb);
}

fn time_frames(profile: bool, frames: &[Frame], mem: &mut [u8]) -> (Duration, Devices) {
    let mut d = devices(false);
    if profile {
        d.profile = Some(Default::default());
        d.gs.lock().timing = Some(Default::default());
    }
    // One warm-up frame.
    run_frame(&mut d, mem, &frames[0]);
    if let Some(p) = d.profile.as_mut() {
        *p = Default::default();
    }
    let t = Instant::now();
    for fr in &frames[1..] {
        run_frame(&mut d, mem, fr);
    }
    let el = t.elapsed();
    if let Some(p) = d.profile.as_mut() {
        p.total = el;
    }
    (el, d)
}

#[test]
#[ignore = "benchmark: cargo test --release -p pc-port-runtime-ps2 --test vsync_bench -- --ignored --nocapture"]
fn vsync_workload_bench() {
    let n: usize = std::env::var("BENCH_VSYNCS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(21)
        .max(2);
    let mut mem = vec![0u8; MEM];
    let frames = build(&mut mem, n, 290, 0xBE7C);
    for profile in [false, true] {
        let (el, d) = time_frames(profile, &frames, &mut mem);
        let per = el.as_secs_f64() * 1000.0 / (n - 1) as f64;
        println!(
            "profile={profile}: {per:.2} ms per VSync ({} VU runs, {} prims, {} DMA qwords VIF1 / {} GIF)",
            d.vif1.vu_runs, d.gs.lock().prims_drawn, d.dma_qwords[DMA_VIF1], d.dma_qwords[DMA_GIF]
        );
        if let Some(p) = &d.profile {
            for (name, ms, calls, pct) in p.lines() {
                if ms > 0.0 || calls > 0 {
                    println!(
                        "  {name:12} {:8.2} ms/VSync {:10} calls/VSync {pct:5.1} %",
                        ms / (n - 1) as f64,
                        calls / (n as u64 - 1)
                    );
                }
            }
        }
    }
}
