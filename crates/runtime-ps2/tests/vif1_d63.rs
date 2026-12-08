// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF1 part-2 integration tests (DECISIONS D63): FIFO window, register
//! writes, i-bit stall with DMA suspend/resume, PATH3 masking. Expected
//! values are computed by hand from the D63 text.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{
    Devices, DMA_CHANNELS, DMA_GIF, DMA_VIF1, GIF_MODE, VIF1_FIFO, VIF1_REGS,
};
use pc_port_runtime_ps2::vif::Vif1;

const STREAM_AT: usize = 0x4000;
const MEM: usize = 1 << 17;
const STAT_MRK: u32 = 1 << 6;
const STAT_VIS: u32 = 1 << 10;
const STAT_INT: u32 = 1 << 11;
const STAT_ER1: u32 = 1 << 13;
const I_BIT: u32 = 1 << 31;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
fn mark(v: u32) -> u32 {
    code(0x07, 0, v)
}
fn mark_i(v: u32) -> u32 {
    code(0x07, 0, v) | I_BIT
}

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0u8; MEM])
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

fn pad(mut w: Vec<u32>) -> Vec<u32> {
    while !w.len().is_multiple_of(4) {
        w.push(0);
    }
    w
}

fn dma_normal(d: &mut Devices, mem: &mut [u8], words: &[u32]) {
    let w = pad(words.to_vec());
    put_words(mem, STREAM_AT, &w);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(mem, ch + 0x20, 4, (w.len() / 4) as u64);
    d.write(mem, ch, 4, 0x101);
}

fn reg(d: &mut Devices, mem: &mut [u8], off: u32) -> u32 {
    d.read(mem, VIF1_REGS + off, 4).unwrap() as u32
}
fn stat(d: &mut Devices, mem: &mut [u8]) -> u32 {
    reg(d, mem, 0)
}
fn chcr(d: &mut Devices, mem: &mut [u8], ch: usize) -> u32 {
    d.read(mem, DMA_CHANNELS[ch], 4).unwrap() as u32
}
fn fifo_word(d: &mut Devices, mem: &mut [u8], w: u32) {
    d.write(mem, VIF1_FIFO, 4, w as u64);
}
fn stc(d: &mut Devices, mem: &mut [u8]) {
    d.write(mem, VIF1_REGS + 0x10, 4, 8);
}

// ---- FIFO window ------------------------------------------------------

#[test]
fn fifo_8_byte_write_is_two_words_low_first() {
    let (mut d, mut mem) = setup();
    // low word MARK 5, high word MARK 6: the last one processed wins.
    d.write(
        &mut mem,
        VIF1_FIFO,
        8,
        mark(5) as u64 | (mark(6) as u64) << 32,
    );
    assert_eq!(d.vif1.mark, 6);
    // reversed order ends with 5
    d.write(
        &mut mem,
        VIF1_FIFO,
        8,
        mark(6) as u64 | (mark(5) as u64) << 32,
    );
    assert_eq!(d.vif1.mark, 5);
}

#[test]
fn fifo_4_byte_write_is_one_word_and_reads_return_zero() {
    let (mut d, mut mem) = setup();
    fifo_word(&mut d, &mut mem, mark(0x77));
    assert_eq!(d.vif1.mark, 0x77);
    // STROW takes 4 words through single-word writes
    fifo_word(&mut d, &mut mem, code(0x30, 0, 0));
    assert!(!d.vif1.idle());
    for i in 1..=4 {
        fifo_word(&mut d, &mut mem, i);
    }
    assert!(d.vif1.idle());
    assert_eq!(d.vif1.row, [1, 2, 3, 4]);
    assert_eq!(d.read(&mut mem, VIF1_FIFO, 4).unwrap(), 0);
    assert_eq!(d.read(&mut mem, VIF1_FIFO, 8).unwrap(), 0);
}

// ---- FBRST reset ------------------------------------------------------

#[test]
fn fbrst_reset_restores_default_keeps_budget() {
    let (mut d, mut mem) = setup();
    d.vif1.vu_budget = 12345;
    let w = [
        code(0x01, 0, 0x0203),
        code(0x05, 0, 2),
        code(0x03, 0, 0x100),
        code(0x02, 0, 0x40),
        mark(0x99),
        code(0x20, 0, 0),
        0xDEAD_BEEF,
        code(0x30, 0, 0), // STROW with only two of its words
        1,
        2,
    ];
    for x in w {
        fifo_word(&mut d, &mut mem, x);
    }
    assert!(!d.vif1.idle());
    assert_ne!(d.vif1.cl, 0);
    d.write(&mut mem, VIF1_REGS + 0x10, 4, 1); // FBRST.RST
    let mut expect = Vif1::default();
    expect.vu_budget = 12345;
    assert_eq!(d.vif1, expect);
    assert_eq!(d.vif1.vu_budget, 12345);
    assert_eq!(
        (d.vif1.cl, d.vif1.wl, d.vif1.mode, d.vif1.mask),
        (0, 0, 0, 0)
    );
    assert_eq!((d.vif1.base, d.vif1.ofst, d.vif1.tops), (0, 0, 0));
    assert!(d.vif1.idle());
    // the half-fed STROW is gone: the next word is a fresh VIFcode
    fifo_word(&mut d, &mut mem, mark(0x11));
    assert_eq!(d.vif1.mark, 0x11);
    assert_eq!(d.vif1.row, [0; 4]);
}

// ---- MARK -------------------------------------------------------------

#[test]
fn mark_register_write_vs_mark_code() {
    let (mut d, mut mem) = setup();
    assert_eq!(stat(&mut d, &mut mem) & STAT_MRK, 0);
    fifo_word(&mut d, &mut mem, mark(0x55));
    assert_eq!(stat(&mut d, &mut mem) & STAT_MRK, STAT_MRK);
    assert_eq!(reg(&mut d, &mut mem, 0x30), 0x55);
    d.write(&mut mem, VIF1_REGS + 0x30, 4, 0x99);
    assert_eq!(
        stat(&mut d, &mut mem) & STAT_MRK,
        0,
        "register write clears"
    );
    assert_eq!(reg(&mut d, &mut mem, 0x30), 0x99);
    assert_eq!(d.vif1.mark, 0x99);
    fifo_word(&mut d, &mut mem, mark(0x66));
    assert_eq!(stat(&mut d, &mut mem) & STAT_MRK, STAT_MRK);
}

// ---- ERR --------------------------------------------------------------

#[test]
fn err_me1_turns_reserved_codes_into_nops() {
    // 0x08 is not a VIF command.
    let (mut d, mut mem) = setup();
    d.write(&mut mem, VIF1_REGS + 0x20, 4, 4); // ME1
    dma_normal(&mut d, &mut mem, &[code(0x08, 0, 0), mark(0x31)]);
    assert!(d.vif1.stopped.is_none());
    assert_eq!(d.vif1.mark, 0x31);
    assert_eq!(stat(&mut d, &mut mem) & STAT_ER1, 0);

    // control: without ME1 the reserved code stops the VIF (ER1) and the
    // following MARK is dropped; STC clears the stop and VIF works again.
    let (mut d, mut mem) = setup();
    dma_normal(&mut d, &mut mem, &[code(0x08, 0, 0), mark(0x31)]);
    assert_eq!(d.vif1.stopped, Some(code(0x08, 0, 0)));
    assert_eq!(d.vif1.mark, 0);
    assert_eq!(stat(&mut d, &mut mem) & STAT_ER1, STAT_ER1);
    stc(&mut d, &mut mem);
    assert!(d.vif1.stopped.is_none());
    assert_eq!(stat(&mut d, &mut mem) & STAT_ER1, 0);
    fifo_word(&mut d, &mut mem, mark(0x32));
    assert_eq!(d.vif1.mark, 0x32);
}

#[test]
fn err_mii_ignores_i_bits() {
    let (mut d, mut mem) = setup();
    d.write(&mut mem, VIF1_REGS + 0x20, 4, 1); // MII
    fifo_word(&mut d, &mut mem, mark_i(1));
    fifo_word(&mut d, &mut mem, mark(2));
    assert_eq!(d.vif1.mark, 2);
    assert!(!d.vif1.stalled());
    assert_eq!(d.irq_causes & 1 << 5, 0);
    assert_eq!(stat(&mut d, &mut mem) & (STAT_INT | STAT_VIS), 0);

    // control: without MII the i-bit stalls after the command, raises
    // cause 5, and STC replays the held word.
    let (mut d, mut mem) = setup();
    fifo_word(&mut d, &mut mem, mark_i(1));
    assert_eq!(d.vif1.mark, 1, "the command itself completes");
    assert!(d.vif1.stalled());
    assert_eq!(d.irq_causes & 1 << 5, 1 << 5);
    assert_eq!(
        stat(&mut d, &mut mem) & (STAT_INT | STAT_VIS),
        STAT_INT | STAT_VIS
    );
    fifo_word(&mut d, &mut mem, mark(2));
    assert_eq!(d.vif1.mark, 1, "word held during the stall");
    stc(&mut d, &mut mem);
    assert_eq!(d.vif1.mark, 2);
    assert!(!d.vif1.stalled());
    assert_eq!(stat(&mut d, &mut mem) & STAT_INT, 0);
}

// ---- chain DMA stall / resume ----------------------------------------

struct Seg {
    id: u64,
    codes: [u32; 2],
    data: Vec<u32>,
}
fn seg(id: u64, codes: [u32; 2], data: Vec<u32>) -> Seg {
    Seg { id, codes, data }
}

/// Writes consecutive tags (cnt = 1, end = 7) and starts the chain with TTE.
fn chain_start(d: &mut Devices, mem: &mut [u8], at: usize, segs: &[Seg]) {
    let mut p = at;
    for s in segs {
        let data = pad(s.data.clone());
        let lo = (data.len() / 4) as u64 | s.id << 28;
        let hi = s.codes[0] as u64 | (s.codes[1] as u64) << 32;
        put_q(mem, p, lo, hi);
        p += 16;
        put_words(mem, p, &data);
        p += data.len() * 4;
    }
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x30, 4, at as u64);
    d.write(mem, ch, 4, 0x145);
}

fn cnt_chain(ibit: bool) -> Vec<Seg> {
    let first = if ibit { mark_i(0x11) } else { mark(0x11) };
    vec![
        seg(
            1,
            [0, code(0x03, 0, 0x20)],
            vec![first, code(0x02, 0, 0x10), mark(0x44), 0],
        ),
        seg(7, [0, mark(0x55)], vec![]),
    ]
}

#[test]
fn chain_stall_in_cnt_data_then_stc_equals_no_ibit() {
    let (mut a, mut ma) = setup();
    chain_start(&mut a, &mut ma, 0x2000, &cnt_chain(false));
    assert_eq!(chcr(&mut a, &mut ma, DMA_VIF1) & 0x100, 0);

    let (mut b, mut mb) = setup();
    chain_start(&mut b, &mut mb, 0x2000, &cnt_chain(true));
    // stalled after the MARK|i: STR still set, the rest of the qword
    // (OFFSET, MARK 0x44) not yet consumed, the next tag not read.
    assert_eq!(chcr(&mut b, &mut mb, DMA_VIF1) & 0x100, 0x100);
    assert!(b.vif1.stalled());
    assert_eq!(b.irq_causes & 1 << 5, 1 << 5);
    assert_eq!(b.vif1.mark, 0x11);
    assert_eq!(b.vif1.base, 0x20, "tag VIFcode BASE ran before the data");
    assert_eq!(b.vif1.ofst, 0, "OFFSET still held");
    assert_eq!(b.dma_transfers[DMA_VIF1], 0);

    stc(&mut b, &mut mb);
    assert_eq!(chcr(&mut b, &mut mb, DMA_VIF1) & 0x100, 0);
    assert!(!b.vif1.stalled());
    for d in [&a, &b] {
        assert_eq!(d.vif1.mark, 0x55);
        assert_eq!((d.vif1.base, d.vif1.ofst, d.vif1.tops), (0x20, 0x10, 0x20));
        assert_eq!(d.dma_transfers[DMA_VIF1], 1);
        assert_eq!(d.dma_qwords[DMA_VIF1], a.dma_qwords[DMA_VIF1]);
    }
    assert_eq!(a.dma_qwords[DMA_VIF1], b.dma_qwords[DMA_VIF1]);
}

fn end_chain(end_data: Vec<u32>) -> Vec<Seg> {
    vec![
        seg(1, [0, code(0x03, 0, 0x20)], vec![]),
        // end tag whose data stalls after its first command
        seg(7, [0, 0], end_data),
        // garbage that must never be read
        seg(1, [0, mark(0x99)], vec![mark(0x98)]),
    ]
}

#[test]
fn chain_stall_in_end_tag_does_not_read_further_tags() {
    let (mut d, mut mem) = setup();
    // two qwords of data: the stall happens in the first one
    let data = vec![mark_i(0x33), mark(0x66), 0, 0, mark(0x77), 0, 0, 0];
    chain_start(&mut d, &mut mem, 0x2000, &end_chain(data));
    assert_eq!(chcr(&mut d, &mut mem, DMA_VIF1) & 0x100, 0x100);
    assert_eq!(d.vif1.mark, 0x33);
    assert!(d.vif1.stalled());
    assert_eq!(d.dma_transfers[DMA_VIF1], 0);

    stc(&mut d, &mut mem);
    assert_eq!(d.vif1.mark, 0x77, "held word and the 2nd qword both run");
    assert_eq!(chcr(&mut d, &mut mem, DMA_VIF1) & 0x100, 0);
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
    assert!(!d.vif1.stalled());
}

#[test]
fn chain_stall_in_last_qword_of_end_tag_ends_without_further_tags() {
    // The stall is in the final qword of the end tag: whether CHCR.STR is
    // still set during the stall is not pinned down by the spec, but after
    // STC the held word must run and the garbage tag must never be read.
    let (mut d, mut mem) = setup();
    let data = vec![mark_i(0x33), mark(0x66), 0, 0];
    chain_start(&mut d, &mut mem, 0x2000, &end_chain(data));
    assert_eq!(d.vif1.mark, 0x33);
    assert!(d.vif1.stalled());
    stc(&mut d, &mut mem);
    assert_eq!(d.vif1.mark, 0x66);
    assert_eq!(chcr(&mut d, &mut mem, DMA_VIF1) & 0x100, 0);
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
}

// ---- PATH3 masking ----------------------------------------------------

const GIF_AT: usize = 0x6000;

/// PACKED tag, NLOOP 1, NREG 1 (A+D), EOP; then one A+D qword (PRIM = 0).
fn put_gif_packet(mem: &mut [u8]) {
    put_q(mem, GIF_AT, 1 | 1 << 15 | 1 << 60, 0xE);
    put_q(mem, GIF_AT + 16, 0, 0);
}

fn gif_start(d: &mut Devices, mem: &mut [u8]) {
    let ch = DMA_CHANNELS[DMA_GIF];
    d.write(mem, ch + 0x10, 4, GIF_AT as u64);
    d.write(mem, ch + 0x20, 4, 2);
    d.write(mem, ch, 4, 0x101);
}

fn gif_state(d: &mut Devices, mem: &mut [u8]) -> (u32, u32, u32) {
    let ch = DMA_CHANNELS[DMA_GIF];
    (
        d.read(mem, ch + 0x10, 4).unwrap() as u32,
        d.read(mem, ch + 0x20, 4).unwrap() as u32,
        d.read(mem, ch, 4).unwrap() as u32,
    )
}

/// The DMA result without any mask, as the reference.
fn gif_reference() -> ((u32, u32, u32), usize) {
    let (mut d, mut mem) = setup();
    put_gif_packet(&mut mem);
    gif_start(&mut d, &mut mem);
    assert!(!d.path3_held);
    let s = gif_state(&mut d, &mut mem);
    (s, d.gif_log.len())
}

#[test]
fn path3_held_by_vif1_mskpath3_and_released_by_clearing_it() {
    let (ref_state, ref_log) = gif_reference();
    assert_eq!(ref_log, 2);
    assert_eq!(ref_state.0, (GIF_AT + 32) as u32);
    assert_eq!(ref_state.1, 0);
    assert_eq!(ref_state.2 & 0x100, 0);

    let (mut d, mut mem) = setup();
    put_gif_packet(&mut mem);
    fifo_word(&mut d, &mut mem, code(0x06, 0, 0x8000)); // MSKPATH3 on
    gif_start(&mut d, &mut mem);
    assert!(d.path3_held);
    assert!(d.gif_log.is_empty());
    assert_eq!(gif_state(&mut d, &mut mem).2 & 0x100, 0x100, "STR stays 1");
    assert_eq!(d.dma_transfers[DMA_GIF], 0);

    fifo_word(&mut d, &mut mem, code(0x06, 0, 0)); // MSKPATH3 off
    assert!(!d.path3_held);
    assert_eq!(d.gif_log.len(), ref_log);
    assert_eq!(gif_state(&mut d, &mut mem), ref_state);
    assert_eq!(d.dma_transfers[DMA_GIF], 1);
}

#[test]
fn path3_masking_through_a_vif1_dma_stream() {
    let (ref_state, ref_log) = gif_reference();
    let (mut d, mut mem) = setup();
    put_gif_packet(&mut mem);
    dma_normal(&mut d, &mut mem, &[code(0x06, 0, 0x8000)]);
    gif_start(&mut d, &mut mem);
    assert!(d.path3_held && d.gif_log.is_empty());
    dma_normal(&mut d, &mut mem, &[code(0x06, 0, 0)]);
    assert!(!d.path3_held);
    assert_eq!(d.gif_log.len(), ref_log);
    assert_eq!(gif_state(&mut d, &mut mem), ref_state);
}

#[test]
fn path3_held_by_gif_mode_bit0_and_released_by_clearing_it() {
    let (ref_state, ref_log) = gif_reference();
    let (mut d, mut mem) = setup();
    put_gif_packet(&mut mem);
    d.write(&mut mem, GIF_MODE, 4, 1);
    gif_start(&mut d, &mut mem);
    assert!(d.path3_held);
    assert!(d.gif_log.is_empty());
    assert_eq!(gif_state(&mut d, &mut mem).2 & 0x100, 0x100);

    d.write(&mut mem, GIF_MODE, 4, 0);
    assert!(!d.path3_held);
    assert_eq!(d.gif_log.len(), ref_log);
    assert_eq!(gif_state(&mut d, &mut mem), ref_state);
}
