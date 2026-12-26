// SPDX-License-Identifier: GPL-3.0-or-later
//! ISO 9660 disc images (D91): a read-only reader for user-supplied images and
//! a small writer for test images.
//!
//! Own code from the public ECMA-119 standard. Disc data is untrusted input:
//! every LBA and length is checked against the image, directory sizes and
//! entry counts are capped, and the image file is opened per access (never
//! written, never loaded whole).

use std::path::{Path, PathBuf};

/// Logical sector size of the data area.
pub const SECTOR: usize = 2048;
/// Raw CD sector size (`.bin` images).
pub const RAW_SECTOR: usize = 2352;
/// Largest directory extent read (bytes).
pub const MAX_DIR_BYTES: u32 = 1 << 20;
/// Most entries returned for one directory.
pub const MAX_DIR_ENTRIES: usize = 4096;
/// Deepest path accepted by [`CdImage::lookup`].
pub const MAX_DEPTH: usize = 8;

/// How 2048-byte logical sectors are stored in the image file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// `.iso`: sector n at byte n × 2048.
    Cooked,
    /// Raw 2352-byte sectors; user data at `offset` (16 = Mode 1, 24 = Mode 2 Form 1).
    Raw { offset: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IsoError {
    #[error("cannot read the disc image: {0}")]
    Io(String),
    #[error("not an ISO 9660 image: {0}")]
    Format(String),
    #[error("sector {lbn} (+{count}) is outside the image ({sectors} sectors)")]
    OutOfRange { lbn: u32, count: u32, sectors: u32 },
}

/// One directory record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// File identifier bytes as stored (e.g. `SYSTEM.CNF;1`); `.` and `..` are
    /// returned as `\0` / `\x01` (their on-disc identifiers).
    pub name: Vec<u8>,
    /// First logical sector of the extent.
    pub lba: u32,
    /// Data length in bytes.
    pub size: u32,
    pub is_dir: bool,
    /// Recording date: years since 1900, month, day, hour, minute, second,
    /// GMT offset (15-minute units), as stored.
    pub date: [u8; 7],
}

/// An opened image: the file path plus its parsed volume information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdImage {
    pub path: PathBuf,
    pub layout: Layout,
    /// Logical (2048-byte) sectors in the file.
    pub sectors: u32,
    /// Volume space size from the PVD.
    pub volume_sectors: u32,
    pub root: DirEntry,
    /// First sector of layer 1 on a dual-layer DVD image (D92), else `None`.
    pub layer1: Option<u32>,
    /// Sector added to every LBA stored in this volume's records (0 for layer
    /// 0; `layer1` for the view returned by [`CdImage::layer`]). `DirEntry::lba`
    /// is always an absolute image sector.
    pub base: u32,
}

/// Sector formats of a CD read (`sceCdRMode::datapattern`, D92).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorFormat {
    /// 2048 bytes of user data (datapattern 0).
    S2048,
    /// 2328 bytes: raw sector from byte 24 (datapattern 1).
    S2328,
    /// 2340 bytes: raw sector from byte 12 (datapattern 2).
    S2340,
}

impl SectorFormat {
    pub fn bytes(self) -> usize {
        match self {
            SectorFormat::S2048 => 2048,
            SectorFormat::S2328 => 2328,
            SectorFormat::S2340 => 2340,
        }
    }
}

fn io_err(e: std::io::Error) -> IsoError {
    IsoError::Io(e.to_string())
}

fn fmt_err(msg: &str) -> IsoError {
    IsoError::Format(msg.to_string())
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Reads exactly `buf.len()` bytes at `offset`; the file is opened per call.
fn read_at(path: &Path, offset: u64, buf: &mut [u8]) -> Result<(), IsoError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).map_err(io_err)?;
    f.seek(SeekFrom::Start(offset)).map_err(io_err)?;
    f.read_exact(buf).map_err(io_err)
}

/// Appends `count` logical sectors starting at `lbn` (range already checked).
fn read_sectors(
    path: &Path,
    layout: Layout,
    lbn: u32,
    count: u32,
    out: &mut Vec<u8>,
) -> Result<(), IsoError> {
    let start_len = out.len();
    let res = read_sectors_inner(path, layout, lbn, count, out);
    if res.is_err() {
        out.truncate(start_len);
    }
    res
}

fn read_sectors_inner(
    path: &Path,
    layout: Layout,
    lbn: u32,
    count: u32,
    out: &mut Vec<u8>,
) -> Result<(), IsoError> {
    match layout {
        Layout::Cooked => {
            let start = out.len();
            out.resize(start + count as usize * SECTOR, 0);
            read_at(path, lbn as u64 * SECTOR as u64, &mut out[start..])
        }
        Layout::Raw { offset } => {
            const CHUNK: u32 = 64;
            let mut raw = vec![0u8; RAW_SECTOR * CHUNK.min(count.max(1)) as usize];
            let mut done = 0u32;
            while done < count {
                let n = CHUNK.min(count - done);
                let first = (lbn as u64 + done as u64) * RAW_SECTOR as u64;
                read_at(path, first, &mut raw[..n as usize * RAW_SECTOR])?;
                for i in 0..n as usize {
                    let o = i * RAW_SECTOR + offset as usize;
                    out.extend_from_slice(&raw[o..o + SECTOR]);
                }
                done += n;
            }
            Ok(())
        }
    }
}

/// Parses one directory record (`rec` is exactly the record bytes).
/// `Ok(None)` = multi-extent entry (flag bit 7), which is skipped: this
/// reader does not support files split over several extents.
fn parse_record(rec: &[u8]) -> Result<Option<DirEntry>, IsoError> {
    if rec.len() < 34 {
        return Err(fmt_err("directory record shorter than 34 bytes"));
    }
    let name_len = rec[32] as usize;
    if name_len == 0 || 33 + name_len > rec.len() {
        return Err(fmt_err("directory record identifier overruns the record"));
    }
    let flags = rec[25];
    if flags & 0x80 != 0 {
        return Ok(None);
    }
    let mut date = [0u8; 7];
    date.copy_from_slice(&rec[18..25]);
    Ok(Some(DirEntry {
        name: rec[33..33 + name_len].to_vec(),
        lba: le32(rec, 2),
        size: le32(rec, 10),
        is_dir: flags & 2 != 0,
        date,
    }))
}

/// Parses the primary volume descriptor at absolute sector `pvd_sector`.
/// Returns the volume size and the root record with its LBA made absolute
/// (`+ base`: stored LBAs of a layer-1 volume are relative to its start).
fn parse_pvd(
    path: &Path,
    layout: Layout,
    sectors: u32,
    pvd_sector: u32,
    base: u32,
) -> Result<(u32, DirEntry), IsoError> {
    if pvd_sector >= sectors {
        return Err(fmt_err("volume descriptor outside the image"));
    }
    let mut pvd = Vec::with_capacity(SECTOR);
    read_sectors(path, layout, pvd_sector, 1, &mut pvd)?;
    if pvd[0] != 1 || &pvd[1..6] != b"CD001" || pvd[6] != 1 {
        return Err(fmt_err("missing primary volume descriptor (CD001)"));
    }
    let block = u16::from_le_bytes([pvd[128], pvd[129]]);
    let block_be = u16::from_be_bytes([pvd[130], pvd[131]]);
    if block != SECTOR as u16 || block_be != SECTOR as u16 {
        return Err(fmt_err("logical block size is not 2048"));
    }
    let volume_sectors = le32(&pvd, 80);
    let rlen = pvd[156] as usize;
    if rlen < 34 {
        return Err(fmt_err("root directory record too short"));
    }
    let mut root = parse_record(&pvd[156..156 + rlen])?
        .ok_or_else(|| fmt_err("root directory is multi-extent"))?;
    if !root.is_dir {
        return Err(fmt_err("root directory record is not a directory"));
    }
    root.lba = root
        .lba
        .checked_add(base)
        .ok_or_else(|| fmt_err("root directory LBA overflows"))?;
    Ok((volume_sectors, root))
}

/// Layer 1 start of a dual-layer image: candidates `volume_sectors - 16`
/// (PVD at `volume_sectors`) and `volume_sectors` (PVD at `volume_sectors + 16`).
fn detect_layer1(path: &Path, layout: Layout, sectors: u32, volume_sectors: u32) -> Option<u32> {
    if sectors <= volume_sectors {
        return None;
    }
    let candidates = [volume_sectors.checked_sub(16), Some(volume_sectors)];
    candidates.into_iter().flatten().find(|&start| {
        start
            .checked_add(16)
            .is_some_and(|pvd| parse_pvd(path, layout, sectors, pvd, start).is_ok())
    })
}

/// Raw 2352-byte Mode 2 Form 1 sector for a cooked image (lsn = `lbn`).
/// EDC/ECC (bytes 2072..2352) are left zero: UNVERIFIED, not computed.
fn synth_raw_sector(lbn: u64, data: &[u8]) -> [u8; RAW_SECTOR] {
    let mut raw = [0u8; RAW_SECTOR];
    raw[1..11].fill(0xFF);
    let frames = lbn + 150; // MSF starts 2 s (150 frames) before LBN 0
    let bcd = |v: u64| (((v / 10) % 10) << 4 | (v % 10)) as u8;
    raw[12] = bcd(frames / 4500 % 100);
    raw[13] = bcd(frames / 75 % 60);
    raw[14] = bcd(frames % 75);
    raw[15] = 2;
    raw[16..24].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
    raw[24..24 + SECTOR].copy_from_slice(data);
    raw
}

impl CdImage {
    /// Opens `path`, detects the layout and parses the primary volume descriptor.
    pub fn open(path: &Path) -> Result<CdImage, IsoError> {
        let file_size = std::fs::metadata(path).map_err(io_err)?.len();
        let mut layout = Layout::Cooked;
        let mut sector_size = SECTOR as u64;
        if file_size % RAW_SECTOR as u64 == 0 && file_size >= 17 * RAW_SECTOR as u64 {
            let mut hdr = [0u8; 16];
            read_at(path, 16 * RAW_SECTOR as u64, &mut hdr)?;
            let sync = [0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0];
            if hdr[..12] == sync {
                match hdr[15] {
                    1 => layout = Layout::Raw { offset: 16 },
                    2 => layout = Layout::Raw { offset: 24 },
                    _ => {}
                }
                if layout != Layout::Cooked {
                    sector_size = RAW_SECTOR as u64;
                }
            }
        }
        let sectors = u32::try_from(file_size / sector_size)
            .map_err(|_| fmt_err("image has too many sectors"))?;
        if sectors < 17 {
            return Err(fmt_err("image too small for a volume descriptor"));
        }
        let (volume_sectors, root) = parse_pvd(path, layout, sectors, 16, 0)?;
        let layer1 = detect_layer1(path, layout, sectors, volume_sectors);
        Ok(CdImage {
            path: path.to_path_buf(),
            layout,
            sectors,
            volume_sectors,
            root,
            layer1,
            base: 0,
        })
    }

    /// Volume of layer `n` (0 = this one; 1 = the second layer of a dual-layer
    /// image, its LBAs made absolute). `None` = no such layer (D92).
    pub fn layer(&self, n: u32) -> Option<CdImage> {
        match n {
            0 => Some(self.clone()),
            1 => {
                let start = self.layer1?;
                let pvd_sector = start.checked_add(16)?;
                let (volume_sectors, root) =
                    parse_pvd(&self.path, self.layout, self.sectors, pvd_sector, start).ok()?;
                Some(CdImage {
                    path: self.path.clone(),
                    layout: self.layout,
                    sectors: self.sectors,
                    volume_sectors,
                    root,
                    layer1: self.layer1,
                    base: start,
                })
            }
            _ => None,
        }
    }

    /// Appends `count` sectors from `lbn` in `format` (D92): 2048 = [`CdImage::read`];
    /// 2328/2340 = slices of the raw 2352-byte sector (raw images) or a
    /// synthesized one (cooked images: header, form-1 subheader, zero EDC/ECC).
    /// On error `out` is left unchanged.
    pub fn read_format(
        &self,
        lbn: u32,
        count: u32,
        format: SectorFormat,
        out: &mut Vec<u8>,
    ) -> Result<(), IsoError> {
        let from = match format {
            SectorFormat::S2048 => return self.read(lbn, count, out),
            SectorFormat::S2328 => 24,
            SectorFormat::S2340 => 12,
        };
        if lbn as u64 + count as u64 > self.sectors as u64 {
            return Err(IsoError::OutOfRange {
                lbn,
                count,
                sectors: self.sectors,
            });
        }
        let start_len = out.len();
        let res = self.read_format_inner(lbn, count, from, out);
        if res.is_err() {
            out.truncate(start_len);
        }
        res
    }

    fn read_format_inner(
        &self,
        lbn: u32,
        count: u32,
        from: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), IsoError> {
        const CHUNK: u32 = 64;
        let mut done = 0u32;
        let mut buf = Vec::new();
        while done < count {
            let n = CHUNK.min(count - done);
            let first = lbn + done; // range-checked by the caller
            match self.layout {
                Layout::Raw { .. } => {
                    buf.resize(n as usize * RAW_SECTOR, 0);
                    read_at(&self.path, first as u64 * RAW_SECTOR as u64, &mut buf)?;
                    for raw in buf.as_chunks::<RAW_SECTOR>().0 {
                        out.extend_from_slice(&raw[from..]);
                    }
                }
                Layout::Cooked => {
                    buf.clear();
                    read_sectors(&self.path, Layout::Cooked, first, n, &mut buf)?;
                    for (i, data) in buf.as_chunks::<SECTOR>().0.iter().enumerate() {
                        let raw = synth_raw_sector(first as u64 + i as u64, data);
                        out.extend_from_slice(&raw[from..]);
                    }
                }
            }
            done += n;
        }
        Ok(())
    }

    /// Appends `count` logical sectors from `lbn` to `out`.
    pub fn read(&self, lbn: u32, count: u32, out: &mut Vec<u8>) -> Result<(), IsoError> {
        if lbn as u64 + count as u64 > self.sectors as u64 {
            return Err(IsoError::OutOfRange {
                lbn,
                count,
                sectors: self.sectors,
            });
        }
        read_sectors(&self.path, self.layout, lbn, count, out)
    }

    /// Checks that the extent `lba .. lba + ceil(size / 2048)` is inside the image.
    fn check_extent(&self, lba: u32, size: u32) -> Result<(), IsoError> {
        let count = size.div_ceil(SECTOR as u32);
        if lba as u64 + count as u64 > self.sectors as u64 {
            return Err(IsoError::OutOfRange {
                lbn: lba,
                count,
                sectors: self.sectors,
            });
        }
        Ok(())
    }

    /// Entries of directory `dir` (including `.` and `..`), in disc order.
    ///
    /// Multi-extent entries (flag bit 7) are skipped. A malformed record is an
    /// `IsoError::Format`.
    pub fn list(&self, dir: &DirEntry) -> Result<Vec<DirEntry>, IsoError> {
        if !dir.is_dir {
            return Err(fmt_err("not a directory"));
        }
        if dir.size > MAX_DIR_BYTES {
            return Err(fmt_err("directory too large"));
        }
        self.check_extent(dir.lba, dir.size)?;
        let mut buf = Vec::new();
        self.read(dir.lba, dir.size.div_ceil(SECTOR as u32), &mut buf)?;
        let size = dir.size as usize;
        let mut entries = Vec::new();
        let mut pos = 0usize;
        while pos < size {
            let len = buf[pos] as usize;
            if len == 0 {
                // Records never cross a sector: skip to the next boundary.
                pos = (pos / SECTOR + 1) * SECTOR;
                continue;
            }
            if len < 34 || pos % SECTOR + len > SECTOR {
                return Err(fmt_err("malformed directory record length"));
            }
            if let Some(mut e) = parse_record(&buf[pos..pos + len])? {
                e.lba = e
                    .lba
                    .checked_add(self.base)
                    .ok_or_else(|| fmt_err("directory entry LBA overflows"))?;
                if entries.len() >= MAX_DIR_ENTRIES {
                    return Err(fmt_err("too many directory entries"));
                }
                entries.push(e);
            }
            pos += len;
        }
        Ok(entries)
    }

    /// Walks `comps` from the root; each component is compared byte for byte
    /// with the stored identifier. `Ok(None)` = not found; an empty path is
    /// the root directory.
    pub fn lookup(&self, comps: &[&[u8]]) -> Result<Option<DirEntry>, IsoError> {
        if comps.len() > MAX_DEPTH {
            return Ok(None);
        }
        let mut cur = self.root.clone();
        for comp in comps {
            if !cur.is_dir {
                return Ok(None);
            }
            match self.list(&cur)?.into_iter().find(|e| e.name == *comp) {
                Some(e) => cur = e,
                None => return Ok(None),
            }
        }
        Ok(Some(cur))
    }

    /// Reads a whole file (`size` capped by `max`).
    /// `argv[0]` the boot ROM passes to the disc's program (D108): the
    /// `BOOT2` value of the root `SYSTEM.CNF` (`cdrom0:\\NAME;1`), trimmed.
    /// `None` without a readable `SYSTEM.CNF`, a `BOOT2` line, or when the value
    /// is not plain text starting with `cdrom0:`.
    pub fn boot_argv0(&self) -> Option<Vec<u8>> {
        let e = self
            .lookup(&[b"SYSTEM.CNF;1"])
            .ok()
            .flatten()
            .or_else(|| self.lookup(&[b"SYSTEM.CNF"]).ok().flatten())
            .filter(|e| !e.is_dir)?;
        let text = self.read_file(&e, 64 << 10).ok()?;
        let line = text.split(|&b| b == b'\n').find_map(|l| {
            let eq = l.iter().position(|&b| b == b'=')?;
            l[..eq]
                .trim_ascii()
                .eq_ignore_ascii_case(b"BOOT2")
                .then(|| l[eq + 1..].trim_ascii())
        })?;
        let ok = line.len() > 7
            && line.len() <= 200
            && line[..7].eq_ignore_ascii_case(b"cdrom0:")
            && line.iter().all(|&b| b.is_ascii_graphic() || b == b' ');
        ok.then(|| line.to_vec())
    }

    pub fn read_file(&self, e: &DirEntry, max: u32) -> Result<Vec<u8>, IsoError> {
        if e.is_dir {
            return Err(fmt_err("is a directory"));
        }
        self.check_extent(e.lba, e.size)?;
        let n = e.size.min(max);
        let mut out = Vec::new();
        self.read(e.lba, n.div_ceil(SECTOR as u32), &mut out)?;
        out.truncate(n as usize);
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Test-image writer
// ---------------------------------------------------------------------------

/// Fixed recording date: 2000-01-02 03:04:05, GMT offset 0.
const BUILD_DATE: [u8; 7] = [100, 1, 2, 3, 4, 5, 0];

fn both32(v: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[..4].copy_from_slice(&v.to_le_bytes());
    b[4..].copy_from_slice(&v.to_be_bytes());
    b
}

fn both16(v: u16) -> [u8; 4] {
    let mut b = [0u8; 4];
    b[..2].copy_from_slice(&v.to_le_bytes());
    b[2..].copy_from_slice(&v.to_be_bytes());
    b
}

fn dir_record(name: &[u8], lba: u32, size: u32, is_dir: bool) -> Vec<u8> {
    let pad = usize::from(name.len().is_multiple_of(2));
    let len = 33 + name.len() + pad;
    let mut r = vec![0u8; len];
    r[0] = len as u8;
    r[2..10].copy_from_slice(&both32(lba));
    r[10..18].copy_from_slice(&both32(size));
    r[18..25].copy_from_slice(&BUILD_DATE);
    r[25] = if is_dir { 2 } else { 0 };
    r[28..32].copy_from_slice(&both16(1));
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

#[derive(Clone, Copy)]
enum Child {
    Dir(usize),
    File(usize),
}

struct Node {
    name: Vec<u8>,
    parent: usize,
    children: Vec<(Vec<u8>, Child)>,
    lba: u32,
    size: u32,
}

struct Writer<'a> {
    nodes: Vec<Node>,
    file_data: Vec<&'a [u8]>,
    file_lba: Vec<u32>,
}

impl Writer<'_> {
    /// Serializes directory `d`; record lengths do not depend on LBAs/sizes,
    /// so a first pass with unset values gives the final size.
    fn emit_dir(&self, d: usize) -> Vec<u8> {
        let n = &self.nodes[d];
        let p = &self.nodes[n.parent];
        let mut recs = vec![
            dir_record(&[0], n.lba, n.size, true),
            dir_record(&[1], p.lba, p.size, true),
        ];
        for (name, child) in &n.children {
            recs.push(match *child {
                Child::Dir(i) => dir_record(name, self.nodes[i].lba, self.nodes[i].size, true),
                Child::File(i) => dir_record(
                    name,
                    self.file_lba[i],
                    self.file_data[i].len() as u32,
                    false,
                ),
            });
        }
        let mut buf: Vec<u8> = Vec::new();
        for r in recs {
            if buf.len() % SECTOR + r.len() > SECTOR {
                buf.resize(buf.len().div_ceil(SECTOR) * SECTOR, 0);
            }
            buf.extend_from_slice(&r);
        }
        buf.resize(buf.len().div_ceil(SECTOR).max(1) * SECTOR, 0);
        buf
    }

    /// Path table in BFS order (level, then parent number, then identifier).
    fn path_table(&self, big_endian: bool) -> Vec<u8> {
        let mut order = vec![0usize];
        let mut i = 0;
        while i < order.len() {
            let d = order[i];
            for (_, c) in &self.nodes[d].children {
                if let Child::Dir(k) = c {
                    order.push(*k);
                }
            }
            i += 1;
        }
        let mut number = vec![0u16; self.nodes.len()];
        for (pos, &d) in order.iter().enumerate() {
            number[d] = pos as u16 + 1;
        }
        let mut t = Vec::new();
        for &d in &order {
            let n = &self.nodes[d];
            let id: &[u8] = if d == 0 { &[0] } else { &n.name };
            t.push(id.len() as u8);
            t.push(0);
            let parent = if d == 0 { 1 } else { number[n.parent] };
            if big_endian {
                t.extend_from_slice(&n.lba.to_be_bytes());
                t.extend_from_slice(&parent.to_be_bytes());
            } else {
                t.extend_from_slice(&n.lba.to_le_bytes());
                t.extend_from_slice(&parent.to_le_bytes());
            }
            t.extend_from_slice(id);
            if id.len() % 2 == 1 {
                t.push(0);
            }
        }
        t
    }
}

fn pad_field(dst: &mut [u8], text: &[u8]) {
    dst.fill(b' ');
    dst[..text.len()].copy_from_slice(text);
}

/// Test-image writer: an ECMA-119 image (PVD, terminator, L/M path tables,
/// directories, files) holding `files` = (path with `/` separators, data).
/// Identifiers are written as given plus `;1` for files; directories are
/// created from the paths. Dates are fixed (2000-01-02 03:04:05).
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = Writer {
        nodes: vec![Node {
            name: vec![0],
            parent: 0,
            children: Vec::new(),
            lba: 0,
            size: 0,
        }],
        file_data: Vec::new(),
        file_lba: Vec::new(),
    };
    for (path, data) in files {
        let comps: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
        let (last, dirs) = comps.split_last().expect("empty path");
        let mut cur = 0usize;
        for c in dirs {
            let existing = w.nodes[cur].children.iter().find_map(|(n, ch)| match ch {
                Child::Dir(i) if n == c.as_bytes() => Some(*i),
                _ => None,
            });
            cur = match existing {
                Some(i) => i,
                None => {
                    let i = w.nodes.len();
                    w.nodes.push(Node {
                        name: c.as_bytes().to_vec(),
                        parent: cur,
                        children: Vec::new(),
                        lba: 0,
                        size: 0,
                    });
                    w.nodes[cur]
                        .children
                        .push((c.as_bytes().to_vec(), Child::Dir(i)));
                    i
                }
            };
        }
        let idx = w.file_data.len();
        w.file_data.push(data);
        w.file_lba.push(0);
        let mut name = last.as_bytes().to_vec();
        name.extend_from_slice(b";1");
        w.nodes[cur].children.push((name, Child::File(idx)));
    }
    for n in &mut w.nodes {
        n.children.sort_by(|a, b| a.0.cmp(&b.0));
    }

    // Layout: 0..16 system area, 16 PVD, 17 terminator, L table, M table,
    // directories, files.
    let pt_size = w.path_table(false).len();
    let pt_sectors = pt_size.div_ceil(SECTOR).max(1) as u32;
    let l_lba = 18u32;
    let m_lba = l_lba + pt_sectors;
    let mut next = m_lba + pt_sectors;
    for d in 0..w.nodes.len() {
        let sectors = (w.emit_dir(d).len() / SECTOR) as u32;
        w.nodes[d].lba = next;
        w.nodes[d].size = sectors * SECTOR as u32;
        next += sectors;
    }
    for i in 0..w.file_data.len() {
        w.file_lba[i] = next;
        next += w.file_data[i].len().div_ceil(SECTOR) as u32;
    }
    let total = next;

    let mut img = vec![0u8; total as usize * SECTOR];
    let pvd = &mut img[16 * SECTOR..17 * SECTOR];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pad_field(&mut pvd[8..40], b"");
    pad_field(&mut pvd[40..72], b"PCPORT_TEST");
    pvd[80..88].copy_from_slice(&both32(total));
    pvd[120..124].copy_from_slice(&both16(1));
    pvd[124..128].copy_from_slice(&both16(1));
    pvd[128..132].copy_from_slice(&both16(SECTOR as u16));
    pvd[132..140].copy_from_slice(&both32(pt_size as u32));
    pvd[140..144].copy_from_slice(&l_lba.to_le_bytes());
    pvd[148..152].copy_from_slice(&m_lba.to_be_bytes());
    let root = dir_record(&[0], w.nodes[0].lba, w.nodes[0].size, true);
    pvd[156..156 + root.len()].copy_from_slice(&root);
    pad_field(&mut pvd[190..318], b"");
    pad_field(&mut pvd[318..446], b"");
    pad_field(&mut pvd[446..574], b"");
    pad_field(&mut pvd[574..702], b"");
    pad_field(&mut pvd[702..739], b"");
    pad_field(&mut pvd[739..776], b"");
    pad_field(&mut pvd[776..813], b"");
    for off in [813usize, 830, 847, 864] {
        pvd[off..off + 16].copy_from_slice(b"2000010203040500");
    }
    pvd[881] = 1;

    let term = &mut img[17 * SECTOR..18 * SECTOR];
    term[0] = 255;
    term[1..6].copy_from_slice(b"CD001");
    term[6] = 1;

    let l = w.path_table(false);
    let m = w.path_table(true);
    img[l_lba as usize * SECTOR..][..l.len()].copy_from_slice(&l);
    img[m_lba as usize * SECTOR..][..m.len()].copy_from_slice(&m);
    for d in 0..w.nodes.len() {
        let bytes = w.emit_dir(d);
        debug_assert_eq!(bytes.len() as u32, w.nodes[d].size);
        img[w.nodes[d].lba as usize * SECTOR..][..bytes.len()].copy_from_slice(&bytes);
    }
    for i in 0..w.file_data.len() {
        let data = w.file_data[i];
        img[w.file_lba[i] as usize * SECTOR..][..data.len()].copy_from_slice(data);
    }
    img
}

/// Dual-layer test image: layer 0 followed by layer 1. Layer 1 is a complete
/// volume whose stored LBAs are relative to its own start, which is the
/// sector count of layer 0 (= layer 0's PVD volume size).
pub fn build_dual(layer0: &[(&str, &[u8])], layer1: &[(&str, &[u8])]) -> Vec<u8> {
    let mut img = build(layer0);
    img.extend_from_slice(&build(layer1));
    img
}

#[cfg(test)]
mod tests {
    #[test]
    fn boot_argv0_is_the_boot2_value() {
        let open = |files: &[(&str, &[u8])]| {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("d.iso");
            std::fs::write(&p, build(files)).unwrap();
            (d, CdImage::open(&p).unwrap())
        };
        let (_d, cd) = open(&[(
            "SYSTEM.CNF",
            b"BOOT2 = cdrom0:\\SLUS_123.45;1 \r\nVER = 1.00\r\n",
        )]);
        assert_eq!(
            cd.boot_argv0().as_deref(),
            Some(&b"cdrom0:\\SLUS_123.45;1"[..])
        );
        let (_d, cd) = open(&[("SYSTEM.CNF", b"BOOT = cdrom:\\SLUS_000.01;1\n")]);
        assert_eq!(cd.boot_argv0(), None, "PS1 disc");
        let (_d, cd) = open(&[("SYSTEM.CNF", b"BOOT2 = cdrom0:\\\x1b[2J;1\n")]);
        assert_eq!(cd.boot_argv0(), None, "control bytes");
        let (_d, cd) = open(&[("A.TXT", b"x")]);
        assert_eq!(cd.boot_argv0(), None);
    }

    use super::*;
    use std::io::Write;

    fn tmp_with(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(bytes).unwrap();
        f.flush().unwrap();
        f
    }

    fn put_both32(b: &mut [u8], o: usize, v: u32) {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        b[o + 4..o + 8].copy_from_slice(&v.to_be_bytes());
    }

    fn put_record(b: &mut [u8], o: usize, len: u8, lba: u32, size: u32, flags: u8, name: &[u8]) {
        b[o] = len;
        put_both32(b, o + 2, lba);
        put_both32(b, o + 10, size);
        b[o + 18..o + 25].copy_from_slice(&[99, 12, 31, 23, 59, 58, 4]);
        b[o + 25] = flags;
        b[o + 32] = name.len() as u8;
        b[o + 33..o + 33 + name.len()].copy_from_slice(name);
    }

    /// Hand-assembled image, independent of `build`: 20 sectors, root dir at
    /// 18, a 5-byte file at 19.
    fn hand_image() -> Vec<u8> {
        let mut img = vec![0u8; 20 * SECTOR];
        let p = 16 * SECTOR;
        img[p] = 1;
        img[p + 1..p + 6].copy_from_slice(b"CD001");
        img[p + 6] = 1;
        put_both32(&mut img, p + 80, 20);
        img[p + 128..p + 130].copy_from_slice(&2048u16.to_le_bytes());
        img[p + 130..p + 132].copy_from_slice(&2048u16.to_be_bytes());
        put_record(&mut img, p + 156, 34, 18, 2048, 2, &[0]);
        let d = 18 * SECTOR;
        put_record(&mut img, d, 34, 18, 2048, 2, &[0]);
        put_record(&mut img, d + 34, 34, 18, 2048, 2, &[1]);
        put_record(&mut img, d + 68, 44, 19, 5, 0, b"HELLO.TXT;1");
        img[19 * SECTOR..19 * SECTOR + 5].copy_from_slice(b"hello");
        img
    }

    #[test]
    fn hand_assembled_known_values() {
        let f = tmp_with(&hand_image());
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layout, Layout::Cooked);
        assert_eq!(cd.sectors, 20);
        assert_eq!(cd.volume_sectors, 20);
        assert_eq!(cd.root.lba, 18);
        assert_eq!(cd.root.size, 2048);
        assert!(cd.root.is_dir);
        let list = cd.list(&cd.root).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, vec![0]);
        assert_eq!(list[1].name, vec![1]);
        let e = &list[2];
        assert_eq!(e.name, b"HELLO.TXT;1".to_vec());
        assert_eq!((e.lba, e.size, e.is_dir), (19, 5, false));
        assert_eq!(e.date, [99, 12, 31, 23, 59, 58, 4]);
        let found = cd.lookup(&[b"HELLO.TXT;1"]).unwrap().unwrap();
        assert_eq!(&found, e);
        assert_eq!(cd.read_file(&found, 1000).unwrap(), b"hello");
        assert_eq!(cd.read_file(&found, 2).unwrap(), b"he");
        assert_eq!(cd.lookup(&[b"hello.txt;1"]).unwrap(), None);
        assert_eq!(cd.lookup(&[]).unwrap().unwrap(), cd.root);
    }

    #[test]
    fn build_known_offsets() {
        let img = build(&[("A.TXT", b"abc")]);
        assert_eq!(img.len(), 22 * SECTOR);
        let p = 16 * SECTOR;
        assert_eq!(&img[p + 1..p + 6], b"CD001");
        assert_eq!(img[p], 1);
        assert_eq!(
            &img[17 * SECTOR..17 * SECTOR + 6],
            &[255, b'C', b'D', b'0', b'0', b'1']
        );
        assert_eq!(&img[p + 40..p + 51], b"PCPORT_TEST");
        assert_eq!(le32(&img, p + 80), 22);
        assert_eq!(&img[p + 84..p + 88], &22u32.to_be_bytes());
        assert_eq!(le32(&img, p + 132), 10);
        assert_eq!(le32(&img, p + 140), 18);
        assert_eq!(&img[p + 148..p + 152], &19u32.to_be_bytes());
        assert_eq!(le32(&img, p + 156 + 2), 20);
        // File record follows `.` and `..` in the root directory.
        let r = 20 * SECTOR + 68;
        assert_eq!(img[r], 40);
        assert_eq!(le32(&img, r + 2), 21);
        assert_eq!(le32(&img, r + 10), 3);
        assert_eq!(&img[r + 18..r + 25], &[100, 1, 2, 3, 4, 5, 0]);
        assert_eq!(img[r + 25], 0);
        assert_eq!(img[r + 32], 7);
        assert_eq!(&img[r + 33..r + 40], b"A.TXT;1");
        assert_eq!(&img[21 * SECTOR..21 * SECTOR + 3], b"abc");
        // L path table: root entry, parent 1; M table is big-endian.
        assert_eq!(
            &img[18 * SECTOR..18 * SECTOR + 8],
            &[1, 0, 20, 0, 0, 0, 1, 0]
        );
        assert_eq!(
            &img[19 * SECTOR..19 * SECTOR + 8],
            &[1, 0, 0, 0, 0, 20, 0, 1]
        );
    }

    fn wrap_raw(cooked: &[u8], mode: u8) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, s) in cooked.chunks(SECTOR).enumerate() {
            let mut raw = vec![0u8; RAW_SECTOR];
            raw[1..11].fill(0xFF);
            raw[12] = 0;
            raw[13] = (i / 75 / 60) as u8;
            raw[14] = (i / 75 % 60) as u8;
            raw[15] = mode;
            let off = if mode == 1 { 16 } else { 24 };
            if mode == 2 {
                raw[16..24].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
            }
            raw[off..off + SECTOR].copy_from_slice(s);
            // Distinct filler where EDC/ECC would be, to catch over-reads.
            for b in &mut raw[off + SECTOR..] {
                *b = 0xA5;
            }
            out.extend_from_slice(&raw);
        }
        out
    }

    fn sample_files() -> Vec<(&'static str, Vec<u8>)> {
        let bin: Vec<u8> = (0..5000u32).map(|i| (i * 7 + 3) as u8).collect();
        vec![
            ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\SLUS_000.00;1\r\n".to_vec()),
            ("DIR/INNER.BIN", bin),
            ("DIR/SUB/DEEP.TXT", b"deep".to_vec()),
            ("EMPTY.DAT", Vec::new()),
        ]
    }

    fn build_owned(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_slice())).collect();
        build(&refs)
    }

    fn comps(path: &str) -> Vec<Vec<u8>> {
        path.split('/').map(|c| c.as_bytes().to_vec()).collect()
    }

    fn lookup_str(cd: &CdImage, path: &str) -> Option<DirEntry> {
        let c = comps(path);
        let r: Vec<&[u8]> = c.iter().map(|v| v.as_slice()).collect();
        cd.lookup(&r).unwrap()
    }

    #[test]
    fn raw_layouts_match_cooked() {
        let files = sample_files();
        let cooked = build_owned(&files);
        let fc = tmp_with(&cooked);
        let cc = CdImage::open(fc.path()).unwrap();
        for (mode, off) in [(1u8, 16u32), (2, 24)] {
            let raw = wrap_raw(&cooked, mode);
            let fr = tmp_with(&raw);
            let cr = CdImage::open(fr.path()).unwrap();
            assert_eq!(cr.layout, Layout::Raw { offset: off });
            assert_eq!(cr.sectors, cc.sectors);
            assert_eq!(cr.root, cc.root);
            let (mut a, mut b) = (Vec::new(), Vec::new());
            cc.read(0, cc.sectors, &mut a).unwrap();
            cr.read(0, cr.sectors, &mut b).unwrap();
            assert_eq!(a, b);
            assert_eq!(a, cooked);
            for (name, data) in &files {
                let mut parts: Vec<String> = name.split('/').map(String::from).collect();
                *parts.last_mut().unwrap() += ";1";
                let e = lookup_str(&cr, &parts.join("/")).unwrap();
                assert_eq!(cr.read_file(&e, u32::MAX).unwrap(), *data);
            }
        }
    }

    #[test]
    fn round_trips() {
        let big: Vec<u8> = (0..2049u32).map(|i| (i % 251) as u8).collect();
        let exact: Vec<u8> = (0..2048u32).map(|i| (i % 253) as u8).collect();
        let mut files = sample_files();
        files.push(("EXACT.BIN", exact));
        files.push(("A/B/C/D/E.BIN", big));
        files.push(("ZZ.DAT", (0..=255u8).collect()));
        let img = build_owned(&files);
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.volume_sectors, cd.sectors);
        for (name, data) in &files {
            let mut parts: Vec<String> = name.split('/').map(String::from).collect();
            *parts.last_mut().unwrap() += ";1";
            let e = lookup_str(&cd, &parts.join("/")).unwrap();
            assert!(!e.is_dir);
            assert_eq!(e.size as usize, data.len());
            assert_eq!(e.date, [100, 1, 2, 3, 4, 5, 0]);
            assert_eq!(cd.read_file(&e, u32::MAX).unwrap(), *data, "{name}");
        }
        let d = lookup_str(&cd, "DIR/SUB").unwrap();
        assert!(d.is_dir);
        let names: Vec<Vec<u8>> = cd.list(&d).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec![vec![0], vec![1], b"DEEP.TXT;1".to_vec()]);
        // `..` of DIR/SUB is DIR.
        let up = &cd.list(&d).unwrap()[1];
        assert_eq!(up.lba, lookup_str(&cd, "DIR").unwrap().lba);
        // Not found / file used as directory / too deep.
        assert_eq!(lookup_str(&cd, "NOPE"), None);
        assert_eq!(lookup_str(&cd, "SYSTEM.CNF;1/X"), None);
        let deep: Vec<&[u8]> = vec![b"A"; MAX_DEPTH + 1];
        assert_eq!(cd.lookup(&deep).unwrap(), None);
    }

    #[test]
    fn multi_sector_directory() {
        let files: Vec<(String, Vec<u8>)> = (0..100)
            .map(|i| (format!("FILE{i:03}.DAT"), vec![i as u8; i + 1]))
            .collect();
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        let img = build(&refs);
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert!(cd.root.size >= 2 * SECTOR as u32);
        let list = cd.list(&cd.root).unwrap();
        assert_eq!(list.len(), 102);
        let mut sorted: Vec<_> = list[2..].iter().map(|e| e.name.clone()).collect();
        let orig = sorted.clone();
        sorted.sort();
        assert_eq!(orig, sorted);
        // Sector padding was used: no record crosses a sector boundary.
        for (name, data) in &files {
            let c = format!("{name};1");
            let e = lookup_str(&cd, &c).unwrap();
            assert_eq!(cd.read_file(&e, u32::MAX).unwrap(), *data);
        }
    }

    #[test]
    fn bounds() {
        let img = build(&[("A.TXT", b"abc")]);
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        let mut out = Vec::new();
        cd.read(0, cd.sectors, &mut out).unwrap();
        assert_eq!(out.len(), img.len());
        let before = out.len();
        for (lbn, count) in [
            (cd.sectors, 1),
            (0, cd.sectors + 1),
            (u32::MAX, 1),
            (u32::MAX, u32::MAX),
            (1, u32::MAX),
        ] {
            let r = cd.read(lbn, count, &mut out);
            assert!(
                matches!(r, Err(IsoError::OutOfRange { .. })),
                "{lbn} {count}"
            );
        }
        assert_eq!(out.len(), before);
        // Zero-length read at the very end is fine.
        cd.read(cd.sectors, 0, &mut out).unwrap();
        // Extent past the end.
        let bad = DirEntry {
            name: b"X".to_vec(),
            lba: cd.sectors - 1,
            size: 5000,
            is_dir: false,
            date: [0; 7],
        };
        assert!(matches!(
            cd.read_file(&bad, u32::MAX),
            Err(IsoError::OutOfRange { .. })
        ));
    }

    #[test]
    fn malformed_specific() {
        let good = hand_image();
        let open = |img: &[u8]| {
            let f = tmp_with(img);
            CdImage::open(f.path())
        };
        assert!(open(&good).is_ok());
        // Truncated below 17 sectors / empty.
        assert!(matches!(
            open(&good[..16 * SECTOR]),
            Err(IsoError::Format(_))
        ));
        assert!(matches!(open(&[]), Err(IsoError::Format(_))));
        // Missing CD001.
        let mut m = good.clone();
        m[16 * SECTOR + 1] = b'X';
        assert!(matches!(open(&m), Err(IsoError::Format(_))));
        // Block size 512.
        let mut m = good.clone();
        m[16 * SECTOR + 128..16 * SECTOR + 130].copy_from_slice(&512u16.to_le_bytes());
        m[16 * SECTOR + 130..16 * SECTOR + 132].copy_from_slice(&512u16.to_be_bytes());
        assert!(matches!(open(&m), Err(IsoError::Format(_))));
        // Wrong descriptor type.
        let mut m = good.clone();
        m[16 * SECTOR] = 2;
        assert!(matches!(open(&m), Err(IsoError::Format(_))));
        // Name length overflowing the record.
        let mut m = good.clone();
        m[18 * SECTOR + 68 + 32] = 60;
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert!(matches!(cd.list(&cd.root), Err(IsoError::Format(_))));
        // Record length 0 mid-sector: the rest of the sector is skipped.
        let mut m = good.clone();
        m[18 * SECTOR + 68] = 0;
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.list(&cd.root).unwrap().len(), 2);
        // Record length too short.
        let mut m = good.clone();
        m[18 * SECTOR + 68] = 20;
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert!(matches!(cd.list(&cd.root), Err(IsoError::Format(_))));
        // Multi-extent entries are skipped.
        let mut m = good.clone();
        m[18 * SECTOR + 68 + 25] = 0x80;
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.list(&cd.root).unwrap().len(), 2);
        // Directory extent past the end of the image.
        let mut m = good.clone();
        put_both32(&mut m, 16 * SECTOR + 156 + 2, 19);
        put_both32(&mut m, 16 * SECTOR + 156 + 10, 4096);
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert!(matches!(
            cd.list(&cd.root),
            Err(IsoError::OutOfRange { .. })
        ));
        // Directory too large.
        let mut m = good.clone();
        put_both32(&mut m, 16 * SECTOR + 156 + 10, MAX_DIR_BYTES + 1);
        let f = tmp_with(&m);
        let cd = CdImage::open(f.path()).unwrap();
        assert!(matches!(cd.list(&cd.root), Err(IsoError::Format(_))));
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    fn exercise(path: &Path) {
        let Ok(cd) = CdImage::open(path) else { return };
        let mut budget = 40;
        let mut stack = vec![(cd.root.clone(), 0)];
        while let Some((d, depth)) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let Ok(list) = cd.list(&d) else { continue };
            for e in list.iter().take(64) {
                if e.is_dir {
                    if depth < 3 {
                        stack.push((e.clone(), depth + 1));
                    }
                } else {
                    let _ = cd.read_file(e, 1 << 16);
                }
            }
        }
        let _ = cd.lookup(&[b"DIR", b"SUB", b"DEEP.TXT;1"]);
        let _ = cd.lookup(&[b"SYSTEM.CNF;1"]);
        let mut out = Vec::new();
        let _ = cd.read(cd.root.lba, 3, &mut out);
    }

    #[test]
    fn corruption_never_panics() {
        let img = build_owned(&sample_files());
        let mut rng = Lcg(0x1234_5678_9abc_def0);
        let f = tempfile::NamedTempFile::new().unwrap();
        for iter in 0..4000 {
            let mut m = img.clone();
            for _ in 0..1 + rng.next() % 8 {
                // Half of the hits land in the metadata sectors.
                let span = if rng.next().is_multiple_of(2) {
                    24 * SECTOR
                } else {
                    m.len()
                };
                let pos = 16 * SECTOR + rng.next() as usize % (span - 16 * SECTOR).max(1);
                let pos = pos.min(m.len() - 1);
                m[pos] = match rng.next() % 3 {
                    0 => 0,
                    1 => 0xFF,
                    _ => rng.next() as u8,
                };
            }
            if iter % 10 == 0 {
                m.truncate(rng.next() as usize % m.len());
            }
            std::fs::write(f.path(), &m).unwrap();
            exercise(f.path());
        }
        // Raw wrapper too.
        let raw = wrap_raw(&img, 2);
        for _ in 0..300 {
            let mut m = raw.clone();
            for _ in 0..4 {
                let pos = 16 * RAW_SECTOR + rng.next() as usize % (8 * RAW_SECTOR);
                m[pos] = rng.next() as u8;
            }
            std::fs::write(f.path(), &m).unwrap();
            exercise(f.path());
        }
    }

    #[test]
    fn external_tool_cross_check() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("SUB")).unwrap();
        std::fs::write(src.join("HELLO.TXT"), b"hello world").unwrap();
        let blob: Vec<u8> = (0..3000u32).map(|i| (i * 13) as u8).collect();
        std::fs::write(src.join("SUB").join("DEEP.BIN"), &blob).unwrap();
        let out = dir.path().join("out.iso");
        let candidates: [(&str, &[&str]); 3] = [
            ("xorriso", &["-as", "mkisofs"]),
            ("genisoimage", &[]),
            ("mkisofs", &[]),
        ];
        let mut made = false;
        for (tool, pre) in candidates {
            let st = std::process::Command::new(tool)
                .args(pre)
                .arg("-quiet")
                .arg("-o")
                .arg(&out)
                .arg(&src)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if matches!(st, Ok(s) if s.success()) && out.exists() {
                made = true;
                break;
            }
        }
        if !made {
            eprintln!("note: no xorriso/genisoimage/mkisofs available; skipping cross-check");
            return;
        }
        let cd = CdImage::open(&out).unwrap();
        let e = cd.lookup(&[b"HELLO.TXT;1"]).unwrap().unwrap();
        assert_eq!(cd.read_file(&e, u32::MAX).unwrap(), b"hello world");
        let e = cd.lookup(&[b"SUB", b"DEEP.BIN;1"]).unwrap().unwrap();
        assert_eq!(cd.read_file(&e, u32::MAX).unwrap(), blob);
    }

    fn dual_image() -> (Vec<u8>, u32) {
        let img = build_dual(
            &[("L0.TXT", b"layer zero"), ("COMMON.TXT", b"c0")],
            &[("DIR/L1.BIN", b"layer one data"), ("COMMON.TXT", b"c1")],
        );
        let l0 = build(&[("L0.TXT", b"layer zero"), ("COMMON.TXT", b"c0")]);
        (img, (l0.len() / SECTOR) as u32)
    }

    #[test]
    fn dual_layer_second_candidate() {
        let (img, start) = dual_image();
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.volume_sectors, start);
        assert_eq!(cd.layer1, Some(start));
        let l1 = cd.layer(1).unwrap();
        assert_eq!(l1.base, start);
        assert_eq!(l1.volume_sectors, img.len() as u32 / SECTOR as u32 - start);
        // Root of layer 1 is at stored LBA 20 (see build_known_offsets) + base.
        assert_eq!(l1.root.lba, start + 20);
        let e = l1.lookup(&[b"DIR", b"L1.BIN;1"]).unwrap().unwrap();
        assert!(e.lba >= start);
        assert_eq!(l1.read_file(&e, 100).unwrap(), b"layer one data");
        assert_eq!(
            l1.read_file(&l1.lookup(&[b"COMMON.TXT;1"]).unwrap().unwrap(), 10)
                .unwrap(),
            b"c1"
        );
        // Files are not visible across layers.
        assert_eq!(l1.lookup(&[b"L0.TXT;1"]).unwrap(), None);
        assert_eq!(cd.lookup(&[b"DIR"]).unwrap(), None);
        let l0 = cd.layer(0).unwrap();
        assert_eq!(l0, cd);
        let e0 = l0.lookup(&[b"L0.TXT;1"]).unwrap().unwrap();
        assert_eq!(l0.read_file(&e0, 100).unwrap(), b"layer zero");
        assert!(cd.layer(2).is_none());
    }

    #[test]
    fn dual_layer_first_candidate() {
        let l0 = build(&[("L0.TXT", b"layer zero")]);
        let start = (l0.len() / SECTOR) as u32;
        let mut img = l0;
        // Volume size claims 16 sectors more: candidate start = size - 16.
        let p = 16 * SECTOR + 80;
        img[p..p + 8].copy_from_slice(&both32(start + 16));
        img.extend_from_slice(&build(&[("L1.BIN", b"one")]));
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.volume_sectors, start + 16);
        assert_eq!(cd.layer1, Some(start));
        let l1 = cd.layer(1).unwrap();
        let e = l1.lookup(&[b"L1.BIN;1"]).unwrap().unwrap();
        assert_eq!(l1.read_file(&e, 10).unwrap(), b"one");
    }

    #[test]
    fn single_layer_has_no_layer1() {
        let img = build(&[("A.TXT", b"abc")]);
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None);
        assert!(cd.layer(1).is_none());
        assert!(cd.layer(0).is_some());
        // Trailing garbage that is no volume descriptor.
        let mut padded = img;
        padded.resize(padded.len() + 40 * SECTOR, 0x5A);
        let f = tmp_with(&padded);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None);
    }

    #[test]
    fn bad_layer1_pvd_keeps_layer0() {
        let (img, start) = dual_image();
        let pvd1 = (start as usize + 16) * SECTOR;
        // Truncated inside the layer-1 PVD sector.
        let f = tmp_with(&img[..pvd1 + 100]);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None);
        assert!(cd.layer(1).is_none());
        // Garbage PVD.
        let mut bad = img.clone();
        bad[pvd1..pvd1 + SECTOR].fill(0xEE);
        let f = tmp_with(&bad);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None);
        assert!(cd.lookup(&[b"L0.TXT;1"]).unwrap().is_some());
        // Wrong block size.
        let mut bad = img.clone();
        bad[pvd1 + 128..pvd1 + 130].copy_from_slice(&512u16.to_le_bytes());
        let f = tmp_with(&bad);
        assert_eq!(CdImage::open(f.path()).unwrap().layer1, None);
        // Layer 0 volume size below 16 must not underflow.
        let mut small = img;
        small[16 * SECTOR + 80..16 * SECTOR + 88].copy_from_slice(&both32(3));
        let f = tmp_with(&small);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None);
    }

    #[test]
    fn layer1_root_lba_overflow_means_no_layer1() {
        let (mut img, start) = dual_image();
        // Layer-1 root record LBA = u32::MAX - 1: stored + base overflows.
        let p = (start as usize + 16) * SECTOR + 156 + 2;
        img[p..p + 8].copy_from_slice(&both32(u32::MAX - 1));
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        assert_eq!(cd.layer1, None); // PVD parse fails: no layer 1
    }

    /// Cooked 2340/2328 reads, expected bytes computed by hand (not via the
    /// synthesis code): MSF of LBN 0 = 00:02:00.
    #[test]
    fn cooked_formats_known_values() {
        let f = tmp_with(&hand_image());
        let cd = CdImage::open(f.path()).unwrap();
        let mut out = vec![0xEEu8; 3];
        cd.read_format(0, 1, SectorFormat::S2340, &mut out).unwrap();
        assert_eq!(out.len(), 3 + 2340);
        let s = &out[3..];
        // Header: BCD minute, second, frame, mode 2; then the subheader twice.
        assert_eq!(&s[..4], &[0x00, 0x02, 0x00, 0x02]);
        assert_eq!(&s[4..12], &[0, 0, 8, 0, 0, 0, 8, 0]);
        assert_eq!(&s[12..2060], &hand_image()[..SECTOR]);
        assert!(s[2060..].iter().all(|&b| b == 0));

        // LBN 19 holds "hello": 2328 starts at the user data.
        let mut out = Vec::new();
        cd.read_format(19, 1, SectorFormat::S2328, &mut out)
            .unwrap();
        assert_eq!(out.len(), 2328);
        assert_eq!(&out[..5], b"hello");
        assert!(out[5..2048].iter().all(|&b| b == 0));
        assert!(out[2048..].iter().all(|&b| b == 0));

        // Header of LBN 19 = 169 frames = 00:02:19 -> 0x00 0x02 0x19.
        let mut out = Vec::new();
        cd.read_format(19, 1, SectorFormat::S2340, &mut out)
            .unwrap();
        assert_eq!(&out[..4], &[0x00, 0x02, 0x19, 0x02]);
        assert_eq!(&out[12..17], b"hello");

        // Two sectors back to back, then S2048 equals plain read.
        let mut out = Vec::new();
        cd.read_format(18, 2, SectorFormat::S2328, &mut out)
            .unwrap();
        assert_eq!(out.len(), 2 * 2328);
        let mut plain = Vec::new();
        cd.read_format(19, 1, SectorFormat::S2048, &mut plain)
            .unwrap();
        assert_eq!(plain.len(), SECTOR);
        assert_eq!(&plain[..5], b"hello");
    }

    #[test]
    fn msf_header_known_values() {
        // 20 sectors are on disk; use a sparse-free image large enough for LBN 4500.
        let mut img = hand_image();
        img.resize(4502 * SECTOR, 0);
        let f = tmp_with(&img);
        let cd = CdImage::open(f.path()).unwrap();
        let hdr = |lbn: u32| {
            let mut out = Vec::new();
            cd.read_format(lbn, 1, SectorFormat::S2340, &mut out)
                .unwrap();
            out[..4].to_vec()
        };
        // 4500 + 150 = 4650 frames = 62 s = 1 min 2 s.
        assert_eq!(hdr(4500), [0x01, 0x02, 0x00, 0x02]);
        // 4349 + 150 = 4499 frames = 59 s 74 f.
        assert_eq!(hdr(4349), [0x00, 0x59, 0x74, 0x02]);
        // 4350 + 150 = 4500 frames = exactly 1 min.
        assert_eq!(hdr(4350), [0x01, 0x00, 0x00, 0x02]);
        // 1_000_000 + 150 = 1_000_150 frames: 222 min (BCD wraps to 22), 25 s, 25 f.
        assert_eq!(1_000_150 / 4500, 222);
        assert_eq!(1_000_150 - 222 * 4500, 1150);
        assert_eq!(1150 / 75, 15);
        assert_eq!(1150 - 15 * 75, 25);
        assert_eq!(
            super::synth_raw_sector(1_000_000, &[0u8; SECTOR])[12..16],
            [0x22, 0x15, 0x25, 0x02]
        );
    }

    #[test]
    fn raw_formats_slice_the_raw_sector() {
        for mode_off in [(1u8, 16usize), (2, 24)] {
            let (mode, off) = mode_off;
            let mut bin = Vec::new();
            for i in 0..18u8 {
                let mut raw = vec![0u8; RAW_SECTOR];
                raw[1..11].fill(0xFF);
                raw[15] = mode;
                raw[12] = 0x70 + i; // distinct marker in the header
                raw[16] = 0x40 + i;
                raw[23] = 0x50 + i;
                raw[24] = 0x10 + i;
                raw[2071] = 0x20 + i;
                raw[2072] = 0x30 + i;
                raw[2351] = 0x60 + i;
                if i == 16 {
                    // Valid PVD at the layout's data offset.
                    raw[off] = 1;
                    raw[off + 1..off + 6].copy_from_slice(b"CD001");
                    raw[off + 6] = 1;
                    put_both32(&mut raw, off + 80, 18);
                    raw[off + 128..off + 130].copy_from_slice(&2048u16.to_le_bytes());
                    raw[off + 130..off + 132].copy_from_slice(&2048u16.to_be_bytes());
                    put_record(&mut raw, off + 156, 34, 17, 2048, 2, &[0]);
                }
                bin.extend_from_slice(&raw);
            }
            let f = tmp_with(&bin);
            let cd = CdImage::open(f.path()).unwrap();
            assert_eq!(cd.layout, Layout::Raw { offset: off as u32 });
            // Sector 0, 1 (markers i = 0, 1; sector 16 is skipped).
            let mut o = vec![9u8];
            cd.read_format(0, 2, SectorFormat::S2328, &mut o).unwrap();
            assert_eq!(o.len(), 1 + 2 * 2328);
            for i in 0..2usize {
                let s = &o[1 + i * 2328..1 + (i + 1) * 2328];
                assert_eq!(s[0], 0x10 + i as u8); // raw 24
                assert_eq!(s[2071 - 24], 0x20 + i as u8);
                assert_eq!(s[2072 - 24], 0x30 + i as u8);
                assert_eq!(s[2327], 0x60 + i as u8); // raw 2351
            }
            let mut o = Vec::new();
            cd.read_format(1, 1, SectorFormat::S2340, &mut o).unwrap();
            assert_eq!(o.len(), 2340);
            assert_eq!(o[0], 0x71); // raw 12
            assert_eq!(o[3], mode); // raw 15
            assert_eq!(o[4], 0x41); // raw 16
            assert_eq!(o[11], 0x51); // raw 23
            assert_eq!(o[12], 0x11); // raw 24
            assert_eq!(o[2339], 0x61); // raw 2351
        }
    }

    #[test]
    fn read_format_out_of_range_leaves_out_unchanged() {
        let f = tmp_with(&hand_image());
        let cd = CdImage::open(f.path()).unwrap();
        for fmt in [
            SectorFormat::S2048,
            SectorFormat::S2328,
            SectorFormat::S2340,
        ] {
            let mut out = vec![1u8, 2, 3];
            let e = cd.read_format(19, 2, fmt, &mut out).unwrap_err();
            assert!(matches!(e, IsoError::OutOfRange { .. }));
            assert_eq!(out, [1, 2, 3]);
            let e = cd.read_format(u32::MAX, 5, fmt, &mut out).unwrap_err();
            assert!(matches!(e, IsoError::OutOfRange { .. }));
            assert_eq!(out, [1, 2, 3]);
            // Zero sectors at the end is fine.
            cd.read_format(20, 0, fmt, &mut out).unwrap();
            assert_eq!(out, [1, 2, 3]);
        }
    }
}
