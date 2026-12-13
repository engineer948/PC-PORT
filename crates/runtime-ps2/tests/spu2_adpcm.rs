// SPDX-License-Identifier: GPL-3.0-or-later
//! Black-box tests for the SPU2 PS-ADPCM decoder and voice model.
//!
//! Written from the public PS1/PS2 SPU format description, not from the
//! implementation: a test-only encoder re-implements the decoder arithmetic
//! independently and every round trip is checked bit-exactly against it.

use pc_port_runtime_ps2::spu2::{decode_block, vol_gain, Spu2, FLAG_END, FLAG_REPEAT, FLAG_START};

const N: usize = 28;
/// (positive, negative) predictor coefficients in 1/64, filters 0..4.
const COEF: [(i32, i32); 5] = [(0, 0), (60, 0), (115, -52), (98, -55), (122, -60)];

/// Independent model of one decoded sample.
fn model_sample(nibble: i32, shift: u32, filter: usize, h: (i32, i32)) -> i32 {
    let (p, n) = COEF[filter];
    let s = ((nibble << 12) >> shift) + ((h.0 * p + h.1 * n + 32) >> 6);
    s.clamp(-32768, 32767)
}

/// Builds a block from a header byte pair and 28 raw nibbles (low first).
fn blk(filter: u8, shift: u8, flags: u8, nib: &[u8; N]) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0] = (filter << 4) | shift;
    b[1] = flags;
    for (i, &n) in nib.iter().enumerate() {
        b[2 + i / 2] |= (n & 0xf) << (4 * (i % 2));
    }
    b
}

/// (error, filter, shift, nibbles, reconstruction, end history)
type Candidate = (i64, u8, u8, [u8; N], [i32; N], (i32, i32));

/// Encodes one chunk (<= 28 samples, zero padded) for every (filter, shift),
/// keeping the combination with the least squared error. Returns the block and
/// the simulated reconstruction and the new history.
fn encode_block(x: &[i32], hist: (i32, i32)) -> ([u8; 16], [i32; N], (i32, i32)) {
    let mut best: Option<Candidate> = None;
    for filter in 0..5usize {
        for shift in 0..=12u32 {
            let mut h = hist;
            let mut nib = [0u8; N];
            let mut rec = [0i32; N];
            let mut err = 0i64;
            for i in 0..N {
                let target = x.get(i).copied().unwrap_or(0);
                let mut pick = (i64::MAX, 0i32, 0i32);
                for q in -8..=7 {
                    let r = model_sample(q, shift, filter, h);
                    let e = (r - target) as i64 * (r - target) as i64;
                    if e < pick.0 {
                        pick = (e, q, r);
                    }
                }
                err += pick.0;
                nib[i] = (pick.1 & 0xf) as u8;
                rec[i] = pick.2;
                h = (pick.2, h.0);
            }
            if best.as_ref().is_none_or(|b| err < b.0) {
                best = Some((err, filter as u8, shift as u8, nib, rec, h));
            }
        }
    }
    let (_, f, s, nib, rec, h) = best.unwrap();
    (blk(f, s, 0, &nib), rec, h)
}

/// Encodes a whole signal; returns blocks and the encoder's reconstruction.
fn encode(signal: &[i32]) -> (Vec<[u8; 16]>, Vec<i32>) {
    let mut hist = (0, 0);
    let (mut blocks, mut rec) = (Vec::new(), Vec::new());
    for chunk in signal.chunks(N) {
        let (b, r, h) = encode_block(chunk, hist);
        blocks.push(b);
        rec.extend_from_slice(&r);
        hist = h;
    }
    (blocks, rec)
}

fn decode_all(blocks: &[[u8; 16]]) -> Vec<i32> {
    let mut h = (0, 0);
    blocks
        .iter()
        .flat_map(|b| decode_block(b, &mut h).map(i32::from))
        .collect()
}

fn sine() -> Vec<i32> {
    (0..N * 12)
        .map(|i| {
            (12000.0 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48000.0).sin()).round()
                as i32
        })
        .collect()
}

fn ramp() -> Vec<i32> {
    (0..N * 12).map(|i| i as i32 * 20).collect()
}

fn max_err(a: &[i32], b: &[i32]) -> i32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).max().unwrap()
}

fn check_roundtrip(signal: &[i32], amplitude: i32, name: &str) {
    let (blocks, rec) = encode(signal);
    let dec = decode_all(&blocks);
    assert_eq!(dec, rec, "{name}: decoder differs from independent model");
    let err = max_err(signal, &dec);
    eprintln!("{name}: max abs round-trip error = {err}");
    assert!(err * 50 < amplitude, "{name}: error {err} too large");
}

#[test]
fn roundtrip_sine_exact_and_close() {
    check_roundtrip(&sine(), 12000, "sine");
}

#[test]
fn roundtrip_ramp_exact_and_close() {
    check_roundtrip(&ramp(), 6700, "ramp");
}

#[test]
fn roundtrip_full_scale_square_saturates_consistently() {
    // Hard steps force clamping inside the predictor loop.
    let sq: Vec<i32> = (0..N * 8)
        .map(|i| if (i / 7) % 2 == 0 { 32767 } else { -32768 })
        .collect();
    let (blocks, rec) = encode(&sq);
    assert_eq!(decode_all(&blocks), rec);
}

/// Decodes `nib` with the given header from history `h`.
fn dec1(filter: u8, shift: u8, nib: &[u8; N], h: (i32, i32)) -> ([i16; N], (i32, i32)) {
    let mut hist = h;
    let o = decode_block(&blk(filter, shift, 0, nib), &mut hist);
    (o, hist)
}

#[test]
fn filter0_ignores_history() {
    let (o, _) = dec1(0, 0, &[1; N], (5000, -5000));
    assert!(o.iter().all(|&s| s == 4096));
}

#[test]
fn filter1_known_values() {
    // h1=1000, nibble 0: (1000*60+32)>>6 = 60032/64 = 938;
    // then (938*60+32)>>6 = 56312>>6 = 879; then (879*60+32)>>6 = 52772>>6 = 824.
    let (o, h) = dec1(1, 12, &[0; N], (1000, 0));
    assert_eq!(&o[..3], &[938, 879, 824]);
    assert_eq!(h, (o[N - 1] as i32, o[N - 2] as i32));
}

#[test]
fn filter1_negative_history_rounds_toward_minus_infinity() {
    // (-1000*60+32)>>6 = -59968>>6 = floor(-936.99) = -937;
    // (-937*60+32)>>6 = -56188>>6 = floor(-877.9) = -878.
    let (o, _) = dec1(1, 12, &[0; N], (-1000, 0));
    assert_eq!(&o[..2], &[-937, -878]);
}

#[test]
fn filter2_known_values() {
    // h1=1000,h2=500: (115000-26000+32)>>6 = 89032>>6 = 1391;
    // h1=1391,h2=1000: (159965-52000+32)>>6 = 107997>>6 = 1687.
    let (o, _) = dec1(2, 12, &[0; N], (1000, 500));
    assert_eq!(&o[..2], &[1391, 1687]);
}

#[test]
fn filter3_known_values() {
    // (98000-27500+32)>>6 = 70532>>6 = 1102;
    // h1=1102,h2=1000: (107996-55000+32)>>6 = 53028>>6 = 828.
    let (o, _) = dec1(3, 12, &[0; N], (1000, 500));
    assert_eq!(&o[..2], &[1102, 828]);
}

#[test]
fn filter4_known_values_and_index_clamp() {
    // (122000-30000+32)>>6 = 92032>>6 = 1438 (exact);
    // h1=1438,h2=1000: (175436-60000+32)>>6 = 115468>>6 = 1804.
    let (o, _) = dec1(4, 12, &[0; N], (1000, 500));
    assert_eq!(&o[..2], &[1438, 1804]);
    for f in 5..=7 {
        let (p, _) = dec1(f, 12, &[0; N], (1000, 500));
        assert_eq!(p, o, "filter index {f} must behave as 4");
    }
}

#[test]
fn nibble_sign_extension_all_values() {
    // Shift 0, filter 0: sample = signed nibble << 12.
    let nib: [u8; N] = std::array::from_fn(|i| (i % 16) as u8);
    let (o, _) = dec1(0, 0, &nib, (0, 0));
    for (i, &s) in o.iter().enumerate() {
        let n = (i % 16) as i32;
        let signed = if n >= 8 { n - 16 } else { n };
        assert_eq!(s as i32, signed * 4096, "nibble {n:#x}");
    }
    assert_eq!(o[0x8], -32768);
    assert_eq!(o[0xf], -4096);
    assert_eq!(o[0x7], 28672);
    // Shift 12 leaves the plain signed nibble.
    let (o, _) = dec1(0, 12, &nib, (0, 0));
    assert_eq!((o[7], o[8], o[15]), (7, -8, -1));
}

#[test]
fn shift_above_12_behaves_as_9() {
    // 0x7000>>9 = 56, -32768>>9 = -64; shift 12 would give 7 / -8.
    let mut nib = [0u8; N];
    nib[0] = 7;
    nib[1] = 8;
    for sh in 13..=15 {
        let (o, _) = dec1(0, sh, &nib, (0, 0));
        assert_eq!((o[0], o[1]), (56, -64), "shift {sh}");
    }
    let (o9, _) = dec1(0, 9, &nib, (0, 0));
    assert_eq!((o9[0], o9[1]), (56, -64));
}

#[test]
fn saturation_both_ends() {
    // Filter 4, h1=h2=32767: pred=(32767*62+32)>>6=31743; +28672 -> clamp 32767.
    let mut nib = [0u8; N];
    nib[0] = 7;
    let (o, _) = dec1(4, 0, &nib, (32767, 32767));
    assert_eq!(o[0], 32767);
    // h1=h2=-32768: pred=(-2031616+32)>>6=-31744; -32768-31744 -> clamp -32768.
    nib[0] = 8;
    let (o, h) = dec1(4, 0, &nib, (-32768, -32768));
    assert_eq!(o[0], -32768);
    // History holds the clamped value, not the raw sum.
    assert_eq!(h.0, o[N - 1] as i32);
    // Unclamped extremes of filter 0 are exact.
    let (o, _) = dec1(0, 0, &nib, (0, 0));
    assert_eq!(o[0], -32768);
}

#[test]
fn history_carries_across_blocks_and_hist_shifts() {
    let mut h = (0, 0);
    let b1 = blk(0, 0, 0, &[7; N]);
    let o1 = decode_block(&b1, &mut h);
    assert_eq!(h, (o1[N - 1] as i32, o1[N - 2] as i32));
    // Second block, filter 1, nibble 0: first sample = (28672*60+32)>>6 = 26880.
    let o2 = decode_block(&blk(1, 12, 0, &[0; N]), &mut h);
    assert_eq!(o2[0], 26880);
}

#[test]
fn vol_gain_values() {
    assert_eq!(vol_gain(0x3fff), 0x7ffe);
    assert_eq!(vol_gain(0x2000), 0x4000);
    assert_eq!(vol_gain(0), 0);
}

// ---- voice level ----

const AT: u32 = 0x1230;

fn spu_with(blocks: &[[u8; 16]]) -> Spu2 {
    let mut s = Spu2::default();
    let bytes: Vec<u8> = blocks.iter().flatten().copied().collect();
    s.write_ram(AT, &bytes);
    s.set_ssa(0, 0, AT);
    s.set_vol(0, 0, 0x3fff, 0x3fff);
    s.set_pitch(0, 0, 0x1000);
    s
}

fn out(s: i32) -> i32 {
    (s * 0x7ffe) >> 15
}

fn sine_blocks(n: usize) -> Vec<[u8; 16]> {
    encode(&sine()[..n * N]).0
}

#[test]
fn voice_plays_decoded_samples_then_ends() {
    let mut blocks = sine_blocks(3);
    blocks[2][1] = FLAG_END;
    let expect = decode_all(&blocks);
    let mut s = spu_with(&blocks);
    assert_eq!(s.endx[0] & 1, 1, "free at reset");
    s.key_on(0, 1);
    assert_eq!(s.endx[0] & 1, 0, "KON clears ENDX");
    for (k, &e) in expect.iter().enumerate() {
        assert!(s.voice(0, 0).active, "frame {k}");
        assert_eq!(s.endx[0] & 1, 0, "ENDX early at {k}");
        assert_eq!(s.render_frame(), (out(e), out(e)), "frame {k}");
    }
    assert!(!s.voice(0, 0).active);
    assert!(!s.any_active());
    assert_eq!(s.endx[0] & 1, 1);
    assert_eq!(s.render_frame(), (0, 0));
}

#[test]
fn pitch_0x2000_skips_every_other_sample() {
    let mut blocks = sine_blocks(3);
    blocks[2][1] = FLAG_END;
    let expect = decode_all(&blocks);
    let mut s = spu_with(&blocks);
    s.set_pitch(0, 0, 0x2000);
    s.key_on(0, 1);
    for k in 0..expect.len() / 2 {
        assert!(s.voice(0, 0).active, "frame {k}");
        let e = out(expect[2 * k]);
        assert_eq!(s.render_frame(), (e, e), "frame {k}");
    }
    assert!(!s.voice(0, 0).active);
}

#[test]
fn volume_left_right_independent() {
    let mut blocks = sine_blocks(1);
    blocks[0][1] = FLAG_END;
    let expect = decode_all(&blocks);
    let mut s = spu_with(&blocks);
    s.set_vol(0, 0, 0x2000, 0x3fff);
    s.key_on(0, 1);
    for e in &expect[..6] {
        let (l, r) = s.render_frame();
        assert_eq!(l, (e * 0x4000) >> 15);
        assert_eq!(r, out(*e));
    }
}

#[test]
fn key_off_silences() {
    let blocks = sine_blocks(3);
    let mut s = spu_with(&blocks);
    s.key_on(0, 1);
    for _ in 0..10 {
        s.render_frame();
    }
    s.key_off(0, 1);
    assert!(!s.voice(0, 0).active);
    assert_eq!(s.render_frame(), (0, 0));
}

fn loop_case(start_on_second: bool) {
    // A, B, C(END|REPEAT): with START on B the loop target is B, else A.
    let mut blocks = sine_blocks(3);
    if start_on_second {
        blocks[1][1] = FLAG_START;
    }
    blocks[2][1] = FLAG_END | FLAG_REPEAT;
    let loop_from = usize::from(start_on_second);
    // Reference stream: the voice keeps its ADPCM history across the jump.
    let mut h = (0, 0);
    let mut expect = Vec::new();
    let mut order = vec![0usize, 1, 2];
    for _ in 0..4 {
        order.extend(loop_from..3);
    }
    for &bi in &order {
        expect.extend(decode_block(&blocks[bi], &mut h).map(i32::from));
    }
    let mut s = spu_with(&blocks);
    s.key_on(0, 1);
    for (k, &e) in expect.iter().enumerate().take(3 * N) {
        assert_eq!(s.endx[0] & 1, 0, "ENDX early at {k}");
        assert_eq!(s.render_frame(), (out(e), out(e)), "frame {k}");
    }
    assert_eq!(s.endx[0] & 1, 1, "END block sets ENDX");
    assert!(s.voice(0, 0).active, "REPEAT keeps playing");
    s.endx[0] = 0;
    for (k, &e) in expect.iter().enumerate().skip(3 * N) {
        assert_eq!(s.render_frame(), (out(e), out(e)), "loop frame {k}");
    }
    assert!(s.voice(0, 0).active);
    assert_eq!(s.endx[0] & 1, 1, "ENDX set again on later loops");
}

#[test]
fn repeat_with_start_flag_loops_to_start_block() {
    loop_case(true);
}

#[test]
fn repeat_without_start_flag_loops_to_ssa() {
    loop_case(false);
}
