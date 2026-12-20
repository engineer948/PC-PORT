// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF1 UNPACK integration tests (DECISIONS D63) through the public API.
//! Every expected value is computed by hand from the D63 spec text.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_VIF1, VIF1_FIFO};

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;
const STREAM_AT: usize = 0x4000;
const MEM: usize = 1 << 17;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
/// UNPACK: vn = components - 1, vl = 0 (32), 1 (16), 2 (8), 3 (V4-5).
fn unpack(vn: u32, vl: u32, m: bool, num: u32, imm: u32) -> u32 {
    code(0x60 | (m as u32) << 4 | vn << 2 | vl, num, imm)
}
fn stcycl(cl: u32, wl: u32) -> u32 {
    code(0x01, 0, wl << 8 | cl)
}
fn stmod(m: u32) -> u32 {
    code(0x05, 0, m)
}
fn stmask(v: u32) -> Vec<u32> {
    vec![code(0x20, 0, 0), v]
}
fn strow(r: [u32; 4]) -> Vec<u32> {
    let mut v = vec![code(0x30, 0, 0)];
    v.extend(r);
    v
}
fn stcol(c: [u32; 4]) -> Vec<u32> {
    let mut v = vec![code(0x31, 0, 0)];
    v.extend(c);
    v
}
fn mpg(num: u32, addr: u32) -> u32 {
    code(0x4A, num, addr)
}
fn mscal(addr: u32) -> u32 {
    code(0x14, 0, addr)
}

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0u8; MEM])
}

fn put_words(mem: &mut [u8], at: usize, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        mem[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// Normal-mode DMA on channel 1 (padded with NOP words to whole qwords).
fn dma_normal(d: &mut Devices, mem: &mut [u8], words: &[u32]) {
    let mut w = words.to_vec();
    while !w.len().is_multiple_of(4) {
        w.push(0);
    }
    put_words(mem, STREAM_AT, &w);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(mem, ch + 0x20, 4, (w.len() / 4) as u64);
    d.write(mem, ch, 4, 0x101);
    assert_eq!(d.read(mem, ch, 4).unwrap() & 0x100, 0, "STR cleared");
}

fn run(words: &[u32]) -> Devices {
    let (mut d, mut mem) = setup();
    dma_normal(&mut d, &mut mem, words);
    assert!(
        d.vif1.stopped.is_none(),
        "VIF stopped: {:?}",
        d.vif1.stopped
    );
    d
}

fn q(d: &Devices, n: u32) -> [u32; 4] {
    let mut r = [0; 4];
    for (c, x) in r.iter_mut().enumerate() {
        *x = d.vu1.data_read(n * 16 + 4 * c as u32, 4) as u32;
    }
    r
}

fn cat(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut v = a.to_vec();
    v.extend_from_slice(b);
    v
}

// ---- 32-bit formats ---------------------------------------------------

#[test]
fn s32_v2_32_v3_32_v4_32() {
    let d = run(&[unpack(0, 0, false, 2, 0), 1, 0xFFFF_FFFF]);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 1), [0xFFFF_FFFF; 4]);
    assert_eq!(q(&d, 2), [0; 4]);

    let d = run(&[unpack(1, 0, false, 2, 3), 0xA, 0xB, 0xC, 0xD]);
    assert_eq!(q(&d, 3), [0xA, 0xB, 0xA, 0xB]);
    assert_eq!(q(&d, 4), [0xC, 0xD, 0xC, 0xD]);

    let d = run(&[unpack(2, 0, false, 2, 0), 1, 2, 3, 0x11, 0x12, 0x13]);
    assert_eq!(q(&d, 0), [1, 2, 3, 0]);
    assert_eq!(q(&d, 1), [0x11, 0x12, 0x13, 0]);

    let d = run(&[unpack(3, 0, false, 2, 0), 1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(q(&d, 0), [1, 2, 3, 4]);
    assert_eq!(q(&d, 1), [5, 6, 7, 8]);
}

// ---- 16-bit formats ---------------------------------------------------

#[test]
fn v1_16_sign_and_usn() {
    let w = 0x0001_8000;
    let d = run(&[unpack(0, 1, false, 2, 0), w]);
    assert_eq!(q(&d, 0), [0xFFFF_8000; 4]);
    assert_eq!(q(&d, 1), [1; 4]);
    let d = run(&[unpack(0, 1, false, 2, 0x4000), w]);
    assert_eq!(q(&d, 0), [0x8000; 4]);
    assert_eq!(q(&d, 1), [1; 4]);
}

#[test]
fn v2_16_v3_16_v4_16() {
    // V2-16: halves 1, 0x8000, 2, 3
    let w = [0x8000_0001, 0x0003_0002];
    let d = run(&cat(&[unpack(1, 1, false, 2, 0)], &w));
    assert_eq!(q(&d, 0), [1, 0xFFFF_8000, 1, 0xFFFF_8000]);
    assert_eq!(q(&d, 1), [2, 3, 2, 3]);
    let d = run(&cat(&[unpack(1, 1, false, 2, 0x4000)], &w));
    assert_eq!(q(&d, 0), [1, 0x8000, 1, 0x8000]);

    // V3-16: halves 1, 0x8000, 3 | 4, 5, 6 -> 3 words
    let w = [0x8000_0001, 0x0004_0003, 0x0006_0005];
    let d = run(&cat(&[unpack(2, 1, false, 2, 0)], &w));
    assert_eq!(q(&d, 0), [1, 0xFFFF_8000, 3, 0]);
    assert_eq!(q(&d, 1), [4, 5, 6, 0]);
    let d = run(&cat(&[unpack(2, 1, false, 2, 0x4000)], &w));
    assert_eq!(q(&d, 0), [1, 0x8000, 3, 0]);

    // V4-16: halves 1, 0x8000, 3, 4 | 5, 6, 7, 0xFFFF
    let w = [0x8000_0001, 0x0004_0003, 0x0006_0005, 0xFFFF_0007];
    let d = run(&cat(&[unpack(3, 1, false, 2, 0)], &w));
    assert_eq!(q(&d, 0), [1, 0xFFFF_8000, 3, 4]);
    assert_eq!(q(&d, 1), [5, 6, 7, 0xFFFF_FFFF]);
    let d = run(&cat(&[unpack(3, 1, false, 2, 0x4000)], &w));
    assert_eq!(q(&d, 1), [5, 6, 7, 0xFFFF]);
}

// ---- 8-bit formats ----------------------------------------------------

#[test]
fn v1_v2_v3_v4_8() {
    // V1-8: bytes 1, 0x80, 3, 0xFF
    let w = 0xFF03_8001;
    let d = run(&[unpack(0, 2, false, 4, 0), w]);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 1), [0xFFFF_FF80; 4]);
    assert_eq!(q(&d, 2), [3; 4]);
    assert_eq!(q(&d, 3), [0xFFFF_FFFF; 4]);
    let d = run(&[unpack(0, 2, false, 4, 0x4000), w]);
    assert_eq!(q(&d, 1), [0x80; 4]);
    assert_eq!(q(&d, 3), [0xFF; 4]);

    // V2-8: bytes 1, 0x7F, 2, 0x80
    let w = 0x8002_7F01;
    let d = run(&[unpack(1, 2, false, 2, 0), w]);
    assert_eq!(q(&d, 0), [1, 0x7F, 1, 0x7F]);
    assert_eq!(q(&d, 1), [2, 0xFFFF_FF80, 2, 0xFFFF_FF80]);
    let d = run(&[unpack(1, 2, false, 2, 0x4000), w]);
    assert_eq!(q(&d, 1), [2, 0x80, 2, 0x80]);

    // V3-8: bytes 1,2,3 | 4,5,0x80 (6 bytes = 2 words)
    let w = [0x0403_0201, 0x0000_8005];
    let d = run(&cat(&[unpack(2, 2, false, 2, 0)], &w));
    assert_eq!(q(&d, 0), [1, 2, 3, 0]);
    assert_eq!(q(&d, 1), [4, 5, 0xFFFF_FF80, 0]);
    let d = run(&cat(&[unpack(2, 2, false, 2, 0x4000)], &w));
    assert_eq!(q(&d, 1), [4, 5, 0x80, 0]);

    // V4-8: bytes 1,2,3,0x80 | 5,6,7,8
    let w = [0x8003_0201, 0x0807_0605];
    let d = run(&cat(&[unpack(3, 2, false, 2, 0)], &w));
    assert_eq!(q(&d, 0), [1, 2, 3, 0xFFFF_FF80]);
    assert_eq!(q(&d, 1), [5, 6, 7, 8]);
    let d = run(&cat(&[unpack(3, 2, false, 2, 0x4000)], &w));
    assert_eq!(q(&d, 0), [1, 2, 3, 0x80]);
}

#[test]
fn v4_5() {
    // elem0 = 0xFC1F: R = 0x1F<<3, G = 0, B = 0x1F<<3, A = 1<<7
    // elem1 = 0x0C41: R = 1<<3, G = 2<<3, B = 3<<3, A = 0
    let d = run(&[unpack(3, 3, false, 2, 0), 0x0C41_FC1F]);
    assert_eq!(q(&d, 0), [0xF8, 0, 0xF8, 0x80]);
    assert_eq!(q(&d, 1), [0x08, 0x10, 0x18, 0]);
    // USN does not change V4-5
    let d = run(&[unpack(3, 3, false, 2, 0x4000), 0x0C41_FC1F]);
    assert_eq!(q(&d, 0), [0xF8, 0, 0xF8, 0x80]);
}

// ---- word-boundary padding, NUM, wrap, FLG ----------------------------

#[test]
fn odd_sized_v3_8_pads_to_word_and_next_code_is_read() {
    // 3 elements * 3 bytes = 9 bytes -> 3 words; then MARK 0x1234.
    // bytes 1..=9: word0 = 1,2,3,4  word1 = 5,6,7,8  word2 = 9 (+ 3 pad)
    let w = [
        unpack(2, 2, false, 3, 0),
        0x0403_0201,
        0x0807_0605,
        0x0000_0009,
        code(0x07, 0, 0x1234),
    ];
    let d = run(&w);
    assert_eq!(q(&d, 0), [1, 2, 3, 0]);
    assert_eq!(q(&d, 1), [4, 5, 6, 0]);
    assert_eq!(q(&d, 2), [7, 8, 9, 0]);
    assert_eq!(d.vif1.mark, 0x1234);
}

#[test]
fn num_zero_means_256() {
    let mut w = vec![unpack(0, 0, false, 0, 0)];
    w.extend(1..=256u32);
    let d = run(&w);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 255), [256; 4]);
    assert_eq!(q(&d, 256), [0; 4], "257th qword untouched");
}

#[test]
fn addr_wraps_at_1024() {
    let d = run(&[unpack(0, 0, false, 4, 1022), 1, 2, 3, 4]);
    assert_eq!(q(&d, 1022), [1; 4]);
    assert_eq!(q(&d, 1023), [2; 4]);
    assert_eq!(q(&d, 0), [3; 4]);
    assert_eq!(q(&d, 1), [4; 4]);
}

#[test]
fn flg_adds_tops_after_base_offset_and_after_mscal() {
    // BASE 0x100, OFFSET 0x40 -> TOPS = BASE = 0x100.
    let w = [
        code(0x03, 0, 0x100),
        code(0x02, 0, 0x40),
        unpack(0, 0, false, 1, 0x8000 | 0x10),
        7,
        unpack(0, 0, false, 1, 0x10), // no FLG: absolute
        8,
    ];
    let d = run(&w);
    assert_eq!(q(&d, 0x110), [7; 4]);
    assert_eq!(q(&d, 0x10), [8; 4]);

    // One MSCAL of a trivial E-bit program flips the buffer:
    // TOPS = BASE + OFST = 0x140.
    let w = [
        code(0x03, 0, 0x100),
        code(0x02, 0, 0x40),
        mpg(2, 0),
        NOP_L,
        NOP_U | BIT_E,
        NOP_L,
        NOP_U,
        mscal(0),
        unpack(0, 0, false, 1, 0x8000 | 0x10),
        9,
    ];
    let d = run(&w);
    assert_eq!(d.vif1.vu_runs, 1);
    assert_eq!(q(&d, 0x150), [9; 4]);
    assert_eq!(q(&d, 0x110), [0; 4]);
}

// ---- cycle addressing -------------------------------------------------

#[test]
fn skipping_write_cl4_wl2() {
    // n -> (n/2)*4 + n%2 : 0, 1, 4, 5
    let d = run(&[stcycl(4, 2), unpack(0, 0, false, 4, 0), 1, 2, 3, 4]);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 1), [2; 4]);
    assert_eq!(q(&d, 2), [0; 4]);
    assert_eq!(q(&d, 3), [0; 4]);
    assert_eq!(q(&d, 4), [3; 4]);
    assert_eq!(q(&d, 5), [4; 4]);
    assert_eq!(q(&d, 6), [0; 4]);
}

#[test]
fn skipping_write_with_addr_offset() {
    let d = run(&[stcycl(3, 1), unpack(0, 0, false, 3, 10), 1, 2, 3]);
    assert_eq!(q(&d, 10), [1; 4]);
    assert_eq!(q(&d, 13), [2; 4]);
    assert_eq!(q(&d, 16), [3; 4]);
    assert_eq!(q(&d, 11), [0; 4]);
}

#[test]
fn zero_cycle_acts_as_cl1_wl1() {
    // default (0,0) and explicit zeros both behave like CL = WL = 1
    let d = run(&[unpack(0, 0, false, 3, 0), 1, 2, 3]);
    assert_eq!((q(&d, 0), q(&d, 1), q(&d, 2)), ([1; 4], [2; 4], [3; 4]));
    let d = run(&[stcycl(0, 0), unpack(0, 0, false, 3, 0), 1, 2, 3]);
    assert_eq!((q(&d, 0), q(&d, 1), q(&d, 2)), ([1; 4], [2; 4], [3; 4]));
}

#[test]
fn filling_write_cl2_wl4() {
    let row = [0xA0, 0xA1, 0xA2, 0xA3];
    let mut w = strow(row);
    w.push(stcycl(2, 4));
    w.push(unpack(0, 0, false, 6, 0));
    w.extend([1, 2, 3, 4]); // only n%4 < 2 read: n=0,1,4,5
    let d = run(&w);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 1), [2; 4]);
    assert_eq!(q(&d, 2), row);
    assert_eq!(q(&d, 3), row);
    assert_eq!(q(&d, 4), [3; 4]);
    assert_eq!(q(&d, 5), [4; 4]);
}

#[test]
fn filling_write_not_modified_by_mode() {
    // mode 1 (offset): data elements get + ROW, fill qwords stay ROW.
    let row = [10, 20, 30, 40];
    let mut w = strow(row);
    w.extend([stcycl(1, 2), stmod(1), unpack(3, 0, false, 4, 0)]);
    w.extend([1, 2, 3, 4, 5, 6, 7, 8]); // n=0, n=2 read (n%2 < 1)
    let d = run(&w);
    assert_eq!(q(&d, 0), [11, 22, 33, 44]);
    assert_eq!(q(&d, 1), row);
    assert_eq!(q(&d, 2), [15, 26, 37, 48]);
    assert_eq!(q(&d, 3), row);
}

// ---- mask -------------------------------------------------------------

#[test]
fn mask_fields_data_row_col_protect() {
    // Fill qword 0 with old data, then masked unpack: c0 data, c1 ROW,
    // c2 COL[0], c3 write-protect = fields 0,1,2,3 = 0b11_10_01_00 = 0xE4.
    let mut w = vec![unpack(3, 0, false, 1, 0), 0x11, 0x22, 0x33, 0x44];
    w.extend(strow([100, 101, 102, 103]));
    w.extend(stcol([200, 201, 202, 203]));
    w.extend(stmask(0xE4));
    w.extend([unpack(3, 0, true, 1, 0), 0xA, 0xB, 0xC, 0xD]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [0xA, 101, 200, 0x44]);
}

#[test]
fn mask_ignored_without_m_bit() {
    let mut w = stmask(0xFFFF_FFFF);
    w.extend([unpack(3, 0, false, 1, 0), 1, 2, 3, 4]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [1, 2, 3, 4]);
}

#[test]
fn mask_col_index_follows_cycle_position_capped_at_3() {
    // CL = WL = 6: write n at ADDR + n, p = min(n, 3). Fields of p = 2 and
    // p = 3 all "COL" (2): bits 16..23 and 24..31 = 0xAA each.
    let mut w = stcol([10, 20, 30, 40]);
    w.push(stcycl(6, 6));
    w.extend(stmask(0xAAAA_0000));
    w.push(unpack(0, 0, true, 6, 0));
    w.extend([1, 2, 3, 4, 5, 6]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [1; 4]);
    assert_eq!(q(&d, 1), [2; 4]);
    assert_eq!(q(&d, 2), [30; 4]); // COL[2] in every component
    assert_eq!(q(&d, 3), [40; 4]); // COL[3]
    assert_eq!(q(&d, 4), [40; 4]); // p capped at 3
    assert_eq!(q(&d, 5), [40; 4]);
}

#[test]
fn mask_protect_keeps_old_data_across_cycle() {
    // First fill qwords 0..2 with 0x77, then masked unpack with WL=2:
    // p0 all protect (0xFF), p1 all data (0). n=0 protected, n=1 written.
    // A write with every field masked reads no element (real PS2, the
    // ps2autotests unpack test shows it for COL fields), so the first data
    // element goes to n=1.
    let mut w = vec![unpack(0, 0, false, 3, 0), 0x77, 0x77, 0x77];
    w.push(stcycl(2, 2));
    w.extend(stmask(0x0000_00FF));
    w.extend([unpack(0, 0, true, 2, 0), 5, 6]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [0x77; 4]); // protected
    assert_eq!(q(&d, 1), [5; 4]); // data (the first element, n=1)
    assert_eq!(q(&d, 2), [0x77; 4]);
}

// ---- mode -------------------------------------------------------------

#[test]
fn mode_offset_adds_row() {
    let mut w = strow([1, 2, 3, 4]);
    w.extend([stmod(1), unpack(3, 0, false, 2, 0)]);
    w.extend([10, 20, 30, 40, 100, 200, 300, 400]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [11, 22, 33, 44]);
    assert_eq!(q(&d, 1), [101, 202, 303, 404]); // ROW itself not changed
    assert_eq!(d.vif1.row, [1, 2, 3, 4]);
}

#[test]
fn mode_difference_accumulates_across_writes_and_unpacks() {
    let mut w = strow([1, 2, 3, 4]);
    w.extend([stmod(2), unpack(3, 0, false, 2, 0)]);
    w.extend([10, 20, 30, 40, 100, 200, 300, 400]);
    w.extend([unpack(3, 0, false, 1, 2), 1, 1, 1, 1]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [11, 22, 33, 44]);
    assert_eq!(q(&d, 1), [111, 222, 333, 444]);
    assert_eq!(q(&d, 2), [112, 223, 334, 445]);
    assert_eq!(d.vif1.row, [112, 223, 334, 445]);
}

#[test]
fn mode_applies_to_data_fields_only_with_mask() {
    // mask p0: c0 data, c1 ROW (1), c2 data, c3 data = 0b01_00 << 0 = 0x04
    let mut w = strow([1, 2, 3, 4]);
    w.extend(stmask(0x04));
    w.extend([stmod(1), unpack(3, 0, true, 1, 0), 10, 20, 30, 40]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [11, 2, 33, 44]);

    // difference: the ROW-selected component neither adds nor updates.
    let mut w = strow([1, 2, 3, 4]);
    w.extend(stmask(0x04));
    w.extend([stmod(2), unpack(3, 0, true, 1, 0), 10, 20, 30, 40]);
    let d = run(&w);
    assert_eq!(q(&d, 0), [11, 2, 33, 44]);
    assert_eq!(d.vif1.row, [11, 2, 33, 44]);
}

// ---- transports -------------------------------------------------------

fn mixed_stream() -> Vec<u32> {
    // skipping write CL 3 WL 2, V3-16, mode 1, mask: p0 c3 = ROW (1)
    let mut w = strow([5, 6, 7, 8]);
    w.extend([stcycl(3, 2), stmod(1)]);
    w.extend(stmask(0x40));
    w.push(unpack(2, 1, true, 4, 0x20));
    // 4 elements * 3 halves = 12 halves = 6 words
    w.extend([
        0x0002_0001,
        0x0004_0003,
        0x0006_0005,
        0x0008_0007,
        0x000A_0009,
        0x8000_000B,
    ]);
    w.push(code(0x07, 0, 0x42));
    w
}

#[test]
fn mixed_stream_known_values() {
    let d = run(&mixed_stream());
    // n -> 0x20 + (n/2)*3 + n%2 : 0x20, 0x21, 0x23, 0x24.
    // halves: e0 = 1,2,3  e1 = 4,5,6  e2 = 7,8,9  e3 = 10,11,0x8000(-32768)
    // data + ROW (5,6,7); w: data 0 + ROW[3] = 8 (mode applies to w), except
    // n = 0 (p = 0) where the mask selects ROW[3] = 8 directly: same value.
    assert_eq!(q(&d, 0x20), [6, 8, 10, 8]);
    assert_eq!(q(&d, 0x21), [9, 11, 13, 8]);
    assert_eq!(q(&d, 0x23), [12, 14, 16, 8]);
    assert_eq!(q(&d, 0x24), [15, 17, 7u32.wrapping_sub(32768), 8]);
    assert_eq!(d.vif1.mark, 0x42);
}

#[test]
fn split_across_dma_transfers_equals_one() {
    let w = mixed_stream();
    let (mut a, mut ma) = setup();
    dma_normal(&mut a, &mut ma, &w);
    // every qword its own transfer, and one split in the middle of the data
    let (mut b, mut mb) = setup();
    for chunk in w.chunks(4) {
        dma_normal(&mut b, &mut mb, chunk);
    }
    let (mut c, mut mc) = setup();
    dma_normal(&mut c, &mut mc, &w[..12]);
    dma_normal(&mut c, &mut mc, &w[12..]);
    for x in [&b, &c] {
        assert_eq!(a.vif1, x.vif1);
        assert_eq!(a.vu1, x.vu1);
    }
    assert_eq!(c.dma_transfers[DMA_VIF1], 2);
    assert_ne!(q(&c, 0x20), [0; 4]);
}

#[test]
fn unpack_through_fifo_window_equals_dma() {
    let w = mixed_stream();
    let (mut a, mut ma) = setup();
    dma_normal(&mut a, &mut ma, &w);

    let (mut b, mut mb) = setup();
    let mut padded = w.clone();
    while !padded.len().is_multiple_of(2) {
        padded.push(0);
    }
    for pair in padded.chunks(2) {
        let v = pair[0] as u64 | (pair[1] as u64) << 32;
        b.write(&mut mb, VIF1_FIFO, 8, v);
    }
    assert!(b.vif1.stopped.is_none());
    assert_eq!(a.vu1, b.vu1);
    assert_eq!(q(&b, 0x24), q(&a, 0x24));
    assert_eq!(b.vif1.mark, 0x42);
    assert_eq!(b.vif1.row, a.vif1.row);
}

#[test]
fn unpack_through_fifo_with_4_byte_writes() {
    let (mut b, mut mb) = setup();
    for x in [unpack(1, 0, false, 1, 5), 0x11, 0x22] {
        b.write(&mut mb, VIF1_FIFO, 4, x as u64);
    }
    assert_eq!(q(&b, 5), [0x11, 0x22, 0x11, 0x22]);
}
