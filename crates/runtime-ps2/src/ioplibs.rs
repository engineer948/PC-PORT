// SPDX-License-Identifier: GPL-3.0-or-later
//! IOP kernel libraries in Rust, called from IRX import stubs (DECISIONS
//! D104): loadcore, sysmem, intrman, thbase, thsemap, thevent, sifman,
//! sifcmd, stdio, sysclib, ioman/iomanX, cdvdman, modload (sio2man and
//! secrman: [`crate::sio2`]).
//!
//! Function numbers (the `N` of an import stub) and structure layouts are
//! facts from ps2sdk's public headers (`DECLARE_IMPORT(N, name)` in
//! `thbase.h`, `sysclib.h`, …; `kerr.h` error codes; AFL-2.0, numbers only,
//! no code copied; CREDITS.md). Everything here is our own implementation.
//! Unknown functions are counted ([`crate::iop::UnimplementedImport`]) and
//! return 0. All guest pointers and sizes are untrusted: memory accesses
//! wrap inside IOP RAM and every length is capped.

use crate::iop::{EeRead, HleIop, IOP_RAM_SIZE, MAX_EE_READS};
use crate::iopcpu::*;
use crate::irx::lib_key;

const LOADCORE: [u8; 8] = lib_key(b"loadcore");
const SYSMEM: [u8; 8] = lib_key(b"sysmem");
const INTRMAN: [u8; 8] = lib_key(b"intrman");
const THBASE: [u8; 8] = lib_key(b"thbase");
const THSEMAP: [u8; 8] = lib_key(b"thsemap");
const THEVENT: [u8; 8] = lib_key(b"thevent");
const SIFMAN: [u8; 8] = lib_key(b"sifman");
const SIFCMD: [u8; 8] = lib_key(b"sifcmd");
const STDIO: [u8; 8] = lib_key(b"stdio");
const SYSCLIB: [u8; 8] = lib_key(b"sysclib");
const IOMAN: [u8; 8] = lib_key(b"ioman");
const IOMANX: [u8; 8] = lib_key(b"iomanx");
const CDVDMAN: [u8; 8] = lib_key(b"cdvdman");
const MODLOAD: [u8; 8] = lib_key(b"modload");
const VBLANK: [u8; 8] = lib_key(b"vblank");
const TIMRMAN: [u8; 8] = lib_key(b"timrman");
const LIBSD: [u8; 8] = lib_key(b"libsd");
const SIO2MAN: [u8; 8] = lib_key(b"sio2man");
const SECRMAN: [u8; 8] = lib_key(b"secrman");
/// The version our HLE cdvdman reports (`sceCdSC(-9)`, D119): 2.38, the
/// version of ps2sdk's open cdvdman.
pub(crate) const CDVDMAN_VERSION: u16 = 0x0226;

/// Longest formatted output / format string / C string handled.
const MAX_FORMAT_OUT: usize = 4096;
const MAX_FORMAT_IN: usize = 1024;
const MAX_STR: usize = 0x1_0000;
const MAX_PATH: usize = 256;
/// `WaitEventFlag` modes.
const WEF_OR: u32 = 1;
const WEF_CLEAR: u32 = 0x10;
/// Semaphore attribute: waiters by priority instead of FIFO.
const SA_THPRI: u32 = 1;
/// Event flag attribute: several waiters allowed.
const EA_MULTI: u32 = 2;
const MIN_PRIORITY: u32 = 1;
const MAX_PRIORITY: u32 = 126;

/// Outcome of a library call.
pub(crate) enum Ret {
    /// Return this value in `v0`.
    V(u32),
    /// Block the current thread.
    Block(Wait),
    /// The call set the registers itself (frame push, longjmp, exit).
    Done,
}

fn v(x: i32) -> Option<Ret> {
    Some(Ret::V(x as u32))
}

/// sysclib `look_ctype_table` classes (ps2sdk's table, facts only):
/// 0x01 upper, 0x02 lower, 0x04 digit, 0x08 space, 0x10 punctuation,
/// 0x20 control, 0x40 hex letter. The space character is 0x18.
pub fn ctype(c: u8) -> u32 {
    match c {
        9..=13 => 0x08,
        b' ' => 0x18,
        0..=31 | 127 => 0x20,
        b'0'..=b'9' => 0x04,
        b'A'..=b'F' => 0x41,
        b'G'..=b'Z' => 0x01,
        b'a'..=b'f' => 0x42,
        b'g'..=b'z' => 0x02,
        33..=126 => 0x10,
        _ => 0,
    }
}

/// C `printf` formatting over 32-bit arguments (`next` yields them in
/// order): flags `-+ 0#`, width/precision (also `*`), `h`/`l`/`ll`/`z`,
/// conversions `d i u x X o c s p %` (`ll` takes two words; floats take
/// two words and print `?`).
pub fn format(cpu: &IopCpu, fmt: &[u8], mut next: impl FnMut() -> u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() && out.len() < MAX_FORMAT_OUT {
        let c = fmt[i];
        i += 1;
        if c != b'%' {
            out.push(c);
            continue;
        }
        let (mut left, mut plus, mut space, mut zero, mut alt) =
            (false, false, false, false, false);
        while let Some(&f) = fmt.get(i) {
            match f {
                b'-' => left = true,
                b'+' => plus = true,
                b' ' => space = true,
                b'0' => zero = true,
                b'#' => alt = true,
                _ => break,
            }
            i += 1;
        }
        let num = |i: &mut usize, next: &mut dyn FnMut() -> u32| -> Option<usize> {
            if fmt.get(*i) == Some(&b'*') {
                *i += 1;
                return Some((next() as i32).unsigned_abs().min(256) as usize);
            }
            let start = *i;
            let mut n = 0usize;
            while let Some(d) = fmt.get(*i).filter(|d| d.is_ascii_digit()) {
                n = (n * 10 + (d - b'0') as usize).min(256);
                *i += 1;
            }
            (*i > start).then_some(n)
        };
        let width = num(&mut i, &mut next).unwrap_or(0);
        let prec = if fmt.get(i) == Some(&b'.') {
            i += 1;
            Some(num(&mut i, &mut next).unwrap_or(0))
        } else {
            None
        };
        let mut long_long = false;
        while let Some(&m) = fmt.get(i) {
            match m {
                b'l' => {
                    if fmt.get(i + 1) == Some(&b'l') {
                        long_long = true;
                        i += 1;
                    }
                }
                b'h' | b'z' | b'j' | b't' | b'L' | b'q' => {}
                _ => break,
            }
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        let arg64 = |next: &mut dyn FnMut() -> u32| -> u64 {
            let lo = next() as u64;
            if long_long {
                lo | (next() as u64) << 32
            } else {
                lo
            }
        };
        let (body, sign): (Vec<u8>, &[u8]) = match conv {
            b'%' => (b"%".to_vec(), b""),
            b'c' => (vec![next() as u8], b""),
            b's' => {
                let p = next();
                let max = prec.unwrap_or(MAX_FORMAT_OUT);
                let s = if p == 0 {
                    b"(null)".to_vec()
                } else {
                    cpu.cstr(p, max.min(MAX_FORMAT_OUT))
                };
                (s, b"")
            }
            b'd' | b'i' => {
                let raw = arg64(&mut next);
                let n = if long_long {
                    raw as i64
                } else {
                    raw as u32 as i32 as i64
                };
                let sign: &[u8] = if n < 0 {
                    b"-"
                } else if plus {
                    b"+"
                } else if space {
                    b" "
                } else {
                    b""
                };
                (digits(n.unsigned_abs(), 10, false, prec), sign)
            }
            b'u' => (digits(arg64(&mut next), 10, false, prec), b""),
            b'x' | b'X' | b'p' => {
                let n = arg64(&mut next);
                let mut d = digits(n, 16, conv == b'X', prec);
                if (alt && n != 0) || conv == b'p' {
                    d.splice(0..0, *b"0x");
                }
                (d, b"")
            }
            b'o' => (digits(arg64(&mut next), 8, false, prec), b""),
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                next();
                next();
                (b"?".to_vec(), b"")
            }
            other => (vec![b'%', other], b""),
        };
        let len = body.len() + sign.len();
        let pad = width.saturating_sub(len);
        let numeric = matches!(conv, b'd' | b'i' | b'u' | b'x' | b'X' | b'o');
        if left {
            out.extend_from_slice(sign);
            out.extend_from_slice(&body);
            out.extend(std::iter::repeat_n(b' ', pad));
        } else if zero && numeric && prec.is_none() {
            out.extend_from_slice(sign);
            out.extend(std::iter::repeat_n(b'0', pad));
            out.extend_from_slice(&body);
        } else {
            out.extend(std::iter::repeat_n(b' ', pad));
            out.extend_from_slice(sign);
            out.extend_from_slice(&body);
        }
    }
    out.truncate(MAX_FORMAT_OUT);
    out
}

fn digits(mut n: u64, base: u64, upper: bool, prec: Option<usize>) -> Vec<u8> {
    let set: &[u8] = if upper {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut d = Vec::new();
    while n > 0 {
        d.push(set[(n % base) as usize]);
        n /= base;
    }
    let min = prec.unwrap_or(1).min(256);
    while d.len() < min {
        d.push(b'0');
    }
    d.reverse();
    d
}

/// C `strtol`/`strtoul` on bytes: (value, bytes consumed; 0 = no number).
fn strtol(s: &[u8], base: u32, signed: bool) -> (u32, usize) {
    let mut i = 0;
    while s.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
        i += 1;
    }
    let mut neg = false;
    if let Some(&c) = s.get(i).filter(|&&c| c == b'+' || c == b'-') {
        neg = c == b'-';
        i += 1;
    }
    let mut base = base;
    let hex_prefix = s.get(i) == Some(&b'0') && matches!(s.get(i + 1), Some(b'x' | b'X'));
    if (base == 0 || base == 16)
        && hex_prefix
        && s.get(i + 2).is_some_and(|c| c.is_ascii_hexdigit())
    {
        base = 16;
        i += 2;
    } else if base == 0 {
        base = if s.get(i) == Some(&b'0') { 8 } else { 10 };
    }
    if !(2..=36).contains(&base) {
        return (0, 0);
    }
    let start = i;
    let mut acc: u64 = 0;
    while let Some(d) = s.get(i).and_then(|&c| (c as char).to_digit(base)) {
        acc = (acc * base as u64 + d as u64).min(u64::from(u32::MAX) + 1);
        i += 1;
    }
    if i == start {
        return (0, 0);
    }
    let v = if signed {
        let lim = if neg { 0x8000_0000u64 } else { 0x7FFF_FFFF };
        let a = acc.min(lim) as i64;
        (if neg { -a } else { a }) as i32 as u32
    } else {
        let a = acc.min(u32::MAX as u64) as u32;
        if neg {
            a.wrapping_neg()
        } else {
            a
        }
    };
    (v, i)
}

impl HleIop {
    /// Records a call to an import no HLE implements (first one: stderr).
    fn count_import(&mut self, lib: [u8; 8], fno: u16, pc: u32) {
        if let Some(u) = self
            .unimplemented_imports
            .iter_mut()
            .find(|u| u.lib == lib && u.fno == fno)
        {
            u.count += 1;
        } else if self.unimplemented_imports.len() < crate::iop::MAX_UNIMPLEMENTED_IMPORTS {
            eprintln!(
                "[pc-port] unimplemented IOP import {}#{fno} at pc {pc:#010x}",
                crate::irx::lib_name(&lib)
            );
            self.unimplemented_imports
                .push(crate::iop::UnimplementedImport {
                    lib,
                    fno,
                    count: 1,
                    first_pc: pc,
                });
        }
    }

    /// Runs library function (`lib`, `fno`) for the current thread, whose
    /// pc is on the stub at `pc`.
    pub(crate) fn import(&mut self, cpu: &mut IopCpu, lib: [u8; 8], fno: u16, pc: u32) {
        let f = fno as u32;
        if crate::iop::trace_enabled() {
            // Debug aid (D118): the first library calls with thread and ISR
            // flag; `PCPORT_TRACE_IOP_CALLS=N` changes how many (default 3000).
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            static MAX: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
            let max = *MAX.get_or_init(|| {
                std::env::var("PCPORT_TRACE_IOP_CALLS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(3000)
            });
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < max {
                eprintln!(
                    "[iop] import {}#{f} thread {} isr {} a0 {:08x} a1 {:08x}",
                    crate::irx::lib_name(&lib),
                    cpu.cur_id(),
                    cpu.in_isr(),
                    cpu.arg(0),
                    cpu.arg(1)
                );
            }
        }
        let r = match lib {
            SYSCLIB => self.sysclib(cpu, f),
            STDIO => self.stdio(cpu, f),
            SYSMEM => self.sysmem(cpu, f),
            LOADCORE => self.loadcore(cpu, f),
            INTRMAN => intrman(cpu, f),
            THBASE => self.thbase(cpu, f),
            THSEMAP => thsemap(cpu, f),
            THEVENT => thevent(cpu, f),
            SIFMAN => self.sifman(cpu, f),
            SIFCMD => self.sifcmd(cpu, f),
            IOMAN | IOMANX => self.ioman(cpu, f, lib == IOMAN),
            CDVDMAN => self.cdvdman(cpu, f),
            MODLOAD => self.modload(cpu, f),
            VBLANK => vblank(cpu, f),
            TIMRMAN => timrman(cpu, f),
            LIBSD => libsd(cpu, f),
            SIO2MAN => self.sio2man(cpu, f),
            SECRMAN => self.secrman(cpu, f),
            _ => None,
        };
        match r {
            Some(Ret::V(x)) => cpu.ret(x),
            // Interrupt-context code must not wait.
            Some(Ret::Block(_)) if cpu.in_isr() => cpu.ret(KE_ILLEGAL_CONTEXT as u32),
            Some(Ret::Block(w)) => cpu.block(w),
            Some(Ret::Done) => {}
            None => {
                self.count_import(lib, fno, pc);
                cpu.ret(0);
            }
        }
    }

    fn print(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() && self.tty.len() < crate::iop::MAX_TTY_WRITES {
            self.tty.push((bytes, 0, 0));
        }
    }

    fn sysclib(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        let n = |i: u32| (av[i as usize] as usize).min(IOP_RAM_SIZE) as u32;
        let r = match f {
            // setjmp(buf): ra, sp, fp, s0..s7, gp.
            4 => {
                let buf = a(0);
                let regs = [31, 29, 30, 16, 17, 18, 19, 20, 21, 22, 23, 28];
                for (i, r) in regs.into_iter().enumerate() {
                    let val = cpu.reg(r);
                    cpu.w32(buf + 4 * i as u32, val);
                }
                0
            }
            // longjmp(buf, val): returns `val` (1 if 0) from setjmp.
            5 => {
                let (buf, val) = (a(0), a(1));
                let regs = [31, 29, 30, 16, 17, 18, 19, 20, 21, 22, 23, 28];
                for (i, r) in regs.into_iter().enumerate() {
                    let w = cpu.r32(buf + 4 * i as u32);
                    cpu.set(r, w);
                }
                cpu.ret(val.max(1));
                return Some(Ret::Done);
            }
            6 => (a(0) as u8).to_ascii_uppercase() as u32,
            7 => (a(0) as u8).to_ascii_lowercase() as u32,
            8 => ctype(a(0) as u8),
            // memchr(p, c, n)
            10 => {
                let (p, c) = (a(0), a(1) as u8);
                (0..n(2))
                    .find(|&i| cpu.r8(p.wrapping_add(i)) == c)
                    .map_or(0, |i| p.wrapping_add(i))
            }
            // memcmp / bcmp
            11 | 15 => {
                let (x, y) = (a(0), a(1));
                (0..n(2))
                    .map(|i| cpu.r8(x.wrapping_add(i)) as i32 - cpu.r8(y.wrapping_add(i)) as i32)
                    .find(|&d| d != 0)
                    .unwrap_or(0) as u32
            }
            // memcpy / memmove (dst, src, n) → dst
            12 | 13 => {
                let data = cpu.read_bytes(a(1), n(2));
                cpu.write_bytes(a(0), &data);
                a(0)
            }
            // memset(dst, c, n) → dst
            14 => {
                let fill = vec![a(1) as u8; n(2) as usize];
                cpu.write_bytes(a(0), &fill);
                a(0)
            }
            // bcopy(src, dst, n)
            16 => {
                let data = cpu.read_bytes(a(0), n(2));
                cpu.write_bytes(a(1), &data);
                0
            }
            // bzero(p, n)
            17 => {
                let fill = vec![0; n(1) as usize];
                cpu.write_bytes(a(0), &fill);
                0
            }
            // sprintf(buf, fmt, ...) / vsprintf(buf, fmt, ap)
            19 | 42 => {
                let fmt = cpu.cstr(a(1), MAX_FORMAT_IN);
                let mut k = 0;
                let ap = a(2);
                let s = format(cpu, &fmt, || {
                    k += 1;
                    if f == 19 {
                        cpu.arg(1 + k)
                    } else {
                        cpu.r32(ap.wrapping_add(4 * (k - 1)))
                    }
                });
                cpu.write_bytes(a(0), &s);
                cpu.w8(a(0).wrapping_add(s.len() as u32), 0);
                s.len() as u32
            }
            // strcat(d, s) → d
            20 => {
                let d = a(0);
                let end = d.wrapping_add(cpu.cstr(d, MAX_STR).len() as u32);
                let s = cpu.cstr(a(1), MAX_STR);
                cpu.write_bytes(end, &s);
                cpu.w8(end.wrapping_add(s.len() as u32), 0);
                d
            }
            // strchr / index (s, c): the terminator is found for c == 0.
            21 | 25 => {
                let (s, c) = (a(0), a(1) as u8);
                let len = cpu.cstr(s, MAX_STR).len() as u32;
                (0..=len)
                    .find(|&i| cpu.r8(s.wrapping_add(i)) == c)
                    .map_or(0, |i| s.wrapping_add(i))
            }
            // strcmp / strncmp
            22 | 29 => {
                let max = if f == 22 { MAX_STR as u32 } else { n(2) };
                let (x, y) = (a(0), a(1));
                let mut r = 0i32;
                for i in 0..max {
                    let (p, q) = (cpu.r8(x.wrapping_add(i)), cpu.r8(y.wrapping_add(i)));
                    if p != q || p == 0 {
                        r = p as i32 - q as i32;
                        break;
                    }
                }
                r as u32
            }
            // strcpy(d, s) → d
            23 => {
                let s = cpu.cstr(a(1), MAX_STR);
                cpu.write_bytes(a(0), &s);
                cpu.w8(a(0).wrapping_add(s.len() as u32), 0);
                a(0)
            }
            // strcspn / strspn / strpbrk (s, set)
            24 | 31 | 33 => {
                let s = cpu.cstr(a(0), MAX_STR);
                let set = cpu.cstr(a(1), MAX_STR);
                let stop = |c: &u8| {
                    if f == 33 {
                        !set.contains(c)
                    } else {
                        set.contains(c)
                    }
                };
                let i = s.iter().position(stop);
                match f {
                    31 => i.map_or(0, |i| a(0).wrapping_add(i as u32)),
                    _ => i.unwrap_or(s.len()) as u32,
                }
            }
            // strrchr / rindex
            26 | 32 => {
                let (s, c) = (a(0), a(1) as u8);
                let len = cpu.cstr(s, MAX_STR).len() as u32;
                (0..=len)
                    .rev()
                    .find(|&i| cpu.r8(s.wrapping_add(i)) == c)
                    .map_or(0, |i| s.wrapping_add(i))
            }
            27 => cpu.cstr(a(0), MAX_STR).len() as u32,
            // strncat(d, s, n) → d
            28 => {
                let d = a(0);
                let end = d.wrapping_add(cpu.cstr(d, MAX_STR).len() as u32);
                let s = cpu.cstr(a(1), n(2) as usize);
                cpu.write_bytes(end, &s);
                cpu.w8(end.wrapping_add(s.len() as u32), 0);
                d
            }
            // strncpy(d, s, n): pads with NULs → d
            30 => {
                let mut s = cpu.cstr(a(1), n(2) as usize);
                s.resize(n(2) as usize, 0);
                cpu.write_bytes(a(0), &s);
                a(0)
            }
            // strtok(s, delim): the position is kept in `cpu.strtok_next`.
            35 => {
                if a(0) != 0 {
                    cpu.strtok_next = a(0);
                }
                let delim = cpu.cstr(a(1), MAX_STR);
                let mut p = cpu.strtok_next;
                let mut steps = 0;
                while p != 0 && cpu.r8(p) != 0 && delim.contains(&cpu.r8(p)) && steps < MAX_STR {
                    p = p.wrapping_add(1);
                    steps += 1;
                }
                if p == 0 || cpu.r8(p) == 0 {
                    cpu.strtok_next = p;
                    0
                } else {
                    let start = p;
                    while cpu.r8(p) != 0 && !delim.contains(&cpu.r8(p)) && steps < MAX_STR {
                        p = p.wrapping_add(1);
                        steps += 1;
                    }
                    if cpu.r8(p) != 0 {
                        cpu.w8(p, 0);
                        p = p.wrapping_add(1);
                    }
                    cpu.strtok_next = p;
                    start
                }
            }
            // strstr(h, n)
            34 => {
                let h = cpu.cstr(a(0), MAX_STR);
                let nd = cpu.cstr(a(1), MAX_STR);
                if nd.is_empty() {
                    a(0)
                } else {
                    h.windows(nd.len())
                        .position(|w| w == nd)
                        .map_or(0, |i| a(0).wrapping_add(i as u32))
                }
            }
            // strtol / strtoul (s, endp, base)
            36 | 38 => {
                let s = cpu.cstr(a(0), MAX_STR);
                let (val, used) = strtol(&s, a(2), f == 36);
                if a(1) != 0 {
                    cpu.w32(a(1), a(0).wrapping_add(used as u32));
                }
                val
            }
            _ => return None,
        };
        Some(Ret::V(r))
    }

    fn stdio(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        match f {
            // printf(fmt, ...)
            4 => {
                let fmt = cpu.cstr(cpu.arg(0), MAX_FORMAT_IN);
                let mut k = 0;
                let s = format(cpu, &fmt, || {
                    k += 1;
                    cpu.arg(k)
                });
                let n = s.len() as u32;
                self.print(s);
                Some(Ret::V(n))
            }
            // putchar(c)
            6 => {
                let c = cpu.arg(0);
                self.print(vec![c as u8]);
                Some(Ret::V(c & 0xFF))
            }
            // puts(s)
            7 => {
                let mut s = cpu.cstr(cpu.arg(0), MAX_FORMAT_OUT);
                s.push(b'\n');
                self.print(s);
                Some(Ret::V(0))
            }
            _ => None,
        }
    }

    fn sysmem(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        match f {
            // AllocSysMemory(mode, size, addr): 0 low, 1 high, 2 at addr.
            4 => {
                let (mode, size, at) = (cpu.arg(0), cpu.arg(1), cpu.arg(2));
                let p = match mode {
                    1 => self.heap_alloc_high(size),
                    2 => self.heap_alloc_at(at, size),
                    _ => self.heap_alloc(size),
                };
                Some(Ret::V(p))
            }
            5 => v(if self.heap_free(cpu.arg(0)) {
                KE_OK
            } else {
                KE_ERROR
            }),
            6 => Some(Ret::V(IOP_RAM_SIZE as u32)),
            7 => Some(Ret::V(self.heap_free_space().0)),
            8 => Some(Ret::V(self.heap_free_space().1)),
            // Kprintf(fmt, ...)
            14 => self.stdio(cpu, 4),
            _ => None,
        }
    }

    fn loadcore(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        match f {
            4 => {
                cpu.refresh_code();
                v(KE_OK)
            }
            5 => v(KE_OK),
            // RegisterLibraryEntries / RegisterNonAutoLinkEntries(table)
            6 | 10 => v(cpu.register_library(cpu.arg(0))),
            7 => v(cpu.release_library(cpu.arg(0))),
            // QueryLibraryEntryTable(lib): lib->name at +12 → exports.
            11 => {
                let p = cpu.arg(0);
                let mut name = [0u8; 8];
                for (i, b) in name.iter_mut().enumerate() {
                    *b = cpu.r8(p.wrapping_add(12 + i as u32));
                }
                let t = cpu
                    .libs
                    .iter()
                    .find(|l| l.name == name)
                    .map_or(0, |l| l.table + 20);
                Some(Ret::V(t))
            }
            12 => v(0), // QueryBootMode: no boot mode entries
            _ => None,
        }
    }

    fn thbase(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        match f {
            // CreateThread(iop_thread_t *): attr, option, entry, stacksize, priority.
            4 => {
                let p = a(0);
                let (attr, option, entry) = (cpu.r32(p), cpu.r32(p + 4), cpu.r32(p + 8));
                let (size, prio) = (cpu.r32(p + 12), cpu.r32(p + 16));
                if entry == 0 || !entry.is_multiple_of(4) {
                    return v(KE_ILLEGAL_ENTRY);
                }
                if !(MIN_PRIORITY..=MAX_PRIORITY).contains(&prio) {
                    return v(KE_ILLEGAL_PRIORITY);
                }
                if !(0x100..=0x10_0000).contains(&size) {
                    return v(KE_ILLEGAL_STACK_SIZE);
                }
                let size = size.next_multiple_of(16);
                let stack = self.heap_alloc(size);
                if stack == 0 {
                    return v(KE_NO_MEMORY);
                }
                let gp = cpu.reg(GP);
                match cpu.create_thread(entry, prio, stack, size, gp, ThKind::Normal) {
                    Some(id) => {
                        let slot = cpu.slot_of(id).expect("just created");
                        let t = cpu.thread_mut(slot);
                        t.attr = attr;
                        t.option = option;
                        Some(Ret::V(id))
                    }
                    None => {
                        self.heap_free(stack);
                        v(KE_NO_MEMORY)
                    }
                }
            }
            // DeleteThread(id): only a dormant thread.
            5 => {
                let Some(s) = cpu.slot_of(a(0)).filter(|_| a(0) != 0) else {
                    return v(if a(0) == 0 {
                        KE_ILLEGAL_THID
                    } else {
                        KE_UNKNOWN_THID
                    });
                };
                if cpu.thread(s).state != ThState::Dormant {
                    return v(KE_NOT_DORMANT);
                }
                let stack = cpu.delete_thread(s);
                self.heap_free(stack);
                v(KE_OK)
            }
            // StartThread(id, arg) / StartThreadArgs(id, args, argp)
            6 | 7 => {
                let Some(s) = cpu.slot_of(a(0)).filter(|_| a(0) != 0) else {
                    return v(KE_UNKNOWN_THID);
                };
                if cpu.thread(s).state != ThState::Dormant {
                    return v(KE_NOT_DORMANT);
                }
                let (x, y) = if f == 6 { (a(1), 0) } else { (a(1), a(2)) };
                cpu.start_thread(s, x, y, THREAD_EXIT);
                v(KE_OK)
            }
            // ExitThread / ExitDeleteThread
            8 | 9 => {
                let Some(s) = cpu.cur else {
                    return v(KE_ILLEGAL_CONTEXT);
                };
                if cpu.in_isr() {
                    return v(KE_ILLEGAL_CONTEXT);
                }
                cpu.switch_to(None);
                if f == 9 {
                    let stack = cpu.delete_thread(s);
                    self.heap_free(stack);
                } else {
                    cpu.thread_mut(s).state = ThState::Dormant;
                }
                Some(Ret::Done)
            }
            // TerminateThread / iTerminateThread(id): another thread → dormant.
            10 | 11 => {
                let Some(s) = cpu.slot_of(a(0)).filter(|_| a(0) != 0) else {
                    return v(KE_UNKNOWN_THID);
                };
                if Some(s) == cpu.cur {
                    return v(KE_ILLEGAL_THID);
                }
                if cpu.thread(s).state == ThState::Dormant {
                    return v(KE_DORMANT);
                }
                let id = cpu.thread(s).id;
                unwait(cpu, id);
                cpu.thread_mut(s).state = ThState::Dormant;
                v(KE_OK)
            }
            12 | 13 => v(KE_OK), // Disable/EnableDispatchThread
            // ChangeThreadPriority / iChange…(id, prio)
            14 | 15 => {
                let Some(s) = cpu.slot_of(a(0)) else {
                    return v(KE_UNKNOWN_THID);
                };
                let prio = if a(1) == 0 {
                    cpu.thread(s).init_prio
                } else {
                    a(1)
                };
                if !(MIN_PRIORITY..=MAX_PRIORITY).contains(&prio) {
                    return v(KE_ILLEGAL_PRIORITY);
                }
                // A lowered running thread is preempted after the call.
                cpu.thread_mut(s).prio = prio;
                v(KE_OK)
            }
            // RotateThreadReadyQueue(prio): the caller goes behind its equals.
            16 | 17 => {
                if let Some(s) = cpu.cur {
                    cpu.ret(KE_OK as u32);
                    cpu.make_ready(s);
                    cpu.switch_to(None);
                }
                Some(Ret::Done)
            }
            // ReleaseWaitThread(id)
            18 | 19 => {
                let Some(s) = cpu.slot_of(a(0)).filter(|_| a(0) != 0) else {
                    return v(KE_UNKNOWN_THID);
                };
                if !matches!(cpu.thread(s).state, ThState::Wait(_)) {
                    return v(KE_NOT_WAIT);
                }
                let id = cpu.thread(s).id;
                unwait(cpu, id);
                cpu.finish_wait(s, KE_RELEASE_WAIT as u32);
                v(KE_OK)
            }
            20 => Some(Ret::V(cpu.cur_id())),
            // ReferThreadStatus(id, info) / iRefer…
            22 | 23 => {
                let Some(s) = cpu.slot_of(a(0)) else {
                    return v(KE_UNKNOWN_THID);
                };
                let t = cpu.thread(s);
                let (status, wtype, wid) = match t.state {
                    _ if Some(s) == cpu.cur => (1, 0, 0),
                    ThState::Ready => (2, 0, 0),
                    ThState::Dormant => (0x10, 0, 0),
                    ThState::Wait(w) => match w {
                        Wait::Sleep | Wait::RpcLoop(_) | Wait::Vblank | Wait::EeRead => (4, 1, 0),
                        Wait::Delay(_) => (4, 2, 0),
                        Wait::Sema(id) => (4, 3, id),
                        Wait::Event { id, .. } => (4, 4, id),
                    },
                };
                let words = [
                    t.attr,
                    t.option,
                    status,
                    t.entry,
                    t.stack,
                    t.stack_size,
                    t.gp,
                    t.init_prio,
                    t.prio,
                    wtype,
                    wid,
                    t.wakeups,
                    0,
                ];
                let p = a(1);
                for (i, w) in words.into_iter().enumerate() {
                    cpu.w32(p + 4 * i as u32, w);
                }
                v(KE_OK)
            }
            // SleepThread: a pending wakeup is used up first.
            24 => {
                let Some(s) = cpu.cur else {
                    return v(KE_ILLEGAL_CONTEXT);
                };
                if cpu.thread(s).wakeups > 0 {
                    cpu.thread_mut(s).wakeups -= 1;
                    return v(KE_OK);
                }
                Some(Ret::Block(Wait::Sleep))
            }
            // WakeupThread / iWakeupThread(id)
            25 | 26 => {
                let Some(s) = cpu.slot_of(a(0)).filter(|_| a(0) != 0) else {
                    return v(KE_UNKNOWN_THID);
                };
                if Some(s) == cpu.cur {
                    return v(KE_ILLEGAL_THID);
                }
                match cpu.thread(s).state {
                    ThState::Wait(Wait::Sleep) => cpu.finish_wait(s, 0),
                    ThState::Dormant => return v(KE_DORMANT),
                    _ => cpu.thread_mut(s).wakeups += 1,
                }
                v(KE_OK)
            }
            // CancelWakeupThread(id): returns the pending count.
            27 | 28 => {
                let Some(s) = cpu.slot_of(a(0)) else {
                    return v(KE_UNKNOWN_THID);
                };
                let n = std::mem::take(&mut cpu.thread_mut(s).wakeups);
                Some(Ret::V(n))
            }
            // DelayThread(usec)
            33 => {
                let clocks = (a(0) as u64 * IOP_CLOCKS_PER_MS / 1000).max(1);
                Some(Ret::Block(Wait::Delay(cpu.time + clocks)))
            }
            // GetSystemTime(iop_sys_clock_t *)
            34 => {
                let (p, t) = (a(0), cpu.time);
                cpu.w32(p, t as u32);
                cpu.w32(p + 4, (t >> 32) as u32);
                v(KE_OK)
            }
            // GetSystemTimeLow(): the low word of the system clock (D109).
            43 => Some(Ret::V(cpu.time as u32)),
            // USec2SysClock(usec, clock *)
            39 => {
                let c = a(0) as u64 * IOP_CLOCKS_PER_MS / 1000;
                cpu.w32(a(1), c as u32);
                cpu.w32(a(1) + 4, (c >> 32) as u32);
                v(KE_OK)
            }
            // SysClock2USec(clock *, sec *, usec *)
            40 => {
                let p = a(0);
                let c = cpu.r32(p) as u64 | (cpu.r32(p + 4) as u64) << 32;
                let us = c * 1000 / IOP_CLOCKS_PER_MS;
                cpu.w32(a(1), (us / 1_000_000) as u32);
                cpu.w32(a(2), (us % 1_000_000) as u32);
                v(KE_OK)
            }
            _ => None,
        }
    }

    fn sifman(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        match f {
            5 | 6 => v(KE_OK), // sceSifInit, sceSifSetDChain
            // sceSifSetDma(SifDmaTransfer_t *, count): src (IOP), dest (EE),
            // size, attr — an instant copy into EE RAM. sceSifSetDmaIntr
            // (dmat, count, callback, userdata) is the same transfer whose
            // completion callback then runs in interrupt context (D117).
            7 | 32 => {
                if f == 32 {
                    let (cb, arg) = (cpu.arg(2), cpu.arg(3));
                    cpu.queue_isr(cb, [arg, 0, 0, 0]);
                }
                let (p, n) = (cpu.arg(0), cpu.arg(1).min(32));
                for i in 0..n {
                    let e = p + 16 * i;
                    let (src, dest, size) = (cpu.r32(e), cpu.r32(e + 4), cpu.r32(e + 8));
                    let data = cpu.read_bytes(src, size);
                    self.ee_writes.push((dest, data));
                }
                cpu.dma_id = cpu.dma_id.wrapping_add(1).max(1);
                Some(Ret::V(cpu.dma_id))
            }
            8 => v(-1), // sceSifDmaStat: completed
            29 => v(1), // sceSifCheckInit
            _ => None,
        }
    }

    fn sifcmd(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        match f {
            4 | 14 => v(KE_OK), // sceSifInitCmd, sceSifInitRpc
            // sceSifGetOtherData(rd, src (EE), dest (IOP), size, mode): the
            // EE memory is only reachable from the runtime, which copies it
            // at its next service point and wakes the thread (D113).
            23 => {
                let (src, dest, size) = (a(1), a(2), a(3));
                if self.ee_reads.len() >= MAX_EE_READS {
                    return v(KE_ERROR);
                }
                self.ee_reads.push(EeRead {
                    src,
                    dest,
                    size: size.min(IOP_RAM_SIZE as u32),
                    thread: cpu.cur_id(),
                });
                Some(Ret::Block(Wait::EeRead))
            }
            // sceSifAddCmdHandler(cid, handler, harg)
            10 => {
                let (cid, h, harg) = (a(0), a(1), a(2));
                cpu.cmd_handlers.retain(|c| c.0 != cid);
                if cpu.cmd_handlers.len() < MAX_CMD_HANDLERS {
                    cpu.cmd_handlers.push((cid, h, harg));
                }
                v(KE_OK)
            }
            11 => {
                let cid = a(0);
                cpu.cmd_handlers.retain(|c| c.0 != cid);
                v(KE_OK)
            }
            // sceSifSendCmd / isceSifSendCmd(cid, packet, psize, src, dest, size):
            // the extra data goes to EE `dest` first, then the packet.
            12 | 13 => {
                let (cid, pkt, psize) = (a(0), a(1), a(2).min(crate::iop::MAX_PACKET as u32));
                let (src, dest, size) = (a(3), a(4), a(5));
                if size > 0 && src != 0 {
                    let data = cpu.read_bytes(src, size);
                    self.ee_writes.push((dest, data));
                }
                let mut p = cpu.read_bytes(pkt, psize.max(16));
                let head = (psize.max(16) & 0xFF) | (size & 0xFF_FFFF) << 8;
                p[0..4].copy_from_slice(&head.to_le_bytes());
                p[4..8].copy_from_slice(&dest.to_le_bytes());
                p[8..12].copy_from_slice(&cid.to_le_bytes());
                self.queue(p);
                cpu.dma_id = cpu.dma_id.wrapping_add(1).max(1);
                Some(Ret::V(cpu.dma_id))
            }
            // sceSifRegisterRpc(sd, sid, func, buf, cfunc, cbuf, qd)
            17 => {
                let srv = Server {
                    sd: a(0),
                    sid: a(1),
                    func: a(2),
                    buf: a(3),
                    cfunc: a(4),
                    cbuf: a(5),
                    qd: a(6),
                    current: None,
                };
                cpu.register_rpc(srv);
                v(KE_OK)
            }
            19 => {
                let thread = if a(1) == 0 { cpu.cur_id() } else { a(1) };
                cpu.set_rpc_queue(a(0), thread);
                v(KE_OK)
            }
            20 => Some(Ret::V(cpu.next_request(a(0)))),
            // sceSifExecRequest(sd): func(fno, buf, size) as a nested call.
            21 => {
                let sd = a(0);
                let Some(srv) = cpu.servers.iter_mut().find(|s| s.sd == sd) else {
                    return v(KE_ERROR);
                };
                let Some(req) = srv.current.take() else {
                    return v(KE_ERROR);
                };
                let (func, buf) = (srv.func, srv.buf);
                let args = [req.fno, buf, req.size, 0];
                if cpu.push_frame(FrameKind::Exec(req.clone()), func, args, None) {
                    Some(Ret::Done)
                } else {
                    self.complete_request_now(cpu, &req);
                    v(KE_ERROR)
                }
            }
            // sceSifRpcLoop(qd): serve one request (the stub runs again when
            // its frame returns), or wait for the next.
            22 => {
                let qd = a(0);
                let sd = cpu.next_request(qd);
                if sd == 0 {
                    return Some(Ret::Block(Wait::RpcLoop(qd)));
                }
                let srv = cpu.servers.iter_mut().find(|s| s.sd == sd)?;
                let req = srv.current.take()?;
                let (func, buf) = (srv.func, srv.buf);
                let args = [req.fno, buf, req.size, 0];
                if cpu.push_frame(FrameKind::Loop(req.clone()), func, args, None) {
                    Some(Ret::Done)
                } else {
                    self.complete_request_now(cpu, &req);
                    Some(Ret::Block(Wait::RpcLoop(qd)))
                }
            }
            // sceSifRemoveRpc(sd, qd) → sd, or 0 if not registered
            24 => {
                let sd = a(0);
                let n = cpu.servers.len();
                cpu.servers.retain(|s| s.sd != sd);
                Some(Ret::V(if cpu.servers.len() != n { sd } else { 0 }))
            }
            25 => {
                let qd = a(0);
                let n = cpu.queues.len();
                cpu.queues.retain(|q| q.qd != qd);
                Some(Ret::V(if cpu.queues.len() != n { qd } else { 0 }))
            }
            _ => None,
        }
    }

    /// Answers a request that could not run (no data, RPC_END only).
    fn complete_request_now(&mut self, _cpu: &mut IopCpu, req: &Request) {
        let end = crate::iop::rpc_end_packet(&req.packet, crate::iop::SIF_CMD_RPC_CALL, req.sd, 0);
        self.queue(end);
    }

    fn ioman(&mut self, cpu: &mut IopCpu, f: u32, old: bool) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        match f {
            // open(name, flags[, mode])
            4 => {
                let name = cpu.cstr(a(0), MAX_PATH);
                v(self.files.open(&name, a(1)))
            }
            5 => v(self.files.close(a(0) as i32)),
            // read(fd, buf, n)
            6 => {
                let n = (a(2) as i32).clamp(0, IOP_RAM_SIZE as i32);
                match self.files.read(a(0) as i32, n) {
                    Ok(data) => {
                        cpu.write_bytes(a(1), &data);
                        Some(Ret::V(data.len() as u32))
                    }
                    Err(e) => v(-e),
                }
            }
            // write(fd, buf, n): fd 1/2 is the tty.
            7 => {
                let (fd, n) = (a(0) as i32, a(2).min(IOP_RAM_SIZE as u32));
                let data = cpu.read_bytes(a(1), n);
                if matches!(fd, 1 | 2) {
                    self.print(data);
                    return Some(Ret::V(n));
                }
                match self.files.write_data(fd, &data) {
                    Ok(k) => Some(Ret::V(k as u32)),
                    Err(e) => v(-e),
                }
            }
            8 => v(self.files.lseek(a(0) as i32, a(1) as i32, a(2))),
            // getstat(name, io_stat_t *) — the old ioman layout only.
            16 if old => {
                let name = cpu.cstr(a(0), MAX_PATH);
                match self.files.getstat(&name) {
                    Ok(st) => {
                        cpu.write_bytes(a(1), &st);
                        v(0)
                    }
                    Err(e) => v(-e),
                }
            }
            20 | 21 => v(KE_OK), // AddDrv / DelDrv: drivers are not routed
            _ => None,
        }
    }

    fn cdvdman(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        match f {
            4 => v(1),               // sceCdInit
            5 | 7 | 15 | 38 => v(1), // Standby, Seek, Stop, Pause
            // sceCdRead(lsn, sectors, buf, mode): 2048-byte sectors.
            6 => {
                let (lsn, n, buf) = (a(0), a(1), a(2));
                if n == 0 || n as usize * 2048 > IOP_RAM_SIZE {
                    return v(0);
                }
                let mut data = Vec::new();
                let ok = self
                    .files
                    .cd
                    .as_ref()
                    .is_some_and(|img| img.read(lsn, n, &mut data).is_ok());
                if !ok {
                    return v(0);
                }
                cpu.write_bytes(buf, &data);
                let cb = cpu.cd_callback;
                cpu.queue_isr(cb, [1, 0, 0, 0]); // SCECdFuncRead
                v(1)
            }
            8 => v(0), // sceCdGetError: none
            // sceCdSearchFile(sceCdlFILE *, name): lsn, size, name[16], date[8].
            10 => {
                let (fp, name) = (a(0), cpu.cstr(a(1), MAX_PATH));
                let Some(e) = self
                    .files
                    .cd
                    .as_ref()
                    .and_then(|img| crate::cdvd::search(img, &name))
                else {
                    return v(0);
                };
                cpu.w32(fp, e.lba);
                cpu.w32(fp + 4, e.size);
                let mut n = e.name.clone();
                n.resize(16, 0);
                n[15] = 0;
                cpu.write_bytes(fp + 8, &n);
                cpu.write_bytes(fp + 24, &[0; 8]);
                v(1)
            }
            11 => v(0), // sceCdSync: nothing in flight
            12 => Some(Ret::V(crate::cdvd::disk_type(self.files.cd.as_ref()))),
            13 => v(2), // sceCdDiskReady: SCECdComplete
            // sceCdTrayReq(mode, traycnt *)
            14 => {
                if a(1) != 0 {
                    cpu.w32(a(1), 0);
                }
                v(1)
            }
            // sceCdReadClock(sceCdCLOCK *): stat, sec, min, hour, pad, day, month, year
            24 => {
                let c = crate::fileio::clock_at(self.pads.vsyncs * 1001 / 60_000);
                cpu.write_bytes(a(0), &c);
                v(1)
            }
            28 => v(0x0A), // sceCdStatus: paused, ready
            // sceCdCallback(func) → the previous one
            37 => {
                let old = std::mem::replace(&mut cpu.cd_callback, a(0));
                Some(Ret::V(old))
            }
            // sceCdSC(code, param *) (D119), codes from ps2sdk's cdvdman
            // (facts only): -9 = the driver's module version, -13 = boot-mode
            // media setup done, -12 = media mode matches the disc; every other
            // code answers 0 like the driver's default case.
            50 => match a(0) as i32 {
                -9 => v(CDVDMAN_VERSION as i32),
                -13 | -12 => v(1),
                _ => v(0),
            },
            75 => v(1), // sceCdMmode
            _ => None,
        }
    }

    fn modload(&mut self, cpu: &mut IopCpu, f: u32) -> Option<Ret> {
        let av = args8(cpu);
        let a = |i: u32| av[i as usize];
        match f {
            // LoadModule(path) → id
            6 => {
                let path = cpu.cstr(a(0), MAX_PATH);
                v(self
                    .iop_load_path(cpu, &path)
                    .map_or_else(|e| e, |(id, _)| id as i32))
            }
            // LoadStartModule(path, arglen, args, result *)
            7 => {
                let path = cpu.cstr(a(0), MAX_PATH);
                let args = cpu.read_bytes(a(2), a(1).min(252));
                match self.iop_load_path(cpu, &path) {
                    Err(e) => v(e),
                    Ok((id, None)) => {
                        if a(3) != 0 {
                            cpu.w32(a(3), 0);
                        }
                        Some(Ret::V(id))
                    }
                    Ok((_, Some(m))) => Some(self.start_frame(cpu, m, &path, &args, a(3))),
                }
            }
            // StartModule(id, path, arglen, args, result *)
            8 => {
                let id = a(0);
                let path = cpu.cstr(a(1), MAX_PATH);
                let args = cpu.read_bytes(a(3), a(2).min(252));
                let result = a(4);
                match cpu.modules.iter().position(|m| m.id == id && m.alive) {
                    Some(m) => Some(self.start_frame(cpu, m, &path, &args, result)),
                    // An HLE-recorded module: "started".
                    None if (id as usize) <= self.modules.len() && id > 0 => {
                        if result != 0 {
                            cpu.w32(result, 0);
                        }
                        Some(Ret::V(id))
                    }
                    None => v(KE_ERROR),
                }
            }
            // LoadModuleBuffer(ptr) → id
            10 => {
                let ptr = a(0);
                let bytes =
                    cpu.read_bytes(ptr, IOP_RAM_SIZE as u32 - (ptr & (IOP_RAM_SIZE as u32 - 1)));
                v(self
                    .iop_load_bytes(cpu, &bytes)
                    .map_or_else(|e| e, |(id, _)| id as i32))
            }
            _ => None,
        }
    }

    /// Runs module `m`'s `start(argc, argv)` as a nested call on the
    /// current thread (`StartModule` from IOP code).
    fn start_frame(
        &mut self,
        cpu: &mut IopCpu,
        m: usize,
        argv0: &[u8],
        args: &[u8],
        result: u32,
    ) -> Ret {
        let sp = cpu.reg(SP);
        let (argc, argv, new_sp) = Self::build_argv(cpu, sp, argv0, args);
        let (entry, gp) = (cpu.modules[m].entry, cpu.modules[m].gp);
        let kind = FrameKind::Start { module: m, result };
        if !cpu.push_frame(kind, entry, [argc, argv, 0, 0], Some(new_sp)) {
            return Ret::V(KE_ERROR as u32);
        }
        cpu.set(GP, gp);
        Ret::Done
    }

    /// Loads a module by path (modload from IOP code). `Ok((id, None))`: an
    /// HLE module, only recorded; `Ok((id, Some(index)))`: loaded on the CPU.
    fn iop_load_path(
        &mut self,
        cpu: &mut IopCpu,
        path: &[u8],
    ) -> Result<(u32, Option<usize>), i32> {
        match self.read_module_file(path) {
            Some(bytes) => self.iop_load_bytes(cpu, &bytes),
            None => Ok((
                self.add_module(path.to_vec(), u32::MAX, crate::iop::ModuleRun::Hle),
                None,
            )),
        }
    }

    fn iop_load_bytes(
        &mut self,
        cpu: &mut IopCpu,
        bytes: &[u8],
    ) -> Result<(u32, Option<usize>), i32> {
        let name = crate::irx::parse(bytes).map(|x| x.name).unwrap_or_default();
        let how = crate::iop::module_policy(&name);
        if how != crate::iop::ModuleRun::Iop {
            return Ok((self.add_module(name, u32::MAX, how), None));
        }
        let id = self.add_module(name, u32::MAX, crate::iop::ModuleRun::Iop);
        match self.load_irx(cpu, bytes, id) {
            Ok(m) => Ok((id, Some(m))),
            Err(e) => {
                self.module_failed(id, e);
                Err(KE_ILLEGAL_OBJECT)
            }
        }
    }
}

fn intrman(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    match f {
        // RegisterIntrHandler(irq, mode, handler, arg): recorded, never run.
        4 => {
            let h = (cpu.arg(0), cpu.arg(1), cpu.arg(2), cpu.arg(3));
            cpu.intr_handlers.retain(|x| x.0 != h.0);
            if cpu.intr_handlers.len() < 64 {
                cpu.intr_handlers.push(h);
            }
            v(KE_OK)
        }
        5 => {
            let irq = cpu.arg(0);
            cpu.intr_handlers.retain(|x| x.0 != irq);
            v(KE_OK)
        }
        6 | 8 | 9 | 18 => v(KE_OK), // EnableIntr, CpuDisable/EnableIntr, CpuResumeIntr
        // DisableIntr(irq, res *), CpuSuspendIntr(state *): "were enabled".
        7 | 17 => {
            let p = if f == 7 { cpu.arg(1) } else { cpu.arg(0) };
            if p != 0 {
                cpu.w32(p, if f == 7 { cpu.arg(0) } else { 1 });
            }
            v(KE_OK)
        }
        23 => v(cpu.in_isr() as i32), // QueryIntrContext
        _ => None,
    }
}

/// vblank: waits end at the next guest VSync ([`IopCpu::vblank`]).
fn vblank(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    match f {
        // WaitVblankStart / WaitVblankEnd / WaitVblank
        4..=6 => Some(Ret::Block(Wait::Vblank)),
        7 => v(KE_OK), // WaitNonVblank: never inside the blank
        // RegisterVblankHandler(edge, priority, handler, arg)
        8 => {
            let (h, arg) = (cpu.arg(2), cpu.arg(3));
            if h == 0 || cpu.vblank_handlers.len() >= 16 {
                return v(KE_ERROR);
            }
            cpu.vblank_handlers.push((h, arg));
            v(KE_OK)
        }
        // ReleaseVblankHandler(edge, handler)
        9 => {
            let h = cpu.arg(1);
            cpu.vblank_handlers.retain(|x| x.0 != h);
            v(KE_OK)
        }
        _ => None,
    }
}

/// timrman (D109): hardware timers whose time-up handler runs in interrupt
/// context every `compare` counter ticks ([`IopCpu::fire_timers`]). Export
/// numbers and the timer-id layout from ps2sdk's timrman (facts only).
fn timrman(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    let av = args8(cpu);
    let a = |i: u32| av[i as usize];
    if crate::iop::trace_enabled() {
        eprintln!(
            "[iop] timrman#{f} args {:08x} {:08x} {:08x} {:08x}",
            a(0),
            a(1),
            a(2),
            a(3)
        );
    }
    let slot = |cpu: &IopCpu, id: u32| cpu.hard_timers.iter().position(|t| t.id == id);
    match f {
        3 => v(0), // GetTimersTable: no table in IOP RAM
        // AllocHardTimer(source, size, prescale) → timer id
        4 => {
            if cpu.hard_timers.len() >= MAX_HARD_TIMERS {
                return v(KE_NO_TIMER);
            }
            let idx = (0..MAX_HARD_TIMERS as u32)
                .find(|i| !cpu.hard_timers.iter().any(|t| t.id >> 28 == i + 1))
                .unwrap_or(0);
            let id = (idx + 1) << 28 | 0x0148_0000 >> 4 | idx << 4;
            cpu.hard_timers.push(HardTimer {
                id,
                source: a(0),
                prescale: a(2).max(1),
                ..HardTimer::default()
            });
            Some(Ret::V(id))
        }
        // FreeHardTimer(id)
        6 => match slot(cpu, a(0)) {
            Some(s) => {
                cpu.hard_timers.remove(s);
                v(KE_OK)
            }
            None => v(KE_ILLEGAL_TIMERID),
        },
        // GetTimerCounter(id): ticks since the start
        10 => {
            let t = slot(cpu, a(0)).map(|s| cpu.hard_timers[s]);
            let n = t.map_or(0, |t| {
                (cpu.time.saturating_sub(t.started) / t.clocks_per_tick().max(1)) as u32
            });
            Some(Ret::V(n))
        }
        // SetTimerHandler(id, compare, handler, common)
        20 => match slot(cpu, a(0)) {
            Some(s) => {
                let t = &mut cpu.hard_timers[s];
                (t.compare, t.handler, t.common) = (a(1), a(2), a(3));
                v(KE_OK)
            }
            None => v(KE_ILLEGAL_TIMERID),
        },
        21 => v(KE_OK), // SetOverflowHandler: overflows are not modelled
        // SetupHardTimer(id, source, mode, prescale)
        22 => match slot(cpu, a(0)) {
            Some(s) => {
                let t = &mut cpu.hard_timers[s];
                (t.source, t.prescale) = (a(1), a(3).max(1));
                v(KE_OK)
            }
            None => v(KE_ILLEGAL_TIMERID),
        },
        // StartHardTimer(id) / StopHardTimer(id)
        23 | 24 => match slot(cpu, a(0)) {
            Some(s) => {
                let now = cpu.time;
                let t = &mut cpu.hard_timers[s];
                t.running = f == 23;
                t.started = now;
                t.next_due = now + t.period();
                v(KE_OK)
            }
            None => v(KE_ILLEGAL_TIMERID),
        },
        _ => None,
    }
}

/// libsd (D109), first step: transfers complete at once (the sound data is
/// not yet copied into SPU2 RAM) and call the channel's transfer interrupt
/// handler; settings are accepted, reads return 0. Function numbers from
/// ps2sdk's libsd headers (facts only).
fn libsd(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    let av = args8(cpu);
    let a = |i: u32| av[i as usize];
    let chan = (a(0) as u16 as i16).clamp(0, 1) as usize;
    match f {
        // Quit, Init, SetParam, SetSwitch, SetAddr, SetCoreAttr, ProcBatch(Ex),
        // SetEffectAttr, ClearEffectWorkArea, StopTrans, CleanEffectWorkArea
        2 | 4 | 5 | 7 | 9 | 11 | 15 | 16 | 23 | 25 | 30 | 31 => v(0),
        // GetParam, GetSwitch, GetAddr, GetCoreAttr, Pitch2Note, GetEffectAttr
        6 | 8 | 10 | 12 | 14 | 24 => v(0),
        13 => v(0x1000), // Note2Pitch: the base pitch
        // VoiceTrans(chan, mode, iopaddr, spuaddr, size) → size
        17 => {
            let (h, arg) = cpu.sd_trans[chan];
            cpu.queue_isr(h, [chan as u32, arg, 0, 0]);
            Some(Ret::V(a(4)))
        }
        18 => v(0),           // BlockTrans: no streaming yet
        19 => v(1),           // VoiceTransStatus: done
        20 => v(0),           // BlockTransStatus: position 0
        21 | 22 | 27 => v(0), // callbacks / SPU2 interrupt handler: never called
        // SetTransIntrHandler(chan, func, arg) → the previous handler
        26 => {
            let old = cpu.sd_trans[chan].0;
            cpu.sd_trans[chan] = (a(1), a(2));
            Some(Ret::V(old))
        }
        28 => Some(Ret::V(cpu.sd_trans[chan].1)), // GetTransIntrHandlerArgument
        _ => None,
    }
}

/// Removes thread `id` from every semaphore / event flag wait list.
fn unwait(cpu: &mut IopCpu, id: u32) {
    for s in cpu.semas.iter_mut().flatten() {
        s.waiters.retain(|&w| w != id);
    }
    for e in cpu.events.iter_mut().flatten() {
        e.waiters.retain(|&w| w != id);
    }
}

fn new_id<T>(table: &mut Vec<Option<T>>, max: usize, item: T) -> Option<u32> {
    let slot = match table.iter().position(Option::is_none) {
        Some(s) => s,
        None if table.len() < max => {
            table.push(None);
            table.len() - 1
        }
        None => return None,
    };
    table[slot] = Some(item);
    Some(slot as u32 + 1)
}

fn sema_mut(cpu: &mut IopCpu, id: u32) -> Option<&mut Sema> {
    cpu.semas.get_mut((id as usize).wrapping_sub(1))?.as_mut()
}

/// Creates a semaphore (attr 0) for an HLE library; its id.
pub(crate) fn new_sema(cpu: &mut IopCpu, init: i32, max: i32) -> Option<u32> {
    let s = Sema {
        attr: 0,
        option: 0,
        init,
        max,
        count: init,
        waiters: Default::default(),
    };
    new_id(&mut cpu.semas, MAX_SEMAS, s)
}

/// `SignalSema(id)`: wakes the first (or highest-priority) waiter, else
/// counts up.
pub(crate) fn sema_signal(cpu: &mut IopCpu, id: u32) -> Option<Ret> {
    let prio_order = |cpu: &IopCpu, s: &Sema| -> Option<usize> {
        if s.attr & SA_THPRI != 0 {
            (0..s.waiters.len()).min_by_key(|&i| {
                cpu.slot_of(s.waiters[i])
                    .map_or(u32::MAX, |t| cpu.thread(t).prio)
            })
        } else if s.waiters.is_empty() {
            None
        } else {
            Some(0)
        }
    };
    let Some(s) = sema_mut(cpu, id) else {
        return v(KE_UNKNOWN_SEMID);
    };
    let s = s.clone();
    match prio_order(cpu, &s) {
        Some(i) => {
            let sm = sema_mut(cpu, id).expect("checked");
            let tid = sm.waiters.remove(i).expect("index in range");
            if let Some(t) = cpu.slot_of(tid).filter(|_| tid != 0) {
                cpu.finish_wait(t, 0);
            }
        }
        None if s.count >= s.max => return v(KE_SEMA_OVF),
        None => sema_mut(cpu, id).expect("checked").count += 1,
    }
    v(KE_OK)
}

/// `WaitSema(id)` / `PollSema(id)` (`poll`): takes one count or blocks.
pub(crate) fn sema_wait(cpu: &mut IopCpu, id: u32, poll: bool) -> Option<Ret> {
    let me = cpu.cur_id();
    let Some(s) = sema_mut(cpu, id) else {
        return v(KE_UNKNOWN_SEMID);
    };
    if s.count > 0 {
        s.count -= 1;
        return v(KE_OK);
    }
    if poll {
        return v(KE_SEMA_ZERO);
    }
    if me == 0 {
        return v(KE_ILLEGAL_CONTEXT);
    }
    s.waiters.push_back(me);
    Some(Ret::Block(Wait::Sema(id)))
}

fn thsemap(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    let av = args8(cpu);
    let a = |i: u32| av[i as usize];
    match f {
        // CreateSema(iop_sema_t *): attr, option, initial, max.
        4 => {
            let p = a(0);
            let (init, max) = (cpu.r32(p + 8) as i32, cpu.r32(p + 12) as i32);
            if max <= 0 || init < 0 || init > max {
                return v(KE_ERROR);
            }
            let s = Sema {
                attr: cpu.r32(p),
                option: cpu.r32(p + 4),
                init,
                max,
                count: init,
                waiters: Default::default(),
            };
            v(new_id(&mut cpu.semas, MAX_SEMAS, s).map_or(KE_NO_MEMORY, |id| id as i32))
        }
        // DeleteSema(id): waiters wake with KE_WAIT_DELETE.
        5 => {
            let Some(s) = cpu
                .semas
                .get_mut((a(0) as usize).wrapping_sub(1))
                .and_then(Option::take)
            else {
                return v(KE_UNKNOWN_SEMID);
            };
            for id in s.waiters {
                if let Some(t) = cpu.slot_of(id).filter(|_| id != 0) {
                    cpu.finish_wait(t, KE_WAIT_DELETE as u32);
                }
            }
            v(KE_OK)
        }
        // SignalSema / iSignalSema(id)
        6 | 7 => sema_signal(cpu, a(0)),
        // WaitSema(id) / PollSema(id)
        8 | 9 => sema_wait(cpu, a(0), f == 9),
        // ReferSemaStatus(id, info): attr, option, initial, max, current, waiters.
        11 | 12 => {
            let p = a(1);
            let Some(s) = sema_mut(cpu, a(0)) else {
                return v(KE_UNKNOWN_SEMID);
            };
            let w = [
                s.attr,
                s.option,
                s.init as u32,
                s.max as u32,
                s.count as u32,
                s.waiters.len() as u32,
            ];
            for (i, x) in w.into_iter().enumerate() {
                cpu.w32(p + 4 * i as u32, x);
            }
            v(KE_OK)
        }
        _ => None,
    }
}

fn evf_mut(cpu: &mut IopCpu, id: u32) -> Option<&mut EventFlag> {
    cpu.events.get_mut((id as usize).wrapping_sub(1))?.as_mut()
}

fn evf_match(bits: u32, want: u32, mode: u32) -> bool {
    if mode & WEF_OR != 0 {
        bits & want != 0
    } else {
        bits & want == want
    }
}

fn thevent(cpu: &mut IopCpu, f: u32) -> Option<Ret> {
    let av = args8(cpu);
    let a = |i: u32| av[i as usize];
    match f {
        // CreateEventFlag(iop_event_t *): attr, option, bits.
        4 => {
            let p = a(0);
            let e = EventFlag {
                attr: cpu.r32(p),
                option: cpu.r32(p + 4),
                init: cpu.r32(p + 8),
                bits: cpu.r32(p + 8),
                waiters: Vec::new(),
            };
            v(new_id(&mut cpu.events, MAX_EVENTS, e).map_or(KE_NO_MEMORY, |id| id as i32))
        }
        5 => {
            let Some(e) = cpu
                .events
                .get_mut((a(0) as usize).wrapping_sub(1))
                .and_then(Option::take)
            else {
                return v(KE_UNKNOWN_EVFID);
            };
            for id in e.waiters {
                if let Some(t) = cpu.slot_of(id).filter(|_| id != 0) {
                    cpu.finish_wait(t, KE_WAIT_DELETE as u32);
                }
            }
            v(KE_OK)
        }
        // SetEventFlag / iSet…(id, bits): satisfied waiters wake in order.
        6 | 7 => {
            let id = a(0);
            let Some(e) = evf_mut(cpu, id) else {
                return v(KE_UNKNOWN_EVFID);
            };
            e.bits |= a(1);
            let waiters = e.waiters.clone();
            for tid in waiters {
                let Some(t) = cpu.slot_of(tid).filter(|_| tid != 0) else {
                    continue;
                };
                let ThState::Wait(Wait::Event {
                    bits, mode, res, ..
                }) = cpu.thread(t).state
                else {
                    continue;
                };
                let e = evf_mut(cpu, id).expect("checked");
                if !evf_match(e.bits, bits, mode) {
                    continue;
                }
                let cur = e.bits;
                if mode & WEF_CLEAR != 0 {
                    // UNVERIFIED: WEF_CLEAR clears every bit (as on the EE).
                    e.bits = 0;
                }
                e.waiters.retain(|&w| w != tid);
                if res != 0 {
                    cpu.w32(res, cur);
                }
                cpu.finish_wait(t, 0);
            }
            v(KE_OK)
        }
        // ClearEventFlag / iClear…(id, bits): bits &= pattern.
        8 | 9 => {
            let Some(e) = evf_mut(cpu, a(0)) else {
                return v(KE_UNKNOWN_EVFID);
            };
            e.bits &= a(1);
            v(KE_OK)
        }
        // WaitEventFlag / PollEventFlag(id, bits, mode, resbits *)
        10 | 11 => {
            let (id, want, mode, res) = (a(0), a(1), a(2), a(3));
            if want == 0 {
                return v(KE_EVF_ILPAT);
            }
            let me = cpu.cur_id();
            let Some(e) = evf_mut(cpu, id) else {
                return v(KE_UNKNOWN_EVFID);
            };
            if evf_match(e.bits, want, mode) {
                let cur = e.bits;
                if mode & WEF_CLEAR != 0 {
                    e.bits = 0;
                }
                if res != 0 {
                    cpu.w32(res, cur);
                }
                return v(KE_OK);
            }
            if f == 11 {
                return v(KE_EVF_COND);
            }
            if e.attr & EA_MULTI == 0 && !e.waiters.is_empty() {
                return v(KE_EVF_MULTI);
            }
            if me == 0 {
                return v(KE_ILLEGAL_CONTEXT);
            }
            e.waiters.push(me);
            Some(Ret::Block(Wait::Event {
                id,
                bits: want,
                mode,
                res,
            }))
        }
        // ReferEventFlagStatus(id, info): attr, option, initBits, currBits, waiters.
        13 | 14 => {
            let p = a(1);
            let Some(e) = evf_mut(cpu, a(0)) else {
                return v(KE_UNKNOWN_EVFID);
            };
            let w = [e.attr, e.option, e.init, e.bits, e.waiters.len() as u32];
            for (i, x) in w.into_iter().enumerate() {
                cpu.w32(p + 4 * i as u32, x);
            }
            v(KE_OK)
        }
        _ => None,
    }
}

/// The first eight arguments of the current call (o32: a0..a3, stack).
fn args8(cpu: &IopCpu) -> [u32; 8] {
    std::array::from_fn(|i| cpu.arg(i as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_covers_the_common_conversions() {
        let cpu = IopCpu::default();
        let args = [42u32, (-7i32) as u32, 0xBEEF, 0xBEEF, b'Z' as u32, 5];
        let mut k = 0;
        let s = format(&cpu, b"%d|%5d|%-4x|%08X|%c|%u%%|%03d|%+d", || {
            let r = args.get(k).copied().unwrap_or(9);
            k += 1;
            r
        });
        assert_eq!(s, b"42|   -7|beef|0000BEEF|Z|5%|009|+9");
        let mut k = 0;
        let s = format(&cpu, b"%s %p %lld", || {
            k += 1;
            [0, 0x10, 1, 2][k - 1]
        });
        assert_eq!(s, b"(null) 0x10 8589934593");
    }

    #[test]
    fn ctype_and_strtol_follow_c() {
        assert_eq!(ctype(b'a'), 0x42);
        assert_eq!(ctype(b'Q'), 0x01);
        assert_eq!(ctype(b' '), 0x18);
        assert_eq!(ctype(b'\n'), 0x08);
        assert_eq!(ctype(b'7'), 0x04);
        assert_eq!(ctype(b'!'), 0x10);
        assert_eq!(ctype(0), 0x20);
        assert_eq!(strtol(b"  -0x1f!", 0, true), ((-31i32) as u32, 7));
        assert_eq!(strtol(b"0777", 0, true), (0o777, 4));
        assert_eq!(strtol(b"99999999999", 10, true), (0x7FFF_FFFF, 11));
        assert_eq!(strtol(b"zz", 10, false), (0, 0));
        assert_eq!(strtol(b"ff", 16, false), (255, 2));
    }
}
