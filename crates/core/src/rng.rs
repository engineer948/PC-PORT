// SPDX-License-Identifier: GPL-3.0-or-later
//! Tiny deterministic PRNG (SplitMix64). Own implementation so fuzz seeds are
//! reproducible forever, independent of external crate versions.

#[derive(Clone, Debug)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        SplitMix64(seed)
    }
    /// Derives an independent stream from a seed and a list of keys.
    pub fn derive(seed: u64, keys: &[u64]) -> Self {
        let mut r = SplitMix64(seed);
        for &k in keys {
            r = SplitMix64(r.next_u64() ^ k.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        }
        r
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform-ish value in `0..n` (`n > 0`).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
    /// Random value biased towards interesting edge cases (0, 1, -1, sign bit, small).
    /// Always within `mask`.
    pub fn interesting(&mut self, mask: u64) -> u64 {
        let sign = (mask >> 1) + 1;
        let v = match self.below(8) {
            0 => 0,
            1 => 1,
            2 => mask,
            3 => sign,
            4 => sign - 1,
            5 => self.below(16),
            _ => self.next_u64(),
        };
        v & mask
    }
    pub fn fill(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn deterministic() {
        let mut a = super::SplitMix64::new(42);
        let mut b = super::SplitMix64::new(42);
        assert_eq!(a.next_u64(), b.next_u64());
        // Known first output of SplitMix64(0) (reference value of the algorithm).
        assert_eq!(super::SplitMix64::new(0).next_u64(), 0xe220_a839_7b1d_cdaf);
    }

    #[test]
    fn interesting_respects_mask() {
        let mut r = super::SplitMix64::new(3);
        for mask in [1u64, 0xff, 0xffff, 0xffff_ffff, u64::MAX] {
            for _ in 0..1000 {
                assert_eq!(r.interesting(mask) & !mask, 0);
            }
        }
    }
}
