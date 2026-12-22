// SPDX-License-Identifier: GPL-3.0-or-later
//! D105: the VU interpreter keeps every pair of micro memory pre-decoded.
//! Rewriting micro memory between runs — VIF1 MPG, EE stores through the
//! VU1 micro window (physical, kseg1 and kseg0 addresses, word and
//! doubleword stores) and a VIF1 DMA chain — must take effect at the next
//! run. Each run stores a value chosen by the current code at data qword 0;
//! the fast paths and the frozen reference paths must agree.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_VIF1};

const NOP_U: u32 = 0x0000_02FF;
const BIT_E: u32 = 1 << 30;
const STREAM_AT: usize = 0x4000;
const MEM: usize = 1 << 17;

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}
fn mscal(addr: u32) -> u32 {
    code(0x14, 0, addr)
}
fn mpg(num: u32, addr: u32) -> u32 {
    code(0x4A, num, addr)
}
fn iaddiu(it: u32, is: u32, imm: u32) -> u32 {
    0x08 << 25 | it << 16 | is << 11 | imm
}
fn isw_x(it: u32, is: u32, imm: u32) -> u32 {
    0x05 << 25 | 8 << 21 | it << 16 | is << 11 | imm
}

/// vi1 = k; E bit; delay slot stores vi1 at data qword 0 (x word).
fn store_k(k: u32) -> [u32; 4] {
    [iaddiu(1, 0, k), NOP_U | BIT_E, isw_x(1, 0, 0), NOP_U]
}

fn put_words(mem: &mut [u8], at: usize, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        mem[at + 4 * i..at + 4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// Normal-mode VIF1 DMA of `words` (a whole number of qwords).
fn dma(d: &mut Devices, mem: &mut [u8], words: &[u32]) {
    assert_eq!(words.len() % 4, 0);
    put_words(mem, STREAM_AT, words);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(mem, ch + 0x10, 4, STREAM_AT as u64);
    d.write(mem, ch + 0x20, 4, (words.len() / 4) as u64);
    d.write(mem, ch, 4, 0x101);
}

/// MPG of `prog` at pair `at`, then MSCAL there.
fn upload_and_run(d: &mut Devices, mem: &mut [u8], at: u32, prog: &[u32]) {
    let mut w = vec![0, mpg(prog.len() as u32 / 2, at)];
    w.extend_from_slice(prog);
    w.extend([0, mscal(at)]);
    while w.len() % 4 != 0 {
        w.push(0);
    }
    dma(d, mem, &w);
}

fn run_at(d: &mut Devices, mem: &mut [u8], at: u32) {
    dma(d, mem, &[0, 0, 0, mscal(at)]);
}

fn result(d: &Devices) -> u32 {
    d.vu1.data_read(0, 4) as u32
}

/// The whole sequence; returns the value after each run.
fn scenario(reference: bool) -> Vec<u32> {
    let mut d = Devices::default();
    d.reference_paths(reference);
    let mut mem = vec![0u8; MEM];
    let mut out = Vec::new();
    // 1. MPG + MSCAL; a second run of the same (cached) code.
    upload_and_run(&mut d, &mut mem, 0, &store_k(7));
    out.push(result(&d));
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    // 2. MPG over the cached program.
    upload_and_run(&mut d, &mut mem, 0, &store_k(11));
    out.push(result(&d));
    // 3. EE word store through the physical VU1 micro window: pair 0's
    //    lower word becomes "vi1 = 21".
    d.write(&mut mem, 0x1100_8000, 4, iaddiu(1, 0, 21) as u64);
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    // 4. kseg1 mirror, doubleword store (SD/SQ half) of the whole pair 0.
    let pair = iaddiu(1, 0, 33) as u64 | (NOP_U as u64) << 32;
    d.write(&mut mem, 0xB100_8000, 8, pair);
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    // 5. kseg0 mirror, byte store into the immediate (33 -> 0x30 | 1).
    d.write(&mut mem, 0x9100_8000, 1, 0x31);
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    // 6. The E bit moves: pair 1 loses it, pair 2 stores vi1 then pair 3
    //    sets vi1 = 5 with E, its delay slot stores again.
    d.write(&mut mem, 0x1100_8000 + 12, 4, NOP_U as u64);
    let tail = [isw_x(1, 0, 0), NOP_U, iaddiu(1, 0, 5), NOP_U | BIT_E];
    for (i, w) in tail.iter().enumerate() {
        d.write(&mut mem, 0x1100_8000 + 16 + 4 * i as u32, 4, *w as u64);
    }
    d.write(&mut mem, 0x1100_8000 + 32, 4, isw_x(1, 0, 0) as u64);
    d.write(&mut mem, 0x1100_8000 + 36, 4, NOP_U as u64);
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    // 7. A DMA chain (refe tag) carrying MPG + MSCAL at another address.
    let mut words = vec![0, mpg(2, 64)];
    words.extend_from_slice(&store_k(99));
    words.extend([0, mscal(64), 0, 0]);
    let at = 0x6000;
    put_words(&mut mem, 0x7000, &words);
    let qwc = (words.len() / 4) as u64;
    // Tag id 0 = refe: the data at the address, then the chain ends.
    let tag = qwc | 0x7000u64 << 32;
    mem[at..at + 8].copy_from_slice(&tag.to_le_bytes());
    mem[at + 8..at + 16].fill(0);
    let ch = DMA_CHANNELS[DMA_VIF1];
    d.write(&mut mem, ch + 0x30, 4, at as u64);
    d.write(&mut mem, ch, 4, 0x105);
    out.push(result(&d));
    // 8. And the first program again (still decoded, unchanged since 6).
    run_at(&mut d, &mut mem, 0);
    out.push(result(&d));
    out
}

#[test]
fn rewritten_micro_memory_takes_effect_on_the_next_run() {
    let fast = scenario(false);
    assert_eq!(fast, vec![7, 7, 11, 21, 33, 0x31, 5, 99, 5]);
    assert_eq!(scenario(true), fast);
}
