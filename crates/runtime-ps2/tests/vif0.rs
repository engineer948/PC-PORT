// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF0 and the VIF behaviours pinned by the real-PS2 outputs of ps2autotests
//! dma/vif/* (D93). Expected values are hand-computed from raw VIFcode words
//! (not produced through an encoder).

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{
    Devices, DMA_CHANNELS, GIF_STAT, VIF0_FIFO, VIF0_REGS, VIF1_FIFO, VIF1_REGS,
};

const MEM: usize = 1 << 17;
const STREAM_AT: usize = 0x4000;

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0u8; MEM])
}

fn fifo(d: &mut Devices, m: &mut [u8], at: u32, words: &[u32]) {
    for &w in words {
        d.write(m, at, 4, w as u64);
    }
}

fn rd(d: &mut Devices, m: &mut [u8], a: u32) -> u32 {
    d.read(m, a, 4).unwrap() as u32
}

fn q(d: &Devices, vu1: bool, n: u32) -> [u32; 4] {
    let vu = if vu1 { &d.vu1 } else { &d.vu0 };
    let mut r = [0; 4];
    for (c, x) in r.iter_mut().enumerate() {
        *x = vu.data_read(n * 16 + 4 * c as u32, 4) as u32;
    }
    r
}

/// Raw VIFcodes (cmd << 24 | num << 16 | imm), written out by hand.
const STCYCL_4_4: u32 = 0x0100_0404;
const UNPACK_S32_4_AT_0: u32 = 0x6004_0000; // vn 0, vl 0, NUM 4, ADDR 0
const UNPACK_V4_32_NUM2: u32 = 0x6C02_0000; // V4-32, NUM 2
const UNPACK_V4_32_NUM2_M: u32 = 0x7C02_0000; // same with the mask bit
const NOP_I: u32 = 0x8000_0000;
const MARK_I_BEEF: u32 = 0x8700_BEEF;
const STMASK: u32 = 0x2000_0000;
const STCOL: u32 = 0x3100_0000;
const STROW: u32 = 0x3000_0000;

#[test]
fn vif0_fifo_unpack_writes_vu0_data_not_vu1() {
    let (mut d, mut m) = setup();
    fifo(
        &mut d,
        &mut m,
        VIF0_FIFO,
        &[
            STCYCL_4_4,
            UNPACK_S32_4_AT_0,
            0x1337_C0DE,
            0x1337_C1DE,
            0x1337_C2DE,
            0x1337_C3DE,
        ],
    );
    assert_eq!(q(&d, false, 0), [0x1337_C0DE; 4]);
    assert_eq!(q(&d, false, 3), [0x1337_C3DE; 4]);
    assert_eq!(q(&d, true, 0), [0; 4], "VU1 untouched");
    assert_eq!(d.vif1.cl, 0);
    assert_eq!((d.vif0.cl, d.vif0.wl), (4, 4));
    // CYCLE register of VIF0 at 0x10003840
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x40), 0x0404);
    assert_eq!(rd(&mut d, &mut m, VIF1_REGS + 0x40), 0);
}

#[test]
fn vif0_dma_channel_0_feeds_vif0() {
    let (mut d, mut m) = setup();
    let w = [
        STCYCL_4_4,
        UNPACK_S32_4_AT_0,
        0x1337_C0DE,
        0x1337_C1DE,
        0x1337_C2DE,
        0x1337_C3DE,
        0,
        0,
    ];
    for (i, x) in w.iter().enumerate() {
        m[STREAM_AT + 4 * i..STREAM_AT + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
    }
    let ch = DMA_CHANNELS[0];
    d.write(&mut m, ch + 0x10, 4, STREAM_AT as u64);
    d.write(&mut m, ch + 0x20, 4, 2);
    d.write(&mut m, ch, 4, 0x101);
    assert_eq!(rd(&mut d, &mut m, ch) & 0x100, 0);
    assert_eq!(q(&d, false, 1), [0x1337_C1DE; 4]);
    assert_eq!(d.dma_transfers[0], 1);
    assert_eq!(rd(&mut d, &mut m, 0x1000_E010) & 1, 1, "CIS0");
}

#[test]
fn nop_with_i_bit_stalls_with_vps_2_and_raises_vif0_cause_4() {
    let (mut d, mut m) = setup();
    fifo(&mut d, &mut m, VIF0_FIFO, &[STMASK, 0xAAAA_AAAA, NOP_I]);
    fifo(&mut d, &mut m, VIF0_FIFO, &[STMASK, 0xBBBB_BBBB]);
    // INT (bit 11) | VIS (bit 10) | VPS = 2
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS), 0x0C02);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x70), 0xAAAA_AAAA);
    assert_eq!(d.irq_causes & 1 << 4, 1 << 4);
    assert_eq!(d.irq_causes & 1 << 5, 0);
    // FBRST.STC replays the held STMASK
    d.write(&mut m, VIF0_REGS + 0x10, 4, 8);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x70), 0xBBBB_BBBB);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS) & 0xC02, 0);
}

#[test]
fn stmask_with_i_bit_executes_then_stalls() {
    let (mut d, mut m) = setup();
    fifo(
        &mut d,
        &mut m,
        VIF0_FIFO,
        &[STMASK | 0x8000_0000, 0xFFFF_FFFF, STMASK, 0x1234_5678],
    );
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x70), 0xFFFF_FFFF);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS), 0x0C02);
}

#[test]
fn mark_with_i_bit_sets_int_but_does_not_stall() {
    let (mut d, mut m) = setup();
    fifo(
        &mut d,
        &mut m,
        VIF1_FIFO,
        &[MARK_I_BEEF, STMASK, 0xCCCC_CCCC],
    );
    // MRK (bit 6) | INT (bit 11), no VIS, idle
    assert_eq!(rd(&mut d, &mut m, VIF1_REGS), 0x0840);
    assert_eq!(rd(&mut d, &mut m, VIF1_REGS + 0x30), 0xBEEF);
    assert_eq!(rd(&mut d, &mut m, VIF1_REGS + 0x70), 0xCCCC_CCCC);
    assert_eq!(d.irq_causes & 1 << 5, 1 << 5, "the interrupt still fires");
}

#[test]
fn gif_stat_m3p_follows_vif1_mskpath3() {
    let (mut d, mut m) = setup();
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 2, 0);
    fifo(&mut d, &mut m, VIF1_FIFO, &[0x0600_8000]); // MSKPATH3 mask
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 2);
    fifo(&mut d, &mut m, VIF1_FIFO, &[0x0600_0000]); // MSKPATH3 unmask
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 0);
    d.write(&mut m, 0x1000_3010, 4, 1); // GIF_MODE.M3R
    assert_eq!(rd(&mut d, &mut m, GIF_STAT) & 3, 1);
}

#[test]
fn num_register_counts_the_unpack_writes_left_and_is_8_bit_on_vif0() {
    let (mut d, mut m) = setup();
    // UNPACK S32 with NUM = 0 (256 writes), no data yet; then NUM = 255.
    fifo(&mut d, &mut m, VIF0_FIFO, &[0x6000_0000]);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x60), 0, "256 reads as 0");
    fifo(&mut d, &mut m, VIF1_FIFO, &[0x6000_0000]);
    assert_eq!(rd(&mut d, &mut m, VIF1_REGS + 0x60), 256);
    let (mut d, mut m) = setup();
    fifo(&mut d, &mut m, VIF0_FIFO, &[0x60FF_0000]);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x60), 255);
    fifo(&mut d, &mut m, VIF0_FIFO, &[7, 8]);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x60), 253);
}

#[test]
fn zero_wl_masked_writes_use_column_by_write_number_capped_at_3() {
    // STCYCL(CL 1, WL 0): write 0 takes data, the rest fill; mask 0xAAAAAAAA
    // selects the column register for every field. Column of write n is
    // C[min(n, 3)]: x of qwords 0..8 = 1,2,3,4,4,4,4,4.
    let (mut d, mut m) = setup();
    fifo(
        &mut d,
        &mut m,
        VIF0_FIFO,
        &[0x0100_0001, STMASK, 0xAAAA_AAAA, STCOL, 1, 2, 3, 4],
    );
    fifo(&mut d, &mut m, VIF0_FIFO, &[0x7C08_0000, 9, 9, 9, 9]);
    let xs: Vec<u32> = (0..8).map(|n| q(&d, false, n)[0]).collect();
    assert_eq!(xs, vec![1, 2, 3, 4, 4, 4, 4, 4]);
    assert_eq!(q(&d, false, 2), [3; 4]);
}

#[test]
fn power_on_cycle_zero_zero_still_takes_data_for_every_write() {
    let (mut d, mut m) = setup();
    fifo(
        &mut d,
        &mut m,
        VIF0_FIFO,
        &[UNPACK_V4_32_NUM2, 1, 2, 3, 4, 5, 6, 7, 8],
    );
    assert_eq!(q(&d, false, 0), [1, 2, 3, 4]);
    assert_eq!(q(&d, false, 1), [5, 6, 7, 8]);
}

#[test]
fn mode_3_writes_data_and_replaces_row_with_it() {
    let (mut d, mut m) = setup();
    let data = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut w = vec![
        STCYCL_4_4,
        STROW,
        0x1000,
        0x1000,
        0x1000,
        0x1000,
        0x0500_0003,
    ];
    w.push(UNPACK_V4_32_NUM2);
    w.extend(data);
    fifo(&mut d, &mut m, VIF0_FIFO, &w);
    assert_eq!(q(&d, false, 0), [1, 2, 3, 4]);
    assert_eq!(q(&d, false, 1), [5, 6, 7, 8]);
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x100), 5, "R0 = last data");
    assert_eq!(rd(&mut d, &mut m, VIF0_REGS + 0x130), 8, "R3");

    // With the diagonal mask (row fields 01 at components 0,1,2,3 of
    // write 0,1,2,3): write 1 component 1 takes the row, which write 0
    // set to the data component 1 = 2.
    let (mut d, mut m) = setup();
    let mut w = vec![
        STCYCL_4_4,
        STROW,
        0x1000,
        0x1000,
        0x1000,
        0x1000,
        STMASK,
        0x4010_0401,
        0x0500_0003,
    ];
    w.push(UNPACK_V4_32_NUM2_M);
    w.extend(data);
    fifo(&mut d, &mut m, VIF0_FIFO, &w);
    // write 0 (p = 0): component 0 masked with row = 0x1000
    assert_eq!(q(&d, false, 0), [0x1000, 2, 3, 4]);
    // write 1 (p = 1): component 1 masked with row.y, which write 0 set to 2
    assert_eq!(q(&d, false, 1), [5, 2, 7, 8]);
}
