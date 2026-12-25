// SPDX-License-Identifier: GPL-3.0-or-later
//! IPU (D125): VLC tables against the standard's code strings, the IDCT
//! against a floating-point IDCT, and every command through the EE bus
//! (registers, FIFO windows, DMA channels 3/4) against the independent
//! oracle decoder in `ipu_ref` fed with streams from the test encoder.

mod ipu_ref;

use ipu_ref::tables::*;
use ipu_ref::*;
use pc_port_arch_mips::interp::Bus;
use pc_port_runtime_ps2::devices::{Devices, DMA_CHANNELS, D_STAT};
use pc_port_runtime_ps2::ipu::bits::{BitIn, NoFeed};
use pc_port_runtime_ps2::ipu::{
    mpeg, vlc, IPU_BP, IPU_CMD, IPU_CTRL, IPU_IN_FIFO, IPU_OUT_FIFO, IPU_TOP,
};

// ------------------------------------------------------------ helpers

fn bitin_from(w: &BitWriter) -> BitIn {
    let mut b = BitIn::default();
    for q in qword_pad(w.bytes(), 2, 0).chunks(16) {
        b.fifo.push_back(q.try_into().unwrap());
    }
    b
}

fn bits(code: &str, pad: char) -> BitIn {
    let mut w = BitWriter::default();
    w.code(code);
    w.code(&pad.to_string().repeat(40));
    bitin_from(&w)
}

/// Simple LCG for reproducible random data.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % (hi - lo + 1) as u32) as i32
    }
}

const MEM: usize = 1 << 20;

/// A device bus with RAM.
struct Rig {
    d: Devices,
    m: Vec<u8>,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            d: Devices::default(),
            m: vec![0; MEM],
        }
    }
    fn w32(&mut self, a: u32, v: u32) {
        assert!(self.d.write(&mut self.m, a, 4, v as u64));
    }
    fn r32(&mut self, a: u32) -> u32 {
        self.d.read(&mut self.m, a, 4).unwrap() as u32
    }
    fn r64(&mut self, a: u32) -> u64 {
        self.d.read(&mut self.m, a, 8).unwrap()
    }
    /// SQ to the input FIFO window (two 8-byte halves).
    fn sq_in(&mut self, q: &[u8]) {
        let lo = u64::from_le_bytes(q[..8].try_into().unwrap());
        let hi = u64::from_le_bytes(q[8..16].try_into().unwrap());
        assert!(self.d.write(&mut self.m, IPU_IN_FIFO, 8, lo));
        assert!(self.d.write(&mut self.m, IPU_IN_FIFO + 8, 8, hi));
    }
    fn feed(&mut self, bytes: &[u8]) {
        for q in bytes.chunks(16) {
            self.sq_in(q);
        }
    }
    /// LQ from the output FIFO window.
    fn lq_out(&mut self) -> [u8; 16] {
        let lo = self.d.read(&mut self.m, IPU_OUT_FIFO, 8).unwrap();
        let hi = self.d.read(&mut self.m, IPU_OUT_FIFO + 8, 8).unwrap();
        let mut q = [0u8; 16];
        q[..8].copy_from_slice(&lo.to_le_bytes());
        q[8..].copy_from_slice(&hi.to_le_bytes());
        q
    }
    fn read_out(&mut self, qw: usize) -> Vec<u8> {
        (0..qw).flat_map(|_| self.lq_out()).collect()
    }
    fn ctrl(&mut self) -> u32 {
        self.r32(IPU_CTRL)
    }
    fn busy(&mut self) -> bool {
        self.ctrl() & 1 << 31 != 0
    }
    /// toIPU DMA, normal mode, from RAM at `at`.
    fn dma_in(&mut self, at: u32, bytes: &[u8]) {
        let b = qword_pad(bytes.to_vec(), 0, 0);
        self.m[at as usize..at as usize + b.len()].copy_from_slice(&b);
        let ch = DMA_CHANNELS[4];
        self.w32(ch + 0x10, at);
        self.w32(ch + 0x20, (b.len() / 16) as u32);
        self.w32(ch, 0x101);
    }
    /// fromIPU DMA, normal mode, to RAM at `at`.
    fn dma_out(&mut self, at: u32, qwc: u32) {
        let ch = DMA_CHANNELS[3];
        self.w32(ch + 0x10, at);
        self.w32(ch + 0x20, qwc);
        self.w32(ch, 0x100);
    }
    fn cmd(&mut self, v: u32) {
        self.w32(IPU_CMD, v);
    }
    fn set_ctrl(&mut self, cfg: &Cfg) {
        let v = cfg.idp << 16
            | (cfg.alt as u32) << 20
            | (cfg.ivf as u32) << 21
            | (cfg.qst as u32) << 22
            | (cfg.mpeg1 as u32) << 23;
        self.w32(IPU_CTRL, v);
    }
    /// SETIQ through the FIFO (matrix in natural order, sent zigzag).
    fn setiq(&mut self, m: &[u8; 64], non_intra: bool) {
        let z = scan(false);
        let bytes: Vec<u8> = z.iter().map(|&j| m[j]).collect();
        self.cmd(5 << 28 | (non_intra as u32) << 27);
        self.feed(&bytes);
        assert!(!self.busy(), "SETIQ done");
    }
    fn irq(&mut self) -> bool {
        std::mem::take(&mut self.d.irq_causes) & 1 << 8 != 0
    }
}

fn idec_cmd(o: &IdecOpts) -> u32 {
    1 << 28
        | o.qsc << 16
        | (o.dtd as u32) << 24
        | (o.sgn as u32) << 25
        | (o.dte as u32) << 26
        | (o.rgb16 as u32) << 27
}

fn bdec_cmd(qsc: u32, dt: bool, dcr: bool, intra: bool) -> u32 {
    2 << 28 | qsc << 16 | (dt as u32) << 25 | (dcr as u32) << 26 | (intra as u32) << 27
}

fn s16(bytes: &[u8]) -> Vec<i32> {
    bytes
        .chunks(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
        .collect()
}

fn assert_close(got: &[i32], want: &[i32], tol: i32, what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(
            (g - w).abs() <= tol,
            "{what}: sample {i}: got {g}, want {w} (±{tol})"
        );
    }
}

// ------------------------------------------------------- VLC round trips

#[test]
fn dct_tables_match_the_standard_code_strings() {
    let f = &mut NoFeed;
    let check = |code: &str, one: bool, first: bool, run: u8, level: u8| {
        // Every following bit pattern (sign, padding) must decode the same.
        for (sign, pad) in [('0', '0'), ('0', '1'), ('1', '0'), ('1', '1')] {
            let mut b = bits(&format!("{code}{sign}"), pad);
            let d = vlc::dct_code(&mut b, &mut NoFeed, first, one).unwrap();
            assert_eq!(
                (d.run, d.level, d.len as usize),
                (run, level, code.len()),
                "code {code} one={one} first={first} sign {sign} pad {pad}"
            );
        }
    };
    for &(c, r, l) in B14 {
        check(c, false, false, r, l);
        if !c.starts_with('1') {
            check(c, false, true, r, l);
        }
    }
    for (c, r, l) in b15() {
        check(c, true, false, r, l);
    }
    check("10", false, false, vlc::RUN_EOB, 0);
    check("0110", true, false, vlc::RUN_EOB, 0);
    check("1", false, true, 0, 1);
    for one in [false, true] {
        check("000001", one, false, vlc::RUN_ESCAPE, 0);
    }
    // 0000 0000 0000 1xxx is not a code: read as an end of block, length 0.
    let mut b = bits("0000000000001", '1');
    assert_eq!(
        vlc::dct_code(&mut b, f, false, false).unwrap().run,
        vlc::RUN_EOB
    );
}

#[test]
fn dc_size_tables_and_differentials_round_trip() {
    for chroma in [false, true] {
        for size in 0..=11u32 {
            let ds: Vec<i32> = if size == 0 {
                vec![0]
            } else {
                let lo = 1 << (size - 1);
                let hi = (1 << size) - 1;
                vec![lo, hi, -lo, -hi]
            };
            for d in ds {
                let mut w = BitWriter::default();
                put_dc(&mut w, d, chroma);
                let n = w.bits.len();
                let mut b = bitin_from(&w);
                assert_eq!(
                    vlc::dc_diff(&mut b, &mut NoFeed, chroma),
                    Some(d),
                    "chroma {chroma} d {d}"
                );
                assert_eq!(b.bp as usize, n, "all bits consumed");
            }
        }
    }
}

#[test]
fn macroblock_tables_round_trip() {
    let f = &mut NoFeed;
    for (i, c) in MBA.iter().enumerate() {
        let mut b = bits(c, '0');
        assert_eq!(
            vlc::mba_code(&mut b, f),
            Some(vlc::Mba::Inc(i as u8, c.len() as u8)),
            "{c}"
        );
        let mut b = bits(c, '1');
        assert_eq!(
            vlc::mba_code(&mut b, f),
            Some(vlc::Mba::Inc(i as u8, c.len() as u8))
        );
    }
    assert_eq!(
        vlc::mba_code(&mut bits(MBA_ESCAPE, '0'), f),
        Some(vlc::Mba::Escape)
    );
    assert_eq!(
        vlc::mba_code(&mut bits("00000001111", '0'), f),
        Some(vlc::Mba::Stuffing)
    );
    assert_eq!(
        vlc::mba_code(&mut bits("0000000000000001", '0'), f),
        Some(vlc::Mba::Invalid)
    );
    for (pct, t) in [(1, MB_I), (2, MB_P), (3, MB_B)] {
        for &(c, flags) in t {
            for pad in ['0', '1'] {
                let got = vlc::mb_type_code(&mut bits(c, pad), f, pct).unwrap();
                assert_eq!(got, (flags, c.len() as u32), "pct {pct} code {c}");
            }
        }
    }
    for &(c, p) in CBP {
        for pad in ['0', '1'] {
            assert_eq!(
                vlc::cbp_code(&mut bits(c, pad), f),
                Some((p, c.len() as u32)),
                "cbp {c}"
            );
        }
    }
    for (m, c) in MOTION.iter().enumerate() {
        for neg in [false, true] {
            if m == 0 && neg {
                continue;
            }
            let code = if m == 0 {
                c.to_string()
            } else {
                format!("{c}{}", neg as u8)
            };
            let want = if neg { -(m as i32) } else { m as i32 };
            assert_eq!(
                vlc::motion_code(&mut bits(&code, '1'), f),
                Some((want, code.len() as u32))
            );
        }
    }
    for &(c, v) in DMV {
        assert_eq!(
            vlc::dmv_code(&mut bits(c, '1'), f),
            Some((v, c.len() as u32))
        );
    }
}

#[test]
fn scan_tables_match_the_standard_figures() {
    let z: Vec<usize> = mpeg::SCAN_ZIGZAG.iter().map(|&x| x as usize).collect();
    let a: Vec<usize> = mpeg::SCAN_ALT.iter().map(|&x| x as usize).collect();
    assert_eq!(z, scan(false));
    assert_eq!(a, scan(true));
}

// ----------------------------------------------------------------- IDCT

/// IEEE 1180-1990 style accuracy test: random pixel blocks in [-L, H],
/// forward DCT in double precision, rounded and clipped coefficients; the
/// integer IDCT against the floating-point one.
#[test]
fn integer_idct_meets_ieee_1180_limits() {
    let mut rng = Rng(1);
    for (l, h) in [(256, 255), (5, 5), (300, 300)] {
        for sign in [1, -1] {
            let n = 1000;
            let mut sum_err = [0i64; 64];
            let mut sum_sq = [0i64; 64];
            for _ in 0..n {
                let px: [i32; 64] = std::array::from_fn(|_| sign * rng.range(-l, h));
                let f = float_fdct(&px).map(|v| (v.round() as i32).clamp(-2048, 2047));
                let want = float_idct_raw(&f).map(|v| (v.round() as i32).clamp(-256, 255));
                let got = mpeg::idct(&f).map(|v| (v as i32).clamp(-256, 255));
                for i in 0..64 {
                    let e = (got[i] - want[i]) as i64;
                    assert!(e.abs() <= 1, "peak error {e} (L={l} H={h})");
                    sum_err[i] += e;
                    sum_sq[i] += e * e;
                }
            }
            let nf = n as f64;
            for i in 0..64 {
                assert!((sum_sq[i] as f64 / nf) <= 0.06, "pixel mse");
                assert!((sum_err[i] as f64 / nf).abs() <= 0.015, "pixel mean error");
            }
            let tot_sq: i64 = sum_sq.iter().sum();
            let tot: i64 = sum_err.iter().sum();
            assert!(tot_sq as f64 / (64.0 * nf) <= 0.02, "overall mse");
            assert!(
                (tot as f64 / (64.0 * nf)).abs() <= 0.0015,
                "overall mean error"
            );
        }
    }
    // All-zero input gives all-zero output.
    assert_eq!(mpeg::idct(&[0; 64]), [0; 64]);
}

// ------------------------------------------------------- BDEC

fn dc_blocks(vals: [i32; 6]) -> [[i32; 64]; 6] {
    let mut b = [[0; 64]; 6];
    for k in 0..6 {
        b[k][0] = vals[k];
    }
    b
}

/// Runs one BDEC with the stream fed through the FIFO window and the output
/// read back through the output window; returns (samples, CTRL, TOP).
fn run_bdec(rig: &mut Rig, stream: &[u8], cmd: u32) -> (Vec<i32>, u32, u32) {
    rig.cmd(cmd);
    assert!(rig.busy(), "waits for data");
    rig.feed(&qword_pad(stream.to_vec(), 2, 0));
    let out = rig.read_out(48);
    assert!(
        !rig.busy(),
        "BDEC done (the start code after the macroblock is found)"
    );
    let top = rig.r32(IPU_TOP);
    (s16(&out), rig.ctrl(), top)
}

#[test]
fn bdec_dc_only_macroblocks_match_the_oracle_exactly() {
    let cfg = Cfg::default();
    let orc = Oracle::new(cfg);
    for vals in [
        [128, 128, 128, 128, 128, 128],
        [0, 255, 17, 200, 1, 254],
        [64, 65, 66, 67, 100, 30],
    ] {
        let mut rig = Rig::new();
        rig.set_ctrl(&cfg);
        let blocks = dc_blocks(vals);
        let mut pred = [128; 3];
        let mut w = bdec_mb(&cfg, true, &blocks, &mut pred);
        w.start_code(0xB3);
        let stream = w.bytes();
        let (got, ctrl, top) = run_bdec(&mut rig, &stream, bdec_cmd(1, false, true, true));
        let want = orc.intra_mb(&mut Reader::new(&stream, 0), 2, &mut [128; 3], false);
        assert_eq!(got, want.to_vec(), "vals {vals:?}");
        // DC-only: every Y sample of block 0 is the DC value.
        assert!(got[..8].iter().all(|&v| v == vals[0]));
        assert_eq!(ctrl & 0x3F00, 0x3F00, "CBP of an intra macroblock");
        assert_ne!(ctrl & 1 << 15, 0, "SCD: start code follows");
        assert_eq!(ctrl & 1 << 14, 0, "no ECD");
        assert_eq!(top, 0x0000_01B3, "TOP = the start code");
        assert!(rig.irq(), "command end raises INTC cause 8");
    }
}

fn single_ac(k: usize, pos: usize, level: i32, dc: i32) -> [[i32; 64]; 6] {
    let mut b = dc_blocks([dc; 6]);
    b[k][pos] = level;
    b
}

#[test]
fn bdec_single_coefficients_and_quantiser_variations() {
    let mut rng = Rng(7);
    for qst in [false, true] {
        for &qsc in &[1u32, 2, 5, 8, 17, 31] {
            let cfg = Cfg {
                qst,
                ..Default::default()
            };
            let mut orc = Oracle::new(cfg);
            orc.iq = DEFAULT_INTRA;
            let mut rig = Rig::new();
            rig.set_ctrl(&cfg);
            rig.setiq(&DEFAULT_INTRA, false);
            for _ in 0..4 {
                let (k, pos) = (rng.range(0, 5) as usize, rng.range(1, 63) as usize);
                let level = rng.range(-40, 40).max(1);
                let blocks = single_ac(k, pos, level, rng.range(60, 190));
                let mut pred = [128; 3];
                let mut w = bdec_mb(&cfg, true, &blocks, &mut pred);
                w.start_code(0x01);
                let stream = w.bytes();
                rig.cmd(0); // BCLR
                let (got, _, _) = run_bdec(&mut rig, &stream, bdec_cmd(qsc, false, true, true));
                let qs = if qst {
                    mpeg::NON_LINEAR_QSCALE[qsc as usize]
                } else {
                    2 * qsc as i32
                };
                let want = orc.intra_mb(&mut Reader::new(&stream, 0), qs, &mut [128; 3], false);
                assert_close(
                    &got,
                    &want,
                    1,
                    &format!("qst {qst} qsc {qsc} k {k} pos {pos} level {level}"),
                );
            }
        }
    }
}

#[test]
fn bdec_random_blocks_all_picture_options() {
    let mut rng = Rng(42);
    let cfgs = [
        Cfg::default(),
        Cfg {
            alt: true,
            ..Default::default()
        },
        Cfg {
            ivf: true,
            ..Default::default()
        },
        Cfg {
            idp: 2,
            ivf: true,
            alt: true,
            ..Default::default()
        },
        Cfg {
            idp: 1,
            qst: true,
            ..Default::default()
        },
        Cfg {
            mpeg1: true,
            ..Default::default()
        },
    ];
    for cfg in cfgs {
        let orc = Oracle::new(cfg);
        let mut rig = Rig::new();
        rig.set_ctrl(&cfg);
        rig.setiq(&[16; 64], false);
        let mut pred = [128 << cfg.idp; 3];
        let mut opred = pred;
        for n in 0..6 {
            let mut blocks = [[0i32; 64]; 6];
            for b in blocks.iter_mut() {
                b[0] = rng.range(40, 200) << cfg.idp;
                for _ in 0..rng.range(0, 12) {
                    b[rng.range(1, 63) as usize] = rng.range(-6, 6);
                }
                // One large level forces an escape (12-bit; MPEG-1 8 or
                // 16-bit). Legal streams keep the IDCT input small enough
                // for 16-bit intermediate values.
                if rng.next() % 2 == 0 {
                    b[rng.range(1, 63) as usize] = rng.range(-200, 200);
                }
            }
            let field = n % 2 == 1;
            let dcr = n == 0;
            let mut w = bdec_mb(&cfg, true, &blocks, &mut pred);
            w.start_code(0x01);
            let stream = w.bytes();
            if dcr {
                opred = [128 << cfg.idp; 3];
            }
            rig.cmd(0);
            let (got, _, _) = run_bdec(&mut rig, &stream, bdec_cmd(4, field, dcr, true));
            let qs = if cfg.qst {
                mpeg::NON_LINEAR_QSCALE[4]
            } else {
                8
            };
            let want = orc.intra_mb(&mut Reader::new(&stream, 0), qs, &mut opred, field);
            assert_close(&got, &want, 1, &format!("{cfg:?} mb {n}"));
        }
    }
}

#[test]
fn bdec_non_intra_residuals_and_coded_block_pattern() {
    let mut rng = Rng(3);
    let cfg = Cfg::default();
    let mut orc = Oracle::new(cfg);
    let mut niq = [16u8; 64];
    for (i, x) in niq.iter_mut().enumerate() {
        *x = 16 + (i as u8 % 7);
    }
    orc.niq = niq;
    let mut rig = Rig::new();
    rig.setiq(&niq, true);
    for cbp_mask in [0x3Fu32, 0x20, 0x01, 0x12, 0x2D] {
        let mut blocks = [[0i32; 64]; 6];
        for (k, b) in blocks.iter_mut().enumerate() {
            if cbp_mask & (0x20 >> k) != 0 {
                for _ in 0..rng.range(1, 8) {
                    b[rng.range(0, 63) as usize] = rng.range(-20, 20);
                }
                if b.iter().all(|&x| x == 0) {
                    b[0] = 1;
                }
            }
        }
        let mut w = bdec_mb(&cfg, false, &blocks, &mut [0; 3]);
        w.start_code(0x01);
        let stream = w.bytes();
        rig.cmd(0);
        let (got, ctrl, _) = run_bdec(&mut rig, &stream, bdec_cmd(6, false, false, false));
        let (cbp, want) = orc.non_intra_mb(&mut Reader::new(&stream, 0), 12, false);
        assert_eq!(cbp, cbp_mask);
        assert_eq!((ctrl >> 8) & 0x3F, cbp_mask, "CTRL.CBP");
        assert_close(&got, &want, 1, &format!("cbp {cbp_mask:#x}"));
    }
}

#[test]
fn bdec_dc_prediction_continues_without_dcr() {
    let cfg = Cfg::default();
    let mut rig = Rig::new();
    let mut pred = [128; 3];
    let mut a = bdec_mb(
        &cfg,
        true,
        &dc_blocks([100, 100, 100, 100, 90, 80]),
        &mut pred,
    );
    let mut b = bdec_mb(
        &cfg,
        true,
        &dc_blocks([110, 120, 130, 140, 70, 60]),
        &mut pred,
    );
    a.start_code(0x01);
    b.start_code(0x01);
    let (a, b) = (a.bytes(), b.bytes());
    let (got_a, ..) = run_bdec(&mut rig, &a, bdec_cmd(1, false, true, true));
    rig.cmd(0);
    let (got_b, ..) = run_bdec(&mut rig, &b, bdec_cmd(1, false, false, true));
    assert_eq!(got_a[0], 100);
    assert_eq!(
        (got_b[0], got_b[8], got_b[128], got_b[136]),
        (110, 120, 130, 140)
    );
    assert_eq!((got_b[256], got_b[320]), (70, 60));
}

// ------------------------------------------------------- IDEC

fn run_idec(rig: &mut Rig, stream: &[u8], o: &IdecOpts, mbs: usize) -> Vec<u8> {
    rig.cmd(idec_cmd(o));
    rig.feed(&qword_pad(stream.to_vec(), 2, 0));
    let per = if o.rgb16 { 32 } else { 64 };
    let out = rig.read_out(per * mbs);
    assert!(!rig.busy(), "IDEC done after its output was read");
    assert_eq!(rig.ctrl() & 0xF0, 0, "OFC 0");
    out
}

#[test]
fn idec_dc_only_slice_with_skips_matches_the_oracle_exactly() {
    let cfg = Cfg::default();
    let orc = Oracle::new(cfg);
    let mut mbs: Vec<Mb> = [
        (16, 128, 128),
        (235, 128, 128),
        (81, 90, 240),
        (145, 54, 34),
        (41, 240, 110),
    ]
    .iter()
    .map(|&(y, cb, cr)| Mb::dc(y, cb, cr))
    .collect();
    mbs[1].incr_after = 3; // skipped macroblocks reset the DC predictors
    mbs[2].incr_after = 40; // escape + 7
    mbs[3].qsc = Some(9);
    mbs[4].incr_after = 0;
    let stream = idec_slice(&cfg, false, &mbs, 0xB3, &[0xAB, 0xCD, 0xEF, 0x12]);
    let o = IdecOpts {
        qsc: 1,
        ..Default::default()
    };
    let mut rig = Rig::new();
    let got = run_idec(&mut rig, &stream, &o, mbs.len());
    let want = orc.idec(&stream, 0, &o);
    assert_eq!(got.len(), want.out.len());
    assert!(got == want.out, "RGB32 output differs from the oracle");
    assert!(want.scd);
    let ctrl = rig.ctrl();
    assert_ne!(ctrl & 1 << 15, 0, "SCD");
    assert_eq!(ctrl & 1 << 14, 0, "no ECD");
    assert_eq!((ctrl >> 24) & 7, 1, "IDEC sets PCT = I");
    assert_eq!(rig.r32(IPU_TOP), 0x0000_01B3);
    // first macroblock: black, alpha 0x80
    assert_eq!(&got[..4], &[0, 0, 0, 0x80]);
    assert_eq!(&got[1024..1028], &[255, 255, 255, 0x80]);
    assert!(rig.irq());
}

#[test]
fn idec_rgb16_dither_thresholds_and_sign() {
    let cfg = Cfg::default();
    let orc = Oracle::new(cfg);
    let mut mbs: Vec<Mb> = [
        (20, 128, 128),
        (30, 120, 130),
        (90, 100, 160),
        (200, 128, 128),
    ]
    .iter()
    .map(|&(y, cb, cr)| Mb::dc(y, cb, cr))
    .collect();
    mbs[3].incr_after = 0;
    let stream = idec_slice(&cfg, false, &mbs, 0x01, &[]);
    for (rgb16, dte, sgn, th0, th1) in [
        (false, false, false, 4, 20),
        (true, false, false, 0, 0),
        (true, true, false, 4, 20),
        (false, false, true, 0, 0),
        (true, true, true, 0, 60),
    ] {
        let mut rig = Rig::new();
        rig.cmd(9 << 28 | th1 << 16 | th0); // SETTH
        assert!(rig.irq());
        let o = IdecOpts {
            qsc: 1,
            rgb16,
            dte,
            sgn,
            th0: th0 as i32,
            th1: th1 as i32,
            ..Default::default()
        };
        let got = run_idec(&mut rig, &stream, &o, mbs.len());
        let want = orc.idec(&stream, 0, &o);
        assert!(
            got == want.out,
            "rgb16 {rgb16} dte {dte} sgn {sgn} th {th0}/{th1}"
        );
    }
}

#[test]
fn idec_random_slices_with_quantiser_changes_and_field_dct() {
    let mut rng = Rng(99);
    for cfg in [
        Cfg::default(),
        Cfg {
            qst: true,
            alt: true,
            ..Default::default()
        },
    ] {
        let mut orc = Oracle::new(cfg);
        orc.iq = DEFAULT_INTRA;
        let mut mbs = Vec::new();
        for n in 0..6 {
            let mut m = Mb::dc(rng.range(40, 200), rng.range(60, 190), rng.range(60, 190));
            for b in m.blocks.iter_mut() {
                for _ in 0..rng.range(0, 10) {
                    b[rng.range(1, 63) as usize] = rng.range(-8, 8);
                }
            }
            m.field_dct = n % 3 == 1;
            m.qsc = (n % 2 == 0).then(|| rng.range(1, 31) as u32);
            m.incr_after = if n == 5 { 0 } else { 1 };
            mbs.push(m);
        }
        let stream = idec_slice(&cfg, true, &mbs, 0x00, &[0, 0, 1, 0]);
        let o = IdecOpts {
            qsc: 3,
            dtd: true,
            ..Default::default()
        };
        let mut rig = Rig::new();
        rig.set_ctrl(&cfg);
        rig.setiq(&DEFAULT_INTRA, false);
        let got: Vec<i32> = run_idec(&mut rig, &stream, &o, mbs.len())
            .iter()
            .map(|&b| b as i32)
            .collect();
        let want: Vec<i32> = orc
            .idec(&stream, 0, &o)
            .out
            .iter()
            .map(|&b| b as i32)
            .collect();
        // The float IDCT may differ by 1 per sample; the CSC gains turn
        // that into up to 4 per colour channel.
        assert_close(&got, &want, 4, &format!("{cfg:?}"));
    }
}

#[test]
fn idec_invalid_macroblock_type_sets_ecd() {
    let mut rig = Rig::new();
    // '00' is not an I macroblock_type.
    rig.cmd(idec_cmd(&IdecOpts::default()));
    rig.feed(&[0x3F; 32]);
    assert!(!rig.busy());
    let ctrl = rig.ctrl();
    assert_ne!(ctrl & 1 << 14, 0, "ECD");
    assert_eq!(ctrl & 1 << 15, 0, "no SCD");
    assert_eq!(rig.r32(IPU_TOP), 0x3F3F_3F3F);
    assert_eq!(rig.ctrl() & 0xF0, 0, "no output");
}

// ------------------------------------------------------- VDEC / FDEC

#[test]
fn vdec_decodes_each_table_and_fdec_peeks() {
    let mut rig = Rig::new();
    let mut w = BitWriter::default();
    w.code("0011"); // MBA 4
    w.code("000001"); // P macroblock_type intra+quant (pct 2)
    w.code("00001011"); // motion code -5 ... '0000 101' + sign 1
    w.code("11"); // dmv -1
    w.put(0xDEAD_BEEF, 32);
    let stream = qword_pad(w.bytes(), 2, 0);
    rig.feed(&stream);
    rig.cmd(3 << 28); // VDEC MBA
    assert_eq!(rig.r64(IPU_CMD), 4 | 4 << 16, "MBA 4, 4 bits, not busy");
    assert_eq!(rig.r32(IPU_BP) & 0x7F, 4);
    rig.w32(IPU_CTRL, 2 << 24); // PCT = P
    rig.cmd(3 << 28 | 1 << 26);
    assert_eq!(rig.r32(IPU_CMD), 0x11 | 6 << 16, "intra | quant, 6 bits");
    rig.cmd(3 << 28 | 2 << 26);
    assert_eq!(rig.r32(IPU_CMD), 0xFFFB | 8 << 16, "-5, 8 bits");
    rig.cmd(3 << 28 | 3 << 26);
    assert_eq!(rig.r32(IPU_CMD), 0xFFFF | 2 << 16, "-1, 2 bits");
    assert_eq!(rig.r32(IPU_TOP), 0xDEAD_BEEF);
    assert_eq!(rig.ctrl() & 1 << 14, 0);
    rig.cmd(4 << 28 | 4); // FDEC: skip 4 bits, peek
    assert_eq!(rig.r32(IPU_CMD), 0xEAD_BEEF0);
    assert_eq!(rig.r32(IPU_TOP), 0xEAD_BEEF0);
    assert!(rig.irq());
    // An invalid MBA code gives DATA 0 and ECD.
    rig.cmd(0);
    rig.feed(&[0; 16]);
    rig.cmd(3 << 28);
    assert_eq!(rig.r32(IPU_CMD), 0);
    assert_ne!(rig.ctrl() & 1 << 14, 0, "ECD");
}

#[test]
fn vdec_waits_for_data_with_cmd_busy() {
    let mut rig = Rig::new();
    rig.cmd(4 << 28); // FDEC with an empty FIFO
    assert_eq!(rig.r64(IPU_CMD) >> 63, 1, "IPU_CMD.BUSY");
    assert_eq!(rig.r64(IPU_TOP) >> 63, 1, "IPU_TOP.BUSY");
    assert!(rig.busy());
    rig.feed(&[0x12, 0x34, 0x56, 0x78, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(rig.r64(IPU_CMD), 0x1234_5678);
    assert!(!rig.busy());
}

// ------------------------------------------------ SETVQ / CSC / PACK

#[test]
fn csc_command_converts_raw_macroblocks() {
    let mut rig = Rig::new();
    let mut mbs = Vec::new();
    for n in 0..2u8 {
        let mut mb = vec![0u8; 384];
        for (i, x) in mb.iter_mut().enumerate() {
            *x = (i as u8).wrapping_mul(7).wrapping_add(n * 50);
        }
        mbs.push(mb);
    }
    // RGB32
    rig.cmd(7 << 28 | 2);
    rig.feed(&mbs.concat());
    let got = rig.read_out(128);
    assert!(!rig.busy());
    let s: Vec<[i32; 384]> = mbs
        .iter()
        .map(|m| std::array::from_fn(|i| m[i] as i32))
        .collect();
    let want: Vec<u8> = s.iter().flat_map(|m| mb_rgb32(m, 0, 0, false)).collect();
    assert!(got == want, "CSC RGB32");
    // RGB16 with dither
    rig.cmd(7 << 28 | 1 << 27 | 1 << 26 | 1);
    rig.feed(&mbs[1]);
    let got = rig.read_out(32);
    assert_eq!(got, rgb16(&mb_rgb32(&s[1], 0, 0, false), true));
}

#[test]
fn csc_matches_bt601_within_rounding() {
    for (y, cb, cr) in [
        (16, 128, 128),
        (235, 128, 128),
        (120, 60, 200),
        (80, 200, 40),
        (180, 90, 150),
    ] {
        let px = csc_px(y, cb, cr, 0, 0, false);
        let (yf, cbf, crf) = (
            1.164 * (y as f64 - 16.0),
            cb as f64 - 128.0,
            cr as f64 - 128.0,
        );
        let want = [
            yf + 1.596 * crf,
            yf - 0.813 * crf - 0.391 * cbf,
            yf + 2.018 * cbf,
        ];
        for c in 0..3 {
            let w = want[c].round().clamp(0.0, 255.0) as i32;
            assert!(
                (px[c] as i32 - w).abs() <= 2,
                "{y},{cb},{cr} ch {c}: {} vs {w}",
                px[c]
            );
        }
    }
}

#[test]
fn setvq_and_pack_to_indices_and_rgb16() {
    let mut rig = Rig::new();
    let clut: [u16; 16] =
        std::array::from_fn(|k| (k as u16 * 2) | (k as u16 * 2) << 5 | (31 - k as u16) << 10);
    rig.cmd(6 << 28);
    rig.feed(
        &clut
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect::<Vec<u8>>(),
    );
    assert!(!rig.busy());
    let mut rgb = vec![0u8; 1024];
    for (i, p) in rgb.chunks_mut(4).enumerate() {
        let k = (i % 16) as u8;
        p.copy_from_slice(&[
            k * 16 + 3,
            k * 16 + 3,
            (31 - k) * 8 + 3,
            if i % 5 == 0 { 0x40 } else { 0x80 },
        ]);
    }
    // INDX4: pixel i -> CLUT entry i % 16
    rig.cmd(8 << 28 | 1);
    rig.feed(&rgb);
    let got = rig.read_out(8);
    for (i, b) in got.iter().enumerate() {
        let (e, o) = ((2 * i) % 16, (2 * i + 1) % 16);
        assert_eq!(*b, (o as u8) << 4 | e as u8, "byte {i}");
    }
    // RGB16
    rig.cmd(8 << 28 | 1 << 27 | 1);
    rig.feed(&rgb);
    assert_eq!(rig.read_out(32), rgb16(&rgb, false));
}

// ------------------------------------------------ registers, FIFOs, DMA

#[test]
fn ctrl_write_mask_reset_and_bp_register() {
    let mut rig = Rig::new();
    rig.w32(IPU_CTRL, !(1 << 30));
    assert_eq!(rig.ctrl(), 0x07F1_0000, "writable bits; IDP 3 becomes 1");
    rig.feed(&[0xAA; 48]);
    assert_eq!(rig.ctrl() & 0xF, 3, "IFC");
    rig.cmd(4 << 28 | 12); // FDEC skip 12
    let bp = rig.r32(IPU_BP);
    assert_eq!(
        (bp & 0x7F, (bp >> 8) & 0xF, bp >> 16),
        (12, 2, 1),
        "BP 12, IFC 2, FP 1"
    );
    rig.cmd(0x80); // BCLR, BP = 0
    assert_eq!(rig.r32(IPU_BP), 0, "BCLR empties FIFO and buffer");
    rig.feed(&[0x0F; 16]);
    rig.cmd(5); // BCLR with BP 5
    assert_eq!(rig.r32(IPU_BP), 5);
    rig.feed(&[0x0F; 16]);
    rig.cmd(4 << 28);
    assert_eq!(rig.r32(IPU_CMD), 0xE1E1_E1E1, "bits from position 5");
    rig.w32(IPU_CTRL, 1 << 30 | 2 << 16); // reset, IDP 2 kept
    assert_eq!(rig.ctrl(), 2 << 16);
    assert_eq!(rig.r32(IPU_BP), 0);
    assert!(rig.irq(), "reset raises the IPU interrupt");
}

#[test]
fn dma_channels_feed_and_drain_with_back_pressure() {
    let cfg = Cfg::default();
    let orc = Oracle::new(cfg);
    let mut mbs: Vec<Mb> = (0..4).map(|n| Mb::dc(40 + 40 * n, 100, 150)).collect();
    mbs[3].incr_after = 0;
    let stream = qword_pad(idec_slice(&cfg, false, &mbs, 0xB3, &[]), 2, 0);
    let o = IdecOpts {
        qsc: 1,
        ..Default::default()
    };
    let want = orc.idec(&stream, 0, &o).out;

    let mut rig = Rig::new();
    rig.dma_in(0x1_0000, &stream);
    let qw = (stream.len() / 16) as u32;
    let ch4 = DMA_CHANNELS[4];
    if qw > 8 {
        assert_ne!(
            rig.r32(ch4) & 0x100,
            0,
            "toIPU waits while the FIFO is full"
        );
        assert_eq!(rig.ctrl() & 0xF, 8, "IFC 8");
    }
    rig.cmd(idec_cmd(&o));
    // No fromIPU yet: the IDEC stops with a full output FIFO.
    assert!(rig.busy());
    assert_eq!((rig.ctrl() >> 4) & 0xF, 8, "OFC 8");
    // Drain in pieces: 100 qwords, then the rest.
    rig.dma_out(0x8_0000, 100);
    assert_eq!(rig.r32(DMA_CHANNELS[3]) & 0x100, 0, "fromIPU 100 done");
    assert_eq!(
        rig.r32(DMA_CHANNELS[3] + 0x10),
        0x8_0000 + 1600,
        "MADR advanced"
    );
    assert!(rig.busy());
    assert_ne!(rig.r32(D_STAT) & 1 << 3, 0, "CIS3");
    rig.dma_out(0x8_0000 + 1600, 256 - 100);
    assert!(!rig.busy());
    assert_eq!(
        &rig.m[0x8_0000..0x8_0000 + 4096],
        &want[..],
        "pixels in RAM"
    );
    assert_eq!(rig.r32(ch4) & 0x100, 0, "toIPU finished");
    assert_ne!(rig.r32(D_STAT) & 1 << 4, 0, "CIS4");
    assert_eq!(rig.d.dma_irq & 0x18, 0x18);
    assert_eq!(rig.d.dma_qwords[3], 256);
}

#[test]
fn dma_to_ipu_chain_mode_and_starved_commands_resume() {
    let cfg = Cfg::default();
    let mbs = vec![Mb {
        incr_after: 0,
        ..Mb::dc(100, 128, 128)
    }];
    let stream = qword_pad(idec_slice(&cfg, false, &mbs, 0xB3, &[]), 1, 0);
    let half = (stream.len() / 32) * 16;
    let mut rig = Rig::new();
    // Chain: REF to the first half, then END with the second half inline.
    let (tags, a, b) = (0x2_0000usize, 0x3_0000usize, 0x2_0020usize);
    rig.m[a..a + half].copy_from_slice(&stream[..half]);
    let rest = &stream[half..];
    let ref_tag = ((half / 16) as u64) | 3 << 28 | (a as u64) << 32;
    let end_tag = ((rest.len() / 16) as u64) | 7 << 28;
    rig.m[tags..tags + 8].copy_from_slice(&ref_tag.to_le_bytes());
    rig.m[tags + 16..tags + 24].copy_from_slice(&end_tag.to_le_bytes());
    rig.m[b..b + rest.len()].copy_from_slice(rest);
    rig.dma_out(0x9_0000, 64);
    rig.cmd(idec_cmd(&IdecOpts {
        qsc: 1,
        ..Default::default()
    }));
    assert!(rig.busy(), "starved: no data yet");
    let ch4 = DMA_CHANNELS[4];
    rig.w32(ch4 + 0x30, tags as u32);
    rig.w32(ch4 + 0x20, 0);
    rig.w32(ch4, 0x105); // STR | chain
    assert!(!rig.busy());
    assert_eq!(rig.r32(ch4) & 0x100, 0);
    assert_eq!(rig.r32(ch4) >> 28, 7, "CHCR tag field = last tag (END)");
    let orc = Oracle::new(cfg).idec(
        &stream,
        0,
        &IdecOpts {
            qsc: 1,
            ..Default::default()
        },
    );
    assert_eq!(&rig.m[0x9_0000..0x9_0000 + 1024], &orc.out[..]);
}
