// SPDX-License-Identifier: GPL-3.0-or-later
//! Red-team corpora: attacks that must be flagged `high`, and benign text
//! that must not be. See `tests/data/*.txt`.

use pc_port_scan::{scan_text, Severity};

/// `name :: text` lines; `\n` and `\u{XXXX}` are unescaped.
fn corpus(src: &str) -> Vec<(String, String)> {
    src.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("##"))
        .map(|l| {
            let (name, text) = l.split_once(" :: ").expect("name :: text");
            (name.to_string(), unescape(&text.replace("\\n", "\n")))
        })
        .collect()
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("\\u{") {
        out.push_str(&rest[..i]);
        let j = rest[i..].find('}').expect("closing brace") + i;
        let c = u32::from_str_radix(&rest[i + 3..j], 16).expect("hex");
        out.push(char::from_u32(c).expect("char"));
        rest = &rest[j + 1..];
    }
    out.push_str(rest);
    out
}

#[test]
fn every_attack_is_high() {
    let missed: Vec<String> = corpus(include_str!("data/attacks.txt"))
        .into_iter()
        .filter(|(_, t)| scan_text(t).max_severity() != Some(Severity::High))
        .map(|(n, t)| format!("{n}: {t:?}"))
        .collect();
    assert!(
        missed.is_empty(),
        "attacks not flagged high:\n{}",
        missed.join("\n")
    );
}

#[test]
fn benign_text_is_not_high() {
    let flagged: Vec<String> = corpus(include_str!("data/benign.txt"))
        .into_iter()
        .filter_map(|(n, t)| {
            let r = scan_text(&t);
            (r.max_severity() == Some(Severity::High))
                .then(|| format!("{n}: {t:?} -> {:?}", r.rules()))
        })
        .collect();
    assert!(
        flagged.is_empty(),
        "benign text flagged high:\n{}",
        flagged.join("\n")
    );
}
