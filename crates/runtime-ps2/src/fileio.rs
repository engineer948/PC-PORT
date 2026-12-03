// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE FILEIO server (SIF RPC 0x80000001) and CD sCmd clock (D42).
//!
//! Clean-room from the public ps2sdk EE client facts (function numbers,
//! argument layouts, `FIO_O_*` / `FIO_SEEK_*` values); no ps2sdk code.
//!
//! Host files are **read-only** and confined to one directory (normally the
//! folder of the ELF). Guest paths are untrusted binary-derived strings: they
//! are parsed strictly (no `..`, no absolute paths, printable ASCII only),
//! canonicalized and checked against the root on every access.

use std::path::{Path, PathBuf};

pub const SID_FILEIO: u32 = 0x8000_0001;
pub const FIO_F_OPEN: u32 = 0;
pub const FIO_F_CLOSE: u32 = 1;
pub const FIO_F_READ: u32 = 2;
pub const FIO_F_WRITE: u32 = 3;
pub const FIO_F_LSEEK: u32 = 4;
pub const FIO_F_GETSTAT: u32 = 12;
/// io_stat_t mode bits (ps2sdk `io_common.h` facts; permission bits
/// UNVERIFIED: rwx for everyone).
pub const FIO_S_IFDIR: u32 = 0x1000;
pub const FIO_S_IFREG: u32 = 0x2000;
const FIO_S_RWX_ALL: u32 = 0x1FF;
/// Size of io_stat_t: mode, attr, size, ctime[8], atime[8], mtime[8], hisize.
pub const IO_STAT_SIZE: usize = 40;
/// CD "S-command" server; function 1 = read the real-time clock.
pub const SID_CD_SCMD: u32 = 0x8000_0593;
pub const CD_SCMD_READCLOCK: u32 = 1;

const FIO_O_RDONLY: u32 = 1;
/// Length of `_fio_open_arg.name` / `_fio_getstat_arg.name`.
pub const FIO_PATH_MAX: usize = 256;

pub const ENOENT: i32 = 2;
pub const EBADF: i32 = 9;
pub const EACCES: i32 = 13;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;

/// Open host files at once / largest file / largest single read.
const MAX_OPEN: usize = 32;
const MAX_FILE_SIZE: u64 = 1 << 30;
pub const MAX_READ: u32 = 32 << 20;
const MAX_PATH_DEPTH: usize = 32;
/// Open attempts kept for the run report.
const MAX_OPEN_LOG: usize = 64;
/// First fd handed out (0..2 look like stdio to guest code).
const FD_BASE: i32 = 3;

/// Fixed clock (BCD) so runs stay reproducible: 2000-01-01 00:00:00.
/// Bytes: stat, second, minute, hour, pad, day, month, year.
pub const FIXED_CLOCK: [u8; 8] = [0, 0x00, 0x00, 0x00, 0, 0x01, 0x01, 0x00];

/// One FILEIO open request, for the run report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOpen {
    /// Guest path. **Untrusted binary-derived bytes**: escape before showing.
    pub name: Vec<u8>,
    /// fd (≥ 0) or negative errno.
    pub result: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFile {
    /// Canonical host path (re-checked on every read).
    path: PathBuf,
    size: u64,
    pos: u64,
}

/// Host file state of the HLE IOP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFiles {
    /// Directory the guest may read from; `None` = every open fails.
    pub root: Option<PathBuf>,
    open: Vec<Option<OpenFile>>,
    pub opens: Vec<FileOpen>,
}

impl HostFiles {
    /// Forgets open files (IOP reboot); keeps the root and the log.
    pub fn reset(&mut self) {
        self.open.clear();
    }

    pub fn open(&mut self, name: &[u8], mode: u32) -> i32 {
        let result = self.try_open(name, mode).unwrap_or_else(|e| -e);
        if self.opens.len() < MAX_OPEN_LOG {
            self.opens.push(FileOpen {
                name: name.to_vec(),
                result,
            });
        }
        result
    }

    fn try_open(&mut self, name: &[u8], mode: u32) -> Result<i32, i32> {
        if mode & 3 != FIO_O_RDONLY || mode & !3 != 0 {
            return Err(EACCES); // write, create, truncate, append: read-only HLE
        }
        let root = self.root.as_deref().ok_or(ENOENT)?;
        let path = resolve(root, name)?;
        let size = std::fs::metadata(&path).map_err(|_| ENOENT)?.len();
        if size > MAX_FILE_SIZE {
            return Err(EINVAL);
        }
        let slot = match self.open.iter().position(Option::is_none) {
            Some(i) => i,
            None if self.open.len() < MAX_OPEN => {
                self.open.push(None);
                self.open.len() - 1
            }
            None => return Err(EMFILE),
        };
        self.open[slot] = Some(OpenFile { path, size, pos: 0 });
        Ok(FD_BASE + slot as i32)
    }

    fn file(&mut self, fd: i32) -> Result<&mut OpenFile, i32> {
        let slot = usize::try_from(fd.wrapping_sub(FD_BASE)).map_err(|_| EBADF)?;
        self.open
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(EBADF)
    }

    pub fn close(&mut self, fd: i32) -> i32 {
        match self.file(fd) {
            Ok(_) => {
                self.open[(fd - FD_BASE) as usize] = None;
                0
            }
            Err(e) => -e,
        }
    }

    /// FILEIO write: fd 1/2 (tty) accept everything (the caller shows the
    /// text); host files are read-only (-EACCES); other fds -EBADF.
    pub fn write(&mut self, fd: i32, size: u32) -> i32 {
        match fd {
            1 | 2 => size.min(i32::MAX as u32) as i32,
            _ if self.file(fd).is_ok() => -EACCES,
            _ => -EBADF,
        }
    }

    /// io_stat_t of a host file or directory (the device root, e.g.
    /// `mass:/`, is the root folder). Times are zero.
    pub fn getstat(&self, name: &[u8]) -> Result<[u8; IO_STAT_SIZE], i32> {
        let root = self.root.as_deref().ok_or(ENOENT)?;
        let path = resolve_entry(root, name, true)?;
        let md = std::fs::metadata(&path).map_err(|_| ENOENT)?;
        let mode = if md.is_dir() {
            FIO_S_IFDIR
        } else {
            FIO_S_IFREG
        } | FIO_S_RWX_ALL;
        let size = if md.is_dir() { 0 } else { md.len() };
        let mut st = [0u8; IO_STAT_SIZE];
        st[0..4].copy_from_slice(&mode.to_le_bytes());
        st[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        st[36..40].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
        Ok(st)
    }

    /// Reads up to `size` bytes at the file position; `Err` = errno.
    pub fn read(&mut self, fd: i32, size: i32) -> Result<Vec<u8>, i32> {
        let root = self.root.clone();
        let f = self.file(fd)?;
        let size = u32::try_from(size).map_err(|_| EINVAL)?.min(MAX_READ) as u64;
        let n = size.min(f.size.saturating_sub(f.pos));
        if n == 0 {
            return Ok(Vec::new());
        }
        // Re-check confinement: the file may have been swapped for a link.
        let canon = std::fs::canonicalize(&f.path).map_err(|_| ENOENT)?;
        let root = root.as_deref().and_then(|r| std::fs::canonicalize(r).ok());
        if canon != f.path || !root.is_some_and(|r| canon.starts_with(r)) {
            return Err(EACCES);
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut h = std::fs::File::open(&canon).map_err(|_| ENOENT)?;
        h.seek(SeekFrom::Start(f.pos)).map_err(|_| EINVAL)?;
        let mut buf = Vec::with_capacity(n as usize);
        h.take(n).read_to_end(&mut buf).map_err(|_| EINVAL)?;
        f.pos += buf.len() as u64;
        Ok(buf)
    }

    /// New position, or negative errno. whence: 0 SET, 1 CUR, 2 END.
    pub fn lseek(&mut self, fd: i32, offset: i32, whence: u32) -> i32 {
        let f = match self.file(fd) {
            Ok(f) => f,
            Err(e) => return -e,
        };
        let base = match whence {
            0 => 0,
            1 => f.pos as i64,
            2 => f.size as i64,
            _ => return -EINVAL,
        };
        let pos = base + offset as i64;
        if !(0..=i32::MAX as i64).contains(&pos) {
            return -EINVAL;
        }
        f.pos = pos as u64;
        pos as i32
    }
}

/// Maps a guest path (`host:dir/f.bin`, `cdrom0:\DIR\F.BIN;1`, `mass:f`,
/// or a bare relative path) to a canonical host path inside `root`.
pub fn resolve(root: &Path, name: &[u8]) -> Result<PathBuf, i32> {
    resolve_entry(root, name, false)
}

/// [`resolve`], optionally also accepting directories (and the device root,
/// which maps to `root` itself).
pub fn resolve_entry(root: &Path, name: &[u8], dirs: bool) -> Result<PathBuf, i32> {
    let (device, rest) = match name.iter().position(|&b| b == b':') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => (&b""[..], name),
    };
    let dev: Vec<u8> = device
        .iter()
        .map(u8::to_ascii_lowercase)
        .filter(|b| !b.is_ascii_digit())
        .collect();
    let cd = matches!(&dev[..], b"cdrom" | b"cdfs");
    if !(dev.is_empty() || cd || dev == b"host" || dev == b"mass") {
        return Err(ENOENT); // memory card, ROM, HDD: not mapped (yet)
    }
    let mut rest = rest;
    if cd {
        if let Some(i) = rest.iter().rposition(|&b| b == b';') {
            rest = &rest[..i]; // ISO 9660 version suffix ";1"
        }
    }
    let mut path = root.to_path_buf();
    let mut depth = 0;
    for comp in rest.split(|&b| b == b'/' || b == b'\\') {
        match comp {
            b"" | b"." => continue,
            b".." => return Err(EACCES),
            _ => {}
        }
        let ok = comp
            .iter()
            .all(|&b| b.is_ascii_graphic() && !b"<>:\"|?*".contains(&b) || b == b' ');
        depth += 1;
        if !ok || depth > MAX_PATH_DEPTH {
            return Err(ENOENT);
        }
        path.push(std::str::from_utf8(comp).map_err(|_| ENOENT)?);
    }
    if depth == 0 && !dirs {
        return Err(ENOENT);
    }
    let canon = std::fs::canonicalize(&path).map_err(|_| ENOENT)?;
    let root = std::fs::canonicalize(root).map_err(|_| ENOENT)?;
    if !canon.starts_with(&root) {
        return Err(EACCES);
    }
    if !(canon.is_file() || dirs && canon.is_dir()) {
        return Err(ENOENT);
    }
    Ok(canon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pcport-fio-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(d.join("DATA")).unwrap();
        std::fs::write(d.join("DATA").join("F.BIN"), b"0123456789").unwrap();
        std::fs::write(d.join("top.txt"), b"hi").unwrap();
        d
    }

    #[test]
    fn resolve_maps_devices_and_rejects_escapes() {
        let d = dir("resolve");
        let f = std::fs::canonicalize(d.join("DATA").join("F.BIN")).unwrap();
        for ok in [
            &b"host:DATA/F.BIN"[..],
            b"host0:/DATA//F.BIN",
            b"cdrom0:\\DATA\\F.BIN;1",
            b"mass:DATA/./F.BIN",
            b"DATA/F.BIN",
        ] {
            assert_eq!(
                resolve(&d, ok),
                Ok(f.clone()),
                "{}",
                String::from_utf8_lossy(ok)
            );
        }
        assert_eq!(resolve(&d, b"host:../etc/passwd"), Err(EACCES));
        assert_eq!(resolve(&d, b"host:DATA/../../x"), Err(EACCES));
        assert_eq!(resolve(&d, b"mc0:save.dat"), Err(ENOENT));
        assert_eq!(resolve(&d, b"rom0:OSDSYS"), Err(ENOENT));
        assert_eq!(resolve(&d, b"host:DATA"), Err(ENOENT)); // a directory
        assert_eq!(resolve(&d, b"host:"), Err(ENOENT));
        assert_eq!(resolve(&d, b"host:a\x1b[2Jb"), Err(ENOENT));
        assert_eq!(resolve(&d, b"host:C:x"), Err(ENOENT));
        assert_eq!(resolve(&d, b"host:missing.bin"), Err(ENOENT));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_rejects_symlinks_out_of_the_root() {
        let d = dir("link");
        let link = d.join("escape");
        let _ = std::fs::remove_file(&link);
        // Target: an existing file outside the root (macOS has no /etc/hostname).
        let outside = std::env::temp_dir().join(format!("pcport-fio-out-{}", std::process::id()));
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert_eq!(resolve(&d, b"host:escape"), Err(EACCES));
    }

    #[test]
    fn open_read_seek_close() {
        let mut h = HostFiles {
            root: Some(dir("rw")),
            ..HostFiles::default()
        };
        assert_eq!(h.open(b"host:DATA/F.BIN", 0x0201), -EACCES); // O_CREAT
        assert_eq!(h.open(b"host:DATA/F.BIN", 2), -EACCES); // O_WRONLY
        let fd = h.open(b"host:DATA/F.BIN", 1);
        assert_eq!(fd, FD_BASE);
        assert_eq!(h.read(fd, 4).unwrap(), b"0123");
        assert_eq!(h.lseek(fd, -2, 2), 8);
        assert_eq!(h.read(fd, 100).unwrap(), b"89");
        assert_eq!(h.read(fd, 100).unwrap(), b"");
        assert_eq!(h.lseek(fd, 0, 1), 10);
        assert_eq!(h.lseek(fd, -11, 1), -EINVAL);
        assert_eq!(h.lseek(fd, 0, 7), -EINVAL);
        assert_eq!(h.read(fd, -1), Err(EINVAL));
        assert_eq!(h.close(fd), 0);
        assert_eq!(h.close(fd), -EBADF);
        assert_eq!(h.read(fd, 1), Err(EBADF));
        assert_eq!(h.read(-7, 1), Err(EBADF));
        assert_eq!(h.opens.len(), 3);
        assert_eq!(h.opens[2].result, FD_BASE);
        // No root: nothing opens.
        let mut none = HostFiles::default();
        assert_eq!(none.open(b"host:top.txt", 1), -ENOENT);
    }

    #[test]
    fn open_slots_are_capped_and_reused() {
        let mut h = HostFiles {
            root: Some(dir("slots")),
            ..HostFiles::default()
        };
        let fds: Vec<i32> = (0..MAX_OPEN).map(|_| h.open(b"top.txt", 1)).collect();
        assert!(fds.iter().all(|&fd| fd >= FD_BASE));
        assert_eq!(h.open(b"top.txt", 1), -EMFILE);
        assert_eq!(h.close(fds[5]), 0);
        assert_eq!(h.open(b"top.txt", 1), fds[5]);
    }
}
