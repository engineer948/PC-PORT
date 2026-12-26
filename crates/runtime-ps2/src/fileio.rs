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

/// Clock start (BCD) so runs stay reproducible: 2000-01-01 00:00:00.
/// Bytes: stat, second, minute, hour, pad, day, month, year.
pub const FIXED_CLOCK: [u8; 8] = [0, 0x00, 0x00, 0x00, 0, 0x01, 0x01, 0x00];

/// The CD clock `secs` seconds after [`FIXED_CLOCK`] (D74): the clock runs
/// with guest time, so programs that wait for `time()` to move go on, and
/// runs stay deterministic. Year = 2000 + n, BCD of n mod 100.
pub fn clock_at(secs: u64) -> [u8; 8] {
    let bcd = |v: u64| (((v / 10) % 10) << 4 | (v % 10)) as u8;
    let is_leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let (mut days, rem) = (secs / 86_400, secs % 86_400);
    let mut year = 2000u64;
    loop {
        let len = if is_leap(year) { 366 } else { 365 };
        if days < len {
            break;
        }
        days -= len;
        year += 1;
    }
    let months = [
        31,
        if is_leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while days >= months[month] {
        days -= months[month];
        month += 1;
    }
    [
        0,
        bcd(rem % 60),
        bcd(rem / 60 % 60),
        bcd(rem / 3600),
        0,
        bcd(days + 1),
        bcd(month as u64 + 1),
        bcd(year - 2000),
    ]
}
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

/// Backing store of an open file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Src {
    /// A host file (`path` / `base` are used).
    Host,
    /// An extent of the disc image (D91): first sector; `size` is the length.
    Image { lba: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenFile {
    /// Where the bytes come from.
    src: Src,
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
    /// Disc image (D91): with one, `cdrom0:` reads the image instead of the
    /// asset root, and the CDVD servers answer from it.
    pub cd: Option<crate::iso9660::CdImage>,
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
    parse_with(name, false)
}

/// [`parse`]; `keep_version` keeps a trailing `;…` of a `cdrom0:` path
/// (needed by the disc image lookup, where `F.BIN;1` is the identifier).
fn parse_with(name: &[u8], keep_version: bool) -> Result<(Dev, Vec<String>), i32> {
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
    if cd && !keep_version {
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

/// io_stat_t of a disc image entry (same layout as [`stat_of`]).
fn image_stat(dir: bool, size: u32) -> [u8; IO_STAT_SIZE] {
    let mode = if dir { FIO_SO_IFDIR } else { FIO_SO_IFREG } | FIO_SO_RWX;
    let size = if dir { 0 } else { size };
    let mut st = [0u8; IO_STAT_SIZE];
    st[0..4].copy_from_slice(&mode.to_le_bytes());
    st[8..12].copy_from_slice(&size.to_le_bytes());
    for t in 0..3 {
        st[12 + 8 * t..20 + 8 * t].copy_from_slice(&STAT_TIME);
    }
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

    /// Directory entry of a `cdrom0:` path in the disc image (D91). Components
    /// are exact (case-sensitive); the last one is tried as given and, if it
    /// does not end in `;1`, with `;1` appended. The device root is the root
    /// directory. `Err(ENOENT)` = missing, `Err(EACCES)` = image error.
    fn image_entry(&self, name: &[u8]) -> Result<crate::iso9660::DirEntry, i32> {
        let cd = self.cd.as_ref().ok_or(ENOENT)?;
        let comps = parse_with(name, true)?.1;
        let mut raw: Vec<Vec<u8>> = comps.iter().map(|c| c.as_bytes().to_vec()).collect();
        let find = |raw: &[Vec<u8>]| {
            let refs: Vec<&[u8]> = raw.iter().map(Vec::as_slice).collect();
            cd.lookup(&refs).map_err(|_| EACCES)
        };
        if let Some(e) = find(&raw)? {
            return Ok(e);
        }
        if let Some(last) = raw.last_mut() {
            if !last.ends_with(b";1") {
                last.extend_from_slice(b";1");
                if let Some(e) = find(&raw)? {
                    return Ok(e);
                }
            }
        }
        Err(ENOENT)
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
        if crate::iop::trace_enabled() {
            eprintln!("[iop] fileio open mode {mode:#x} -> {result}");
        }
        if self.opens.len() < MAX_OPEN_LOG {
            self.opens.push(FileOpen {
                name: name.to_vec(),
                result,
            });
        }
        result
    }

    fn try_open(&mut self, name: &[u8], mode: u32) -> Result<i32, i32> {
        let (dev, comps) = parse(name)?;
        // The read-only disc device ignores the access bits: programs open
        // `cdrom0:` files with mode 0 (D108).
        let access = match mode & 3 {
            0 if dev == Dev::Cd => FIO_O_RDONLY,
            a => a,
        };
        if access == 0 || mode & !FIO_O_KNOWN != 0 {
            return Err(EINVAL);
        }
        let changes = access != FIO_O_RDONLY || mode & (FIO_O_CREAT | FIO_O_TRUNC) != 0;
        let file = if dev == Dev::Cd && self.cd.is_some() {
            if changes {
                return Err(EROFS);
            }
            let e = self.image_entry(name)?;
            if e.is_dir {
                return Err(ENOENT);
            }
            OpenFile {
                src: Src::Image { lba: e.lba },
                path: PathBuf::new(),
                base: PathBuf::new(),
                size: e.size as u64,
                pos: 0,
                read: true,
                write: false,
                append: false,
            }
        } else if changes {
            self.open_for_change(dev, &comps, mode)?
        } else {
            let path = self.lookup(&comps, false)?;
            let size = std::fs::metadata(&path).map_err(|_| ENOENT)?.len();
            let base = self.base_of(&path).ok_or(EACCES)?;
            OpenFile {
                src: Src::Host,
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
        // A path that escapes its root (symlink) is refused, not "missing".
        let existing = match self.lookup(comps, true) {
            Ok(p) => Some(p),
            Err(ENOENT) => None,
            Err(e) => return Err(e),
        };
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
            src: Src::Host,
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
        let r = self.write(fd, data.len() as u32);
        if r < 0 {
            return Err(-r);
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
        if self.is_image_path(name) {
            let e = self.image_entry(name)?;
            return Ok(image_stat(e.is_dir, e.size));
        }
        let path = self.lookup(&parse(name)?.1, true)?;
        Ok(stat_of(&std::fs::metadata(&path).map_err(|_| ENOENT)?))
    }

    /// True for a `cdrom0:` path while a disc image is set.
    fn is_image_path(&self, name: &[u8]) -> bool {
        self.cd.is_some() && matches!(parse(name), Ok((Dev::Cd, _)))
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
        if let Src::Image { lba } = f.src {
            let (pos, slot) = (f.pos, (fd - FD_BASE) as usize);
            let cd = self.cd.as_ref().ok_or(EBADF)?;
            let first = pos / 2048;
            let last = (pos + n - 1) / 2048;
            let mut buf = Vec::new();
            cd.read(lba + first as u32, (last - first + 1) as u32, &mut buf)
                .map_err(|_| EINVAL)?;
            let skip = (pos % 2048) as usize;
            let out = buf.get(skip..skip + n as usize).ok_or(EINVAL)?.to_vec();
            if let Some(Some(f)) = self.open.get_mut(slot) {
                f.pos += n;
            }
            return Ok(out);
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
            if dev == Dev::Cd && self.cd.is_some() {
                return Err(EROFS);
            }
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
            if dev == Dev::Cd && self.cd.is_some() {
                return Err(EROFS);
            }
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
            if self.is_image_path(name) {
                return self.dopen_image(name);
            }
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

    /// dopen on a directory of the disc image: entries without `.`/`..`,
    /// the `;1` removed, sorted by name.
    fn dopen_image(&mut self, name: &[u8]) -> Result<i32, i32> {
        let e = self.image_entry(name)?;
        if !e.is_dir {
            return Err(ENOTDIR);
        }
        let cd = self.cd.as_ref().ok_or(ENOENT)?;
        let list = cd.list(&e).map_err(|_| EACCES)?;
        let mut entries = Vec::new();
        for ent in list {
            if ent.name == [0] || ent.name == [1] {
                continue;
            }
            let id = ent.name.strip_suffix(b";1").unwrap_or(&ent.name);
            let Ok(n) = std::str::from_utf8(id) else {
                continue;
            };
            if !listable(n) || entries.len() >= MAX_DIR_ENTRIES {
                continue;
            }
            entries.push((n.to_owned(), image_stat(ent.is_dir, ent.size)));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let i = slot(&mut self.dirs)?;
        self.dirs[i] = Some(OpenDir { entries, next: 0 });
        Ok(DFD_BASE + i as i32)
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

    // ---- D69: save-root overlay -------------------------------------------

    const WR: u32 = FIO_O_WRONLY;
    const RDWR: u32 = 3;

    /// Fresh fixture: assets `DATA/F.BIN` ("0123456789"), `top.txt` ("hi"),
    /// an empty `EMPTYD/`; the save root does not exist yet.
    fn pair(tag: &str) -> (HostFiles, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("pcport-fio-w-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let assets = base.join("assets");
        let saves = base.join("save");
        std::fs::create_dir_all(assets.join("DATA")).unwrap();
        std::fs::create_dir_all(assets.join("EMPTYD")).unwrap();
        std::fs::write(assets.join("DATA").join("F.BIN"), b"0123456789").unwrap();
        std::fs::write(assets.join("top.txt"), b"hi").unwrap();
        let h = HostFiles {
            root: Some(assets.clone()),
            save_root: Some(saves.clone()),
            ..HostFiles::default()
        };
        (h, assets, saves)
    }

    fn slurp(h: &mut HostFiles, fd: i32) -> Vec<u8> {
        assert!(h.lseek(fd, 0, 0) >= 0);
        h.read(fd, 1 << 20).unwrap()
    }

    fn list(h: &mut HostFiles, name: &[u8]) -> Vec<String> {
        let fd = h.dopen(name);
        assert!(fd >= DFD_BASE, "dopen {fd}");
        let mut v = Vec::new();
        while let Some((n, ent)) = h.dread(fd).unwrap() {
            let end = ent[IO_STAT_SIZE..].iter().position(|&b| b == 0).unwrap();
            assert_eq!(n as usize, end);
            v.push(String::from_utf8(ent[IO_STAT_SIZE..IO_STAT_SIZE + end].to_vec()).unwrap());
        }
        assert_eq!(h.dclose(fd), 0);
        v
    }

    #[test]
    fn save_root_is_created_lazily_and_reads_never_create_it() {
        let (mut h, _a, saves) = pair("lazy");
        let fd = h.open(b"host:top.txt", 1);
        assert_eq!(slurp(&mut h, fd), b"hi");
        assert!(h.getstat(b"host:DATA").is_ok());
        assert_eq!(list(&mut h, b"host:"), ["DATA", "EMPTYD", "top.txt"]);
        assert_eq!(h.open(b"host:nope", 1), -ENOENT);
        assert!(!saves.exists(), "reads must not create it");
        assert_eq!(h.mkdir(b"host:SAVES"), 0);
        assert!(saves.join("SAVES").is_dir());
        assert_eq!(h.created, 1);
    }

    #[test]
    fn lookup_prefers_the_save_root() {
        let (mut h, assets, saves) = pair("order");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("top.txt"), b"SAVED").unwrap();
        let fd = h.open(b"top.txt", 1);
        assert_eq!(slurp(&mut h, fd), b"SAVED");
        let st = h.getstat(b"top.txt").unwrap();
        assert_eq!(st[8..12], 5u32.to_le_bytes());
        // Save-only file is visible, asset-only file still is too.
        std::fs::write(saves.join("only.bin"), b"x").unwrap();
        assert!(h.open(b"only.bin", 1) >= FD_BASE);
        assert!(h.open(b"DATA/F.BIN", 1) >= FD_BASE);
        assert_eq!(std::fs::read(assets.join("top.txt")).unwrap(), b"hi");
    }

    #[test]
    fn write_open_copies_the_asset_file_and_leaves_the_asset_untouched() {
        let (mut h, assets, saves) = pair("cow");
        let fd = h.open(b"host:DATA/F.BIN", WR);
        assert_eq!(fd, FD_BASE);
        assert_eq!(h.write(fd, 2), 2);
        assert_eq!(h.write_data(fd, b"AB"), Ok(2));
        // Asset byte-identical, copy modified, parent dir mirrored.
        assert_eq!(
            std::fs::read(assets.join("DATA/F.BIN")).unwrap(),
            b"0123456789"
        );
        let copy = saves.join("DATA").join("F.BIN");
        assert_eq!(std::fs::read(&copy).unwrap(), b"AB23456789");
        // Both a directory and a file were created; 10 copied + 2 written.
        assert_eq!(h.created, 2);
        assert_eq!(h.written, 12);
        // A read-only open now sees the save copy, and getstat its size.
        let r = h.open(b"host:DATA/F.BIN", 1);
        assert_eq!(slurp(&mut h, r), b"AB23456789");
        assert_eq!(
            h.getstat(b"DATA/F.BIN").unwrap()[8..12],
            10u32.to_le_bytes()
        );
        // Removing the copy exposes the untouched asset again.
        assert_eq!(h.remove(b"host:DATA/F.BIN", false), 0);
        let r2 = h.open(b"host:DATA/F.BIN", 1);
        assert_eq!(slurp(&mut h, r2), b"0123456789");
    }

    #[test]
    fn trunc_skips_the_copy_and_creat_makes_new_files() {
        let (mut h, assets, saves) = pair("trunc");
        let fd = h.open(b"DATA/F.BIN", WR | FIO_O_TRUNC);
        assert!(fd >= FD_BASE);
        assert_eq!(std::fs::read(saves.join("DATA/F.BIN")).unwrap(), b"");
        assert_eq!(h.written, 0, "nothing copied");
        assert_eq!(
            std::fs::read(assets.join("DATA/F.BIN")).unwrap(),
            b"0123456789"
        );
        // New file in a mirrored dir, and in the save root top level.
        let n = h.open(b"DATA/NEW.BIN", WR | FIO_O_CREAT);
        assert!(n >= FD_BASE);
        assert_eq!(h.write_data(n, b"zz"), Ok(2));
        assert_eq!(std::fs::read(saves.join("DATA/NEW.BIN")).unwrap(), b"zz");
        assert!(!assets.join("DATA/NEW.BIN").exists());
        // Re-open with TRUNC empties an existing save file.
        let t = h.open(b"DATA/NEW.BIN", WR | FIO_O_TRUNC);
        assert!(t >= FD_BASE);
        assert_eq!(std::fs::read(saves.join("DATA/NEW.BIN")).unwrap(), b"");
        // O_CREAT|O_RDONLY also counts as a change.
        assert!(h.open(b"x.bin", FIO_O_RDONLY | FIO_O_CREAT) >= FD_BASE);
        assert!(saves.join("x.bin").is_file());
    }

    #[test]
    fn open_for_change_error_rules() {
        let (mut h, _a, saves) = pair("operr");
        let excl = WR | FIO_O_CREAT | FIO_O_EXCL;
        assert_eq!(h.open(b"top.txt", excl), -EEXIST); // asset file visible
        assert_eq!(h.open(b"top.txt", WR | FIO_O_CREAT | FIO_O_EXCL), -EEXIST);
        assert!(h.open(b"fresh.bin", excl) >= FD_BASE);
        assert_eq!(h.open(b"fresh.bin", excl), -EEXIST); // now in save root
        assert_eq!(h.open(b"missing.bin", WR), -ENOENT); // no CREAT
        assert_eq!(h.open(b"nodir/f.bin", WR | FIO_O_CREAT), -ENOENT);
        assert_eq!(h.open(b"DATA", WR), -EISDIR);
        assert_eq!(h.open(b"DATA", WR | FIO_O_CREAT), -EISDIR);
        assert_eq!(h.open(b"top.txt", 0), -EINVAL); // no access bits
        assert_eq!(h.open(b"top.txt", 1 | 0x4000_0000), -EINVAL); // unknown flag
        assert_eq!(h.open(b"mc0:x", WR | FIO_O_CREAT), -ENOENT);
        assert!(!saves.join("nodir").exists());
    }

    #[test]
    fn read_only_roots_and_cdrom_give_erofs() {
        let (mut h, assets, _s) = pair("erofs");
        h.save_root = None;
        assert_eq!(h.open(b"top.txt", WR), -EROFS);
        assert_eq!(h.open(b"top.txt", 3), -EROFS);
        assert_eq!(h.open(b"new", WR | FIO_O_CREAT), -EROFS);
        assert_eq!(h.open(b"top.txt", FIO_O_RDONLY | FIO_O_TRUNC), -EROFS);
        assert_eq!(h.mkdir(b"newdir"), -EROFS);
        assert_eq!(h.remove(b"top.txt", false), -EROFS);
        assert_eq!(h.remove(b"EMPTYD", true), -EROFS);
        assert!(assets.join("top.txt").is_file() && assets.join("EMPTYD").is_dir());
        // With a save root, the cdrom device is still read-only.
        let (mut h, _a, saves) = pair("erofs-cd");
        assert_eq!(h.open(b"cdrom0:\\NOPE.TXT;1", WR), -ENOENT); // no such file (in any case: macOS)
        assert_eq!(h.open(b"cdrom0:top.txt", WR), -EROFS);
        assert_eq!(h.open(b"cdrom0:new.bin", WR | FIO_O_CREAT), -EROFS);
        assert_eq!(h.mkdir(b"cdrom0:newdir"), -EROFS);
        assert_eq!(h.remove(b"cdrom0:top.txt", false), -EROFS);
        assert!(!saves.exists());
    }

    #[test]
    fn read_and_write_access_modes_are_enforced() {
        let (mut h, _a, _s) = pair("modes");
        let w = h.open(b"DATA/F.BIN", WR);
        assert_eq!(h.read(w, 1), Err(EBADF)); // write-only fd
        let r = h.open(b"top.txt", 1);
        assert_eq!(h.write(r, 1), -EBADF); // read-only fd
        assert_eq!(h.write_data(r, b"x"), Err(EBADF));
        assert_eq!(h.write(99, 1), -EBADF);
        assert_eq!(h.write(1, 77), 77); // tty fds accept everything
        assert_eq!(h.write(2, 5), 5);
        // O_RDWR reads and writes.
        let rw = h.open(b"DATA/F.BIN", RDWR);
        assert_eq!(h.read(rw, 3).unwrap(), b"012");
        assert_eq!(h.write_data(rw, b"XY"), Ok(2)); // at pos 3
        assert_eq!(slurp(&mut h, rw), b"012XY56789");
        assert!(h.is_host_file(rw) && !h.is_host_file(1) && !h.is_host_file(0x100));
    }

    #[test]
    fn append_always_writes_at_the_end() {
        let (mut h, _a, saves) = pair("append");
        let fd = h.open(b"DATA/F.BIN", WR | FIO_O_APPEND);
        assert_eq!(h.lseek(fd, 0, 0), 0);
        assert_eq!(h.write_data(fd, b"ab"), Ok(2));
        assert_eq!(h.lseek(fd, 0, 0), 0); // seek back; still appends
        assert_eq!(h.write_data(fd, b"cd"), Ok(2));
        assert_eq!(
            std::fs::read(saves.join("DATA/F.BIN")).unwrap(),
            b"0123456789abcd"
        );
        assert_eq!(h.lseek(fd, 0, 2), 14);
        assert_eq!(h.lseek(fd, 0, 1), 14);
    }

    #[test]
    fn writes_grow_size_and_position() {
        let (mut h, _a, saves) = pair("grow");
        let fd = h.open(b"g.bin", RDWR | FIO_O_CREAT);
        assert_eq!(h.lseek(fd, 0, 2), 0);
        assert_eq!(h.write_data(fd, b"hello"), Ok(5));
        assert_eq!(h.lseek(fd, 0, 1), 5);
        assert_eq!(h.lseek(fd, 0, 2), 5);
        assert_eq!(h.lseek(fd, 8, 0), 8); // seek past the end, then write
        assert_eq!(h.write_data(fd, b"!"), Ok(1));
        assert_eq!(h.lseek(fd, 0, 2), 9);
        assert_eq!(std::fs::read(saves.join("g.bin")).unwrap(), b"hello\0\0\0!");
        assert_eq!(slurp(&mut h, fd), b"hello\0\0\0!");
        assert_eq!(h.written, 6);
        assert_eq!(h.getstat(b"g.bin").unwrap()[8..12], 9u32.to_le_bytes());
    }

    #[test]
    fn mkdir_rules() {
        let (mut h, assets, saves) = pair("mkdir");
        assert_eq!(h.mkdir(b"host:NEW"), 0);
        assert_eq!(h.mkdir(b"host:NEW"), -EEXIST); // in save root
        assert_eq!(h.mkdir(b"host:DATA"), -EEXIST); // in asset root only
        assert_eq!(h.mkdir(b"host:top.txt"), -EEXIST); // a file
        assert_eq!(h.mkdir(b"host:"), -EEXIST); // device root
        assert_eq!(h.mkdir(b"host:nope/sub"), -ENOENT);
        assert_eq!(h.mkdir(b"host:../x"), -EACCES);
        // New dir inside an asset dir: the parent is mirrored.
        assert_eq!(h.mkdir(b"host:DATA/SUB"), 0);
        assert!(saves.join("DATA/SUB").is_dir());
        assert!(!assets.join("DATA/SUB").exists());
        assert_eq!(h.mkdir(b"host:NEW/INNER"), 0);
        assert_eq!(h.created, 4); // NEW, DATA (mirror), DATA/SUB, NEW/INNER
        assert_eq!(list(&mut h, b"DATA"), ["F.BIN", "SUB"]);
    }

    #[test]
    fn remove_and_rmdir_only_touch_save_entries() {
        let (mut h, assets, saves) = pair("remove");
        // Asset-only entries are read-only.
        assert_eq!(h.remove(b"top.txt", false), -EROFS);
        assert_eq!(h.remove(b"EMPTYD", true), -EROFS);
        assert!(assets.join("top.txt").is_file());
        assert!(assets.join("EMPTYD").is_dir());
        assert_eq!(h.remove(b"missing", false), -ENOENT);
        assert_eq!(h.remove(b"missing", true), -ENOENT);
        // Save entries.
        assert_eq!(h.mkdir(b"D"), 0);
        let fd = h.open(b"D/f", WR | FIO_O_CREAT);
        assert!(fd >= FD_BASE);
        assert_eq!(h.remove(b"D", true), -ENOTEMPTY);
        assert_eq!(h.remove(b"D", false), -EISDIR);
        assert_eq!(h.remove(b"D/f", true), -ENOTDIR);
        assert_eq!(h.remove(b"D/f", false), 0);
        assert!(!saves.join("D/f").exists());
        assert_eq!(h.remove(b"D/f", false), -ENOENT);
        assert_eq!(h.remove(b"D", true), 0);
        assert!(!saves.join("D").exists());
        assert_eq!(h.remove(b"host:../x", false), -EACCES);
    }

    #[test]
    fn dopen_merges_sorts_and_hides_overridden_entries() {
        let (mut h, _a, saves) = pair("dopen");
        // Save side: a bigger top.txt (hides the asset one), plus names that
        // sort before/after the asset ones ('C' < 'D' < 'E' < 'a' < 't').
        std::fs::create_dir_all(saves.join("Cdir")).unwrap();
        std::fs::write(saves.join("top.txt"), b"SAVED!").unwrap();
        std::fs::write(saves.join("a.bin"), b"").unwrap();
        // Odd names are skipped (Windows cannot even create them).
        if cfg!(unix) {
            std::fs::write(saves.join("bad*name"), b"").unwrap();
            std::fs::write(saves.join("q?"), b"").unwrap();
            std::fs::write(saves.join("tab\there"), b"").unwrap();
        }
        std::fs::write(saves.join("sp ace"), b"").unwrap();
        let names = list(&mut h, b"host:/");
        assert_eq!(
            names,
            ["Cdir", "DATA", "EMPTYD", "a.bin", "sp ace", "top.txt"]
        );
        // The save entry's size wins.
        let fd = h.dopen(b"");
        let mut sizes = std::collections::HashMap::new();
        while let Some((_, ent)) = h.dread(fd).unwrap() {
            let end = ent[IO_STAT_SIZE..].iter().position(|&b| b == 0).unwrap();
            let n = String::from_utf8_lossy(&ent[IO_STAT_SIZE..IO_STAT_SIZE + end]).into_owned();
            sizes.insert(n, u32::from_le_bytes(ent[8..12].try_into().unwrap()));
        }
        assert_eq!(sizes["top.txt"], 6);
        assert_eq!(h.dclose(fd), 0);
        // A directory that exists in both roots lists the union once.
        std::fs::create_dir_all(saves.join("DATA")).unwrap();
        std::fs::write(saves.join("DATA/G.BIN"), b"g").unwrap();
        std::fs::write(saves.join("DATA/F.BIN"), b"over").unwrap();
        assert_eq!(list(&mut h, b"DATA"), ["F.BIN", "G.BIN"]);
        assert!(list(&mut h, b"EMPTYD").is_empty());
    }

    #[test]
    fn dopen_errors_and_fd_lifecycle() {
        let (mut h, _a, _s) = pair("dfd");
        assert_eq!(h.dopen(b"top.txt"), -ENOTDIR);
        assert_eq!(h.dopen(b"DATA/F.BIN"), -ENOTDIR);
        assert_eq!(h.dopen(b"nothing"), -ENOENT);
        assert_eq!(h.dopen(b"host:../x"), -EACCES);
        assert_eq!(h.dopen(b"mc0:"), -ENOENT);
        let fd = h.dopen(b"DATA");
        assert_eq!(fd, DFD_BASE);
        assert_eq!(h.dopen(b"EMPTYD"), DFD_BASE + 1);
        // File fds and directory fds are separate spaces.
        let f = h.open(b"top.txt", 1);
        assert_eq!(f, FD_BASE);
        assert_eq!(h.dread(f), Err(EBADF));
        assert_eq!(h.dclose(f), -EBADF);
        assert_eq!(h.close(fd), -EBADF);
        assert_eq!(h.read(fd, 1), Err(EBADF));
        assert_eq!(h.dread(-1), Err(EBADF));
        assert_eq!(h.dread(DFD_BASE + 30), Err(EBADF));
        // dread: entry, then end, repeatedly.
        let (n, ent) = h.dread(fd).unwrap().unwrap();
        assert_eq!(n, 5);
        assert_eq!(h.dread(fd), Ok(None));
        assert_eq!(h.dread(fd), Ok(None));
        // Stat bytes: regular file rwx, size 10, fixed times, name at 40.
        assert_eq!(ent[0..4], 0x17u32.to_le_bytes());
        assert_eq!(ent[8..12], 10u32.to_le_bytes());
        for t in [12, 20, 28] {
            assert_eq!(ent[t..t + 8], [0, 0, 0, 0, 1, 1, 0xD0, 0x07]);
        }
        assert_eq!(&ent[40..46], b"F.BIN\0");
        assert_eq!(ent.len(), IO_DIRENT_SIZE);
        assert!(ent[46..].iter().all(|&b| b == 0));
        // Directory entries have FIO_SO_IFDIR and size 0.
        let rd = h.dopen(b"");
        let (_, d) = h.dread(rd).unwrap().unwrap();
        assert_eq!(&d[40..44], b"DATA");
        assert_eq!(d[0..4], 0x27u32.to_le_bytes());
        assert_eq!(d[8..12], [0; 4]);
        // Close, double close, reuse of the slot.
        assert_eq!(h.dclose(fd), 0);
        assert_eq!(h.dclose(fd), -EBADF);
        assert_eq!(h.dread(fd), Err(EBADF));
        assert_eq!(h.dopen(b"DATA"), fd);
    }

    #[test]
    fn dir_slots_are_capped() {
        let (mut h, _a, _s) = pair("dcap");
        let fds: Vec<i32> = (0..MAX_OPEN).map(|_| h.dopen(b"DATA")).collect();
        assert!(fds.iter().all(|&fd| fd >= DFD_BASE));
        assert_eq!(h.dopen(b"DATA"), -EMFILE);
        assert_eq!(h.dclose(fds[3]), 0);
        assert_eq!(h.dopen(b"DATA"), fds[3]);
        // reset forgets directories and files, keeps roots and counters.
        let fd = h.open(b"top.txt", 1);
        h.reset();
        assert_eq!(h.dread(fds[0]), Err(EBADF));
        assert_eq!(h.read(fd, 1), Err(EBADF));
        assert!(h.root.is_some() && h.save_root.is_some());
        assert_eq!(h.opens.len(), 1);
    }

    #[test]
    fn save_limits_give_enospc() {
        let (mut h, assets, _s) = pair("limits");
        let fd = h.open(b"lim.bin", WR | FIO_O_CREAT);
        assert_eq!(h.write(fd, MAX_SAVE_FILE as u32), MAX_SAVE_FILE as i32);
        assert_eq!(h.write(fd, MAX_SAVE_FILE as u32 + 1), -ENOSPC);
        // Position counts: next write would pass the file limit.
        assert_eq!(h.lseek(fd, 1 << 20, 0), 1 << 20);
        assert_eq!(h.write(fd, MAX_SAVE_FILE as u32), -ENOSPC);
        assert_eq!(h.write(fd, MAX_SAVE_FILE as u32 - (1 << 20)), 63 << 20);
        // Append counts from the end of the file.
        let ap = h.open(b"DATA/F.BIN", WR | FIO_O_APPEND);
        assert_eq!(
            h.write(ap, MAX_SAVE_FILE as u32 - 10),
            64 * 1024 * 1024 - 10
        );
        assert_eq!(h.write(ap, MAX_SAVE_FILE as u32 - 9), -ENOSPC);
        // Total byte budget (also guards write_data).
        h.written = MAX_SAVE_TOTAL - 1;
        assert_eq!(h.write(fd, 2), -ENOSPC);
        assert_eq!(h.write_data(fd, b"ab"), Err(ENOSPC));
        assert_eq!(h.write(fd, 1), 1);
        assert_eq!(h.write_data(fd, b"a"), Ok(1));
        assert_eq!(h.written, MAX_SAVE_TOTAL);
        assert_eq!(h.write(fd, 1), -ENOSPC);
        // Copy on write is charged too, and refused when over budget.
        h.written = MAX_SAVE_TOTAL - 5;
        assert_eq!(h.open(b"top.txt", WR), 3 + 2); // 2 bytes fit
        std::fs::write(assets.join("ten.bin"), b"0123456789").unwrap();
        assert_eq!(h.open(b"ten.bin", WR), -ENOSPC); // 10 do not
                                                     // An asset file over the per-file limit cannot be copied.
        let big = std::fs::File::create(assets.join("big.bin")).unwrap();
        big.set_len(MAX_SAVE_FILE + 1).unwrap();
        h.written = 0;
        assert_eq!(h.open(b"big.bin", WR), -ENOSPC);
        // ...but reading it and truncating it are fine.
        assert!(h.open(b"big.bin", 1) >= FD_BASE);
        assert!(h.open(b"big.bin", WR | FIO_O_TRUNC) >= FD_BASE);
    }

    #[test]
    fn created_counter_limits_files_and_dirs() {
        let (mut h, _a, _s) = pair("created");
        h.created = MAX_CREATED - 1;
        assert_eq!(h.mkdir(b"one"), 0);
        assert_eq!(h.created, MAX_CREATED);
        assert_eq!(h.mkdir(b"two"), -ENOSPC);
        assert_eq!(h.open(b"f", WR | FIO_O_CREAT), -ENOSPC);
        assert_eq!(h.open(b"top.txt", WR), -ENOSPC); // copy would be a new file
        assert_eq!(h.open(b"DATA/F.BIN", WR), -ENOSPC); // mirroring DATA
                                                        // Opening an existing save file creates nothing.
        h.created = 0;
        assert!(h.open(b"f", WR | FIO_O_CREAT) >= FD_BASE);
        h.created = MAX_CREATED;
        assert!(h.open(b"f", WR) >= FD_BASE);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_the_save_root_never_reach_outside() {
        use std::os::unix::fs::symlink;
        let (mut h, _a, saves) = pair("symlink");
        let base = saves.parent().unwrap().to_owned();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim"), b"SECRET").unwrap();
        std::fs::create_dir_all(&saves).unwrap();
        symlink(outside.join("victim"), saves.join("flink")).unwrap();
        symlink(&outside, saves.join("dlink")).unwrap();
        symlink(outside.join("nowhere"), saves.join("dangling")).unwrap();
        let untouched = || {
            assert_eq!(std::fs::read(outside.join("victim")).unwrap(), b"SECRET");
            let mut names: Vec<_> = std::fs::read_dir(&outside)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            assert_eq!(names, ["victim"]);
        };
        // Open for write (several flag mixes): never succeeds.
        for mode in [
            WR,
            WR | FIO_O_TRUNC,
            WR | FIO_O_CREAT,
            WR | FIO_O_CREAT | FIO_O_TRUNC,
            RDWR | FIO_O_APPEND,
        ] {
            for name in [&b"flink"[..], b"dangling", b"dlink/victim", b"dlink/new"] {
                let r = h.open(name, mode);
                assert!(r < 0, "{} {mode:#x} -> {r}", String::from_utf8_lossy(name));
            }
        }
        assert_eq!(h.open(b"flink", WR), -EACCES); // escapes: refused, not "missing"
        assert_eq!(h.open(b"flink", WR | FIO_O_CREAT), -EACCES);
        assert_eq!(h.open(b"dlink/new", WR | FIO_O_CREAT), -EACCES);
        // Reading through the link is refused too.
        assert!(h.open(b"flink", 1) < 0);
        assert!(h.open(b"dlink/victim", 1) < 0);
        // mkdir through / onto a link.
        assert_eq!(h.mkdir(b"dlink/sub"), -EACCES);
        assert_eq!(h.mkdir(b"dlink"), -EACCES);
        assert_eq!(h.mkdir(b"flink"), -EACCES);
        assert_eq!(h.mkdir(b"dangling"), -EACCES);
        // remove / rmdir of links and of entries behind them.
        for dir in [false, true] {
            assert_eq!(h.remove(b"flink", dir), -EACCES);
            assert_eq!(h.remove(b"dlink", dir), -EACCES);
            assert_eq!(h.remove(b"dlink/victim", dir), -EACCES);
        }
        untouched();
        assert!(saves.join("flink").symlink_metadata().is_ok());
        assert!(saves.join("dlink").symlink_metadata().is_ok());
        // Listing skips the links; getstat refuses them.
        assert_eq!(list(&mut h, b""), ["DATA", "EMPTYD", "top.txt"]);
        assert_eq!(h.getstat(b"flink"), Err(EACCES));
        assert_eq!(h.dopen(b"dlink"), -EACCES);
        // A file swapped for a link after open is caught on every access.
        let fd = h.open(b"swap", RDWR | FIO_O_CREAT);
        assert_eq!(h.write_data(fd, b"ok"), Ok(2));
        std::fs::remove_file(saves.join("swap")).unwrap();
        symlink(outside.join("victim"), saves.join("swap")).unwrap();
        assert_eq!(h.write_data(fd, b"EVIL"), Err(EACCES));
        assert_eq!(h.lseek(fd, 0, 0), 0);
        assert_eq!(h.read(fd, 1), Err(EACCES));
        untouched();
    }

    #[test]
    fn running_clock_known_dates() {
        assert_eq!(clock_at(0), FIXED_CLOCK);
        // stat, sec, min, hour, pad, day, month, year (BCD).
        assert_eq!(clock_at(59), [0, 0x59, 0, 0, 0, 0x01, 0x01, 0x00]);
        assert_eq!(clock_at(3_599), [0, 0x59, 0x59, 0, 0, 0x01, 0x01, 0x00]);
        assert_eq!(clock_at(86_399), [0, 0x59, 0x59, 0x23, 0, 0x01, 0x01, 0x00]);
        assert_eq!(clock_at(86_400), [0, 0, 0, 0, 0, 0x02, 0x01, 0x00]);
        // 2000 is a leap year (divisible by 400): day 59 = Feb 29.
        assert_eq!(clock_at(59 * 86_400), [0, 0, 0, 0, 0, 0x29, 0x02, 0x00]);
        assert_eq!(clock_at(60 * 86_400), [0, 0, 0, 0, 0, 0x01, 0x03, 0x00]);
        // 2001-01-01 = 366 days; 2001 is not leap: day 59 = Mar 1.
        assert_eq!(clock_at(366 * 86_400), [0, 0, 0, 0, 0, 0x01, 0x01, 0x01]);
        assert_eq!(
            clock_at((366 + 59) * 86_400),
            [0, 0, 0, 0, 0, 0x01, 0x03, 0x01]
        );
        // 2000-12-31 23:59:59, then 2010-07-04 (3837 days) 12:34:56.
        assert_eq!(
            clock_at(366 * 86_400 - 1),
            [0, 0x59, 0x59, 0x23, 0, 0x31, 0x12, 0x00]
        );
        let t = 3837 * 86_400 + 12 * 3600 + 34 * 60 + 56;
        assert_eq!(clock_at(t), [0, 0x56, 0x34, 0x12, 0, 0x04, 0x07, 0x10]);
    }

    // ---- D91: cdrom0: on a disc image ---------------------------------------

    /// Known multi-sector content: byte i = (i * 7 + 3) mod 251.
    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| ((i * 7 + 3) % 251) as u8).collect()
    }

    /// Host fixture with an image holding `GAME/BIG.BIN` (5000 bytes),
    /// `GAME/SUB/X.TXT`, `ROOT.TXT`; the asset root has `top.txt` and `DATA/F.BIN`.
    fn with_image(tag: &str) -> HostFiles {
        let d = dir(&format!("cd-{tag}"));
        let img = crate::iso9660::build(&[
            ("GAME/BIG.BIN", &pattern(5000)),
            ("GAME/SUB/X.TXT", b"xx"),
            ("ROOT.TXT", b"root"),
        ]);
        let p = d.join("disc.iso");
        std::fs::write(&p, img).unwrap();
        HostFiles {
            root: Some(d),
            cd: Some(crate::iso9660::CdImage::open(&p).unwrap()),
            ..HostFiles::default()
        }
    }

    #[test]
    fn image_open_read_seek_close() {
        let mut h = with_image("rw");
        let pat = pattern(5000);
        let fd = h.open(b"cdrom0:\\GAME\\BIG.BIN;1", 1);
        assert_eq!(fd, FD_BASE);
        assert_eq!(h.read(fd, 10).unwrap(), &pat[..10]);
        // Mode 0 opens the read-only disc device for reading (D108).
        let fd0 = h.open(b"cdrom0:\\GAME\\BIG.BIN;1", 0);
        assert_eq!(h.read(fd0, 4).unwrap(), &pat[..4]);
        assert_eq!(h.close(fd0), 0);
        // Crosses the sector boundary at 2048.
        assert_eq!(h.lseek(fd, 2040, 0), 2040);
        assert_eq!(h.read(fd, 20).unwrap(), &pat[2040..2060]);
        // Spans three sectors.
        assert_eq!(h.lseek(fd, 2047, 0), 2047);
        assert_eq!(h.read(fd, 2100).unwrap(), &pat[2047..4147]);
        // Past EOF: short read, then empty.
        assert_eq!(h.lseek(fd, -3, 2), 4997);
        assert_eq!(h.read(fd, 100).unwrap(), &pat[4997..]);
        assert_eq!(h.read(fd, 100).unwrap(), b"");
        assert_eq!(h.lseek(fd, 9999, 0), 9999);
        assert_eq!(h.read(fd, 100).unwrap(), b"");
        assert_eq!(h.lseek(fd, 0, 0), 0);
        assert_eq!(h.read(fd, 5000).unwrap(), pat);
        assert_eq!(h.write(fd, 4), -EBADF);
        assert_eq!(h.close(fd), 0);
        assert_eq!(h.close(fd), -EBADF);
        assert_eq!(h.read(fd, 1), Err(EBADF));
        assert_eq!(h.opens.len(), 2);
    }

    #[test]
    fn image_name_rules_are_exact() {
        let mut h = with_image("names");
        for ok in [
            &b"cdrom0:\\GAME\\BIG.BIN;1"[..],
            b"cdrom0:\\GAME\\BIG.BIN",
            b"cdrom0:GAME/BIG.BIN",
            b"cdfs:/GAME/BIG.BIN;1",
        ] {
            let fd = h.open(ok, 1);
            assert!(fd >= FD_BASE, "{}", String::from_utf8_lossy(ok));
            assert_eq!(h.close(fd), 0);
        }
        for bad in [
            &b"cdrom0:\\GAME\\big.bin"[..],
            b"cdrom0:\\game\\BIG.BIN",
            b"cdrom0:\\GAME\\BIG.BIN;2",
            b"cdrom0:\\GAME\\MISSING.BIN",
            b"cdrom0:\\ROOT.TXT\\X", // file used as a directory
            b"cdrom0:\\GAME",        // a directory is not openable
        ] {
            assert_eq!(h.open(bad, 1), -ENOENT, "{}", String::from_utf8_lossy(bad));
        }
        // The host asset root is not visible through cdrom0: any more.
        assert_eq!(h.open(b"cdrom0:top.txt", 1), -ENOENT);
        assert_eq!(h.open(b"cdrom0:\\GAME\\..\\ROOT.TXT", 1), -EACCES);
    }

    #[test]
    fn image_is_read_only() {
        let mut h = with_image("ro");
        for mode in [2, 3, 0x0201, 0x0401, 0x0102, 0x0001 | 0x0200] {
            assert_eq!(h.open(b"cdrom0:\\ROOT.TXT", mode), -EROFS, "{mode:#x}");
            assert_eq!(h.open(b"cdrom0:\\NEW.TXT", mode), -EROFS, "{mode:#x}");
        }
        assert_eq!(h.mkdir(b"cdrom0:\\NEWDIR"), -EROFS);
        assert_eq!(h.remove(b"cdrom0:\\ROOT.TXT", false), -EROFS);
    }

    #[test]
    fn image_getstat_and_listing() {
        let mut h = with_image("stat");
        let f = h.getstat(b"cdrom0:\\GAME\\BIG.BIN;1").unwrap();
        assert_eq!(f[0..4], (FIO_SO_IFREG | FIO_SO_RWX).to_le_bytes());
        assert_eq!(f[8..12], 5000u32.to_le_bytes());
        assert_eq!(f[12..20], STAT_TIME);
        assert_eq!(h.getstat(b"cdrom0:\\GAME\\BIG.BIN").unwrap(), f);
        for d in [&b"cdrom0:\\GAME"[..], b"cdrom0:", b"cdrom0:\\", b"cdfs:/"] {
            let st = h.getstat(d).unwrap();
            assert_eq!(st[0..4], (FIO_SO_IFDIR | FIO_SO_RWX).to_le_bytes());
            assert_eq!(st[8..12], 0u32.to_le_bytes());
        }
        assert_eq!(h.getstat(b"cdrom0:\\game"), Err(ENOENT));
        assert_eq!(h.getstat(b"cdrom0:\\NOPE"), Err(ENOENT));
        // Listing: no ".", "..", no ";1", sorted.
        assert_eq!(list(&mut h, b"cdrom0:\\"), ["GAME", "ROOT.TXT"]);
        assert_eq!(list(&mut h, b"cdrom0:\\GAME"), ["BIG.BIN", "SUB"]);
        assert_eq!(list(&mut h, b"cdrom0:\\GAME\\SUB"), ["X.TXT"]);
        assert_eq!(h.dopen(b"cdrom0:\\ROOT.TXT"), -ENOTDIR);
        assert_eq!(h.dopen(b"cdrom0:\\NOPE"), -ENOENT);
    }

    #[test]
    fn host_paths_still_use_the_asset_root_with_an_image() {
        let mut h = with_image("host");
        let fd = h.open(b"host:DATA/F.BIN", 1);
        assert!(fd >= FD_BASE);
        assert_eq!(h.read(fd, 100).unwrap(), b"0123456789");
        assert_eq!(h.read(fd, 100).unwrap(), b"");
        assert!(h.getstat(b"host:top.txt").is_ok());
        assert_eq!(list(&mut h, b"host:"), ["DATA", "disc.iso", "top.txt"]);
    }

    #[test]
    fn without_an_image_cdrom_reads_the_asset_root() {
        let mut h = HostFiles {
            root: Some(dir("nocd")),
            ..HostFiles::default()
        };
        let fd = h.open(b"cdrom0:\\DATA\\F.BIN;1", 1);
        assert!(fd >= FD_BASE);
        assert_eq!(h.read(fd, 4).unwrap(), b"0123");
        assert!(h.getstat(b"cdrom0:top.txt").is_ok());
        // Writing stays refused (EROFS) as before.
        assert_eq!(h.open(b"cdrom0:\\DATA\\F.BIN", 2), -EROFS);
    }
}
