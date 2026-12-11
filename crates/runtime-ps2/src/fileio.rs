// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE FILEIO server (SIF RPC 0x80000001) and CD sCmd clock (D42, D69).
//!
//! Clean-room from the public ps2sdk EE client facts (function numbers,
//! argument layouts, `FIO_O_*` / `FIO_SO_*` / errno values); no ps2sdk code.
//!
//! Two host directories (D69): the **asset root** (normally the folder of the
//! ELF) is never modified; the optional **save root** is a writable overlay.
//! Lookups try the save root first, then the asset root; everything that
//! changes the file system (write opens, mkdir, remove, rmdir) happens in the
//! save root only, copying an asset file there first when it is opened for
//! writing. Guest paths are untrusted binary-derived strings: they are parsed
//! strictly (no `..`, no absolute paths, printable ASCII only), canonicalized
//! and checked against their root on every access; symlinks are never
//! created, listed or replaced.

use std::path::{Path, PathBuf};

pub const SID_FILEIO: u32 = 0x8000_0001;
pub const FIO_F_OPEN: u32 = 0;
pub const FIO_F_CLOSE: u32 = 1;
pub const FIO_F_READ: u32 = 2;
pub const FIO_F_WRITE: u32 = 3;
pub const FIO_F_LSEEK: u32 = 4;
pub const FIO_F_REMOVE: u32 = 6;
pub const FIO_F_MKDIR: u32 = 7;
pub const FIO_F_RMDIR: u32 = 8;
pub const FIO_F_DOPEN: u32 = 9;
pub const FIO_F_DCLOSE: u32 = 10;
pub const FIO_F_DREAD: u32 = 11;
pub const FIO_F_GETSTAT: u32 = 12;
/// io_stat_t mode bits of the old FILEIO interface (`FIO_SO_*`, ps2sdk
/// `iox_stat.h` facts; the iox `FIO_S_*` values are a different interface).
/// D42 used the iox values, which made every entry look like both a file
/// and a directory to newlib's `stat`.
pub const FIO_SO_IFREG: u32 = 0x0010;
pub const FIO_SO_IFDIR: u32 = 0x0020;
/// Read, write, execute (`FIO_SO_IROTH | IWOTH | IXOTH`).
pub const FIO_SO_RWX: u32 = 0x0007;
/// Size of io_stat_t: mode, attr, size, ctime[8], atime[8], mtime[8], hisize.
pub const IO_STAT_SIZE: usize = 40;
/// Size of io_dirent_t: io_stat_t, name[256], privdata.
pub const IO_DIRENT_SIZE: usize = IO_STAT_SIZE + 256 + 4;
/// CD "S-command" server; function 1 = read the real-time clock.
pub const SID_CD_SCMD: u32 = 0x8000_0593;
pub const CD_SCMD_READCLOCK: u32 = 1;

const FIO_O_RDONLY: u32 = 0x0001;
const FIO_O_WRONLY: u32 = 0x0002;
const FIO_O_DIROPEN: u32 = 0x0008;
const FIO_O_NBLOCK: u32 = 0x0010;
const FIO_O_APPEND: u32 = 0x0100;
const FIO_O_CREAT: u32 = 0x0200;
const FIO_O_TRUNC: u32 = 0x0400;
const FIO_O_EXCL: u32 = 0x0800;
const FIO_O_NOWAIT: u32 = 0x8000;
const FIO_O_KNOWN: u32 = 0x3
    | FIO_O_DIROPEN
    | FIO_O_NBLOCK
    | FIO_O_APPEND
    | FIO_O_CREAT
    | FIO_O_TRUNC
    | FIO_O_EXCL
    | FIO_O_NOWAIT;
/// Length of `_fio_open_arg.name` / `_fio_getstat_arg.name`.
pub const FIO_PATH_MAX: usize = 256;

pub const ENOENT: i32 = 2;
pub const EBADF: i32 = 9;
pub const EACCES: i32 = 13;
pub const EEXIST: i32 = 17;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;
pub const ENOSPC: i32 = 28;
pub const EROFS: i32 = 30;
pub const ENOTEMPTY: i32 = 90;

/// Open host files (and, separately, directories) at once / largest file /
/// largest single read.
const MAX_OPEN: usize = 32;
const MAX_FILE_SIZE: u64 = 1 << 30;
pub const MAX_READ: u32 = 32 << 20;
const MAX_PATH_DEPTH: usize = 32;
/// Save-root limits per run: largest file, bytes written in total, files and
/// directories created, entries listed per directory.
pub const MAX_SAVE_FILE: u64 = 64 << 20;
pub const MAX_SAVE_TOTAL: u64 = 512 << 20;
pub const MAX_CREATED: u32 = 4096;
const MAX_DIR_ENTRIES: usize = 4096;
/// Open attempts kept for the run report.
const MAX_OPEN_LOG: usize = 64;
/// First fd handed out (0..2 look like stdio to guest code); directory fds
/// use their own range.
const FD_BASE: i32 = 3;
const DFD_BASE: i32 = 0x100;

/// Fixed clock (BCD) so runs stay reproducible: 2000-01-01 00:00:00.
/// Bytes: stat, second, minute, hour, pad, day, month, year.
pub const FIXED_CLOCK: [u8; 8] = [0, 0x00, 0x00, 0x00, 0, 0x01, 0x01, 0x00];
/// The same moment as an io_stat_t time (binary): pad, second, minute,
/// hour, day, month, year (16-bit LE).
const STAT_TIME: [u8; 8] = [0, 0, 0, 0, 1, 1, 0xD0, 0x07];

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
    /// Canonical host path and the canonical root it must stay inside
    /// (both re-checked on every access).
    path: PathBuf,
    base: PathBuf,
    size: u64,
    pos: u64,
    read: bool,
    write: bool,
    append: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenDir {
    /// (name, io_stat_t) sorted by name; `next` = next entry to return.
    entries: Vec<(String, [u8; IO_STAT_SIZE])>,
    next: usize,
}

/// Host file state of the HLE IOP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFiles {
    /// Directory the guest may read from; `None` = every lookup there fails.
    pub root: Option<PathBuf>,
    /// Writable overlay (D69); `None` = the file system is read-only
    /// (-EROFS). Created on the first change.
    pub save_root: Option<PathBuf>,
    open: Vec<Option<OpenFile>>,
    dirs: Vec<Option<OpenDir>>,
    pub opens: Vec<FileOpen>,
    /// Bytes written / files and directories created in the save root.
    pub written: u64,
    pub created: u32,
}

/// Device class of a guest path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dev {
    /// `host:`, `mass:` or no device: the asset root (+ save root).
    Host,
    /// `cdrom0:` / `cdfs:`: read-only.
    Cd,
}

/// Splits a guest path into its device class and checked components.
fn parse(name: &[u8]) -> Result<(Dev, Vec<String>), i32> {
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
    let mut comps = Vec::new();
    for comp in rest.split(|&b| b == b'/' || b == b'\\') {
        match comp {
            b"" | b"." => continue,
            b".." => return Err(EACCES),
            _ => {}
        }
        let ok = comp
            .iter()
            .all(|&b| b.is_ascii_graphic() && !b"<>:\"|?*".contains(&b) || b == b' ');
        if !ok || comps.len() >= MAX_PATH_DEPTH {
            return Err(ENOENT);
        }
        comps.push(std::str::from_utf8(comp).map_err(|_| ENOENT)?.to_owned());
    }
    Ok((if cd { Dev::Cd } else { Dev::Host }, comps))
}

/// Existing file (or directory, if `dirs`) `comps` inside `base`, as a
/// canonical path; `Err(ENOENT)` if missing, `Err(EACCES)` if it escapes.
fn resolve_in(base: &Path, comps: &[String], dirs: bool) -> Result<PathBuf, i32> {
    if comps.is_empty() && !dirs {
        return Err(ENOENT);
    }
    let path = comps.iter().fold(base.to_path_buf(), |p, c| p.join(c));
    let canon = std::fs::canonicalize(&path).map_err(|_| ENOENT)?;
    let base = std::fs::canonicalize(base).map_err(|_| ENOENT)?;
    if !canon.starts_with(&base) {
        return Err(EACCES);
    }
    if !(canon.is_file() || dirs && canon.is_dir()) {
        return Err(ENOENT);
    }
    Ok(canon)
}

/// Maps a guest path (`host:dir/f.bin`, `cdrom0:\DIR\F.BIN;1`, `mass:f`,
/// or a bare relative path) to a canonical host path inside `root`.
pub fn resolve(root: &Path, name: &[u8]) -> Result<PathBuf, i32> {
    resolve_entry(root, name, false)
}

/// [`resolve`], optionally also accepting directories (and the device root,
/// which maps to `root` itself).
pub fn resolve_entry(root: &Path, name: &[u8], dirs: bool) -> Result<PathBuf, i32> {
    resolve_in(root, &parse(name)?.1, dirs)
}

/// io_stat_t of host metadata (old FILEIO mode bits, fixed times).
fn stat_of(md: &std::fs::Metadata) -> [u8; IO_STAT_SIZE] {
    let mode = if md.is_dir() {
        FIO_SO_IFDIR
    } else {
        FIO_SO_IFREG
    } | FIO_SO_RWX;
    let size = if md.is_dir() { 0 } else { md.len() };
    let mut st = [0u8; IO_STAT_SIZE];
    st[0..4].copy_from_slice(&mode.to_le_bytes());
    st[8..12].copy_from_slice(&(size as u32).to_le_bytes());
    for t in 0..3 {
        st[12 + 8 * t..20 + 8 * t].copy_from_slice(&STAT_TIME);
    }
    st[36..40].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
    st
}

/// Name usable as a directory entry (same character rules as guest paths).
fn listable(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 256
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"<>:\"|?*\\/".contains(&b) || b == b' ')
}

fn slot<T>(table: &mut Vec<Option<T>>) -> Result<usize, i32> {
    match table.iter().position(Option::is_none) {
        Some(i) => Ok(i),
        None if table.len() < MAX_OPEN => {
            table.push(None);
            Ok(table.len() - 1)
        }
        None => Err(EMFILE),
    }
}

impl HostFiles {
    /// Forgets open files and directories (IOP reboot); keeps the roots, the
    /// log and the counters.
    pub fn reset(&mut self) {
        self.open.clear();
        self.dirs.clear();
    }

    /// Existing file or directory: the save root first, then the asset root.
    fn lookup(&self, comps: &[String], dirs: bool) -> Result<PathBuf, i32> {
        let mut err = ENOENT;
        for base in [&self.save_root, &self.root].into_iter().flatten() {
            match resolve_in(base, comps, dirs) {
                Ok(p) => return Ok(p),
                Err(e) if e != ENOENT => err = e,
                Err(_) => {}
            }
        }
        Err(err)
    }

    /// Canonical save root, created if needed; `EROFS` without one.
    fn save_base(&mut self) -> Result<PathBuf, i32> {
        let s = self.save_root.as_deref().ok_or(EROFS)?;
        if !s.is_dir() {
            std::fs::create_dir_all(s).map_err(|_| EACCES)?;
        }
        std::fs::canonicalize(s).map_err(|_| EACCES)
    }

    /// Host path for creating or changing `comps` in the save root. Parent
    /// directories that exist in the asset root are mirrored into the save
    /// root; the entry itself must not be a symlink.
    fn save_path(&mut self, dev: Dev, comps: &[String]) -> Result<(PathBuf, PathBuf), i32> {
        if dev == Dev::Cd {
            return Err(EROFS);
        }
        let (last, parents) = comps.split_last().ok_or(EACCES)?;
        let base = self.save_base()?;
        let mut dir = base.clone();
        for (i, c) in parents.iter().enumerate() {
            dir.push(c);
            if !dir.is_dir() {
                // Mirror only directories the guest can already see.
                if self.lookup(&parents[..=i], true).is_err() {
                    return Err(ENOENT);
                }
                self.count_created()?;
                std::fs::create_dir(&dir).map_err(|_| EACCES)?;
            }
        }
        let canon = std::fs::canonicalize(&dir).map_err(|_| ENOENT)?;
        if !canon.starts_with(&base) {
            return Err(EACCES);
        }
        let path = canon.join(last);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(EACCES);
        }
        Ok((path, base))
    }

    fn count_created(&mut self) -> Result<(), i32> {
        if self.created >= MAX_CREATED {
            return Err(ENOSPC);
        }
        self.created += 1;
        Ok(())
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
        let access = mode & 3;
        if access == 0 || mode & !FIO_O_KNOWN != 0 {
            return Err(EINVAL);
        }
        let (dev, comps) = parse(name)?;
        let changes = access != FIO_O_RDONLY || mode & (FIO_O_CREAT | FIO_O_TRUNC) != 0;
        let file = if changes {
            self.open_for_change(dev, &comps, mode)?
        } else {
            let path = self.lookup(&comps, false)?;
            let size = std::fs::metadata(&path).map_err(|_| ENOENT)?.len();
            let base = self.base_of(&path).ok_or(EACCES)?;
            OpenFile {
                path,
                base,
                size,
                pos: 0,
                read: true,
                write: false,
                append: false,
            }
        };
        if file.size > MAX_FILE_SIZE {
            return Err(EINVAL);
        }
        let i = slot(&mut self.open)?;
        self.open[i] = Some(file);
        Ok(FD_BASE + i as i32)
    }

    /// The canonical root (save or asset) that contains `path`.
    fn base_of(&self, path: &Path) -> Option<PathBuf> {
        [&self.save_root, &self.root]
            .into_iter()
            .flatten()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .find(|r| path.starts_with(r))
    }

    fn open_for_change(&mut self, dev: Dev, comps: &[String], mode: u32) -> Result<OpenFile, i32> {
        let existing = self.lookup(comps, true).ok();
        if existing.as_deref().is_some_and(Path::is_dir) {
            return Err(EISDIR);
        }
        if mode & FIO_O_EXCL != 0 && mode & FIO_O_CREAT != 0 && existing.is_some() {
            return Err(EEXIST);
        }
        if existing.is_none() && mode & FIO_O_CREAT == 0 {
            return Err(ENOENT);
        }
        let (path, base) = self.save_path(dev, comps)?;
        if !path.is_file() {
            // New in the save root: copy the asset file (copy on write)
            // unless it is truncated anyway, else create it empty.
            self.count_created()?;
            match existing {
                Some(src) if mode & FIO_O_TRUNC == 0 => {
                    let len = std::fs::metadata(&src).map_err(|_| ENOENT)?.len();
                    if len > MAX_SAVE_FILE || self.written + len > MAX_SAVE_TOTAL {
                        return Err(ENOSPC);
                    }
                    std::fs::copy(&src, &path).map_err(|_| EACCES)?;
                    self.written += len;
                }
                _ => {
                    std::fs::File::create(&path).map_err(|_| EACCES)?;
                }
            }
        } else if mode & FIO_O_TRUNC != 0 {
            std::fs::File::create(&path).map_err(|_| EACCES)?;
        }
        let size = std::fs::metadata(&path).map_err(|_| ENOENT)?.len();
        let access = mode & 3;
        Ok(OpenFile {
            path,
            base,
            size,
            pos: 0,
            read: access & FIO_O_RDONLY != 0,
            write: access & FIO_O_WRONLY != 0,
            append: mode & FIO_O_APPEND != 0,
        })
    }

    fn file(&mut self, fd: i32) -> Result<&mut OpenFile, i32> {
        let slot = usize::try_from(fd.wrapping_sub(FD_BASE)).map_err(|_| EBADF)?;
        self.open
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(EBADF)
    }

    /// True if `fd` is an open host file (not tty, not a directory).
    pub fn is_host_file(&mut self, fd: i32) -> bool {
        self.file(fd).is_ok()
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

    /// FILEIO write, reply part: fd 1/2 (tty) accept everything (the caller
    /// shows the text); a host file opened for writing accepts `size` bytes
    /// within the save limits (the caller then passes the bytes to
    /// [`HostFiles::write_data`]); read-only files -EBADF, others -EBADF.
    pub fn write(&mut self, fd: i32, size: u32) -> i32 {
        if matches!(fd, 1 | 2) {
            return size.min(i32::MAX as u32) as i32;
        }
        let written = self.written;
        match self.file(fd) {
            Ok(f) if f.write => {
                let end = if f.append { f.size } else { f.pos } + size as u64;
                if end > MAX_SAVE_FILE || written + size as u64 > MAX_SAVE_TOTAL {
                    -ENOSPC
                } else {
                    size as i32
                }
            }
            _ => -EBADF,
        }
    }

    /// Writes `data` at the file position (or the end, for O_APPEND).
    pub fn write_data(&mut self, fd: i32, data: &[u8]) -> Result<usize, i32> {
        if self.write(fd, data.len() as u32) < 0 {
            return Err(EBADF);
        }
        let f = self.file(fd)?;
        let canon = std::fs::canonicalize(&f.path).map_err(|_| ENOENT)?;
        if canon != f.path || !canon.starts_with(&f.base) {
            return Err(EACCES);
        }
        use std::io::{Seek, SeekFrom, Write};
        let mut h = std::fs::OpenOptions::new()
            .write(true)
            .open(&canon)
            .map_err(|_| EACCES)?;
        if f.append {
            f.pos = f.size;
        }
        h.seek(SeekFrom::Start(f.pos)).map_err(|_| EINVAL)?;
        h.write_all(data).map_err(|_| ENOSPC)?;
        f.pos += data.len() as u64;
        f.size = f.size.max(f.pos);
        self.written += data.len() as u64;
        Ok(data.len())
    }

    /// io_stat_t of a host file or directory (the device root, e.g.
    /// `mass:/`, is the root folder). Times are the fixed clock.
    pub fn getstat(&self, name: &[u8]) -> Result<[u8; IO_STAT_SIZE], i32> {
        let path = self.lookup(&parse(name)?.1, true)?;
        Ok(stat_of(&std::fs::metadata(&path).map_err(|_| ENOENT)?))
    }

    /// Reads up to `size` bytes at the file position; `Err` = errno.
    pub fn read(&mut self, fd: i32, size: i32) -> Result<Vec<u8>, i32> {
        let f = self.file(fd)?;
        if !f.read {
            return Err(EBADF);
        }
        let size = u32::try_from(size).map_err(|_| EINVAL)?.min(MAX_READ) as u64;
        let n = size.min(f.size.saturating_sub(f.pos));
        if n == 0 {
            return Ok(Vec::new());
        }
        // Re-check confinement: the file may have been swapped for a link.
        let canon = std::fs::canonicalize(&f.path).map_err(|_| ENOENT)?;
        if canon != f.path || !canon.starts_with(&f.base) {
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

    /// FILEIO mkdir: 0, or negative errno (-EEXIST if the guest can already
    /// see an entry of that name).
    pub fn mkdir(&mut self, name: &[u8]) -> i32 {
        let r = (|| {
            let (dev, comps) = parse(name)?;
            if self.lookup(&comps, true).is_ok() {
                return Err(EEXIST);
            }
            let (path, _) = self.save_path(dev, &comps)?;
            self.count_created()?;
            std::fs::create_dir(&path).map_err(|_| EACCES)
        })();
        r.map_or_else(|e| -e, |()| 0)
    }

    /// FILEIO remove (`dir = false`) / rmdir (`dir = true`): only entries of
    /// the save root can go; asset entries give -EROFS.
    pub fn remove(&mut self, name: &[u8], dir: bool) -> i32 {
        let r = (|| {
            let (dev, comps) = parse(name)?;
            let path = self.lookup(&comps, true)?;
            let (target, _) = self.save_path(dev, &comps)?;
            if path != target {
                return Err(EROFS); // visible only in the asset root
            }
            match (dir, path.is_dir()) {
                (true, true) => std::fs::remove_dir(&path).map_err(|_| ENOTEMPTY),
                (false, false) => std::fs::remove_file(&path).map_err(|_| EACCES),
                (true, false) => Err(ENOTDIR),
                (false, true) => Err(EISDIR),
            }
        })();
        r.map_or_else(|e| -e, |()| 0)
    }

    /// FILEIO dopen: lists a directory (the save root's entries hide asset
    /// entries of the same name; symlinks and odd names are skipped; sorted
    /// by name). Returns a directory fd or negative errno.
    pub fn dopen(&mut self, name: &[u8]) -> i32 {
        let r = (|| {
            let comps = parse(name)?.1;
            self.lookup(&comps, true)?; // exists somewhere
            let mut entries: Vec<(String, [u8; IO_STAT_SIZE])> = Vec::new();
            let mut found_dir = false;
            for base in [&self.save_root, &self.root].into_iter().flatten() {
                let Ok(dir) = resolve_in(base, &comps, true) else {
                    continue;
                };
                let Ok(list) = std::fs::read_dir(&dir) else {
                    continue;
                };
                found_dir = true;
                for e in list.flatten().take(MAX_DIR_ENTRIES) {
                    let Ok(md) = std::fs::symlink_metadata(e.path()) else {
                        continue;
                    };
                    let name = e.file_name().to_string_lossy().into_owned();
                    if md.file_type().is_symlink()
                        || !listable(&name)
                        || entries.iter().any(|(n, _)| *n == name)
                        || entries.len() >= MAX_DIR_ENTRIES
                    {
                        continue;
                    }
                    entries.push((name, stat_of(&md)));
                }
            }
            if !found_dir {
                return Err(ENOTDIR);
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let i = slot(&mut self.dirs)?;
            self.dirs[i] = Some(OpenDir { entries, next: 0 });
            Ok(DFD_BASE + i as i32)
        })();
        r.unwrap_or_else(|e| -e)
    }

    fn dir(&mut self, fd: i32) -> Result<&mut OpenDir, i32> {
        let slot = usize::try_from(fd.wrapping_sub(DFD_BASE)).map_err(|_| EBADF)?;
        self.dirs
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(EBADF)
    }

    /// FILEIO dread: the next entry as io_dirent_t with a positive result
    /// (the name length; UNVERIFIED, callers only test > 0), `Ok(None)` at
    /// the end (result 0).
    pub fn dread(&mut self, fd: i32) -> Result<Option<(i32, [u8; IO_DIRENT_SIZE])>, i32> {
        let d = self.dir(fd)?;
        let Some((name, st)) = d.entries.get(d.next) else {
            return Ok(None);
        };
        d.next += 1;
        let mut ent = [0u8; IO_DIRENT_SIZE];
        ent[..IO_STAT_SIZE].copy_from_slice(st);
        ent[IO_STAT_SIZE..IO_STAT_SIZE + name.len()].copy_from_slice(name.as_bytes());
        Ok(Some((name.len() as i32, ent)))
    }

    pub fn dclose(&mut self, fd: i32) -> i32 {
        match self.dir(fd) {
            Ok(_) => {
                self.dirs[(fd - DFD_BASE) as usize] = None;
                0
            }
            Err(e) => -e,
        }
    }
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
        assert_eq!(h.open(b"host:DATA/F.BIN", 0x0201), -EROFS); // O_CREAT, no save root
        assert_eq!(h.open(b"host:DATA/F.BIN", 2), -EROFS); // O_WRONLY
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
