// SPDX-License-Identifier: GPL-3.0-or-later
//! Booting from a user-supplied disc image (D91): `SYSTEM.CNF` parsing and the
//! ELF lookup. Everything read from the disc is untrusted data.

use anyhow::{bail, Context, Result};
use pc_port_runtime_ps2::iso9660::{CdImage, DirEntry};
use std::path::Path;

/// Largest `SYSTEM.CNF` read / largest boot ELF accepted.
const MAX_CNF: u32 = 64 << 10;
const MAX_BOOT_ELF: u32 = 64 << 20;

/// Components of the `BOOT2` path of a `SYSTEM.CNF` (`cdrom0:\A\B.ELF;1` →
/// `["A", "B.ELF;1"]`), exactly as written (case and `;1` kept).
pub fn parse_boot2(cnf: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut boot2: Option<&[u8]> = None;
    let mut saw_boot = false;
    for line in cnf.split(|&b| b == b'\n') {
        let Some(eq) = line.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = trim(&line[..eq]).to_ascii_lowercase();
        let val = trim(&line[eq + 1..]);
        match &key[..] {
            b"boot2" if boot2.is_none() => boot2 = Some(val),
            b"boot" => saw_boot = true,
            _ => {}
        }
    }
    let Some(val) = boot2 else {
        return Err(if saw_boot {
            "not a PS2 disc (SYSTEM.CNF has BOOT but no BOOT2: a PS1 disc)".into()
        } else {
            "SYSTEM.CNF has no BOOT2 line".into()
        });
    };
    if !val.iter().all(|&b| b.is_ascii_graphic() || b == b' ') {
        return Err("BOOT2 value is not plain text".into());
    }
    let is_cd = val.len() >= 7 && val[..7].eq_ignore_ascii_case(b"cdrom0:");
    if !is_cd {
        return Err("BOOT2 does not point to cdrom0:".into());
    }
    let comps: Vec<Vec<u8>> = val[7..]
        .split(|&b| b == b'\\' || b == b'/')
        .filter(|c| !c.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    if comps.is_empty() {
        return Err("BOOT2 path is empty".into());
    }
    Ok(comps)
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = s {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let [rest @ .., last] = s {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Looks `comps` up in the image: exact names, the last one as given and, if
/// it has no `;1`, with `;1` appended (like cdrom0: in FILEIO).
pub fn find(cd: &CdImage, comps: &[Vec<u8>]) -> Result<Option<DirEntry>> {
    let raw: Vec<&[u8]> = comps.iter().map(Vec::as_slice).collect();
    if let Some(e) = cd.lookup(&raw)? {
        return Ok(Some(e));
    }
    match comps.split_last() {
        Some((last, dirs)) if !last.ends_with(b";1") => {
            let mut raw: Vec<&[u8]> = dirs.iter().map(Vec::as_slice).collect();
            let versioned = [&last[..], b";1"].concat();
            raw.push(&versioned);
            Ok(cd.lookup(&raw)?)
        }
        _ => Ok(None),
    }
}

/// `argv[0]` the boot ROM passes to a disc's program (D108): the BOOT2 path,
/// `cdrom0:\` + its components joined with `\` (`cdrom0:\SLUS_123.45;1`).
/// `None` when the image has no usable `SYSTEM.CNF`.
pub fn boot_argv0(cd: &CdImage) -> Option<Vec<u8>> {
    let cnf = find(cd, &[b"SYSTEM.CNF".to_vec()]).ok()??;
    let text = cd.read_file(&cnf, MAX_CNF).ok()?;
    let comps = parse_boot2(&text).ok()?;
    Some([b"cdrom0:\\".to_vec(), comps.join(&b'\\')].concat())
}

/// True if `path` is a regular file that does not start with the ELF magic
/// but opens as a disc image.
pub fn open_if_disc(path: &Path) -> Option<CdImage> {
    use std::io::Read;
    let mut magic = [0u8; 4];
    let mut f = std::fs::File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() || f.read_exact(&mut magic).is_err() || magic == *b"\x7fELF" {
        return None;
    }
    CdImage::open(path).ok()
}

/// Reads the boot ELF named by `SYSTEM.CNF` from the image.
pub fn boot_elf(cd: &CdImage) -> Result<Vec<u8>> {
    use pc_port_scan::escape_untrusted;
    let cnf = find(cd, &[b"SYSTEM.CNF".to_vec()])?
        .filter(|e| !e.is_dir)
        .context("the disc image has no SYSTEM.CNF in its root directory")?;
    let text = cd.read_file(&cnf, MAX_CNF)?;
    let comps = match parse_boot2(&text) {
        Ok(c) => c,
        Err(e) => bail!("{e}"),
    };
    let shown = escape_untrusted(&comps_text(&comps), 256).0;
    let e = find(cd, &comps)?
        .filter(|e| !e.is_dir)
        .with_context(|| format!("SYSTEM.CNF names `{shown}`, which is not on the disc"))?;
    anyhow::ensure!(
        e.size <= MAX_BOOT_ELF,
        "boot file `{shown}` is larger than 64 MiB"
    );
    eprintln!("disc: booting cdrom0:\\{shown}");
    Ok(cd.read_file(&e, MAX_BOOT_ELF)?)
}

fn comps_text(comps: &[Vec<u8>]) -> String {
    let parts: Vec<String> = comps
        .iter()
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    parts.join("\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comps(v: &[&str]) -> Vec<Vec<u8>> {
        v.iter().map(|s| s.as_bytes().to_vec()).collect()
    }

    #[test]
    fn boot2_forms() {
        let want = comps(&["SLUS_123.45;1"]);
        for text in [
            &b"BOOT2 = cdrom0:\\SLUS_123.45;1\r\nVER = 1.00\r\nVMODE = NTSC\r\n"[..],
            b"BOOT2=cdrom0:\\SLUS_123.45;1\n",
            b"  boot2\t=\tcdrom0:\\SLUS_123.45;1  \t\r\n",
            b"VER = 1.00\nBoot2 = CDROM0:\\SLUS_123.45;1\nVMODE = PAL",
            b"BOOT2 = cdrom0:/SLUS_123.45;1\r\n",
        ] {
            assert_eq!(
                parse_boot2(text).unwrap(),
                want,
                "{}",
                String::from_utf8_lossy(text)
            );
        }
        assert_eq!(
            parse_boot2(b"BOOT2 = cdrom0:\\GAME\\MAIN.ELF;1\r\n").unwrap(),
            comps(&["GAME", "MAIN.ELF;1"])
        );
        // No version suffix is kept as written.
        assert_eq!(
            parse_boot2(b"BOOT2 = cdrom0:\\A\\B\n").unwrap(),
            comps(&["A", "B"])
        );
        // The first BOOT2 wins.
        assert_eq!(
            parse_boot2(b"BOOT2 = cdrom0:\\A\nBOOT2 = cdrom0:\\B\n").unwrap(),
            comps(&["A"])
        );
    }

    #[test]
    fn boot2_errors() {
        let ps1 = parse_boot2(b"BOOT = cdrom:\\SLUS_000.01;1\r\nTCB = 4\r\n").unwrap_err();
        assert!(ps1.contains("not a PS2 disc"), "{ps1}");
        // BOOT2 wins over BOOT.
        assert!(parse_boot2(b"BOOT = cdrom:\\X;1\nBOOT2 = cdrom0:\\Y;1\n").is_ok());
        for bad in [
            &b""[..],
            b"VER = 1.00\r\nVMODE = NTSC\r\n",
            b"BOOT2 = host:\\A.ELF\n",
            b"BOOT2 = mc0:\\A.ELF\n",
            b"BOOT2 = cdrom0:\n",
            b"BOOT2 = cdrom0:\\\\\n",
            b"BOOT2\n",
            b"=\n=\n",
            b"BOOT2 = cdrom0:\\A\x00B\n",
            b"BOOT2 = cdrom0:\\A\x1b[2J\n",
            b"BOOT2 = cdrom0:\\\xff\xfe\n",
            b"\x00\x01\x02\xff\xfe\x7f\n\r\r=\x80",
        ] {
            assert!(parse_boot2(bad).is_err(), "{bad:?}");
        }
        // Garbage of all byte values never panics.
        let all: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        let _ = parse_boot2(&all);
    }

    #[test]
    fn boot2_keeps_no_carriage_return() {
        let c = parse_boot2(b"BOOT2 = cdrom0:\\MAIN.ELF;1\r\n").unwrap();
        assert_eq!(c, comps(&["MAIN.ELF;1"]));
        let c = parse_boot2(b"BOOT2 = cdrom0:\\MAIN.ELF;1\r").unwrap();
        assert_eq!(c, comps(&["MAIN.ELF;1"]));
    }
}
