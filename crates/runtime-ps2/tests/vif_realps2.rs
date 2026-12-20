// SPDX-License-Identifier: GPL-3.0-or-later
//! Behaviours confirmed by the real-PS2 outputs of ps2autotests `dma/vif/*`
//! (VIF0, CYCLE/MODE/NUM/GIF_STAT readback, mode 3, WL = 0, all-masked
//! writes). Expected values are written out by hand, not taken from the
//! emulator.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS};

const V0: u32 = 0x1000_3800;
const V1: u32 = 0x1000_3C00;
const F0: u32 = 0x1000_4000;
const F1: u32 = 0x1000_5000;
const VU0_DATA: u32 = 0x1100_4000;
const VU1_DATA: u32 = 0x1100_C000;
const GIF_STAT: u32 = 0x1000_3020;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}

/// Feeds words through the FIFO window, one qword per two 8-byte stores.
fn fifo(d: &mut Devices, mem: &mut [u8], f: u32, words: &[u32]) {
    assert_eq!(words.len() % 4, 0);
    for q in words.chunks(4) {
        let lo = q[0] as u64 | (q[1] as u64) << 32;
        let hi = q[2] as u64 | (q[3] as u64) << 32;
        d.write(mem, f, 8, lo);
        d.write(mem, f + 8, 8, hi);
    }
}

fn rd(d: &mut Devices, mem: &mut [u8], a: u32) -> u32 {
    d.read(mem, a, 4).unwrap() as u32
}

fn vu(d: &mut Devices, mem: &mut [u8], base: u32, word: u32) -> u32 {
    rd(d, mem, base + 4 * word)
}

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0; 1 << 17])
}

#[test]
fn vif0_fifo_unpack_writes_vu0_data_and_vif1_is_untouched() {
    let (mut d, mut m) = setup();
    let w = [
        code(1, 0, 0x0404), // STCYCL 4,4
        code(0x60, 4, 0),   // UNPACK S32 x4 at 0
        0x1337_C0DE,
        0x1337_C1DE,
        0x1337_C2DE,
        0x1337_C3DE,
        0,
        0,
    ];
    fifo(&mut d, &mut m, F0, &w);
    assert_eq!(vu(&mut d, &mut m, VU0_DATA, 0), 0x1337_C0DE);
    assert_eq!(vu(&mut d, &mut m, VU0_DATA, 1), 0x1337_C0DE);
    assert_eq!(vu(&mut d, &mut m, VU0_DATA, 4), 0x1337_C1DE);
    assert_eq!(vu(&mut d, &mut m, VU0_DATA, 12), 0x1337_C3DE);
    assert_eq!(vu(&mut d, &mut m, VU1_DATA, 0), 0);
    // Registers live at 0x1000_3800.
    assert_eq!(rd(&mut d, &mut m, V0 + 0x40), 0x0404);
    assert_eq!(rd(&mut d, &mut m, V1 + 0x40), 0);
}

#[test]
fn vif0_dma_channel0_feeds_vif0_and_raises_intc_4_on_ibit() {
    let (mut d, mut m) = setup();
    let w = [0x8000_0000u32, code(0x20, 0, 0), 0xAAAA_AAAA, 0];
    for (i, x) in w.iter().enumerate() {
        m[0x4000 + 4 * i..0x4000 + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
    let ch = DMA_CHANNELS[0];
    d.write(&mut m, ch + 0x10, 4, 0x4000);
    d.write(&mut m, ch + 0x20, 4, 1);
    d.write(&mut m, ch, 4, 0x101);
    assert_eq!(std::mem::take(&mut d.irq_causes), 1 << 4);
    assert_eq!(rd(&mut d, &mut m, V0), 0xC02);
    assert_eq!(rd(&mut d, &mut m, V1), 0);
    d.write(&mut m, V0 + 0x10, 4, 8); // STC
    assert_eq!(rd(&mut d, &mut m, V0), 0);
    assert_eq!(rd(&mut d, &mut m, V0 + 0x70), 0xAAAA_AAAA);
}

fn unpack_masked_col(d: &mut Devices, m: &mut [u8], f: u32, cl: u32, wl: u32, n: u32) {
    let mut w = vec![
        code(0x31, 0, 0),
        1,
        2,
        3,
        4,
        code(0x20, 0, 0),
        0xAAAA_AAAA,
        code(1, 0, wl << 8 | cl),
        code(0x74, n, 0), // V2-32 masked, at 0
    ];
    w.extend(std::iter::repeat_n(0, (16 - w.len() % 4) % 4));
    fifo(d, m, f, &w);
}

fn col_pattern(d: &mut Devices, m: &mut [u8], base: u32, n: u32) -> Vec<u32> {
    (0..n).map(|q| vu(d, m, base, 4 * q)).collect()
}

#[test]
fn wl_zero_writes_contiguous_with_position_capped_at_3() {
    for f in [(F0, VU0_DATA), (F1, VU1_DATA)] {
        let (mut d, mut m) = setup();
        unpack_masked_col(&mut d, &mut m, f.0, 1, 0, 8);
        assert_eq!(
            col_pattern(&mut d, &mut m, f.1, 9),
            [1, 2, 3, 4, 4, 4, 4, 4, 0]
        );
    }
}

#[test]
fn cl_zero_lays_out_like_cl_below_wl() {
    let (mut d, mut m) = setup();
    unpack_masked_col(&mut d, &mut m, F1, 0, 3, 8);
    assert_eq!(
        col_pattern(&mut d, &mut m, VU1_DATA, 9),
        [1, 2, 3, 1, 2, 3, 1, 2, 0]
    );
}

#[test]
fn cl_above_wl_skips_qwords_between_groups() {
    let (mut d, mut m) = setup();
    unpack_masked_col(&mut d, &mut m, F1, 3, 1, 4);
    assert_eq!(
        col_pattern(&mut d, &mut m, VU1_DATA, 10),
        [1, 0, 0, 1, 0, 0, 1, 0, 0, 1]
    );
    // CYCLE register: WL << 8 | CL.
    assert_eq!(rd(&mut d, &mut m, V1 + 0x40), 0x103);
}

#[test]
fn all_masked_unpack_needs_no_data_words() {
    // 256 S8 writes, every field COL: no data follows, yet all complete and
    // the VIF is back to idle (VPS 0, NUM 0).
    let (mut d, mut m) = setup();
    let w = [
        code(0x31, 0, 0),
        0xFFEE_DDCC,
        0xBBAA_9988,
        0x7766_5544,
        0x3322_1100,
        code(0x20, 0, 0),
        0xAAAA_AAAA,
        code(1, 0, 1),    // CL=1 WL=0
        code(0x72, 0, 0), // S8 masked, NUM 0 = 256
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ];
    fifo(&mut d, &mut m, F1, &w);
    assert_eq!(vu(&mut d, &mut m, VU1_DATA, 4 * 255), 0x3322_1100);
    assert_eq!(vu(&mut d, &mut m, VU1_DATA, 4 * 255 + 3), 0x3322_1100);
    assert_eq!(vu(&mut d, &mut m, VU1_DATA, 0), 0xFFEE_DDCC);
    assert_eq!(rd(&mut d, &mut m, V1) & 3, 0);
    assert_eq!(rd(&mut d, &mut m, V1 + 0x60), 0);
}

#[test]
fn num_register_shows_pending_writes_vif0_8_bits_vif1_9_bits() {
    for (f, r, num256) in [(F0, V0, 0), (F1, V1, 256)] {
        let (mut d, mut m) = setup();
        let mut w = vec![code(1, 0, 0x0404), code(0x62, 1, 0), 0, 0];
        fifo(&mut d, &mut m, f, &w);
        assert_eq!(rd(&mut d, &mut m, r + 0x60), 0, "complete");
        d.write(&mut m, r + 0x10, 4, 1);
        w = vec![0, 0, code(1, 0, 0x0404), code(0x62, 255, 0)];
        fifo(&mut d, &mut m, f, &w);
        assert_eq!(rd(&mut d, &mut m, r + 0x60), 255);
        assert_eq!(rd(&mut d, &mut m, r) & 3, 1, "VPS wait for data");
        d.write(&mut m, r + 0x10, 4, 1);
        w = vec![0, 0, code(1, 0, 0x0404), code(0x62, 0, 0)];
        fifo(&mut d, &mut m, f, &w);
        assert_eq!(rd(&mut d, &mut m, r + 0x60), num256);
    }
}

#[test]
fn mode_3_stores_data_and_latches_it_into_row() {
    let (mut d, mut m) = setup();
    let mut w = vec![
        code(1, 0, 0x0404),
        code(0x30, 0, 0),
        0x1000,
        0x1000,
        0x1000,
        0x1000,
    ];
    w.extend([code(5, 0, 3), code(0x6C, 2, 0)]);
    w.extend([1, 2, 3, 4, 5, 6, 7, 8]);
    fifo(&mut d, &mut m, F1, &w);
    let got: Vec<u32> = (0..8).map(|i| vu(&mut d, &mut m, VU1_DATA, i)).collect();
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7, 8]);
    for i in 0..4 {
        assert_eq!(rd(&mut d, &mut m, V1 + 0x100 + 0x10 * i), 5 + i);
    }
    assert_eq!(rd(&mut d, &mut m, V1 + 0x50), 3);
}

#[test]
fn msk_path3_shows_in_gif_stat_bit1_and_gif_mode_in_bit0() {
    let (mut d, mut m) = setup();
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 0);
    fifo(&mut d, &mut m, F1, &[code(6, 0, 0x8000), 0, 0, 0]);
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 2);
    fifo(&mut d, &mut m, F1, &[code(6, 0, 0), 0, 0, 0]);
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 0);
    d.write(&mut m, 0x1000_3010, 4, 1);
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 1);
}
