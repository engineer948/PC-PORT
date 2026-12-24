// SPDX-License-Identifier: GPL-3.0-or-later
//! Scratchpad DMA (channels 8 fromSPR / 9 toSPR, D93). Every expected value
//! is hand-computed from the behaviour observed on real hardware
//! (ps2autotests dma/spr/*): SADR keeps bits 4..=13, advances by the bytes
//! moved and wraps at 16 KiB; MADR bit 31 is not stored; interleave skips
//! RAM only; chain tags advance TADR and fill the CHCR tag field.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, SCRATCHPAD};

const FROM: usize = 8;
const TO: usize = 9;
const D_SQWC: u32 = 0x1000_E030;
const MEM: usize = 1 << 17;

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0u8; MEM])
}

fn rd(d: &mut Devices, m: &mut [u8], a: u32) -> u32 {
    d.read(m, a, 4).unwrap() as u32
}

fn wr(d: &mut Devices, m: &mut [u8], a: u32, v: u32) {
    assert!(d.write(m, a, 4, v as u64));
}

/// Normal-mode transfer of `qwc` qwords on `ch` (CHCR = STR).
fn normal(d: &mut Devices, m: &mut [u8], ch: usize, madr: u32, sadr: u32, qwc: u32) {
    let b = DMA_CHANNELS[ch];
    wr(d, m, b + 0x10, madr);
    wr(d, m, b + 0x20, qwc);
    wr(d, m, b + 0x80, sadr);
    wr(d, m, b, 0x100);
}

fn spr(d: &Devices, at: usize, n: usize) -> Vec<u8> {
    d.scratchpad[at..at + n].to_vec()
}

fn bytes(range: std::ops::Range<u8>) -> Vec<u8> {
    range.collect()
}

#[test]
fn to_spr_copies_at_sadr_and_advances_sadr_and_madr() {
    let (mut d, mut m) = setup();
    m[0x1000..0x1010].copy_from_slice(&bytes(1..17));
    normal(&mut d, &mut m, TO, 0x1000, 0x20, 1);
    assert_eq!(spr(&d, 0x20, 16), bytes(1..17));
    assert_eq!(spr(&d, 0, 16), vec![0; 16]);
    let b = DMA_CHANNELS[TO];
    assert_eq!(rd(&mut d, &mut m, b + 0x80), 0x30);
    assert_eq!(rd(&mut d, &mut m, b + 0x10), 0x1010);
    assert_eq!(rd(&mut d, &mut m, b + 0x20), 0);
    assert_eq!(rd(&mut d, &mut m, b) & 0x100, 0, "STR cleared");
    assert_eq!(rd(&mut d, &mut m, 0x1000_E010) & 1 << TO, 1 << TO, "CIS9");
    // The scratchpad is visible to the EE at 0x7000_0000.
    assert_eq!(d.read(&mut m, SCRATCHPAD + 0x20, 1), Some(1));
}

#[test]
fn from_spr_copies_into_ram() {
    let (mut d, mut m) = setup();
    d.scratchpad[0x40..0x60].copy_from_slice(&bytes(0x80..0xA0));
    normal(&mut d, &mut m, FROM, 0x2000, 0x40, 2);
    assert_eq!(m[0x2000..0x2020], bytes(0x80..0xA0)[..]);
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[FROM] + 0x80), 0x60);
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[FROM] + 0x10), 0x2020);
}

#[test]
fn sadr_keeps_only_bits_4_to_13() {
    let (mut d, mut m) = setup();
    let b = DMA_CHANNELS[TO];
    for (w, r) in [
        (0x14, 0x10),
        (0x8123_4028, 0x20),
        (0x6703_802C, 0x20),
        (0x3FFF, 0x3FF0),
        (0x4000, 0),
    ] {
        wr(&mut d, &mut m, b + 0x80, w);
        assert_eq!(rd(&mut d, &mut m, b + 0x80), r, "write {w:#x}");
    }
}

#[test]
fn madr_bit_31_is_not_stored_and_ram_is_used() {
    let (mut d, mut m) = setup();
    m[0x3000..0x3010].copy_from_slice(&bytes(9..25));
    let b = DMA_CHANNELS[TO];
    wr(&mut d, &mut m, b + 0x10, 0x8000_3000);
    assert_eq!(rd(&mut d, &mut m, b + 0x10), 0x3000);
    wr(&mut d, &mut m, b + 0x20, 1);
    wr(&mut d, &mut m, b + 0x80, 0);
    wr(&mut d, &mut m, b, 0x100);
    assert_eq!(spr(&d, 0, 16), bytes(9..25));
    // other channels keep bit 31 (it selects the scratchpad there)
    let g = DMA_CHANNELS[2];
    wr(&mut d, &mut m, g + 0x10, 0x8000_0000);
    assert_eq!(rd(&mut d, &mut m, g + 0x10), 0x8000_0000);
}

#[test]
fn sadr_wraps_inside_the_16k_scratchpad() {
    let (mut d, mut m) = setup();
    for (i, x) in m[0x4000..0x4020].iter_mut().enumerate() {
        *x = 0xA0 + i as u8;
    }
    // two qwords starting at the last scratchpad qword: second wraps to 0
    normal(&mut d, &mut m, TO, 0x4000, 0x3FF0, 2);
    assert_eq!(spr(&d, 0x3FF0, 16), bytes(0xA0..0xB0));
    assert_eq!(spr(&d, 0, 16), bytes(0xB0..0xC0));
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[TO] + 0x80), 0x10);
}

fn interleave(d: &mut Devices, m: &mut [u8], ch: usize, sqwc: u32, tqwc: u32, qwc: u32) {
    wr(d, m, D_SQWC, sqwc | tqwc << 16);
    let b = DMA_CHANNELS[ch];
    wr(d, m, b + 0x10, 0x1000);
    wr(d, m, b + 0x20, qwc);
    wr(d, m, b + 0x80, 0);
    wr(d, m, b, 0x108); // STR, MOD = interleave
}

fn qtag(m: &mut [u8], at: usize, tag: u8) {
    m[at..at + 16].fill(tag);
}

#[test]
fn interleave_upload_skips_ram_not_scratchpad() {
    let (mut d, mut m) = setup();
    for q in 0..8 {
        qtag(&mut m, 0x1000 + 16 * q, q as u8 + 1);
    }
    // TQWC 2, SQWC 1, 4 qwords: RAM qwords 0,1 | skip 2 | 3,4 | skip 5
    interleave(&mut d, &mut m, TO, 1, 2, 4);
    let got: Vec<u8> = (0..4).map(|q| d.scratchpad[16 * q]).collect();
    assert_eq!(got, vec![1, 2, 4, 5]);
    let b = DMA_CHANNELS[TO];
    assert_eq!(rd(&mut d, &mut m, b + 0x80), 0x40, "SADR contiguous");
    assert_eq!(
        rd(&mut d, &mut m, b + 0x10),
        0x1000 + 16 * 6,
        "MADR includes the skip after the last block"
    );
}

#[test]
fn interleave_download_skips_ram_not_scratchpad() {
    let (mut d, mut m) = setup();
    for q in 0..4 {
        d.scratchpad[16 * q..16 * q + 16].fill(0x10 + q as u8);
    }
    // TQWC 1, SQWC 2, 3 qwords land in RAM qwords 0, 3, 6
    interleave(&mut d, &mut m, FROM, 2, 1, 3);
    assert_eq!(m[0x1000], 0x10);
    assert_eq!(m[0x1000 + 48], 0x11);
    assert_eq!(m[0x1000 + 96], 0x12);
    assert_eq!(m[0x1000 + 16], 0, "skipped qword untouched");
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[FROM] + 0x10), 0x1000 + 144);
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[FROM] + 0x80), 0x30);
}

#[test]
fn sqwc_and_tqwc_are_8_bit_fields() {
    let (mut d, mut m) = setup();
    wr(&mut d, &mut m, D_SQWC, 0x0123_0145);
    assert_eq!(rd(&mut d, &mut m, D_SQWC), 0x0023_0045);
    // TQWC 257 acts as 1, SQWC 256 as 0: contiguous single-qword blocks
    for q in 0..3 {
        qtag(&mut m, 0x1000 + 16 * q, q as u8 + 1);
    }
    interleave(&mut d, &mut m, TO, 256, 257, 3);
    let got: Vec<u8> = (0..3).map(|q| d.scratchpad[16 * q]).collect();
    assert_eq!(got, vec![1, 2, 3]);
}

fn tag(qwc: u64, id: u64, irq: bool, addr: u64) -> [u8; 16] {
    let lo = qwc | id << 28 | (irq as u64) << 31 | addr << 32;
    let mut t = [0u8; 16];
    t[..8].copy_from_slice(&lo.to_le_bytes());
    t
}

fn chain(d: &mut Devices, m: &mut [u8], ch: usize, tadr: u32, sadr: u32, chcr: u32) {
    let b = DMA_CHANNELS[ch];
    wr(d, m, b + 0x10, 0);
    wr(d, m, b + 0x20, 0);
    wr(d, m, b + 0x30, tadr);
    wr(d, m, b + 0x80, sadr);
    wr(d, m, b, chcr | 0x104);
}

#[test]
fn chain_refe_moves_data_and_advances_tadr_past_the_tag() {
    let (mut d, mut m) = setup();
    m[0x1000..0x1010].copy_from_slice(&bytes(0x30..0x40));
    m[0x2000..0x2010].copy_from_slice(&tag(1, 0, false, 0x1000));
    chain(&mut d, &mut m, TO, 0x2000, 0x20, 0);
    assert_eq!(spr(&d, 0x20, 16), bytes(0x30..0x40));
    let b = DMA_CHANNELS[TO];
    assert_eq!(rd(&mut d, &mut m, b + 0x80), 0x30);
    assert_eq!(rd(&mut d, &mut m, b + 0x10), 0x1010, "MADR after data");
    assert_eq!(rd(&mut d, &mut m, b + 0x30), 0x2010, "TADR past REFE tag");
    assert_eq!(rd(&mut d, &mut m, b) & 0x100, 0);
}

#[test]
fn chain_end_tag_leaves_tadr_and_chcr_holds_the_last_tag_bits() {
    let (mut d, mut m) = setup();
    // REF(irq=0) at 0x2000, REF at 0x2010, END at 0x2020
    m[0x2000..0x2010].copy_from_slice(&tag(1, 3, false, 0x1000));
    m[0x2010..0x2020].copy_from_slice(&tag(1, 3, false, 0x1000));
    m[0x2020..0x2030].copy_from_slice(&tag(0, 7, false, 0));
    chain(&mut d, &mut m, TO, 0x2000, 0, 0);
    let b = DMA_CHANNELS[TO];
    assert_eq!(rd(&mut d, &mut m, b + 0x30), 0x2020, "END: TADR on the tag");
    assert_eq!(rd(&mut d, &mut m, b) & 0xFFFF_0000, 0x7000_0000);
    assert_eq!(rd(&mut d, &mut m, b + 0x80), 0x20, "two qwords moved");
}

#[test]
fn chain_tag_irq_stops_only_with_tie() {
    for (tie, tadr_after, chcr_tag) in
        [(true, 0x2010, 0xB000_0000u32), (false, 0x2020, 0x7000_0000)]
    {
        let (mut d, mut m) = setup();
        m[0x2000..0x2010].copy_from_slice(&tag(1, 3, true, 0x1000));
        m[0x2010..0x2020].copy_from_slice(&tag(1, 3, false, 0x1000));
        m[0x2020..0x2030].copy_from_slice(&tag(0, 7, false, 0));
        chain(&mut d, &mut m, TO, 0x2000, 0, if tie { 0x80 } else { 0 });
        let b = DMA_CHANNELS[TO];
        assert_eq!(rd(&mut d, &mut m, b + 0x30), tadr_after, "tie={tie}");
        assert_eq!(rd(&mut d, &mut m, b) & 0xFFFF_0000, chcr_tag, "tie={tie}");
    }
}

#[test]
fn chain_zero_qwc_ref_moves_nothing_and_keeps_sadr() {
    let (mut d, mut m) = setup();
    m[0x2000..0x2010].copy_from_slice(&tag(0, 0, false, 0x1000));
    chain(&mut d, &mut m, TO, 0x2000, 0, 0);
    assert_eq!(rd(&mut d, &mut m, DMA_CHANNELS[TO] + 0x80), 0);
}

/// fromSPR chain mode is a destination chain (D119): each tag sits in the
/// scratchpad in front of its data and names the RAM destination; CNTS (0)
/// and CNT (1) go on, END (7) stops after its data. TADR and the RAM at
/// TADR play no part.
#[test]
fn from_spr_chain_follows_destination_tags_in_the_scratchpad() {
    let (mut d, mut m) = setup();
    let put =
        |d: &mut Devices, at: usize, b: &[u8]| d.scratchpad[at..at + b.len()].copy_from_slice(b);
    put(&mut d, 0x100, &tag(1, 1, false, 0x3000));
    put(&mut d, 0x110, &bytes(0x10..0x20));
    put(&mut d, 0x120, &tag(1, 0, false, 0x3800));
    put(&mut d, 0x130, &bytes(0x20..0x30));
    put(&mut d, 0x140, &tag(2, 7, false, 0x4000));
    put(&mut d, 0x150, &bytes(0x30..0x50));
    put(&mut d, 0x170, &tag(1, 1, false, 0x5000)); // after END: not moved
    put(&mut d, 0x180, &bytes(0x60..0x70));
    m[0x2000..0x2010].copy_from_slice(&tag(1, 1, false, 0x6000)); // at TADR
    chain(&mut d, &mut m, FROM, 0x2000, 0x100, 0);
    assert_eq!(m[0x3000..0x3010], bytes(0x10..0x20)[..]);
    assert_eq!(m[0x3800..0x3810], bytes(0x20..0x30)[..]);
    assert_eq!(m[0x4000..0x4020], bytes(0x30..0x50)[..]);
    assert_eq!(m[0x5000..0x5010], [0; 16], "nothing after END");
    assert_eq!(m[0x6000..0x6010], [0; 16], "no RAM tags");
    let b = DMA_CHANNELS[FROM];
    assert_eq!(rd(&mut d, &mut m, b + 0x80), 0x170, "SADR past END's data");
    assert_eq!(rd(&mut d, &mut m, b + 0x10), 0x4020, "MADR after the data");
    assert_eq!(rd(&mut d, &mut m, b) & 0xFFFF_0000, 0x7000_0000);
    assert_eq!(rd(&mut d, &mut m, b) & 0x100, 0, "STR cleared");
}

/// A destination-chain tag with IRQ stops the chain when CHCR.TIE is set.
#[test]
fn from_spr_chain_tag_irq_stops_with_tie() {
    for (tie, sadr_after) in [(true, 0x20), (false, 0x40)] {
        let (mut d, mut m) = setup();
        d.scratchpad[0..16].copy_from_slice(&tag(1, 1, true, 0x3000));
        d.scratchpad[0x20..0x30].copy_from_slice(&tag(1, 7, false, 0x3800));
        chain(&mut d, &mut m, FROM, 0, 0, if tie { 0x80 } else { 0 });
        let b = DMA_CHANNELS[FROM];
        assert_eq!(rd(&mut d, &mut m, b + 0x80), sadr_after, "tie={tie}");
    }
}
