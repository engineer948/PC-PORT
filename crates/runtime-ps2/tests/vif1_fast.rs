// SPDX-License-Identifier: GPL-3.0-or-later
//! Bulk VIF1 / DMA paths (`Vif1::words`, block sinks) against the frozen
//! per-word / per-qword reference (`Devices::reference_paths(true)`): random
//! VIFcode streams with every UNPACK format, CL/WL fill and skip modes,
//! masks, STMOD, MPG, DIRECT, MSCAL and i-bit stalls, sent as normal and
//! chain DMA (with TTE) and through the FIFO window, resumed with
//! FBRST.STC. The whole device state must stay identical after every step.

use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, DMA_VIF1, VIF1_FIFO, VIF1_REGS};

const MEM: usize = 1 << 20;
const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;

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

fn code(cmd: u32, num: u32, imm: u32) -> u32 {
    cmd << 24 | num << 16 | imm
}

/// Random VIFcodes with their data words.
fn stream(r: &mut Rng) -> Vec<u32> {
    let (mut cl, mut wl) = (1u32, 1u32);
    let mut mask = 0u32;
    let mut w = vec![code(0x01, 0, 0x0101), code(0x20, 0, 0), 0];
    for _ in 0..60 {
        let ibit = if r.below(8) == 0 { 0x8000_0000 } else { 0 };
        match r.below(10) {
            0 => {
                (cl, wl) = (r.below(5) as u32, r.below(5) as u32);
                w.push(ibit | code(0x01, 0, wl << 8 | cl));
            }
            1 => {
                mask = r.next() as u32;
                w.extend([ibit | code(0x20, 0, 0), mask]);
            }
            2 => {
                w.push(ibit | code(0x30 + r.below(2) as u32, 0, 0));
                w.extend((0..4).map(|_| r.next() as u32));
            }
            3 => w.push(ibit | code(0x05, 0, r.below(3) as u32)),
            4 => {
                // MPG: a short program ending with E (+ delay slot); align.
                while w.len() % 2 == 0 {
                    w.push(0);
                }
                let n = 2 + r.below(6) as u32;
                let at = r.below(64) as u32;
                w.push(ibit | code(0x4A, n, at));
                for k in 0..n {
                    let e = if k == n - 2 { BIT_E } else { 0 };
                    // IADDIU vi1, vi1, k / NOP upper.
                    w.extend([0x08 << 25 | 1 << 16 | 1 << 11 | k, NOP_U | e]);
                }
                w.push(code(0x14, 0, at)); // MSCAL there
                let _ = NOP_L;
            }
            5 => {
                // DIRECT: one A+D packet writing TEXA.
                while !w.len().is_multiple_of(4) {
                    w.push(0);
                }
                w.extend([0, 0, 0, ibit | code(0x50, 0, 2)]);
                w.extend([1 | 1 << 15, 1 << 28, 0xE, 0]); // NLOOP 1, EOP, NREG 1
                w.extend([r.next() as u32, 0, 0x3B, 0]);
            }
            6 => w.push(ibit | code(r.below(4) as u32 + 2, 0, r.below(0x400) as u32)),
            _ => {
                // UNPACK of any valid format.
                let (vn, vl) = loop {
                    let (vn, vl) = (r.below(4) as u32, r.below(4) as u32);
                    if vl != 3 || vn == 3 {
                        break (vn, vl);
                    }
                };
                let m = r.below(2) as u32;
                let num = 1 + r.below(48) as u32;
                let imm =
                    r.below(0x400) as u32 | (r.below(2) as u32) << 14 | (r.below(2) as u32) << 15;
                w.push(ibit | code(0x60 | m << 4 | vn << 2 | vl, num, imm));
                // A write reads no element when it fills (CL < WL) or when
                // all four of its fields are masked (real PS2 rules).
                let reads = (0..num)
                    .filter(|&n| {
                        let p = if wl == 0 { n.min(3) } else { (n % wl).min(3) };
                        let fill = wl != 0 && cl < wl && n % wl >= cl;
                        let all_masked =
                            m == 1 && (0..4).all(|c| (mask >> (2 * (4 * p + c))) & 3 != 0);
                        !(fill || all_masked)
                    })
                    .count() as u32;
                let eb = if vl == 3 {
                    2
                } else {
                    (vn + 1) * (32 >> vl) / 8
                };
                for _ in 0..(reads * eb).div_ceil(4) {
                    w.push(r.next() as u32);
                }
            }
        }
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

/// Kicks the stream on VIF1: normal mode, or a cnt-tag chain cut at random
/// qword boundaries (TTE: the tag's upper half carries two words).
fn kick(d: &mut Devices, mem: &mut [u8], words: &[u32], chain: bool, cuts: &[usize]) {
    let ch = DMA_CHANNELS[DMA_VIF1];
    if !chain {
        put_words(mem, 0x1000, words);
        d.write(mem, ch + 0x10, 4, 0x1000);
        d.write(mem, ch + 0x20, 4, (words.len() / 4) as u64);
        d.write(mem, ch, 4, 0x101);
    } else {
        // The tag's upper half (TTE) carries the next two stream words.
        let mut at = 0x1000usize;
        let mut p = 0;
        let get = |p: usize| words.get(p).copied().unwrap_or(0);
        let mut prev = 0;
        for &c in cuts.iter().chain([&(words.len() / 4)]) {
            let n = c - prev;
            put_words(mem, at, &[n as u32 | 1 << 28, 0, get(p), get(p + 1)]);
            let data: Vec<u32> = (p + 2..p + 2 + 4 * n).map(get).collect();
            put_words(mem, at + 16, &data);
            p += 2 + 4 * n;
            at += 16 + 16 * n;
            prev = c;
        }
        put_words(mem, at, &[7 << 28, 0, get(p), get(p + 1)]);
        d.write(mem, ch + 0x20, 4, 0);
        d.write(mem, ch + 0x30, 4, 0x1000);
        d.write(mem, ch, 4, 0x145);
    }
}

fn same(a: &Devices, b: &mut Devices, what: &str) {
    b.reference_paths(true);
    assert!(*a == *b, "{what}: device state differs");
    b.reference_paths(false);
}

#[test]
fn bulk_vif1_paths_equal_reference() {
    let mut stalls = 0;
    for seed in 1..=40u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut a = Devices::default();
        a.vif1.vu_budget = 1000;
        a.reference_paths(true);
        let mut b = a.clone();
        b.reference_paths(false);
        let (mut ma, mut mb) = (vec![0u8; MEM], vec![0u8; MEM]);
        for round in 0..6 {
            let w = stream(&mut r);
            let what = format!("seed {seed} round {round}");
            let path = r.below(3);
            match path {
                0 | 1 => {
                    let chain = r.below(2) == 0;
                    let q = w.len() / 4;
                    let mut cuts: Vec<usize> = (0..r.below(5))
                        .map(|_| r.below(q as u64) as usize)
                        .collect();
                    cuts.sort();
                    cuts.dedup();
                    kick(&mut a, &mut ma, &w, chain, &cuts);
                    kick(&mut b, &mut mb, &w, chain, &cuts);
                }
                _ => {
                    for pair in w.chunks(2) {
                        let v = pair[0] as u64 | (pair[1] as u64) << 32;
                        a.write(&mut ma, VIF1_FIFO, 8, v);
                        b.write(&mut mb, VIF1_FIFO, 8, v);
                    }
                }
            }
            same(&a, &mut b, &what);
            assert!(
                a.vif1.stopped.is_none(),
                "{what} path {path}: {:x?} stalled {}",
                a.vif1.stopped,
                a.vif1.stalled()
            );
            // Resume i-bit stalls (FBRST.STC) until the transfer is done.
            for _ in 0..200 {
                if !a.vif1.stalled() {
                    break;
                }
                stalls += 1;
                a.write(&mut ma, VIF1_REGS + 0x10, 4, 8);
                b.write(&mut mb, VIF1_REGS + 0x10, 4, 8);
                same(&a, &mut b, &what);
            }
            assert!(
                a.vif1.idle() && !a.vif1.stalled(),
                "{what}: not idle after the round, held {}",
                a.vif1.held.len()
            );
        }
        assert!(ma == mb);
        assert!(
            a.vif1.stopped.is_none(),
            "seed {seed}: {:x?}",
            a.vif1.stopped
        );
        assert!(a.vif1.vu_runs > 0 && a.gs.gif_is_idle());
    }
    assert!(stalls > 100, "{stalls}");
}
