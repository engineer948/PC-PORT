// SPDX-License-Identifier: GPL-3.0-or-later
//! First VU1 triangle end to end (SCHEDULE 6, DECISIONS D63): one VIF1 DMA
//! packet UNPACKs integer vertices, an offset vector and a GIF packet
//! template into VU1 data memory, loads a microprogram with MPG and starts
//! it with MSCAL. The microprogram converts each vertex to float (ITOF0),
//! adds the offset, converts to 12.4 fixed point (FTOI4), stores it into the
//! GIF packet and XGKICKs the packet to the GS (PATH1). All words are written
//! by hand from the encodings; expected values are computed by hand.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_GIF, DMA_VIF1, GS_DISPFB1};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;
const XYZW: u32 = 15 << 21;
const STREAM_AT: usize = 0x4000;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
/// LQ.xyzw vf[ft], imm(vi0).
fn lq(ft: u32, imm: u32) -> u32 {
    XYZW | ft << 16 | imm
}
/// SQ.xyzw vf[fs], imm(vi0).
fn sq(fs: u32, imm: u32) -> u32 {
    0x01 << 25 | XYZW | fs << 11 | imm
}
/// ITOF0.xyzw vf1, vf1 (special2 code 0x10).
const ITOF0_1: u32 = XYZW | 1 << 16 | 1 << 11 | 4 << 6 | 0x3C;
/// ADD.xyzw vf1, vf1, vf2 (fd = vf1, fs = vf1, ft = vf2).
const ADD_1_1_2: u32 = XYZW | 2 << 16 | 1 << 11 | 1 << 6 | 0x28;
/// FTOI4.xyzw vf1, vf1 (special2 code 0x15).
const FTOI4_1: u32 = XYZW | 1 << 16 | 1 << 11 | 5 << 6 | 0x3D;
/// IADDIU vi1, vi0, 0x20.
const IADDIU_1_0X20: u32 = 0x08 << 25 | 1 << 16 | 0x20;
/// XGKICK vi1 (lower special2 0x6C).
const XGKICK_1: u32 = 0x8000_0000 | 1 << 11 | 0x1B << 6 | 0x3C;

/// The microprogram as (lower, upper) pairs.
fn program() -> Vec<(u32, u32)> {
    let mut p = vec![(lq(2, 3), NOP_U)];
    for v in 0..3 {
        p.extend([
            (lq(1, v), NOP_U),
            (NOP_L, ITOF0_1),
            (NOP_L, ADD_1_1_2),
            (NOP_L, FTOI4_1),
            (sq(1, 0x26 + v), NOP_U),
        ]);
    }
    p.extend([
        (IADDIU_1_0X20, NOP_U),
        (XGKICK_1, NOP_U | BIT_E),
        (NOP_L, NOP_U),
    ]);
    p
}

/// GIF packet template at VU1 qword 0x20 (the three XYZ2 qwords at
/// 0x26..0x28 are written by the microprogram).
fn packet() -> Vec<(u64, u64)> {
    vec![
        (3 | 1 << 60, 0xE),              // tag: NLOOP 3, PACKED, NREG 1, A+D
        (1 << 16, 0x4C),                 // FRAME_1: FBW 1 (64 pixels)
        (63 << 16 | 31 << 48, 0x40),     // SCISSOR_1: 0..63 × 0..31
        (3, 0x00),                       // PRIM: triangle
        (1 | 1 << 15 | 4 << 60, 0x5551), // tag: NLOOP 1, EOP, RGBAQ + 3 × XYZ2
        (0xFF, 0x80u64 << 32),           // RGBAQ: red, A = 0x80
    ]
}

fn q_words(lo: u64, hi: u64) -> [u32; 4] {
    [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32]
}

/// The whole VIF1 stream.
fn stream() -> Vec<u32> {
    let mut w = vec![code(0x01, 0, 0x0101)]; // STCYCL CL 1 WL 1
                                             // UNPACK V3-16 signed, 3 vertices at qword 0: (-4,0,0) (12,0,0) (-4,16,0);
                                             // 9 halfwords = 18 bytes = 5 words.
    w.push(code(0x69, 3, 0));
    w.extend([0x0000_FFFC, 0x000C_0000, 0, 0x0010_FFFC, 0]);
    // UNPACK V4-32: offset (8.0, 4.0, 0, 0) at qword 3.
    w.push(code(0x6C, 1, 3));
    w.extend([0x4100_0000, 0x4080_0000, 0, 0]);
    // UNPACK V4-32: the GIF packet template at qword 0x20.
    let pk = packet();
    w.push(code(0x6C, pk.len() as u32, 0x20));
    for (lo, hi) in pk {
        w.extend(q_words(lo, hi));
    }
    // MPG data must start on a 64-bit boundary.
    while w.len() % 2 == 0 {
        w.push(0);
    }
    let prog = program();
    w.push(code(0x4A, prog.len() as u32, 0));
    for (l, u) in prog {
        w.extend([l, u]);
    }
    w.push(code(0x14, 0, 0)); // MSCAL 0
    while !w.len().is_multiple_of(4) {
        w.push(0);
    }
    w
}

fn run_stream(d: &mut Devices, mem: &mut [u8]) {
    let w = stream();
    for (i, x) in w.iter().enumerate() {
        mem[STREAM_AT + 4 * i..STREAM_AT + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(mem, ch + 0x20, 4, (w.len() / 4) as u64);
    d.write(mem, ch, 4, 0x101);
}

fn show(d: &mut Devices, mem: &mut [u8]) -> Vec<u8> {
    d.write(mem, 0x1200_0000, 8, 1);
    d.write(mem, GS_DISPFB1, 8, 1 << 9);
    d.write(mem, 0x1200_0080, 8, 63u64 << 32 | 31u64 << 44);
    d.frame().unwrap().rgba
}

fn rgb(f: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * 64 + x) * 4;
    [f[i], f[i + 1], f[i + 2]]
}

/// Vertices after the transform: (-4,0)+(8,4) = (4,4), (20,4), (4,20), in
/// 12.4 fixed point.
const XYZ: [[u32; 4]; 3] = [[64, 64, 0, 0], [320, 64, 0, 0], [64, 320, 0, 0]];

#[test]
#[ignore = "needs XGKICK (arch-vu, in progress)"]
fn vu1_microprogram_draws_a_triangle_through_xgkick() {
    let (mut d, mut mem) = (Devices::default(), vec![0u8; 1 << 17]);
    run_stream(&mut d, &mut mem);
    let v = &d.vif1;
    assert!(v.stopped.is_none() && v.idle(), "{:x?}", v.stopped);
    assert_eq!((v.vu_runs, v.vu_stop), (1, None));
    for (k, want) in XYZ.iter().enumerate() {
        let at = (0x26 + k as u32) * 16;
        let got: Vec<u32> = (0..4)
            .map(|c| d.vu1.data_read(at + 4 * c, 4) as u32)
            .collect();
        assert_eq!(got, want, "vertex {k}");
    }
    // The whole packet (2 tags + 3 A+D + RGBAQ + 3 XYZ2) went to the GIF.
    assert_eq!(d.gif_log.len(), 9);
    assert_eq!(d.gs.prims_drawn, 1);
    let f = show(&mut d, &mut mem);
    for (x, y) in [(5, 5), (6, 6), (15, 5), (5, 15), (11, 11)] {
        assert_eq!(rgb(&f, x, y), [0xFF, 0, 0], "inside at ({x},{y})");
    }
    for (x, y) in [(3, 3), (2, 10), (21, 5), (5, 21), (14, 14), (30, 4)] {
        assert_eq!(rgb(&f, x, y), [0, 0, 0], "outside at ({x},{y})");
    }
}

#[test]
#[ignore = "needs XGKICK (arch-vu, in progress)"]
fn xgkick_packet_equals_the_same_packet_over_gif_dma() {
    let (mut d, mut mem) = (Devices::default(), vec![0u8; 1 << 17]);
    run_stream(&mut d, &mut mem);

    // The expected packet built by hand and sent over PATH3.
    let (mut g, mut gm) = (Devices::default(), vec![0u8; 1 << 17]);
    let mut words: Vec<u32> = packet().iter().flat_map(|&(l, h)| q_words(l, h)).collect();
    for x in XYZ {
        words.extend(x);
    }
    for (i, x) in words.iter().enumerate() {
        gm[0x400 + 4 * i..0x400 + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
    let gif = DMA_CHANNELS[DMA_GIF];
    g.write(&mut gm, gif + 0x10, 4, 0x400);
    g.write(&mut gm, gif + 0x20, 4, (words.len() / 4) as u64);
    g.write(&mut gm, gif, 4, 0x101);

    assert_eq!(d.gif_log, g.gif_log);
    assert_eq!(show(&mut d, &mut mem), show(&mut g, &mut gm));
}
