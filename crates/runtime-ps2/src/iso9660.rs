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
}

impl CdImage {
    /// Opens `path`, detects the layout and parses the primary volume descriptor.
    pub fn open(path: &Path) -> Result<CdImage, IsoError> {
        let _ = path;
        todo!("SCHEDULE 20 agent A")
    }

    /// Appends `count` logical sectors from `lbn` to `out`.
    pub fn read(&self, lbn: u32, count: u32, out: &mut Vec<u8>) -> Result<(), IsoError> {
        let _ = (lbn, count, out);
        todo!("SCHEDULE 20 agent A")
    }

    /// Entries of directory `dir` (including `.` and `..`), in disc order.
    pub fn list(&self, dir: &DirEntry) -> Result<Vec<DirEntry>, IsoError> {
        let _ = dir;
        todo!("SCHEDULE 20 agent A")
    }

    /// Walks `comps` from the root; each component is compared byte for byte
    /// with the stored identifier. `Ok(None)` = not found; an empty path is
    /// the root directory.
    pub fn lookup(&self, comps: &[&[u8]]) -> Result<Option<DirEntry>, IsoError> {
        let _ = comps;
        todo!("SCHEDULE 20 agent A")
    }

    /// Reads a whole file (`size` capped by `max`).
    pub fn read_file(&self, e: &DirEntry, max: u32) -> Result<Vec<u8>, IsoError> {
        let _ = (e, max);
        todo!("SCHEDULE 20 agent A")
    }
}

/// Test-image writer: an ECMA-119 image (PVD, terminator, L/M path tables,
/// directories, files) holding `files` = (path with `/` separators, data).
/// Identifiers are written as given plus `;1` for files; directories are
/// created from the paths. Dates are fixed (2000-01-02 03:04:05).
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let _ = files;
    todo!("SCHEDULE 20 agent A")
}
