// SPDX-License-Identifier: GPL-3.0-or-later
//! VIF1 integration tests (DECISIONS D62) through the public API: DMA
//! channel 1 on the EE bus feeds VIFcodes to `Vif1`, which loads VU1 micro
//! memory, runs microprograms and passes DIRECT data to the GIF. Expected
//! values are computed by hand from the D62 description, not from the
//! implementation.

use pc_port_arch_mips::interp::Bus;
use pc_port_arch_vu::Stop;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_GIF, DMA_VIF1, GS_DISPFB1};
use pc_port_runtime_ps2::vif::VU1_STEP_BUDGET;

const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;
const REGS: u32 = 0x1000_3C00;
const STREAM_AT: usize = 0x4000;
const MEM: usize = 1 << 17;

// ---- VIFcode builders -------------------------------------------------

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
fn mscal(addr: u32) -> u32 {
    code(0x14, 0, addr)
}
fn mpg(num: u32, addr: u32) -> u32 {
    code(0x4A, num, addr)
}

// ---- VU1 microprogram words ------------------------------------------

fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | it << 16 | is << 11 | imm
}
fn isw_x(it: u32, is: u32, imm: u32) -> u32 {
    0x05 << 25 | 8 << 21 | it << 16 | is << 11 | imm
}
/// Special2 lower op `op` (0x68 XTOP, 0x69 XITOP, 0x6C XGKICK, 0x7C ESIN).
fn special2(op: u32, it: u32, is: u32) -> u32 {
    0x8000_0000 | it << 16 | is << 11 | (op >> 2) << 6 | 0x3C | (op & 3)
}
fn xtop(it: u32) -> u32 {
    special2(0x68, it, 0)
}
fn xitop(it: u32) -> u32 {
    special2(0x69, it, 0)
}
/// B to itself (offset -1 pair); the delay slot runs, then it loops.
const B_SELF: u32 = 0x20 << 25 | 0x7FF;

/// vi1 = 7; vi2 = TOP; store vi1 at qword vi2 (E, delay slot = the store);
/// plus a trailing NOP pair so the program is 4 pairs = 2 qwords.
fn store7_program() -> Vec<u32> {
    vec![
        iaddiu(1, 0, 7),
        NOP_U,
        xtop(2),
        NOP_U | BIT_E,
        isw_x(1, 2, 0),
        NOP_U,
        NOP_L,
        NOP_U,
    ]
}

/// Program for the double-buffer test: qword 0 = TOP, qword 1 = ITOP.
fn top_itop_program() -> Vec<u32> {
    vec![
        xtop(2),
        NOP_U,
        xitop(3),
        NOP_U,
        isw_x(2, 0, 0),
        NOP_U,
        isw_x(3, 0, 1),
        NOP_U | BIT_E,
        NOP_L,
        NOP_U,
        NOP_L,
        NOP_U,
    ]
}

// ---- harness -----------------------------------------------------------

fn setup() -> (Devices, Vec<u8>) {
    (Devices::default(), vec![0u8; MEM])
}

fn pad(mut w: Vec<u32>) -> Vec<u32> {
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

/// Normal-mode DMA (mode 0) of `words` (padded to whole qwords with NOPs).
fn dma_normal(d: &mut Devices, mem: &mut [u8], words: &[u32]) {
    let w = pad(words.to_vec());
    put_words(mem, STREAM_AT, &w);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(mem, ch + 0x20, 4, (w.len() / 4) as u64);
    d.write(mem, ch, 4, 0x101);
    assert_eq!(d.read(mem, ch, 4).unwrap() & 0x100, 0, "STR cleared");
}

/// One source-chain segment: tag id, the two VIFcodes in the tag's upper
/// 64 bits, the data words and (ref tags only) the data address.
struct Seg {
    id: u64,
    codes: [u32; 2],
    data: Vec<u32>,
    addr: u32,
}

fn seg(id: u64, codes: [u32; 2], data: Vec<u32>) -> Seg {
    Seg {
        id,
        codes,
        data,
        addr: 0,
    }
}

/// Writes the chain at `at` and runs it with or without TTE.
fn dma_chain(d: &mut Devices, mem: &mut [u8], at: usize, segs: &[Seg], tte: bool) {
    let mut p = at;
    for s in segs {
        let data = pad(s.data.clone());
        let qwc = (data.len() / 4) as u64;
        let lo = qwc | s.id << 28 | (s.addr as u64) << 32;
        let hi = s.codes[0] as u64 | (s.codes[1] as u64) << 32;
        put_q(mem, p, lo, hi);
        p += 16;
        if s.id == 3 {
            put_words(mem, s.addr as usize, &data);
        } else {
            put_words(mem, p, &data);
            p += data.len() * 4;
        }
    }
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x30, 4, at as u64);
    d.write(mem, ch, 4, 0x105 | if tte { 0x40 } else { 0 });
    assert_eq!(d.read(mem, ch, 4).unwrap() & 0x100, 0, "STR cleared");
}

fn rd(d: &mut Devices, mem: &mut [u8], off: u32) -> u32 {
    d.read(mem, REGS + off, 4).unwrap() as u32
}

fn dq0(d: &Devices) -> u32 {
    d.vu1.data_read(0, 4) as u32
}

// ---- 1. normal-mode DMA, register state --------------------------------

#[test]
fn normal_dma_sets_vif_state_and_mirrored_registers() {
    let (mut d, mut mem) = setup();
    let prog = store7_program();
    let mut w = vec![
        code(0x01, 0, 0x0203), // STCYCL CL 3, WL 2
        code(0x03, 0, 0x155),  // BASE
        code(0x02, 0, 0x0AA),  // OFFSET (TOPS = BASE, DBF = 0)
        code(0x04, 0, 0x2A5),  // ITOP -> ITOPS
        code(0x05, 0, 0x0006), // STMODE: only the low 2 bits -> 2
        code(0x07, 0, 0xBEEF), // MARK
        code(0x20, 0, 0),      // STMASK
        0xA1B2_C3D4,           // mask value
        code(0x30, 0, 0),      // STROW
        0x1111_0001,
        0x2222_0002,
        0x3333_0003,
        0x4444_0004,
        code(0x31, 0, 0), // STCOL
        0x5555_0005,
        0x6666_0006,
        0x7777_0007,
        0x8888_0008,
        mpg(4, 0),
    ];
    w.extend(&prog);
    w.push(mscal(0)); // 19 + 8 + 1 = 28 words = 7 qwords
    assert_eq!(w.len(), 28);
    dma_normal(&mut d, &mut mem, &w);

    let v = &d.vif1;
    assert_eq!((v.cl, v.wl, v.mode, v.mark), (3, 2, 2, 0xBEEF));
    assert_eq!(v.mask, 0xA1B2_C3D4);
    assert_eq!(v.row, [0x1111_0001, 0x2222_0002, 0x3333_0003, 0x4444_0004]);
    assert_eq!(v.col, [0x5555_0005, 0x6666_0006, 0x7777_0007, 0x8888_0008]);
    // MSCAL: ran once with TOP = 0x155; DBF flipped, TOPS = BASE + OFST.
    assert_eq!((v.base, v.ofst, v.itops), (0x155, 0xAA, 0x2A5));
    assert!(v.dbf);
    assert_eq!(v.tops, 0x155 + 0xAA);
    assert_eq!((v.vu_runs, v.vu_stop), (1, None));
    assert!(v.idle() && v.stopped.is_none());
    assert_eq!(d.vu1.data_read(0x155 * 16, 4), 7);

    assert_eq!(rd(&mut d, &mut mem, 0x30), 0xBEEF);
    assert_eq!(rd(&mut d, &mut mem, 0x40), 3 | 2 << 8);
    assert_eq!(rd(&mut d, &mut mem, 0x50), 2);
    assert_eq!(rd(&mut d, &mut mem, 0x70), 0xA1B2_C3D4);
    assert_eq!(rd(&mut d, &mut mem, 0x80), mscal(0)); // CODE
    assert_eq!(rd(&mut d, &mut mem, 0x90), 0x2A5);
    assert_eq!(rd(&mut d, &mut mem, 0xA0), 0x155);
    assert_eq!(rd(&mut d, &mut mem, 0xB0), 0xAA);
    assert_eq!(rd(&mut d, &mut mem, 0xC0), 0x155 + 0xAA);
    assert_eq!(rd(&mut d, &mut mem, 0xD0), 0x2A5); // ITOP seen by VU1
    assert_eq!(rd(&mut d, &mut mem, 0xE0), 0x155); // TOP seen by VU1
    for (i, x) in [0x1111_0001u32, 0x2222_0002, 0x3333_0003, 0x4444_0004]
        .into_iter()
        .enumerate()
    {
        assert_eq!(rd(&mut d, &mut mem, 0x100 + 0x10 * i as u32), x);
    }
    for (i, x) in [0x5555_0005u32, 0x6666_0006, 0x7777_0007, 0x8888_0008]
        .into_iter()
        .enumerate()
    {
        assert_eq!(rd(&mut d, &mut mem, 0x140 + 0x10 * i as u32), x);
    }
    let stat = rd(&mut d, &mut mem, 0);
    assert_eq!(stat & 1 << 7, 1 << 7, "DBF");
    assert_eq!(stat & 1 << 13, 0, "no stop");
    assert_eq!(stat & 1, 0, "idle");
}

// ---- 2. source chain with / without TTE --------------------------------

fn chain_segments() -> Vec<Seg> {
    let prog = store7_program();
    let mut s = vec![
        seg(1, [0, mpg(4, 4)], prog), // NOP; MPG 4 pairs at pair 4
        seg(1, [code(0x03, 0, 0x20), code(0x02, 0, 0x10)], vec![]),
    ];
    // ref tag: data elsewhere, carries STMASK + value in its data.
    let mut r = seg(3, [0, 0], vec![code(0x20, 0, 0), 0xCAFE_BABE]);
    r.addr = 0x6000;
    s.push(r);
    s.push(seg(7, [0, mscal(4)], vec![]));
    s
}

#[test]
fn source_chain_with_tte_executes_tag_vifcodes() {
    let (mut d, mut mem) = setup();
    dma_chain(&mut d, &mut mem, 0x2000, &chain_segments(), true);
    let v = &d.vif1;
    assert_eq!(v.vu_runs, 1);
    assert_eq!(v.vu_stop, None);
    assert!(v.stopped.is_none() && v.idle());
    assert_eq!(v.mask, 0xCAFE_BABE);
    assert_eq!((v.base, v.ofst), (0x20, 0x10));
    // BASE/OFFSET from tag 2 apply: TOP of the run = BASE.
    assert_eq!(d.vu1.data_read(0x20 * 16, 4), 7);
    assert_eq!(d.vu1.fetch(4 * 8), (iaddiu(1, 0, 7), NOP_U));
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
}

#[test]
fn source_chain_without_tte_ignores_tag_vifcodes() {
    let (mut d, mut mem) = setup();
    // ERR.MII: the NOP lower words (bit 31 set) read as VIFcodes would
    // otherwise stall on their i-bit (D63).
    d.write(&mut mem, REGS + 0x20, 4, 1);
    dma_chain(&mut d, &mut mem, 0x2000, &chain_segments(), false);
    let v = &d.vif1;
    // The tags' MPG/MSCAL never ran; the data qwords were read as VIFcodes
    // (the program has an E-bit upper word 0x4000_02FF = unknown cmd 0x40).
    assert_eq!(v.vu_runs, 0);
    assert_eq!(d.vu1.fetch(4 * 8), (0, 0));
    assert_eq!((v.base, v.ofst), (0, 0));
    assert_eq!(d.vu1.data_read(0x20 * 16, 4), 0);
    assert_eq!(v.stopped, Some(NOP_U | BIT_E));
}

// ---- 3. packets split across DMA transfers ------------------------------

#[test]
fn packet_split_across_transfers_equals_one_transfer() {
    let mut w = vec![
        code(0x30, 0, 0),
        0xA0,
        0xA1,
        0xA2,
        0xA3,
        code(0x03, 0, 0x40),
        code(0x02, 0, 0x08),
        mpg(4, 2),
    ];
    w.extend(store7_program());
    w.push(mscal(2));
    w.push(code(0x07, 0, 0x1234));
    let w = pad(w); // 7 + 8 + 2 = 17 -> 20 words = 5 qwords
    assert_eq!(w.len(), 20);

    let (mut a, mut ma) = setup();
    dma_normal(&mut a, &mut ma, &w);

    let (mut b, mut mb) = setup();
    for q in w.chunks(4) {
        dma_normal(&mut b, &mut mb, q); // splits inside STROW and MPG data
    }
    assert_eq!(a.vif1, b.vif1);
    assert_eq!(a.vu1, b.vu1);
    assert_eq!(a.vif1.row, [0xA0, 0xA1, 0xA2, 0xA3]);
    assert_eq!(a.vif1.mark, 0x1234);
    assert_eq!((b.vif1.vu_runs, b.vif1.vu_stop), (1, None));
    assert_eq!(b.vu1.data_read(0x40 * 16, 4), 7);
    for off in [0, 0x30, 0x50, 0x80, 0x100, 0x110, 0x120, 0x130] {
        assert_eq!(rd(&mut a, &mut ma, off), rd(&mut b, &mut mb, off));
    }
    assert_eq!(b.dma_transfers[DMA_VIF1], 5);
}

// ---- 4. MPG NUM = 0 and address wrap -----------------------------------

#[test]
fn mpg_num_zero_loads_256_pairs() {
    let (mut d, mut mem) = setup();
    let data: Vec<u32> = (0..512u32).map(|i| 0x1000_0000 + i * 3).collect();
    let mut w = vec![0, 0, 0, mpg(0, 0)];
    w.extend(&data);
    w.push(code(0x07, 0, 0x77)); // consumed as a code only if MPG took 512
    dma_normal(&mut d, &mut mem, &w);
    for k in 0..256u32 {
        assert_eq!(
            d.vu1.fetch(8 * k),
            (data[2 * k as usize], data[2 * k as usize + 1]),
            "pair {k}"
        );
    }
    assert_eq!(d.vu1.fetch(256 * 8), (0, 0));
    assert_eq!(d.vif1.mark, 0x77);
    assert!(d.vif1.idle());
}

#[test]
fn mpg_address_wraps_in_micro_memory() {
    let (mut d, mut mem) = setup();
    let data = [0x11, 0x12, 0x21, 0x22, 0x31, 0x32, 0x41, 0x42];
    // 2048 pairs in VU1 micro memory: pairs 2046, 2047, then 0, 1.
    let mut w = vec![0, 0, 0, mpg(4, 2046)];
    w.extend(data);
    // imm beyond the memory wraps too: 2051 -> pair 3.
    w.extend([0, 0, 0, mpg(1, 2051), 0x91, 0x92, 0, 0]);
    dma_normal(&mut d, &mut mem, &w);
    assert_eq!(d.vu1.fetch(2046 * 8), (0x11, 0x12));
    assert_eq!(d.vu1.fetch(2047 * 8), (0x21, 0x22));
    assert_eq!(d.vu1.fetch(0), (0x31, 0x32));
    assert_eq!(d.vu1.fetch(8), (0x41, 0x42));
    assert_eq!(d.vu1.fetch(3 * 8), (0x91, 0x92));
}

// ---- 5. DIRECT / DIRECTHL ----------------------------------------------

/// A+D packet: frame setup and one sprite (as in the GIF DMA test).
fn gif_packet() -> Vec<(u64, u64)> {
    vec![
        (6 | 1 << 15 | 1 << 60, 0xE),
        (1 << 16, 0x4C),
        (63 << 16 | 31 << 48, 0x40),
        (6, 0x00),
        (0x00FF_00FF, 0x01),
        ((8 << 4) | (4 << 4) << 16, 0x05),
        ((16 << 4) | (8 << 4) << 16, 0x05),
    ]
}

fn show(d: &mut Devices, mem: &mut [u8]) -> Vec<u8> {
    d.write(mem, 0x1200_0000, 8, 1);
    d.write(mem, GS_DISPFB1, 8, 1 << 9);
    d.write(mem, 0x1200_0080, 8, 63u64 << 32 | 31u64 << 44);
    d.frame().unwrap().rgba
}

fn direct_vs_gif(cmd: u32) {
    let pk = gif_packet();
    // Over GIF DMA channel 2.
    let (mut g, mut gm) = setup();
    for (i, (lo, hi)) in pk.iter().enumerate() {
        put_q(&mut gm, 0x400 + 16 * i, *lo, *hi);
    }
    let gif = DMA_CHANNELS[DMA_GIF];
    g.write(&mut gm, gif + 0x10, 4, 0x400);
    g.write(&mut gm, gif + 0x20, 4, pk.len() as u64);
    g.write(&mut gm, gif, 4, 0x101);

    // Through VIF1: NOPs align the data, MARK after proves the count.
    let (mut d, mut dm) = setup();
    let mut w = vec![0, 0, 0, code(cmd, 0, pk.len() as u32)];
    for (lo, hi) in &pk {
        w.extend([
            *lo as u32,
            (*lo >> 32) as u32,
            *hi as u32,
            (*hi >> 32) as u32,
        ]);
    }
    w.push(code(0x07, 0, 0x4242));
    dma_normal(&mut d, &mut dm, &w);

    assert_eq!(d.gif_log.len(), 7);
    assert_eq!(d.gif_log, g.gif_log);
    assert_eq!(d.vif1.mark, 0x4242);
    assert!(d.vif1.idle());
    assert_eq!(d.gs.prims_drawn, 1);
    assert_eq!(d.gs.prims_drawn, g.gs.prims_drawn);
    let (fd, fg) = (show(&mut d, &mut dm), show(&mut g, &mut gm));
    assert_eq!(fd, fg);
    let px = |x: usize, y: usize| fd[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].to_vec();
    assert_eq!(px(8, 4), [0xFF, 0, 0xFF, 255]);
    assert_eq!(px(16, 8), [0, 0, 0, 255]);
}

#[test]
fn direct_matches_gif_dma() {
    direct_vs_gif(0x50);
}

#[test]
fn directhl_matches_gif_dma() {
    direct_vs_gif(0x51);
}

// ---- 6. double buffering -----------------------------------------------

#[test]
fn double_buffer_top_alternates_and_offset_resets() {
    let (mut d, mut mem) = setup();
    let mut w = vec![
        code(0x03, 0, 0x10), // BASE
        code(0x02, 0, 0x20), // OFFSET
        code(0x04, 0, 7),    // ITOP
        mpg(6, 0),
    ];
    w.extend(top_itop_program());
    w.push(mscal(0));
    dma_normal(&mut d, &mut mem, &w);
    assert_eq!(dq0(&d), 0x10);
    assert_eq!(d.vu1.data_read(16, 4), 7);
    assert_eq!((d.vif1.tops, d.vif1.dbf), (0x30, true));

    dma_normal(&mut d, &mut mem, &[code(0x04, 0, 9), mscal(0)]);
    assert_eq!(dq0(&d), 0x30);
    assert_eq!(d.vu1.data_read(16, 4), 9);
    assert_eq!((d.vif1.tops, d.vif1.dbf), (0x10, false));
    assert_eq!(rd(&mut d, &mut mem, 0xC0), 0x10);

    dma_normal(&mut d, &mut mem, &[mscal(0)]);
    assert_eq!(dq0(&d), 0x10);
    assert_eq!((d.vif1.tops, d.vif1.dbf), (0x30, true));
    assert_eq!(rd(&mut d, &mut mem, 0xE0), 0x10);
    assert_eq!(rd(&mut d, &mut mem, 0xD0), 9);
    assert_eq!(rd(&mut d, &mut mem, 0) & 1 << 7, 1 << 7);

    // OFFSET resets DBF and TOPS = BASE: without it TOP would be 0x30.
    dma_normal(&mut d, &mut mem, &[code(0x02, 0, 0x20), mscal(0)]);
    assert_eq!(dq0(&d), 0x10);
    assert_eq!((d.vif1.tops, d.vif1.dbf), (0x30, true));
    assert_eq!(d.vif1.vu_runs, 4);
    assert_eq!(d.vif1.vu_stop, None);
}

// ---- 7. stops ----------------------------------------------------------

#[test]
fn reserved_unpack_format_stops_the_vif_and_drops_later_words() {
    let (mut d, mut mem) = setup();
    // 0x63 = V1 with vl = 3 (reserved; only V4-5 exists, D63).
    dma_normal(
        &mut d,
        &mut mem,
        &[0, 0, 0, 0x6301_0000, 9, 9, 9, 9, code(0x07, 0, 5)],
    );
    assert_eq!(d.vif1.stopped, Some(0x6301_0000));
    assert_eq!(d.vif1.dropped, 4 + 1 + 3); // 4 data, MARK, 3 padding NOPs
    assert_eq!(d.vif1.mark, 0);
    assert_eq!(rd(&mut d, &mut mem, 0) & 1 << 13, 1 << 13);
    // A later transfer is dropped as well.
    dma_normal(&mut d, &mut mem, &[mscal(0), 0, 0, 0]);
    assert_eq!(d.vif1.dropped, 12);
    assert_eq!(d.vif1.vu_runs, 0);
    // Stop is visible at the register after a unknown code too.
    let (mut e, mut em) = setup();
    dma_normal(&mut e, &mut em, &[code(0x2F, 0, 0)]);
    assert_eq!(e.vif1.stopped, Some(code(0x2F, 0, 0)));
    assert_eq!(rd(&mut e, &mut em, 0) & 1 << 13, 1 << 13);
}

#[test]
fn unimplemented_lower_op_is_recorded_as_vu_stop() {
    let (mut d, mut mem) = setup();
    let xg = special2(0x7C, 0, 1); // ESIN: still unimplemented
    let mut w = vec![0, 0, 0, mpg(1, 0), xg, NOP_U, 0, 0];
    w.push(mscal(0));
    dma_normal(&mut d, &mut mem, &w);
    assert_eq!(d.vif1.vu_runs, 1);
    assert!(
        matches!(d.vif1.vu_stop, Some(Stop::Unimplemented { pc: 0, lower }) if lower == xg),
        "{:?}",
        d.vif1.vu_stop
    );
}

#[test]
fn endless_loop_hits_the_step_limit_quickly() {
    let (mut d, mut mem) = setup();
    let mut w = vec![0, 0, 0, mpg(2, 0), B_SELF, NOP_U, NOP_L, NOP_U];
    w.push(mscal(0));
    // A small budget keeps the debug test fast (the default 1M pairs took
    // ~4 s in debug builds).
    d.vif1.vu_budget = 1000;
    dma_normal(&mut d, &mut mem, &w);
    assert_eq!(d.vif1.vu_stop, Some(Stop::StepLimit));
    assert_eq!(d.vif1.vu_runs, 1);
    assert_eq!(VU1_STEP_BUDGET, 1 << 20);
}

// ---- 8. interrupt bit --------------------------------------------------

#[test]
fn interrupt_bits_stall_until_stc_and_the_dma_resumes() {
    let (mut d, mut mem) = setup();
    let i = 0x8000_0000;
    let mut w = vec![
        i, // NOP with i-bit
        i | code(0x03, 0, 0x155),
        i | code(0x02, 0, 0x10), // OFFSET: TOPS = BASE
        i | code(0x07, 0, 0x99),
        i | code(0x30, 0, 0), // STROW: fires after its 4 data words
        1,
        2,
        3,
        4,
        i | mpg(4, 0),
    ];
    w.extend(store7_program());
    w.push(i | mscal(0));
    let w = pad(w);
    put_words(&mut mem, STREAM_AT, &w);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(&mut mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(&mut mem, ch + 0x20, 4, (w.len() / 4) as u64);
    d.write(&mut mem, ch, 4, 0x101);
    // Stalled after the first NOP, STAT.VIS + INT, cause 5. The whole
    // packet fits the VIF FIFO, so the DMA completes anyway (real PS2,
    // intstall test) with the rest held in the VIF.
    assert_eq!(d.read(&mut mem, ch, 4).unwrap() & 0x100, 0, "DMA done");
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
    assert_eq!(rd(&mut d, &mut mem, 0) & 0xC00, 0xC00);
    assert_eq!(std::mem::take(&mut d.irq_causes), 1 << 5);
    assert_eq!(d.vif1.base, 0, "BASE not reached yet");
    let mut stalls = 1;
    while d.vif1.stalled() {
        d.write(&mut mem, REGS + 0x10, 4, 8); // FBRST.STC
        if d.vif1.stalled() {
            stalls += 1;
            assert_eq!(std::mem::take(&mut d.irq_causes), 1 << 5);
        }
        assert!(stalls < 20);
    }
    // NOP, BASE, OFFSET, STROW, MPG, MSCAL stall; MARK(i) only raises the
    // interrupt (real PS2, intstall test).
    assert_eq!(stalls, 6);
    assert_eq!(rd(&mut d, &mut mem, 0) & 0xC00, 0, "STC clears VIS/INT");
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
    let v = &d.vif1;
    assert!(v.stopped.is_none() && v.idle());
    assert_eq!((v.base, v.mark, v.row), (0x155, 0x99, [1, 2, 3, 4]));
    assert_eq!((v.vu_runs, v.vu_stop), (1, None));
    assert_eq!(d.vu1.data_read(0x155 * 16, 4), 7);
    assert_eq!(v.ofst, 0x10);
    assert_eq!(rd(&mut d, &mut mem, 0xA0), 0x155);
}

#[test]
fn stalled_vif_fifo_overflow_suspends_the_dma_until_stc() {
    // The FIFO holds 16 qwords (64 words) beyond the stalling code: the DMA
    // pushes the stalled qword plus 16 more (17 qwords), then it suspends with STR set and resumes after STC.
    let (mut d, mut mem) = setup();
    let mut w = vec![0x8000_0000u32, 0, 0, 0];
    w.extend(std::iter::repeat_n(0, 4 * 29));
    put_words(&mut mem, STREAM_AT, &w);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(&mut mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(&mut mem, ch + 0x20, 4, 30);
    d.write(&mut mem, ch, 4, 0x101);
    assert_eq!(d.read(&mut mem, ch, 4).unwrap() & 0x100, 0x100);
    assert_eq!(
        d.read(&mut mem, ch + 0x10, 4),
        Some(STREAM_AT as u64 + 16 * 17)
    );
    assert_eq!(d.read(&mut mem, ch + 0x20, 4), Some(13));
    assert_eq!(d.dma_transfers[DMA_VIF1], 0);
    d.write(&mut mem, REGS + 0x10, 4, 8);
    assert_eq!(d.read(&mut mem, ch, 4).unwrap() & 0x100, 0);
    assert_eq!(d.dma_transfers[DMA_VIF1], 1);
    assert!(!d.vif1.stalled());
}

#[test]
fn mark_with_ibit_sets_int_and_cause_but_does_not_stall() {
    let (mut d, mut mem) = setup();
    let w = vec![
        0x8000_0000 | code(0x07, 0, 0xBEEF),
        code(0x20, 0, 0),
        0xCCCC_CCCC,
        0,
    ];
    dma_normal(&mut d, &mut mem, &w);
    assert!(!d.vif1.stalled());
    assert_eq!(std::mem::take(&mut d.irq_causes), 1 << 5);
    assert_eq!(rd(&mut d, &mut mem, 0) & 0xC40, 0x840);
    assert_eq!(rd(&mut d, &mut mem, 0x70), 0xCCCC_CCCC);
}

#[test]
fn stalled_vif_reports_decode_state_and_fbrst_rst_drops_held_words() {
    let (mut d, mut mem) = setup();
    let w = vec![0x8000_0000, code(0x20, 0, 0), 0xAAAA_AAAA, 0];
    dma_normal(&mut d, &mut mem, &w);
    assert_eq!(rd(&mut d, &mut mem, 0), 0xC02);
    assert_eq!(rd(&mut d, &mut mem, 0x70), 0, "STMASK still held");
    d.write(&mut mem, REGS + 0x10, 4, 1); // FBRST.RST
    assert_eq!(rd(&mut d, &mut mem, 0), 0);
    assert!(d.vif1.held.is_empty());
}
