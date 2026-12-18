// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE cdvdfsv RPC servers (D91): disc init/ready, sceCdSearchFile, sector
//! reads and the drive-state S-commands, answered from a user-supplied disc
//! image ([`crate::iso9660::CdImage`]).
//!
//! Clean-room from public ps2sdk libcdvd facts (server ids, function
//! numbers, packet layouts, result codes); no ps2sdk code. Reads complete at
//! once (instant DMA, like FILEIO D42) or after the D92 timing model.

use crate::iso9660::{CdImage, DirEntry, SectorFormat, SECTOR};

/// When disc commands complete (D92).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CdTiming {
    /// Seek + transfer time in guest clocks (default).
    #[default]
    Real,
    /// Every command completes at once (D91 behaviour).
    Instant,
}

impl CdTiming {
    pub fn parse(s: &str) -> Option<CdTiming> {
        match s {
            "real" => Some(CdTiming::Real),
            "instant" => Some(CdTiming::Instant),
            _ => None,
        }
    }
}

/// EE clocks per second (VSync interval × 59.94 Hz).
pub const EE_HZ: u64 = crate::intc::VSYNC_INTERVAL * 60_000 / 1001;
/// Drive speeds in 2048-byte sectors per second: CD 24× (75 × 24), DVD ≈ 4×.
pub const CD_SECTORS_PER_SEC: u64 = 1800;
pub const DVD_SECTORS_PER_SEC: u64 = 2700;
/// Seek times: near (≤ [`NEAR_SEEK_SECTORS`]), far base, far cap.
pub const NEAR_SEEK_SECTORS: u32 = 4096;
pub const NEAR_SEEK_CLOCKS: u64 = EE_HZ * 2 / 1000;
pub const FAR_SEEK_CLOCKS: u64 = EE_HZ * 80 / 1000;
pub const MAX_SEEK_CLOCKS: u64 = EE_HZ * 150 / 1000;
/// Sectors in 1 GB (the far-seek distance unit).
const SEEK_UNIT_SECTORS: u64 = (1 << 30) / SECTOR as u64;

/// Guest clocks to transfer one sector.
pub fn sector_clocks(dvd: bool) -> u64 {
    EE_HZ
        / if dvd {
            DVD_SECTORS_PER_SEC
        } else {
            CD_SECTORS_PER_SEC
        }
}

/// Guest clocks to move the head from `head` (the sector after the last one
/// read; `None` = unknown, e.g. after a reset) to `lbn`.
pub fn seek_clocks(head: Option<u32>, lbn: u32) -> u64 {
    match head {
        Some(h) if h == lbn => 0,
        Some(h) if h.abs_diff(lbn) <= NEAR_SEEK_SECTORS => NEAR_SEEK_CLOCKS,
        Some(h) => {
            let units = h.abs_diff(lbn) as u64 / SEEK_UNIT_SECTORS;
            (FAR_SEEK_CLOCKS + units * EE_HZ / 1000).min(MAX_SEEK_CLOCKS)
        }
        None => FAR_SEEK_CLOCKS,
    }
}

pub const SID_CD_INIT: u32 = 0x8000_0592;
/// S-commands (clock, disk type, error, status, tray, ...).
pub const SID_CD_SCMD: u32 = crate::fileio::SID_CD_SCMD;
/// N-commands (read, seek, standby, ...).
pub const SID_CD_NCMD: u32 = 0x8000_0595;
pub const SID_CD_SEARCHFILE: u32 = 0x8000_0597;
pub const SID_CD_DISKREADY: u32 = 0x8000_059A;

pub const NCMD_READ: u32 = 1;
pub const NCMD_DVDREAD: u32 = 3;
pub const NCMD_GETTOC: u32 = 4;
pub const NCMD_SEEK: u32 = 5;
pub const NCMD_STANDBY: u32 = 6;
pub const NCMD_STOP: u32 = 7;
pub const NCMD_PAUSE: u32 = 8;
pub const NCMD_STREAM: u32 = 9;
pub const NCMD_DISKREADY: u32 = 14;

pub const SCMD_READCLOCK: u32 = crate::fileio::CD_SCMD_READCLOCK;
pub const SCMD_GETDISKTYPE: u32 = 3;
pub const SCMD_GETERROR: u32 = 4;
pub const SCMD_TRAYREQ: u32 = 5;
pub const SCMD_STATUS: u32 = 12;
pub const SCMD_BREAK: u32 = 22;
pub const SCMD_MMODE: u32 = 34;
pub const SCMD_READDVDDUALINFO: u32 = 39;
/// Bytes GETTOC sends to `eedest`.
pub const TOC_BYTES: usize = 0x810;

/// `sceCdDiskReady` results.
pub const CD_COMPLETE: u32 = 2;
pub const CD_NOT_READY: u32 = 6;
/// Disk types (`SCECdvdMediaType`).
pub const DISK_NONE: u32 = 0x00;
pub const DISK_PS2CD: u32 = 0x12;
pub const DISK_PS2DVD: u32 = 0x14;
/// Largest image still reported as a CD (80-minute CD = 360 000 sectors).
pub const MAX_CD_SECTORS: u32 = 360_000;
/// Drive states (`sceCdStatus`).
pub const STAT_STOP: u32 = 0x00;
pub const STAT_PAUSE: u32 = 0x0A;
/// Error codes (`sceCdGetError`). 0x21/0x22 are UNVERIFIED choices for
/// "too long" / "sector format we do not serve yet".
pub const ERR_NONE: u32 = 0x00;
pub const ERR_NODISC: u32 = 0x12;
pub const ERR_IPI: u32 = 0x20;
pub const ERR_ILI: u32 = 0x21;
pub const ERR_PRM: u32 = 0x22;
pub const ERR_READ: u32 = 0x30;

/// cdvdfsv / cdvdman versions reported by INIT; > 0x104 selects the EE's
/// 64-byte unaligned-data packet layout (both layouts start with size1,
/// size2, dest1, dest2, which is all the HLE writes).
pub const CDVDFSV_VERSION: u32 = 0x0105;
/// Largest single read (bytes), like FILEIO's.
pub const MAX_READ_BYTES: u64 = crate::fileio::MAX_READ as u64;
/// Search requests kept for the run report.
const MAX_SEARCH_LOG: usize = 64;
/// `sceCdSearchFile` limits: path levels, compared file-name bytes.
const MAX_SEARCH_LEVELS: usize = 8;
const NAME_CMP: usize = 12;

/// One `sceCdSearchFile` call for the run report (path = untrusted guest bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdSearch {
    pub path: Vec<u8>,
    pub found: bool,
}

/// Drive state that lives in the IOP (reset with it, except `timing` and
/// the run-report counters).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cdvd {
    /// Host setting (D92): real or instant command completion.
    pub timing: CdTiming,
    /// Guest clock of the call being served (set by the IOP before `serve`).
    pub now: u64,
    /// Sector after the last one read (`None` = unknown: far seek).
    pub head: Option<u32>,
    /// Clock at which the drive finishes its queued commands.
    pub busy_until: u64,
    /// EE stream (`sceCdSt*`, D92).
    pub stream: crate::cdvd_stream::Stream,
    /// Last N-command error (`sceCdGetError`).
    pub error: u32,
    /// Sectors read so far (run report).
    pub sectors_read: u64,
    pub reads: u64,
    pub searches: Vec<CdSearch>,
}

/// What a served call does: reply words (cut to the client's receive size by
/// the caller) and EE memory writes (instant DMA).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Served {
    pub reply: Vec<u32>,
    pub ee_writes: Vec<(u32, Vec<u8>)>,
    /// Guest clock at which the call completes (D92): its EE writes and
    /// RPC_END wait until then. `None` = at once.
    pub due: Option<u64>,
}

impl Served {
    fn words(reply: Vec<u32>) -> Option<Served> {
        Some(Served {
            reply,
            ..Served::default()
        })
    }
}

fn word(p: &[u8], at: usize) -> u32 {
    p.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Disk type of an image (or of no disc).
pub fn disk_type(image: Option<&CdImage>) -> u32 {
    match image {
        None => DISK_NONE,
        Some(i) if i.sectors <= MAX_CD_SECTORS => DISK_PS2CD,
        Some(_) => DISK_PS2DVD,
    }
}

/// `sceCdlFILE` (32 bytes) + the ISO flags word, as cdvdman fills them:
/// lsn, size, name[16] (NUL-terminated, cut to 15), date = 0, second,
/// minute, hour, day, month, year (little-endian u16, 1900 + stored year).
pub fn cdl_file(e: &DirEntry) -> [u8; 36] {
    let mut f = [0u8; 36];
    f[0..4].copy_from_slice(&e.lba.to_le_bytes());
    f[4..8].copy_from_slice(&e.size.to_le_bytes());
    let n = e.name.len().min(15);
    f[8..8 + n].copy_from_slice(&e.name[..n]);
    let d = e.date;
    let year = 1900 + d[0] as u16;
    f[24..32].copy_from_slice(&[
        0,
        d[5],
        d[4],
        d[3],
        d[2],
        d[1],
        year as u8,
        (year >> 8) as u8,
    ]);
    let flags: u32 = if e.is_dir { 2 } else { 0 };
    f[32..36].copy_from_slice(&flags.to_le_bytes());
    f
}

/// cdvdman's search: `\DIR\SUB\NAME.EXT;1`; directories match exactly, the
/// file name on its first 12 bytes (so the `;1` is needed unless the name
/// is longer than 12 bytes). `None` = not found (or a disc error).
pub fn search(image: &CdImage, path: &[u8]) -> Option<DirEntry> {
    search_layer(image, path, 0)
}

/// [`search`] on layer `layer` of a dual-layer image (D92); the returned
/// `lba` is an absolute image sector.
pub fn search_layer(image: &CdImage, path: &[u8], layer: u32) -> Option<DirEntry> {
    let image = &image.layer(layer)?;
    let rest = path.strip_prefix(b"\\")?;
    let comps: Vec<&[u8]> = rest.split(|&b| b == b'\\').collect();
    let (file, dirs) = comps.split_last()?;
    if file.is_empty() || comps.len() > MAX_SEARCH_LEVELS || dirs.iter().any(|d| d.is_empty()) {
        return None;
    }
    let dir = image.lookup(dirs).ok()??;
    if !dir.is_dir {
        return None;
    }
    let key = &file[..file.len().min(NAME_CMP)];
    image
        .list(&dir)
        .ok()?
        .into_iter()
        .skip(2) // "." and ".." (cdvdman names them "." / "..")
        .find(|e| e.name[..e.name.len().min(NAME_CMP)] == *key)
}

impl Cdvd {
    /// Serves one call. `args` = the call's send data. `None` = not
    /// implemented (the caller counts it).
    pub fn serve(
        &mut self,
        image: Option<&CdImage>,
        clock: [u8; 8],
        sid: u32,
        func: u32,
        args: &[u8],
    ) -> Option<Served> {
        let ready = if image.is_some() {
            CD_COMPLETE
        } else {
            CD_NOT_READY
        };
        match (sid, func) {
            // Reply: retres, cdvdfsv version, cdvdman version, debug mode.
            (SID_CD_INIT, _) => Served::words(vec![1, CDVDFSV_VERSION, CDVDFSV_VERSION, 0]),
            (SID_CD_DISKREADY, _) | (SID_CD_NCMD, NCMD_DISKREADY) => Served::words(vec![ready]),
            (SID_CD_SEARCHFILE, _) => Some(self.search_file(image, args)),
            (SID_CD_NCMD, NCMD_READ | NCMD_DVDREAD) => Some(self.read(image, func, args)),
            (SID_CD_NCMD, NCMD_SEEK) if image.is_some() => {
                self.error = ERR_NONE;
                let lbn = word(args, 0);
                let start = self.start();
                let due = start + seek_clocks(self.head, lbn);
                self.head = Some(lbn);
                Some(self.timed(vec![1], Vec::new(), due))
            }
            (SID_CD_NCMD, NCMD_SEEK | NCMD_STANDBY | NCMD_STOP | NCMD_PAUSE) => {
                self.error = if image.is_some() {
                    ERR_NONE
                } else {
                    ERR_NODISC
                };
                Served::words(vec![u32::from(image.is_some())])
            }
            (SID_CD_NCMD, NCMD_GETTOC) => Some(self.get_toc(image, args)),
            (SID_CD_NCMD, NCMD_STREAM) => {
                let r = self.stream.call(image, self.now, self.timing, args);
                Some(Served {
                    reply: vec![r.reply],
                    ee_writes: r.ee_writes,
                    due: None,
                })
            }
            (SID_CD_SCMD, SCMD_READDVDDUALINFO) => {
                let l1 = image
                    .filter(|i| disk_type(Some(i)) == DISK_PS2DVD)
                    .and_then(|i| i.layer1);
                Served::words(vec![1, u32::from(l1.is_some()), l1.unwrap_or(0)])
            }
            (SID_CD_SCMD, SCMD_READCLOCK) => {
                let w = |i: usize| word(&clock, i);
                Served::words(vec![1, w(0), w(4)])
            }
            (SID_CD_SCMD, SCMD_GETDISKTYPE) => Served::words(vec![disk_type(image)]),
            (SID_CD_SCMD, SCMD_GETERROR) => Served::words(vec![self.error]),
            (SID_CD_SCMD, SCMD_TRAYREQ) => Served::words(vec![1, 0]),
            (SID_CD_SCMD, SCMD_STATUS) => Served::words(vec![if image.is_some() {
                STAT_PAUSE
            } else {
                STAT_STOP
            }]),
            (SID_CD_SCMD, SCMD_BREAK | SCMD_MMODE) => Served::words(vec![1]),
            _ => None,
        }
    }

    /// Start clock of a new disc command: after the queued ones.
    fn start(&self) -> u64 {
        self.now.max(self.busy_until)
    }

    /// Records a command finishing at `due`; `None` with instant timing.
    fn finish(&mut self, due: u64) -> Option<u64> {
        match self.timing {
            CdTiming::Instant => None,
            CdTiming::Real => {
                self.busy_until = due;
                (due > self.now).then_some(due)
            }
        }
    }

    fn timed(&mut self, reply: Vec<u32>, ee_writes: Vec<(u32, Vec<u8>)>, due: u64) -> Served {
        let due = self.finish(due);
        Served {
            reply,
            ee_writes,
            due,
        }
    }

    /// GETTOC: reply {1, isdvd}, 0x810 TOC bytes to `eedest` (send word 0).
    /// Only the DVD dual-layer fields cdvdman reads are filled (D92):
    /// byte 14 = 0x20 (parallel dual layer), bytes 21..24 = big-endian
    /// `layer1_start + 0x30000 - 1`. Everything else is 0 (UNVERIFIED).
    fn get_toc(&mut self, image: Option<&CdImage>, args: &[u8]) -> Served {
        let Some(i) = image else {
            self.error = ERR_NODISC;
            return Served::words(vec![0, 0]).unwrap_or_default();
        };
        self.error = ERR_NONE;
        let dvd = disk_type(Some(i)) == DISK_PS2DVD;
        let mut toc = vec![0u8; TOC_BYTES];
        if let (true, Some(l1)) = (dvd, i.layer1) {
            toc[14] = 0x20;
            let v = l1.wrapping_add(0x30000 - 1).to_be_bytes();
            toc[21..24].copy_from_slice(&v[1..4]);
        }
        let due = self.start() + NEAR_SEEK_CLOCKS;
        self.timed(vec![1, u32::from(dvd)], vec![(word(args, 0), toc)], due)
    }

    /// Search packet: sceCdlFILE (32), [attributes (4)], path[256], eedest,
    /// [layer] — the layout is chosen by the send size (0x124 / 0x128 / 0x12c).
    fn search_file(&mut self, image: Option<&CdImage>, args: &[u8]) -> Served {
        let (path_at, layer) = match args.len() {
            0x12c => (36, word(args, 36 + 256 + 4)),
            0x128 => (36, 0),
            _ => (32, 0),
        };
        let path: Vec<u8> = args
            .get(path_at..)
            .unwrap_or(&[])
            .iter()
            .take(256)
            .take_while(|&&b| b != 0)
            .copied()
            .collect();
        let dest = word(args, path_at + 256);
        let found = image.and_then(|i| search_layer(i, &path, layer));
        if self.searches.len() < MAX_SEARCH_LOG {
            self.searches.push(CdSearch {
                path: path.clone(),
                found: found.is_some(),
            });
        }
        let mut s = Served {
            reply: vec![u32::from(found.is_some())],
            ..Served::default()
        };
        if let Some(e) = found {
            let n = if path_at == 32 { 32 } else { 36 };
            s.ee_writes.push((dest, cdl_file(&e)[..n].to_vec()));
        }
        s
    }

    /// Read packet: lbn, sectors, buf, rmode (trycount | spindle << 8 |
    /// datapattern << 16), eeremaindest, eedest (read position).
    fn read(&mut self, image: Option<&CdImage>, func: u32, args: &[u8]) -> Served {
        let (lbn, sectors, buf) = (word(args, 0), word(args, 4), word(args, 8));
        let pattern = (word(args, 12) >> 16) & 0xFF;
        let (remain, pos_dest) = (word(args, 16), word(args, 20));
        let mut s = Served {
            reply: vec![1],
            ..Served::default()
        };
        // PS2 DVDs always read 2048-byte sectors (cdvdfsv forces it); CDs
        // take datapattern 0/1/2 = 2048/2328/2340 (D92).
        let dvd = image.is_some_and(|i| disk_type(Some(i)) == DISK_PS2DVD);
        let format = match pattern {
            _ if dvd || func != NCMD_READ => Some(SectorFormat::S2048),
            0 => Some(SectorFormat::S2048),
            1 => Some(SectorFormat::S2328),
            2 => Some(SectorFormat::S2340),
            _ => None,
        };
        let bytes = sectors as u64 * format.map_or(SECTOR, |f| f.bytes()) as u64;
        let result = match (image, format) {
            (None, _) => Err(ERR_NODISC),
            (_, None) => Err(ERR_PRM),
            (Some(_), _) if bytes > MAX_READ_BYTES => Err(ERR_ILI),
            (Some(i), _) if lbn as u64 + sectors as u64 > i.sectors as u64 => Err(ERR_IPI),
            (Some(i), Some(f)) => {
                let mut data = Vec::with_capacity(bytes as usize);
                i.read_format(lbn, sectors, f, &mut data)
                    .map(|_| data)
                    .map_err(|_| ERR_READ)
            }
        };
        let done = match result {
            Ok(data) => {
                self.error = ERR_NONE;
                self.reads += 1;
                self.sectors_read += sectors as u64;
                if !data.is_empty() {
                    s.ee_writes.push((buf, data));
                }
                let start = self.start();
                let due = start + seek_clocks(self.head, lbn) + sectors as u64 * sector_clocks(dvd);
                self.head = Some(lbn + sectors);
                s.due = self.finish(due);
                bytes as u32
            }
            Err(e) => {
                self.error = e;
                0
            }
        };
        // The whole transfer went straight to `buf`: no unaligned head/tail
        // for the EE's completion handler to copy (size1 = size2 = 0).
        if remain != 0 {
            s.ee_writes.push((remain, vec![0; 16]));
        }
        if func == NCMD_READ && pos_dest != 0 {
            s.ee_writes.push((pos_dest, done.to_le_bytes().to_vec()));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso9660::{self, CdImage, DirEntry, Layout};

    const CLOCK: [u8; 8] = [0, 1, 2, 3, 0, 4, 5, 6];

    fn le(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn data(n: usize, seed: u8) -> Vec<u8> {
        (0..n)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    /// An image with SYSTEM.CNF, DATA/A.BIN (5000 bytes), DATA/LONGNAME.DAT.
    fn image() -> (tempfile::TempDir, CdImage) {
        let a = data(5000, 7);
        let iso = iso9660::build(&[
            ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\MAIN.ELF;1\r\n"),
            ("DATA/A.BIN", &a),
            ("DATA/LONGNAME.DAT", b"long"),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.iso");
        std::fs::write(&p, iso).unwrap();
        let img = CdImage::open(&p).unwrap();
        (dir, img)
    }

    /// A search packet of `size` (0x124 / 0x128 / 0x12c) bytes.
    fn search_pkt(size: usize, path: &[u8], dest: u32, layer: u32) -> Vec<u8> {
        let mut p = vec![0u8; size];
        let at = if size == 0x124 { 32 } else { 36 };
        p[at..at + path.len()].copy_from_slice(path);
        p[at + 256..at + 260].copy_from_slice(&dest.to_le_bytes());
        if size == 0x12c {
            p[0x128..0x12c].copy_from_slice(&layer.to_le_bytes());
        }
        p
    }

    fn read_pkt(lbn: u32, sectors: u32, buf: u32, pattern: u32) -> Vec<u8> {
        le(&[lbn, sectors, buf, 16 | (pattern << 16), 0x5000, 0x6000])
    }

    #[test]
    fn cdl_file_layout_matches_cdvdman() {
        let e = DirEntry {
            name: b"SYSTEM.CNF;1".to_vec(),
            lba: 0x1234,
            size: 77,
            is_dir: false,
            date: [100, 1, 2, 3, 4, 5, 0],
        };
        let f = cdl_file(&e);
        assert_eq!(&f[0..8], &[0x34, 0x12, 0, 0, 77, 0, 0, 0]);
        assert_eq!(&f[8..24], b"SYSTEM.CNF;1\0\0\0\0");
        // flags slot, sec, min, hour, day, month, year 2000 = 0x07D0 LE.
        assert_eq!(&f[24..32], &[0, 5, 4, 3, 2, 1, 0xD0, 0x07]);
        assert_eq!(&f[32..36], &[0, 0, 0, 0]);
        let d = cdl_file(&DirEntry {
            name: b"A_VERY_LONG_NAME_X;1".to_vec(),
            is_dir: true,
            ..e
        });
        assert_eq!(&d[8..24], b"A_VERY_LONG_NAM\0"); // cut to 15 + NUL
        assert_eq!(&d[32..36], &[2, 0, 0, 0]);
    }

    #[test]
    fn disk_type_follows_the_image_size() {
        let mk = |sectors| CdImage {
            path: "x.iso".into(),
            layout: Layout::Cooked,
            sectors,
            volume_sectors: sectors,
            root: DirEntry {
                name: vec![0],
                lba: 18,
                size: 2048,
                is_dir: true,
                date: [0; 7],
            },
            layer1: None,
            base: 0,
        };
        assert_eq!(disk_type(None), DISK_NONE);
        assert_eq!(disk_type(Some(&mk(MAX_CD_SECTORS))), DISK_PS2CD);
        assert_eq!(disk_type(Some(&mk(MAX_CD_SECTORS + 1))), DISK_PS2DVD);
    }

    fn fake_image(sectors: u32, layer1: Option<u32>) -> CdImage {
        CdImage {
            path: "x.iso".into(),
            layout: Layout::Cooked,
            sectors,
            volume_sectors: sectors,
            root: DirEntry {
                name: vec![0],
                lba: 18,
                size: 2048,
                is_dir: true,
                date: [0; 7],
            },
            layer1,
            base: 0,
        }
    }

    /// D92 GETTOC: reply {1, isdvd}, 0x810 bytes to eedest; a dual-layer DVD
    /// sets byte 14 = 0x20 and bytes 21..24 so that cdvdman's
    /// `toc[23] + toc[22] << 8 + toc[21] << 16 - 0x30000 + 1` = layer1 start.
    /// READDVDDUALINFO agrees. Timed: the answer waits for a near seek.
    #[test]
    fn gettoc_and_dual_info() {
        let mut cd = Cdvd {
            now: 500,
            ..Cdvd::default()
        };
        let dual = fake_image(2_000_000, Some(1_234_567));
        let r = cd
            .serve(
                Some(&dual),
                CLOCK,
                SID_CD_NCMD,
                NCMD_GETTOC,
                &le(&[0x7000, 0, 0]),
            )
            .unwrap();
        assert_eq!(r.reply, [1, 1]);
        assert_eq!(r.due, Some(500 + NEAR_SEEK_CLOCKS));
        let (dest, toc) = &r.ee_writes[0];
        assert_eq!((*dest, toc.len()), (0x7000, TOC_BYTES));
        assert_eq!(toc[14], 0x20);
        let l1 = toc[23] as u32 + ((toc[22] as u32) << 8) + ((toc[21] as u32) << 16) - 0x30000 + 1;
        assert_eq!(l1, 1_234_567);
        assert_eq!(toc.iter().filter(|&&b| b != 0).count(), 4);
        let info = |cd: &mut Cdvd, i: &CdImage| {
            cd.serve(Some(i), CLOCK, SID_CD_SCMD, SCMD_READDVDDUALINFO, &[])
                .unwrap()
                .reply
        };
        assert_eq!(info(&mut cd, &dual), [1, 1, 1_234_567]);
        // Single-layer DVD and CD: no dual flag; CD TOC says not a DVD.
        let single = fake_image(2_000_000, None);
        assert_eq!(info(&mut cd, &single), [1, 0, 0]);
        let cdi = fake_image(1000, Some(500));
        assert_eq!(info(&mut cd, &cdi), [1, 0, 0]);
        cd.timing = CdTiming::Instant;
        let r = cd
            .serve(
                Some(&cdi),
                CLOCK,
                SID_CD_NCMD,
                NCMD_GETTOC,
                &le(&[0x7000, 0, 0]),
            )
            .unwrap();
        assert_eq!((r.reply.as_slice(), r.due), ([1, 0].as_slice(), None));
        assert!(r.ee_writes[0].1.iter().all(|&b| b == 0));
        // No disc: error, nothing written.
        let r = cd
            .serve(None, CLOCK, SID_CD_NCMD, NCMD_GETTOC, &le(&[0x7000, 0, 0]))
            .unwrap();
        assert_eq!(
            (r.reply.as_slice(), r.ee_writes.len()),
            ([0, 0].as_slice(), 0)
        );
        assert_eq!(cd.error, ERR_NODISC);
    }

    /// D92 wiring: SEARCHFILE layer 1 finds a layer-1 file at its absolute
    /// sector and reads it back; NCMD 9 drives the EE stream (INIT, START,
    /// READ straight to EE memory).
    #[test]
    fn layer1_search_and_stream_through_serve() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("dual.iso");
        let a = data(3000, 1);
        let b = data(5000, 2);
        std::fs::write(
            &p,
            crate::iso9660::build_dual(&[("A.BIN", &a)], &[("B.BIN", &b)]),
        )
        .unwrap();
        let img = CdImage::open(&p).unwrap();
        let l1 = img.layer1.unwrap();
        let mut cd = Cdvd {
            timing: CdTiming::Instant,
            ..Cdvd::default()
        };
        let pkt = search_pkt(0x12c, b"\\B.BIN;1", 0x7000, 1);
        let r = cd
            .serve(Some(&img), CLOCK, SID_CD_SEARCHFILE, 0, &pkt)
            .unwrap();
        assert_eq!(r.reply, [1]);
        let lsn = word(&r.ee_writes[0].1, 0);
        assert!(lsn > l1, "{lsn} {l1}");
        let mut got = Vec::new();
        img.read(lsn, 3, &mut got).unwrap();
        assert_eq!(&got[..5000], &b[..]);
        // Layer 0 does not see it, layer 1 does not see A.BIN.
        let pkt0 = search_pkt(0x12c, b"\\B.BIN;1", 0x7000, 0);
        assert_eq!(
            cd.serve(Some(&img), CLOCK, SID_CD_SEARCHFILE, 0, &pkt0)
                .unwrap()
                .reply,
            [0]
        );
        let pkta = search_pkt(0x12c, b"\\A.BIN;1", 0x7000, 1);
        assert_eq!(
            cd.serve(Some(&img), CLOCK, SID_CD_SEARCHFILE, 0, &pkta)
                .unwrap()
                .reply,
            [0]
        );
        // Stream: INIT 8 sectors in 2 banks, START at lsn, READ 3.
        let st = |cd: &mut Cdvd, w: &[u32]| {
            cd.serve(Some(&img), CLOCK, SID_CD_NCMD, NCMD_STREAM, &le(w))
                .unwrap()
        };
        assert_eq!(st(&mut cd, &[8, 2, 0x1000, 5, 0]).reply, [1]);
        assert_eq!(st(&mut cd, &[lsn, 0, 0, 1, 0]).reply, [1]);
        let r = st(&mut cd, &[0, 3, 0x40_0000, 2, 0]);
        assert_eq!((r.reply.as_slice(), r.due), ([3].as_slice(), None));
        assert_eq!(r.ee_writes[0].0, 0x40_0000);
        assert_eq!(&r.ee_writes[0].1[..], &got[..3 * 2048]);
        // STAT: what the 2 banks hold (cut at the end of the disc) minus the 3 taken.
        let held = 8.min(img.sectors - lsn);
        assert_eq!(st(&mut cd, &[0, 0, 0, 6, 0]).reply, [held - 3]);
    }

    /// D92 timing numbers by hand: CD 24× = 1800 sectors/s, DVD 2700/s;
    /// seeks 0 (sequential) / 2 ms (≤ 4096 sectors) / 80 ms + 1 ms per GB,
    /// capped at 150 ms; unknown head = 80 ms.
    #[test]
    fn timing_known_values() {
        assert_eq!(EE_HZ, 294_905_094);
        assert_eq!(sector_clocks(false), EE_HZ / 1800);
        assert_eq!(sector_clocks(true), EE_HZ / 2700);
        assert_eq!(seek_clocks(Some(100), 100), 0);
        assert_eq!(seek_clocks(Some(100), 100 + 4096), EE_HZ * 2 / 1000);
        assert_eq!(seek_clocks(Some(100 + 4097), 100), EE_HZ * 80 / 1000);
        assert_eq!(seek_clocks(None, 0), EE_HZ * 80 / 1000);
        // 3 GB away: 80 + 3 ms.
        let gb = (1u32 << 30) / 2048;
        assert_eq!(
            seek_clocks(Some(0), 3 * gb),
            EE_HZ * 80 / 1000 + 3 * (EE_HZ / 1000)
        );
        assert_eq!(seek_clocks(Some(0), u32::MAX), EE_HZ * 150 / 1000);
    }

    #[test]
    fn no_disc_answers() {
        let mut cd = Cdvd::default();
        let s = |cd: &mut Cdvd, sid, f, a: &[u8]| cd.serve(None, CLOCK, sid, f, a).unwrap();
        assert_eq!(
            s(&mut cd, SID_CD_INIT, 0, &le(&[0])).reply,
            [1, 0x105, 0x105, 0]
        );
        assert_eq!(
            s(&mut cd, SID_CD_DISKREADY, 0, &le(&[0])).reply,
            [CD_NOT_READY]
        );
        assert_eq!(
            s(&mut cd, SID_CD_NCMD, NCMD_DISKREADY, &[]).reply,
            [CD_NOT_READY]
        );
        assert_eq!(
            s(&mut cd, SID_CD_SCMD, SCMD_GETDISKTYPE, &[]).reply,
            [DISK_NONE]
        );
        assert_eq!(s(&mut cd, SID_CD_SCMD, SCMD_STATUS, &[]).reply, [STAT_STOP]);
        assert_eq!(
            s(&mut cd, SID_CD_SCMD, SCMD_READCLOCK, &[]).reply,
            [1, 0x0302_0100, 0x0605_0400]
        );
        let r = s(&mut cd, SID_CD_NCMD, NCMD_READ, &read_pkt(16, 1, 0x1000, 0));
        // No data; the unaligned-data packet is zeroed, the position is 0.
        assert_eq!(r.ee_writes, [(0x5000, vec![0; 16]), (0x6000, vec![0; 4])]);
        assert_eq!(
            s(&mut cd, SID_CD_SCMD, SCMD_GETERROR, &[]).reply,
            [ERR_NODISC]
        );
        let f = s(
            &mut cd,
            SID_CD_SEARCHFILE,
            0,
            &search_pkt(0x124, b"\\SYSTEM.CNF;1", 0x7000, 0),
        );
        assert_eq!((f.reply, f.ee_writes), (vec![0], vec![]));
        let t = cd
            .serve(None, CLOCK, SID_CD_NCMD, NCMD_GETTOC, &[])
            .unwrap();
        assert_eq!((t.reply, t.ee_writes.len()), (vec![0, 0], 0));
        assert!(cd.serve(None, CLOCK, SID_CD_NCMD, 2, &[]).is_none()); // CDDA read: counted
    }

    #[test]
    fn search_file_layouts_and_name_rules() {
        let (_d, img) = image();
        let a = img.lookup(&[b"DATA", b"A.BIN;1"]).unwrap().unwrap();
        let mut cd = Cdvd::default();
        let mut find = |size, path: &[u8], layer| {
            cd.serve(
                Some(&img),
                CLOCK,
                SID_CD_SEARCHFILE,
                0,
                &search_pkt(size, path, 0x7000, layer),
            )
            .unwrap()
        };
        // Old layout (EE libcdvd today): 32 bytes back.
        let r = find(0x124, b"\\DATA\\A.BIN;1", 0);
        assert_eq!(r.reply, [1]);
        assert_eq!(r.ee_writes, [(0x7000, cdl_file(&a)[..32].to_vec())]);
        assert_eq!(&r.ee_writes[0].1[0..8], &le(&[a.lba, 5000])[..]);
        // Newer layouts: path at +36, 36 bytes back (with the flags word).
        let r = find(0x128, b"\\DATA\\A.BIN;1", 0);
        assert_eq!(r.ee_writes, [(0x7000, cdl_file(&a).to_vec())]);
        assert_eq!(find(0x12c, b"\\DATA\\A.BIN;1", 0).reply, [1]);
        assert_eq!(find(0x12c, b"\\DATA\\A.BIN;1", 1).reply, [0]); // layer 1: item 21
                                                                   // Exact directory names, first 12 bytes of the file name.
        assert_eq!(find(0x124, b"\\DATA\\A.BIN", 0).reply, [0]); // ";1" needed
        assert_eq!(find(0x124, b"\\data\\A.BIN;1", 0).reply, [0]); // case-sensitive
        assert_eq!(find(0x124, b"\\DATA\\a.bin;1", 0).reply, [0]);
        assert_eq!(find(0x124, b"DATA\\A.BIN;1", 0).reply, [0]); // must start with '\'
        assert_eq!(find(0x124, b"\\DATA\\LONGNAME.DAT", 0).reply, [1]); // 12-byte compare
        assert_eq!(find(0x124, b"\\DATA\\LONGNAME.DATX", 0).reply, [1]);
        assert_eq!(find(0x124, b"\\SYSTEM.CNF;1", 0).reply, [1]);
        assert_eq!(find(0x124, b"\\NOPE\\A.BIN;1", 0).reply, [0]);
        assert_eq!(find(0x124, b"\\SYSTEM.CNF;1\\X;1", 0).reply, [0]); // file as a dir
        assert_eq!(find(0x124, b"\\", 0).reply, [0]);
        assert_eq!(find(0x124, b"\\DATA\\\\A.BIN;1", 0).reply, [0]);
        let deep = b"\\A\\B\\C\\D\\E\\F\\G\\H\\X;1";
        assert_eq!(find(0x124, deep, 0).reply, [0]);
        assert_eq!(cd.searches.len(), 16);
        assert!(cd.searches[0].found && !cd.searches[4].found);
    }

    #[test]
    fn read_copies_sectors_and_reports_errors() {
        let (_d, img) = image();
        let a = img.lookup(&[b"DATA", b"A.BIN;1"]).unwrap().unwrap();
        let mut cd = Cdvd::default();
        let r = cd
            .serve(
                Some(&img),
                CLOCK,
                SID_CD_NCMD,
                NCMD_READ,
                &read_pkt(a.lba, 3, 0x10_0000, 0),
            )
            .unwrap();
        let mut want = data(5000, 7);
        want.resize(3 * 2048, 0); // the rest of the last sector is padding
        assert_eq!(
            r.ee_writes,
            [
                (0x10_0000, want),
                (0x5000, vec![0; 16]),
                (0x6000, 6144u32.to_le_bytes().to_vec())
            ]
        );
        assert_eq!((cd.error, cd.reads, cd.sectors_read), (ERR_NONE, 1, 3));
        // Sector 16 is the PVD.
        let r = cd
            .serve(
                Some(&img),
                CLOCK,
                SID_CD_NCMD,
                NCMD_READ,
                &read_pkt(16, 1, 0x2000, 0),
            )
            .unwrap();
        assert_eq!(&r.ee_writes[0].1[1..6], b"CD001");
        // Past the end: nothing copied, illegal-LSN error until the next good read.
        let end = img.sectors;
        let r = cd
            .serve(
                Some(&img),
                CLOCK,
                SID_CD_NCMD,
                NCMD_READ,
                &read_pkt(end - 1, 2, 0x2000, 0),
            )
            .unwrap();
        assert_eq!(r.ee_writes, [(0x5000, vec![0; 16]), (0x6000, vec![0; 4])]);
        let err = |cd: &mut Cdvd| {
            cd.serve(Some(&img), CLOCK, SID_CD_SCMD, SCMD_GETERROR, &[])
                .unwrap()
                .reply
        };
        assert_eq!(err(&mut cd), [ERR_IPI]);
        cd.serve(
            Some(&img),
            CLOCK,
            SID_CD_NCMD,
            NCMD_READ,
            &read_pkt(u32::MAX, 2, 0x2000, 0),
        );
        assert_eq!(err(&mut cd), [ERR_IPI]);
        // 2340-byte sectors (D92): header + subheader + data, position in bytes.
        let r = cd
            .serve(
                Some(&img),
                CLOCK,
                SID_CD_NCMD,
                NCMD_READ,
                &read_pkt(16, 1, 0x2000, 2),
            )
            .unwrap();
        assert_eq!(err(&mut cd), [ERR_NONE]);
        assert_eq!(r.ee_writes[0].1.len(), 2340);
        assert_eq!(&r.ee_writes[0].1[..4], &[0x00, 0x02, 0x16, 2]); // MSF 00:02:16, mode 2
        assert_eq!(&r.ee_writes[0].1[13..18], b"CD001");
        assert_eq!(r.ee_writes[2], (0x6000, 2340u32.to_le_bytes().to_vec()));
        cd.serve(
            Some(&img),
            CLOCK,
            SID_CD_NCMD,
            NCMD_READ,
            &read_pkt(16, 1, 0x2000, 3),
        );
        assert_eq!(err(&mut cd), [ERR_PRM]); // unknown datapattern
        cd.serve(
            Some(&img),
            CLOCK,
            SID_CD_NCMD,
            NCMD_READ,
            &read_pkt(0, 0x10_0000, 0x2000, 0),
        );
        assert_eq!(err(&mut cd), [ERR_ILI]);
        cd.serve(Some(&img), CLOCK, SID_CD_NCMD, NCMD_SEEK, &le(&[20]));
        assert_eq!(err(&mut cd), [ERR_NONE]);
        // DVDREAD: same copy, no read position (the EE does not pass one).
        let r = cd
            .serve(
                Some(&img),
                CLOCK,
                SID_CD_NCMD,
                NCMD_DVDREAD,
                &read_pkt(16, 1, 0x2000, 2),
            )
            .unwrap();
        assert_eq!(r.ee_writes.len(), 2);
        assert_eq!(cd.sectors_read, 6); // + the 2340-byte read
        let ready = cd
            .serve(Some(&img), CLOCK, SID_CD_DISKREADY, 0, &le(&[0]))
            .unwrap();
        assert_eq!(ready.reply, [CD_COMPLETE]);
        let ty = cd
            .serve(Some(&img), CLOCK, SID_CD_SCMD, SCMD_GETDISKTYPE, &[])
            .unwrap();
        assert_eq!(ty.reply, [DISK_PS2CD]);
    }
}
