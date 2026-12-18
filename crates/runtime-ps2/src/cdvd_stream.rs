// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the EE CD stream (`sceCdSt*`, cdvdfsv NCMD 9 → cdvdstm), D92.
//!
//! Clean-room from public ps2sdk facts (command numbers, packet layout,
//! reply encoding); no ps2sdk code. The ring buffer is modelled, not stored:
//! sectors are read from the (read-only) image when the EE takes them.

use std::collections::VecDeque;

use crate::cdvd::{disk_type, sector_clocks, seek_clocks, CdTiming, DISK_PS2DVD};
use crate::iso9660::{CdImage, SECTOR};

/// Stream sub-commands (send word 3).
pub const ST_START: u32 = 1;
pub const ST_READ: u32 = 2;
pub const ST_STOP: u32 = 3;
pub const ST_SEEK: u32 = 4;
pub const ST_INIT: u32 = 5;
pub const ST_STAT: u32 = 6;
pub const ST_PAUSE: u32 = 7;
pub const ST_RESUME: u32 = 8;
pub const ST_SEEKF: u32 = 9;
/// Error reported when the ring is empty at the end of the disc (UNVERIFIED).
pub const ERR_EOM: u32 = 0x38;
/// Error reported when the image read fails (UNVERIFIED value).
pub const ERR_READ: u32 = 0x30;
/// Most banks INIT accepts (cdvdstm's bank map has 512 entries).
pub const MAX_BANKS: u32 = 512;
/// Most sectors one READ may take.
pub const MAX_READ: u32 = 0x10000;

/// Stream state (lives in the IOP; reset with it).
///
/// The ring holds no bytes (the image is read-only): it is a queue of filled
/// bank sizes plus the read position. A bank is freed once fully consumed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stream {
    /// INIT done.
    init: bool,
    /// Ring geometry: `banks` banks of `chunk` sectors.
    banks: u32,
    chunk: u32,
    started: bool,
    paused: bool,
    /// Drive head (sector after the last one filled); `None` after INIT.
    head: Option<u32>,
    /// Next sector the drive will fill.
    drive_lsn: u32,
    /// Next sector the EE will take.
    read_lsn: u32,
    /// Sizes (sectors) of the filled banks, oldest first.
    ring: VecDeque<u32>,
    /// Sectors already consumed from the front bank.
    off: u32,
    /// A bank is being filled and completes at `due` (Real timing only).
    timer_on: bool,
    due: u64,
}

/// Result of one stream call: the reply word and EE memory writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamReply {
    pub reply: u32,
    pub ee_writes: Vec<(u32, Vec<u8>)>,
}

fn word(p: &[u8], at: usize) -> u32 {
    p.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn reply(r: u32) -> StreamReply {
    StreamReply {
        reply: r,
        ee_writes: Vec::new(),
    }
}

impl Stream {
    fn clear_ring(&mut self) {
        self.ring.clear();
        self.off = 0;
        self.timer_on = false;
    }

    fn readable(&self) -> u32 {
        let total: u64 = self.ring.iter().map(|&b| b as u64).sum();
        (total - self.off as u64) as u32
    }

    /// Sectors the next bank will hold (the last bank of the disc is partial).
    fn next_bank(&self, sectors: u32) -> u32 {
        self.chunk.min(sectors.saturating_sub(self.drive_lsn))
    }

    fn at_end(&self, sectors: u32) -> bool {
        self.drive_lsn >= sectors
    }

    /// Starts the fill timer for the next bank at `t` (+ `extra` seek clocks).
    fn arm(&mut self, t: u64, extra: u64, sectors: u32, sc: u64) {
        let full = self.ring.len() as u32 >= self.banks;
        self.timer_on = !full && !self.at_end(sectors);
        self.due = t
            .saturating_add(extra)
            .saturating_add(self.next_bank(sectors) as u64 * sc);
    }

    /// Fills banks that completed by `now`. O(banks), not O(time).
    fn advance(&mut self, sectors: u32, now: u64, timing: CdTiming, sc: u64) {
        if !self.started || self.paused {
            return;
        }
        while (self.ring.len() as u32) < self.banks && !self.at_end(sectors) {
            let t = match timing {
                CdTiming::Instant => now,
                CdTiming::Real if self.timer_on && self.due <= now => self.due,
                CdTiming::Real => break,
            };
            let size = self.next_bank(sectors);
            self.ring.push_back(size);
            self.drive_lsn += size;
            self.head = Some(self.drive_lsn);
            self.arm(t, 0, sectors, sc);
        }
        if (self.ring.len() as u32) >= self.banks || self.at_end(sectors) {
            self.timer_on = false;
        }
    }

    /// START / SEEK: new drive position, empty ring.
    fn reposition(&mut self, lbn: u32, now: u64, sectors: u32, sc: u64) {
        let seek = seek_clocks(self.head, lbn);
        self.clear_ring();
        self.drive_lsn = lbn;
        self.read_lsn = lbn;
        self.head = Some(lbn);
        self.started = true;
        self.paused = false;
        self.arm(now, seek, sectors, sc);
    }

    /// Serves one NCMD 9 call at guest clock `now`. `args` = send data
    /// {lbn/size, sectors/banks, buf, cmd, rmode} (20 bytes, little-endian).
    pub fn call(
        &mut self,
        image: Option<&CdImage>,
        now: u64,
        timing: CdTiming,
        args: &[u8],
    ) -> StreamReply {
        let (w0, w1, w2, cmd) = (word(args, 0), word(args, 4), word(args, 8), word(args, 12));
        // word 4 (rmode) is kept by the protocol but unused here.
        let sectors = image.map_or(0, |i| i.sectors);
        let sc = sector_clocks(disk_type(image) == DISK_PS2DVD);
        match cmd {
            ST_INIT => {
                if w1 == 0 || w1 > MAX_BANKS || w0 / w1 == 0 {
                    return reply(0);
                }
                *self = Stream {
                    init: true,
                    banks: w1,
                    chunk: w0 / w1,
                    ..Stream::default()
                };
                reply(1)
            }
            _ if !self.init && (1..=9).contains(&cmd) => reply(0),
            ST_START | ST_SEEK | ST_SEEKF => {
                self.reposition(w0, now, sectors, sc);
                reply(1)
            }
            ST_STOP => {
                self.clear_ring();
                self.started = false;
                self.paused = false;
                reply(1)
            }
            ST_STAT => {
                self.advance(sectors, now, timing, sc);
                reply(self.readable())
            }
            ST_PAUSE => {
                self.advance(sectors, now, timing, sc);
                self.paused = true;
                self.timer_on = false;
                reply(1)
            }
            ST_RESUME => {
                if self.paused {
                    self.paused = false;
                    if self.started {
                        // UNVERIFIED: progress inside a bank is lost on pause.
                        self.arm(now, 0, sectors, sc);
                    }
                }
                reply(1)
            }
            ST_READ => self.read(image, now, timing, w1, w2, sectors, sc),
            _ => reply(0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        image: Option<&CdImage>,
        now: u64,
        timing: CdTiming,
        n: u32,
        ee_buf: u32,
        sectors: u32,
        sc: u64,
    ) -> StreamReply {
        let Some(image) = image.filter(|_| self.started) else {
            return reply(0);
        };
        self.advance(sectors, now, timing, sc);
        let n = n.min(MAX_READ);
        let k = n.min(self.readable());
        if k == 0 {
            let eom = n > 0 && self.at_end(sectors);
            return reply(if eom { ERR_EOM << 16 } else { 0 });
        }
        let mut data = Vec::with_capacity(k as usize * SECTOR);
        if image.read(self.read_lsn, k, &mut data).is_err() {
            return reply(ERR_READ << 16);
        }
        self.read_lsn += k;
        self.off += k;
        let mut freed = false;
        while let Some(&front) = self.ring.front() {
            if self.off < front {
                break;
            }
            self.off -= front;
            self.ring.pop_front();
            freed = true;
        }
        // A freed bank lets a waiting (full-ring) drive restart its timer now.
        if freed && !self.paused && !self.timer_on {
            self.arm(now, 0, sectors, sc);
        }
        StreamReply {
            reply: k,
            ee_writes: vec![(ee_buf, data)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdvd::{seek_clocks, FAR_SEEK_CLOCKS};
    use crate::iso9660;

    const REAL: CdTiming = CdTiming::Real;
    const INST: CdTiming = CdTiming::Instant;

    fn le(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// Image with a 200-sector file of a known pattern; the raw file bytes
    /// are returned too so expectations never go through the stream.
    fn image() -> (tempfile::TempDir, CdImage, Vec<u8>) {
        let file: Vec<u8> = (0..200 * SECTOR)
            .map(|i| ((i / SECTOR) * 7 + i) as u8)
            .collect();
        let iso = iso9660::build(&[("DATA.BIN", &file)]);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.iso");
        std::fs::write(&p, &iso).unwrap();
        let img = CdImage::open(&p).unwrap();
        let raw = std::fs::read(&p).unwrap();
        (dir, img, raw)
    }

    fn sectors_of(raw: &[u8], lbn: u32, n: u32) -> &[u8] {
        &raw[lbn as usize * SECTOR..(lbn + n) as usize * SECTOR]
    }

    struct T<'a> {
        st: Stream,
        img: Option<&'a CdImage>,
        timing: CdTiming,
    }

    impl T<'_> {
        fn c(&mut self, now: u64, w: [u32; 5]) -> StreamReply {
            self.st.call(self.img, now, self.timing, &le(&w))
        }
        fn init(&mut self, total: u32, banks: u32) -> u32 {
            self.c(0, [total, banks, 0, ST_INIT, 0]).reply
        }
        fn start(&mut self, now: u64, lbn: u32) -> u32 {
            self.c(now, [lbn, 0, 0, ST_START, 0]).reply
        }
        fn stat(&mut self, now: u64) -> u32 {
            self.c(now, [0, 0, 0, ST_STAT, 0]).reply
        }
        fn read(&mut self, now: u64, n: u32) -> StreamReply {
            self.c(now, [0, n, 0x100000, ST_READ, 0])
        }
    }

    fn t(img: &CdImage, timing: CdTiming) -> T<'_> {
        T {
            st: Stream::default(),
            img: Some(img),
            timing,
        }
    }

    #[test]
    fn before_init() {
        let (_d, img, _) = image();
        let mut s = t(&img, INST);
        assert_eq!(s.start(0, 20), 0);
        assert_eq!(s.c(0, [20, 0, 0, ST_SEEK, 0]).reply, 0);
        assert_eq!(s.c(0, [20, 0, 0, ST_SEEKF, 0]).reply, 0);
        assert_eq!(s.stat(0), 0);
        let r = s.read(0, 4);
        assert_eq!((r.reply, r.ee_writes.len()), (0, 0));
        assert_eq!(s.c(0, [0, 0, 0, ST_PAUSE, 0]).reply, 0);
        assert_eq!(s.c(0, [0, 0, 0, ST_STOP, 0]).reply, 0);
        assert_eq!(s.c(0, [0, 0, 0, 77, 0]).reply, 0);
        assert_eq!(s.st.call(None, 0, INST, &[]).reply, 0);
    }

    #[test]
    fn init_bad_args() {
        let (_d, img, _) = image();
        let mut s = t(&img, INST);
        assert_eq!(s.init(16, 0), 0);
        assert_eq!(s.init(3, 4), 0);
        assert_eq!(s.init(1000, MAX_BANKS + 1), 0);
        assert_eq!(s.start(0, 20), 0, "failed INIT leaves it uninitialised");
        assert_eq!(s.init(16, 4), 1);
        assert_eq!(s.start(0, 20), 1);
        assert_eq!(s.stat(0), 16);
        assert_eq!(s.init(16, 0), 0);
        assert_eq!(s.stat(0), 16, "bad INIT keeps state");
        assert_eq!(s.init(MAX_BANKS, MAX_BANKS), 1);
        assert_eq!(s.stat(0), 0, "good INIT clears the stream");
    }

    #[test]
    fn instant_reads_disc_in_order() {
        let (_d, img, raw) = image();
        let mut s = t(&img, INST);
        assert_eq!(s.init(16, 4), 1);
        assert_eq!(s.start(5, 20), 1);
        assert_eq!(s.stat(5), 16);
        let mut next = 20;
        for n in [3, 5, 9, 1, 14, 16, 16] {
            let r = s.read(5, n);
            assert_eq!(r.reply, n);
            assert_eq!(r.ee_writes.len(), 1);
            assert_eq!(r.ee_writes[0].0, 0x100000);
            assert_eq!(r.ee_writes[0].1, sectors_of(&raw, next, n));
            next += n;
        }
        // STAT after a partial consume: ring refilled to capacity.
        assert_eq!(s.stat(5), 16);
        s.read(5, 6);
        // One bank freed and refilled; 2 sectors into the next one.
        assert_eq!(s.stat(5), 14);
    }

    #[test]
    fn instant_read_caps_at_readable() {
        let (_d, img, raw) = image();
        let mut s = t(&img, INST);
        s.init(8, 2);
        s.start(0, 30);
        let r = s.read(0, 1000);
        assert_eq!(r.reply, 8);
        assert_eq!(r.ee_writes[0].1, sectors_of(&raw, 30, 8));
        assert_eq!(s.read(0, 0).reply, 0);
        assert_eq!(s.read(0, u32::MAX).reply, 8);
    }

    #[test]
    fn real_timing_first_bank_and_full_ring() {
        let (_d, img, raw) = image();
        let sc = sector_clocks(false);
        let mut s = t(&img, REAL);
        s.init(16, 4);
        let now = 1000;
        s.start(now, 20);
        assert_eq!(s.read(now, 4).reply, 0);
        let due = now + seek_clocks(None, 20) + 4 * sc;
        assert_eq!(seek_clocks(None, 20), FAR_SEEK_CLOCKS);
        assert_eq!(s.stat(due - 1), 0);
        assert_eq!(s.stat(due), 4);
        assert_eq!(s.stat(due + 4 * sc - 1), 4);
        assert_eq!(s.stat(due + 4 * sc), 8);
        assert_eq!(s.stat(due + 12 * sc), 16);
        assert_eq!(
            s.stat(due + 1_000_000_000),
            16,
            "ring full stops at capacity"
        );
        // Consuming one whole bank (reading 5 = bank + 1 sector of the next).
        let tf = due + 2_000_000_000;
        let r = s.read(tf, 5);
        assert_eq!(r.reply, 5);
        assert_eq!(r.ee_writes[0].1, sectors_of(&raw, 20, 5));
        assert_eq!(s.stat(tf), 11);
        assert_eq!(s.stat(tf + 4 * sc - 1), 11);
        assert_eq!(s.stat(tf + 4 * sc), 15);
        // The partially consumed bank is not free yet.
        assert_eq!(s.stat(tf + 100 * sc), 15);
        assert_eq!(s.read(tf + 100 * sc, 3).reply, 3);
        assert_eq!(s.stat(tf + 100 * sc), 12);
    }

    #[test]
    fn pause_resume() {
        let (_d, img, _) = image();
        let sc = sector_clocks(false);
        let mut s = t(&img, REAL);
        s.init(16, 4);
        s.start(0, 20);
        let due = FAR_SEEK_CLOCKS + 4 * sc;
        // Pause before the first bank completes: nothing ever arrives.
        assert_eq!(s.c(due - 1, [0, 0, 0, ST_PAUSE, 0]).reply, 1);
        assert_eq!(s.stat(due + 10 * sc), 0);
        let r = due + 10 * sc;
        assert_eq!(s.c(r, [0, 0, 0, ST_RESUME, 0]).reply, 1);
        assert_eq!(s.stat(r + 4 * sc - 1), 0);
        assert_eq!(s.stat(r + 4 * sc), 4);
        // Pause after bank 2; already filled banks stay readable.
        let p = r + 8 * sc;
        assert_eq!(s.c(p + 1, [0, 0, 0, ST_PAUSE, 0]).reply, 1);
        assert_eq!(s.stat(p + 1_000_000), 8);
        let r2 = p + 1_000_000;
        s.c(r2, [0, 0, 0, ST_RESUME, 0]);
        assert_eq!(s.stat(r2 + 4 * sc), 12);
    }

    #[test]
    fn seek_jumps_and_clears() {
        let (_d, img, raw) = image();
        let sc = sector_clocks(false);
        let mut s = t(&img, REAL);
        s.init(16, 4);
        s.start(0, 20);
        let full = FAR_SEEK_CLOCKS + 16 * sc;
        assert_eq!(s.stat(full), 16);
        let now = full + 50;
        assert_eq!(s.c(now, [100, 0, 0, ST_SEEK, 0]).reply, 1);
        assert_eq!(s.stat(now), 0);
        let due = now + seek_clocks(Some(36), 100) + 4 * sc;
        assert_eq!(s.stat(due - 1), 0);
        assert_eq!(s.stat(due), 4);
        let r = s.read(due, 2);
        assert_eq!(r.ee_writes[0].1, sectors_of(&raw, 100, 2));
        assert_eq!(s.c(due, [150, 0, 0, ST_SEEKF, 0]).reply, 1);
        assert_eq!(s.stat(due), 0);
    }

    #[test]
    fn stop_clears_but_keeps_init() {
        let (_d, img, _) = image();
        let mut s = t(&img, INST);
        s.init(16, 4);
        s.start(0, 20);
        assert_eq!(s.c(0, [0, 0, 0, ST_STOP, 0]).reply, 1);
        assert_eq!(s.stat(0), 0);
        assert_eq!(s.read(0, 4).reply, 0);
        assert_eq!(s.c(0, [0, 0, 0, ST_RESUME, 0]).reply, 1);
        assert_eq!(s.stat(0), 0, "RESUME does not restart a stopped stream");
        assert_eq!(s.start(0, 20), 1);
        assert_eq!(s.stat(0), 16);
    }

    #[test]
    fn end_of_disc_partial_bank_then_eom() {
        let (_d, img, raw) = image();
        let total = img.sectors;
        let mut s = t(&img, INST);
        s.init(16, 4);
        s.start(0, total - 6);
        assert_eq!(s.stat(0), 6);
        let r = s.read(0, 4);
        assert_eq!(r.reply, 4);
        assert_eq!(r.ee_writes[0].1, sectors_of(&raw, total - 6, 4));
        let r = s.read(0, 4);
        assert_eq!(r.reply, 2);
        assert_eq!(r.ee_writes[0].1, sectors_of(&raw, total - 2, 2));
        let r = s.read(0, 4);
        assert_eq!((r.reply, r.ee_writes.len()), (ERR_EOM << 16, 0));
        assert_eq!(s.start(0, total + 10), 1);
        assert_eq!(s.read(0, 1).reply, ERR_EOM << 16);

        // Real timing: bank 1 full time, bank 2 only the 2 sectors left.
        let sc = sector_clocks(false);
        let mut s = t(&img, REAL);
        s.init(16, 4);
        s.start(0, total - 6);
        let d1 = FAR_SEEK_CLOCKS + 4 * sc;
        assert_eq!(s.stat(d1), 4);
        assert_eq!(s.stat(d1 + 2 * sc - 1), 4);
        assert_eq!(s.stat(d1 + 2 * sc), 6);
        assert_eq!(s.read(d1 + 2 * sc, 6).reply, 6);
        assert_eq!(s.read(d1 + 2 * sc, 6).reply, ERR_EOM << 16);
        // Not at the end yet: an empty ring is plain 0, not EOM.
        s.start(0, 20);
        assert_eq!(s.read(0, 1).reply, 0);
    }

    #[test]
    fn read_errors() {
        let (d, img, _) = image();
        let mut s = t(&img, INST);
        s.init(16, 4);
        s.start(0, 20);
        std::fs::remove_file(&img.path).unwrap();
        let r = s.read(0, 4);
        assert_eq!((r.reply, r.ee_writes.len()), (ERR_READ << 16, 0));
        assert_eq!(s.stat(0), 16, "failed read consumes nothing");
        drop(d);

        let mut s = T {
            st: Stream::default(),
            img: None,
            timing: INST,
        };
        assert_eq!(s.init(16, 4), 1);
        assert_eq!(s.start(0, 20), 1);
        assert_eq!(s.stat(0), 0);
        let r = s.read(0, 4);
        assert_eq!((r.reply, r.ee_writes.len()), (0, 0));
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        let (_d, img, _) = image();
        let mut s = t(&img, REAL);
        s.init(u32::MAX, 512);
        s.start(u64::MAX, u32::MAX);
        assert_eq!(s.stat(u64::MAX), 0);
        s.start(u64::MAX, 20);
        s.stat(u64::MAX);
        s.read(u64::MAX, u32::MAX);
    }

    #[test]
    fn fuzz_never_panics() {
        let (_d, img, _) = image();
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for timing in [REAL, INST] {
            for with_img in [true, false] {
                let mut st = Stream::default();
                let mut now = 0u64;
                for _ in 0..6000 {
                    now = now.saturating_add(rnd() % 3_000_000);
                    let mut w = [0u32; 5];
                    for v in w.iter_mut() {
                        *v = match rnd() % 6 {
                            0 => 0,
                            1 => u32::MAX,
                            2 => (rnd() % 300) as u32,
                            3 => (rnd() % 20) as u32,
                            _ => rnd() as u32,
                        };
                    }
                    w[3] = (rnd() % 12) as u32;
                    let mut args = le(&w);
                    if rnd() % 8 == 0 {
                        args.truncate((rnd() % 21) as usize);
                    }
                    let r = st.call(with_img.then_some(&img), now, timing, &args);
                    if !r.ee_writes.is_empty() {
                        assert_eq!(r.ee_writes.len(), 1);
                        assert_eq!(r.ee_writes[0].1.len(), (r.reply as usize) * SECTOR);
                    }
                }
            }
        }
    }
}
