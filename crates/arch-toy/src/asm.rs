// SPDX-License-Identifier: GPL-3.0-or-later
//! A small assembler for the toy CPU (for tests, examples and `pc-port toy-asm`).
//!
//! ```text
//! ; comment (also #)
//! .org 0x100          ; code address, before the first instruction
//! .entry main         ; entry label (default: first instruction)
//! .func any text      ; symbol at the current address; name = rest of line (raw)
//! .string "text"      ; string-table entry; escapes \n \t \\ \" \xNN \u{HEX}
//! main:
//!     li r1, 10
//!     ldw r2, -4(r3)
//!     bne main
//! ```

use crate::format::write_toy;
use crate::isa::{encode, Cc, Op};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmError {
    pub line: usize,
    pub message: String,
}
impl std::fmt::Display for AsmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for AsmError {}

#[derive(Debug, Clone, Default)]
pub struct Assembled {
    pub entry: u32,
    pub code_addr: u32,
    pub code: Vec<u32>,
    pub symbols: Vec<(u32, Vec<u8>)>,
    pub strings: Vec<Vec<u8>>,
}

impl Assembled {
    pub fn to_bytes(&self) -> Vec<u8> {
        let syms: Vec<(u32, &[u8])> = self
            .symbols
            .iter()
            .map(|(a, n)| (*a, n.as_slice()))
            .collect();
        let strs: Vec<&[u8]> = self.strings.iter().map(|s| s.as_slice()).collect();
        write_toy(self.entry, self.code_addr, &self.code, &syms, &strs)
    }
}

enum Pending {
    Done(Op),
    Branch { cc: Cc, target: String, line: usize },
}

pub fn assemble(src: &str) -> Result<Assembled, AsmError> {
    let mut out = Assembled::default();
    let mut labels: HashMap<String, u32> = HashMap::new();
    let mut items: Vec<Pending> = Vec::new();
    let mut entry_label: Option<(String, usize)> = None;
    let addr_of = |out: &Assembled, n: usize| out.code_addr.wrapping_add(4 * n as u32);

    for (i, raw) in src.lines().enumerate() {
        let ln = i + 1;
        let err = |m: &str| AsmError {
            line: ln,
            message: m.to_string(),
        };
        let trimmed = raw.trim();
        // Directives taking raw text are handled before comment stripping.
        if let Some(rest) = trimmed.strip_prefix(".func ") {
            out.symbols
                .push((addr_of(&out, items.len()), rest.as_bytes().to_vec()));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(".string ") {
            out.strings
                .push(parse_string(rest.trim()).map_err(|m| err(&m))?);
            continue;
        }
        let mut line = raw.split([';', '#']).next().unwrap_or("").trim();
        if let Some((label, rest)) = line.split_once(':') {
            let label = label.trim();
            if !is_ident(label) {
                return Err(err("bad label"));
            }
            if labels
                .insert(label.to_string(), addr_of(&out, items.len()))
                .is_some()
            {
                return Err(err("duplicate label"));
            }
            line = rest.trim();
        }
        if line.is_empty() {
            continue;
        }
        let (mn, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let args: Vec<&str> = args
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let mn = mn.to_ascii_lowercase();
        let nargs = |n: usize| {
            if args.len() == n {
                Ok(())
            } else {
                Err(err(&format!("{mn} takes {n} operands")))
            }
        };
        let reg = |s: &str| parse_reg(s).ok_or_else(|| err(&format!("bad register '{s}'")));
        let imm = |s: &str| parse_imm(s).ok_or_else(|| err(&format!("bad immediate '{s}'")));
        let mem = |s: &str| -> Result<(i16, u8), AsmError> {
            let (o, r) = s.split_once('(').ok_or_else(|| err("expected off(rN)"))?;
            let r = r.strip_suffix(')').ok_or_else(|| err("expected ')'"))?;
            let o = if o.trim().is_empty() {
                0
            } else {
                imm(o.trim())?
            };
            Ok((o, reg(r.trim())?))
        };
        let op = match mn.as_str() {
            ".org" => {
                nargs(1)?;
                if !items.is_empty() {
                    return Err(err(".org must precede code"));
                }
                let v = parse_u32(args[0]).ok_or_else(|| err("bad address"))?;
                if v % 4 != 0 {
                    return Err(err(".org must be 4-aligned"));
                }
                out.code_addr = v;
                continue;
            }
            ".entry" => {
                nargs(1)?;
                entry_label = Some((args[0].to_string(), ln));
                continue;
            }
            ".word" => {
                nargs(1)?;
                Pending::Done(Op::Illegal(
                    parse_u32(args[0]).ok_or_else(|| err("bad word"))?,
                ))
            }
            "halt" => {
                nargs(0)?;
                Pending::Done(Op::Halt)
            }
            "li" => {
                nargs(2)?;
                Pending::Done(Op::Li {
                    rd: reg(args[0])?,
                    imm: imm(args[1])?,
                })
            }
            "add" | "sub" | "and" | "xor" | "shl" | "shr" | "divu" => {
                nargs(3)?;
                let (rd, ra, rb) = (reg(args[0])?, reg(args[1])?, reg(args[2])?);
                Pending::Done(match mn.as_str() {
                    "add" => Op::Add { rd, ra, rb },
                    "sub" => Op::Sub { rd, ra, rb },
                    "and" => Op::And { rd, ra, rb },
                    "xor" => Op::Xor { rd, ra, rb },
                    "shl" => Op::Shl { rd, ra, rb },
                    "shr" => Op::Shr { rd, ra, rb },
                    _ => Op::Divu { rd, ra, rb },
                })
            }
            "addi" => {
                nargs(3)?;
                Pending::Done(Op::Addi {
                    rd: reg(args[0])?,
                    ra: reg(args[1])?,
                    imm: imm(args[2])?,
                })
            }
            "ldw" | "stw" | "ldb" => {
                nargs(2)?;
                let rd = reg(args[0])?;
                let (imm, ra) = mem(args[1])?;
                Pending::Done(match mn.as_str() {
                    "ldw" => Op::Ldw { rd, ra, imm },
                    "stw" => Op::Stw { rd, ra, imm },
                    _ => Op::Ldb { rd, ra, imm },
                })
            }
            "cmp" => {
                nargs(2)?;
                Pending::Done(Op::Cmp {
                    ra: reg(args[0])?,
                    rb: reg(args[1])?,
                })
            }
            "b" | "beq" | "bne" | "bltu" => {
                nargs(1)?;
                let cc = match mn.as_str() {
                    "b" => Cc::Al,
                    "beq" => Cc::Eq,
                    "bne" => Cc::Ne,
                    _ => Cc::Ltu,
                };
                Pending::Branch {
                    cc,
                    target: args[0].to_string(),
                    line: ln,
                }
            }
            _ => return Err(err(&format!("unknown mnemonic '{mn}'"))),
        };
        items.push(op);
    }

    for (n, it) in items.iter().enumerate() {
        let w = match it {
            Pending::Done(op) => encode(op),
            Pending::Branch { cc, target, line } => {
                let t = labels
                    .get(target)
                    .copied()
                    .or_else(|| parse_u32(target))
                    .ok_or(AsmError {
                        line: *line,
                        message: format!("unknown target '{target}'"),
                    })?;
                let pc = addr_of(&out, n);
                let delta = (t.wrapping_sub(pc.wrapping_add(4))) as i32;
                if delta % 4 != 0 || !(-(1 << 17)..(1 << 17)).contains(&delta) {
                    return Err(AsmError {
                        line: *line,
                        message: "branch target out of range".into(),
                    });
                }
                encode(&Op::B {
                    cc: *cc,
                    off: (delta / 4) as i16,
                })
            }
        };
        out.code.push(w);
    }
    out.entry = match entry_label {
        Some((l, line)) => *labels.get(&l).ok_or(AsmError {
            line,
            message: format!("unknown entry '{l}'"),
        })?,
        None => out.code_addr,
    };
    Ok(out)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

fn parse_reg(s: &str) -> Option<u8> {
    let n: u8 = s
        .strip_prefix('r')
        .or_else(|| s.strip_prefix('R'))?
        .parse()
        .ok()?;
    (n < 16).then_some(n)
}

fn parse_u32(s: &str) -> Option<u32> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn parse_imm(s: &str) -> Option<i16> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s),
    };
    let v = parse_u32(body)? as i64;
    let v = if neg { -v } else { v };
    if (-32768..=65535).contains(&v) {
        Some(v as u16 as i16)
    } else {
        None
    }
}

fn parse_string(s: &str) -> Result<Vec<u8>, String> {
    let inner = s
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .ok_or("string must be in double quotes")?;
    let mut out = Vec::new();
    let mut it = inner.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match it.next().ok_or("dangling backslash")? {
            'n' => out.push(b'\n'),
            't' => out.push(b'\t'),
            'r' => out.push(b'\r'),
            '0' => out.push(0),
            '\\' => out.push(b'\\'),
            '"' => out.push(b'"'),
            'x' => {
                let h: String = [it.next(), it.next()].iter().flatten().collect();
                out.push(u8::from_str_radix(&h, 16).map_err(|_| "bad \\x escape")?);
            }
            'u' => {
                if it.next() != Some('{') {
                    return Err("expected \\u{...}".into());
                }
                let h: String = it.by_ref().take_while(|&c| c != '}').collect();
                let cp = u32::from_str_radix(&h, 16).map_err(|_| "bad \\u escape")?;
                let ch = char::from_u32(cp).ok_or("invalid code point")?;
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            other => return Err(format!("unknown escape \\{other}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::{decode, disasm};

    #[test]
    fn assembles_and_disassembles() {
        let a = assemble(
            ".org 0x100\n.entry start\n.func helper\nstart: li r1, -3 ; c\n ldw r2, -4(r3)\nloop: addi r1, r1, 1\n bne loop\n halt\n.string \"a\\u{202e}b\\x00\"\n",
        )
        .unwrap();
        assert_eq!(a.entry, 0x100);
        assert_eq!(a.code_addr, 0x100);
        assert_eq!(a.symbols, vec![(0x100, b"helper".to_vec())]);
        assert_eq!(a.strings[0], "a\u{202e}b\0".as_bytes());
        let text: Vec<String> = a
            .code
            .iter()
            .enumerate()
            .map(|(i, w)| disasm(&decode(*w), 0x100 + 4 * i as u64))
            .collect();
        assert_eq!(
            text,
            [
                "li r1, -3",
                "ldw r2, -4(r3)",
                "addi r1, r1, 1",
                "bne 0x108",
                "halt"
            ]
        );
    }

    #[test]
    fn errors_have_lines() {
        assert_eq!(assemble("halt\nfoo r1").unwrap_err().line, 2);
        assert!(assemble("li r16, 1").is_err());
        assert!(assemble("b nowhere").is_err());
        assert!(assemble("li r1, 70000").is_err());
    }
}
