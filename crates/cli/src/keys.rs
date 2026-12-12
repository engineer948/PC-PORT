// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard → pad mapping for `run --window` (D71) and the key bindings file
//! (D73). Physical keys, so the bindings do not depend on the keyboard layout.

use pc_port_runtime_ps2::pad::*;
use winit::keyboard::KeyCode;

/// Largest bindings file accepted.
const MAX_BYTES: usize = 64 * 1024;
/// Most lines a bindings file may have.
const MAX_LINES: usize = 1000;

/// Key names (winit `KeyCode` variant names) accepted in a bindings file.
/// Also used to print names.
const KEY_NAMES: &[(&str, KeyCode)] = &[
    ("KeyA", KeyCode::KeyA),
    ("KeyB", KeyCode::KeyB),
    ("KeyC", KeyCode::KeyC),
    ("KeyD", KeyCode::KeyD),
    ("KeyE", KeyCode::KeyE),
    ("KeyF", KeyCode::KeyF),
    ("KeyG", KeyCode::KeyG),
    ("KeyH", KeyCode::KeyH),
    ("KeyI", KeyCode::KeyI),
    ("KeyJ", KeyCode::KeyJ),
    ("KeyK", KeyCode::KeyK),
    ("KeyL", KeyCode::KeyL),
    ("KeyM", KeyCode::KeyM),
    ("KeyN", KeyCode::KeyN),
    ("KeyO", KeyCode::KeyO),
    ("KeyP", KeyCode::KeyP),
    ("KeyQ", KeyCode::KeyQ),
    ("KeyR", KeyCode::KeyR),
    ("KeyS", KeyCode::KeyS),
    ("KeyT", KeyCode::KeyT),
    ("KeyU", KeyCode::KeyU),
    ("KeyV", KeyCode::KeyV),
    ("KeyW", KeyCode::KeyW),
    ("KeyX", KeyCode::KeyX),
    ("KeyY", KeyCode::KeyY),
    ("KeyZ", KeyCode::KeyZ),
    ("Digit0", KeyCode::Digit0),
    ("Digit1", KeyCode::Digit1),
    ("Digit2", KeyCode::Digit2),
    ("Digit3", KeyCode::Digit3),
    ("Digit4", KeyCode::Digit4),
    ("Digit5", KeyCode::Digit5),
    ("Digit6", KeyCode::Digit6),
    ("Digit7", KeyCode::Digit7),
    ("Digit8", KeyCode::Digit8),
    ("Digit9", KeyCode::Digit9),
    ("Numpad0", KeyCode::Numpad0),
    ("Numpad1", KeyCode::Numpad1),
    ("Numpad2", KeyCode::Numpad2),
    ("Numpad3", KeyCode::Numpad3),
    ("Numpad4", KeyCode::Numpad4),
    ("Numpad5", KeyCode::Numpad5),
    ("Numpad6", KeyCode::Numpad6),
    ("Numpad7", KeyCode::Numpad7),
    ("Numpad8", KeyCode::Numpad8),
    ("Numpad9", KeyCode::Numpad9),
    ("F1", KeyCode::F1),
    ("F2", KeyCode::F2),
    ("F3", KeyCode::F3),
    ("F4", KeyCode::F4),
    ("F5", KeyCode::F5),
    ("F6", KeyCode::F6),
    ("F7", KeyCode::F7),
    ("F8", KeyCode::F8),
    ("F9", KeyCode::F9),
    ("F10", KeyCode::F10),
    ("F11", KeyCode::F11),
    ("F12", KeyCode::F12),
    ("ArrowUp", KeyCode::ArrowUp),
    ("ArrowDown", KeyCode::ArrowDown),
    ("ArrowLeft", KeyCode::ArrowLeft),
    ("ArrowRight", KeyCode::ArrowRight),
    ("Enter", KeyCode::Enter),
    ("NumpadEnter", KeyCode::NumpadEnter),
    ("Backspace", KeyCode::Backspace),
    ("Space", KeyCode::Space),
    ("Tab", KeyCode::Tab),
    ("ShiftLeft", KeyCode::ShiftLeft),
    ("ShiftRight", KeyCode::ShiftRight),
    ("ControlLeft", KeyCode::ControlLeft),
    ("ControlRight", KeyCode::ControlRight),
    ("AltLeft", KeyCode::AltLeft),
    ("AltRight", KeyCode::AltRight),
    ("Comma", KeyCode::Comma),
    ("Period", KeyCode::Period),
    ("Slash", KeyCode::Slash),
    ("Semicolon", KeyCode::Semicolon),
    ("Quote", KeyCode::Quote),
    ("BracketLeft", KeyCode::BracketLeft),
    ("BracketRight", KeyCode::BracketRight),
    ("Minus", KeyCode::Minus),
    ("Equal", KeyCode::Equal),
    ("Backquote", KeyCode::Backquote),
    ("Backslash", KeyCode::Backslash),
    ("Escape", KeyCode::Escape),
    ("Home", KeyCode::Home),
    ("End", KeyCode::End),
    ("PageUp", KeyCode::PageUp),
    ("PageDown", KeyCode::PageDown),
    ("Insert", KeyCode::Insert),
    ("Delete", KeyCode::Delete),
];

fn key_name(code: KeyCode) -> Option<&'static str> {
    KEY_NAMES.iter().find(|&&(_, c)| c == code).map(|&(n, _)| n)
}

fn key_by_name(name: &str) -> Option<KeyCode> {
    KEY_NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, c)| c)
}

fn button_name(bit: u16) -> &'static str {
    BUTTON_NAMES
        .iter()
        .find(|&&(_, b)| b == bit)
        .map_or("?", |&(n, _)| n)
}

/// Which physical keys press which pad buttons. A key may press several
/// buttons and a button may have several keys.
#[derive(Clone, Debug)]
pub struct Bindings {
    keys: Vec<(KeyCode, u16)>,
}

impl Default for Bindings {
    /// The D71 defaults.
    fn default() -> Self {
        Bindings {
            keys: vec![
                (KeyCode::ArrowUp, BTN_UP),
                (KeyCode::ArrowDown, BTN_DOWN),
                (KeyCode::ArrowLeft, BTN_LEFT),
                (KeyCode::ArrowRight, BTN_RIGHT),
                (KeyCode::KeyX, BTN_CROSS),
                (KeyCode::KeyZ, BTN_CIRCLE),
                (KeyCode::KeyS, BTN_SQUARE),
                (KeyCode::KeyA, BTN_TRIANGLE),
                (KeyCode::Enter, BTN_START),
                (KeyCode::NumpadEnter, BTN_START),
                (KeyCode::Backspace, BTN_SELECT),
                (KeyCode::KeyQ, BTN_L1),
                (KeyCode::KeyE, BTN_R1),
                (KeyCode::Digit1, BTN_L2),
                (KeyCode::Digit3, BTN_R2),
            ],
        }
    }
}

impl PartialEq for Bindings {
    fn eq(&self, other: &Self) -> bool {
        self.canonical() == other.canonical()
    }
}

impl Bindings {
    /// Order-independent form, for comparing.
    fn canonical(&self) -> Vec<(u16, usize)> {
        let mut v: Vec<_> = self
            .keys
            .iter()
            .map(|&(c, b)| (b, KEY_NAMES.iter().position(|&(_, k)| k == c).unwrap_or(0)))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Parses a bindings file: `<button> = <Key>[, <Key>...]` per line,
    /// `#` comments. Buttons listed replace their default keys (nothing after
    /// `=` unbinds); unlisted buttons keep the defaults.
    pub fn parse(text: &str) -> Result<Bindings, String> {
        if text.len() > MAX_BYTES {
            return Err(format!(
                "file too large (more than {} KiB)",
                MAX_BYTES / 1024
            ));
        }
        let mut listed: Vec<(u16, Vec<KeyCode>)> = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            if n > MAX_LINES {
                return Err(format!("too many lines (more than {MAX_LINES})"));
            }
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (button, rest) = line
                .split_once('=')
                .ok_or_else(|| format!("line {n}: expected `button = Key, Key`"))?;
            let button = button.trim();
            let bit = BUTTON_NAMES
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(button))
                .map(|&(_, b)| b)
                .ok_or_else(|| {
                    format!(
                        "line {n}: unknown button {button:?} (use {})",
                        BUTTON_NAMES.map(|(n, _)| n).join(", ")
                    )
                })?;
            if listed.iter().any(|&(b, _)| b == bit) {
                return Err(format!(
                    "line {n}: button {} listed twice",
                    button_name(bit)
                ));
            }
            let mut codes = Vec::new();
            if !rest.trim().is_empty() {
                for name in rest.split(',') {
                    let name = name.trim();
                    if name.is_empty() {
                        return Err(format!("line {n}: empty key name"));
                    }
                    let code = key_by_name(name)
                        .ok_or_else(|| format!("line {n}: unknown key {name:?}"))?;
                    if !codes.contains(&code) {
                        codes.push(code);
                    }
                }
            }
            listed.push((bit, codes));
        }
        let mut keys: Vec<(KeyCode, u16)> = Bindings::default()
            .keys
            .into_iter()
            .filter(|&(_, b)| !listed.iter().any(|&(l, _)| l == b))
            .collect();
        for (bit, codes) in listed {
            keys.extend(codes.into_iter().map(|c| (c, bit)));
        }
        Ok(Bindings { keys })
    }

    /// The pad buttons a key presses (0 if unbound).
    pub fn mask_for(&self, code: KeyCode) -> u16 {
        self.keys
            .iter()
            .filter(|&&(c, _)| c == code)
            .fold(0, |m, &(_, b)| m | b)
    }

    /// A commented bindings file listing every button, which `parse` reads
    /// back to the same bindings.
    pub fn to_file_text(&self) -> String {
        let mut s = String::from(
            "# pc-port key bindings (pc-port run --window).\n\
# One line per button: <button> = <Key>[, <Key>...]\n\
# A listed button replaces its default keys; `button =` with no keys unbinds it.\n\
# Key names are physical keys (winit KeyCode names), e.g. ArrowUp, KeyX, Digit1, Enter, F1.\n\
# Save as pc-port-keys.txt next to the ELF, or pass --keys <file>.\n",
        );
        for &(name, bit) in &BUTTON_NAMES {
            let names: Vec<&str> = self
                .keys
                .iter()
                .filter(|&&(_, b)| b == bit)
                .filter_map(|&(c, _)| key_name(c))
                .collect();
            if names.is_empty() {
                s.push_str(&format!("{name} =\n"));
            } else {
                s.push_str(&format!("{name} = {}\n", names.join(", ")));
            }
        }
        s
    }

    /// One-line help printed when the window opens.
    pub fn help(&self) -> String {
        let parts: Vec<String> = BUTTON_NAMES
            .iter()
            .filter_map(|&(name, bit)| {
                let names: Vec<&str> = self
                    .keys
                    .iter()
                    .filter(|&&(_, b)| b == bit)
                    .filter_map(|&(c, _)| key_name(c))
                    .collect();
                (!names.is_empty()).then(|| format!("{name} = {}", names.join("/")))
            })
            .collect();
        format!("keys: {}", parts.join(", "))
    }
}

/// The bound keys currently held. The mask is computed from the set, so two
/// keys bound to one button keep it pressed until both are released.
#[derive(Default)]
pub struct HeldKeys {
    bindings: Bindings,
    /// Held keys and how many window chunks (guest VSyncs) have seen them.
    held: Vec<(KeyCode, u32)>,
    /// Released keys still shown until they were seen [`MIN_HOLD`] times.
    tapped: Vec<(KeyCode, u32)>,
}

/// A key press reaches the guest for at least this many chunks (= guest
/// VSyncs, 0.1 s of game time): at 1/10 speed a quick tap would otherwise
/// fall between two samples, or between two of the game's pad reads.
pub const MIN_HOLD: u32 = 6;

impl HeldKeys {
    pub fn new(bindings: Bindings) -> Self {
        HeldKeys {
            bindings,
            held: Vec::new(),
            tapped: Vec::new(),
        }
    }

    pub fn press(&mut self, code: KeyCode) {
        if self.bindings.mask_for(code) != 0 && !self.held.iter().any(|&(c, _)| c == code) {
            self.held.push((code, 0));
        }
    }

    pub fn release(&mut self, code: KeyCode) {
        if let Some(i) = self.held.iter().position(|&(c, _)| c == code) {
            let (_, seen) = self.held.remove(i);
            if seen < MIN_HOLD {
                self.tapped.retain(|&(c, _)| c != code);
                self.tapped.push((code, MIN_HOLD - seen));
            }
        }
    }

    /// Focus lost: everything is released at once (no stuck buttons).
    pub fn clear(&mut self) {
        self.held.clear();
        self.tapped.clear();
    }

    /// Buttons of the keys held right now.
    pub fn mask(&self) -> u16 {
        self.held
            .iter()
            .fold(0, |m, &(c, _)| m | self.bindings.mask_for(c))
    }

    /// The mask for the next chunk: held keys plus short taps that have not
    /// been shown for [`MIN_HOLD`] chunks yet. Call once per chunk.
    pub fn sample(&mut self) -> u16 {
        let m = self
            .tapped
            .iter()
            .fold(self.mask(), |m, &(c, _)| m | self.bindings.mask_for(c));
        for (_, seen) in &mut self.held {
            *seen = seen.saturating_add(1);
        }
        for (_, left) in &mut self.tapped {
            *left -= 1;
        }
        self.tapped.retain(|&(_, left)| left > 0);
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_binding() {
        let table = [
            (KeyCode::ArrowUp, BTN_UP),
            (KeyCode::ArrowDown, BTN_DOWN),
            (KeyCode::ArrowLeft, BTN_LEFT),
            (KeyCode::ArrowRight, BTN_RIGHT),
            (KeyCode::KeyX, BTN_CROSS),
            (KeyCode::KeyZ, BTN_CIRCLE),
            (KeyCode::KeyS, BTN_SQUARE),
            (KeyCode::KeyA, BTN_TRIANGLE),
            (KeyCode::Enter, BTN_START),
            (KeyCode::NumpadEnter, BTN_START),
            (KeyCode::Backspace, BTN_SELECT),
            (KeyCode::KeyQ, BTN_L1),
            (KeyCode::KeyE, BTN_R1),
            (KeyCode::Digit1, BTN_L2),
            (KeyCode::Digit3, BTN_R2),
        ];
        for (k, b) in table {
            assert_eq!(Bindings::default().mask_for(k), b, "{k:?}");
        }
    }

    #[test]
    fn two_keys_for_start() {
        let mut h = HeldKeys::default();
        h.press(KeyCode::Enter);
        h.press(KeyCode::NumpadEnter);
        assert_eq!(h.mask(), BTN_START);
        h.release(KeyCode::Enter);
        assert_eq!(h.mask(), BTN_START);
        h.release(KeyCode::NumpadEnter);
        assert_eq!(h.mask(), 0);
    }

    #[test]
    fn unbound_ignored_and_clear() {
        let mut h = HeldKeys::default();
        h.press(KeyCode::KeyP);
        assert_eq!(h.mask(), 0);
        h.press(KeyCode::KeyX);
        h.press(KeyCode::ArrowUp);
        assert_eq!(h.mask(), BTN_CROSS | BTN_UP);
        h.clear();
        assert_eq!(h.mask(), 0);
    }

    fn p(s: &str) -> Bindings {
        Bindings::parse(s).unwrap()
    }

    fn err(s: &str) -> String {
        Bindings::parse(s).unwrap_err()
    }

    #[test]
    fn empty_file_is_defaults() {
        assert_eq!(p(""), Bindings::default());
        assert_eq!(p("# only\n\n   \n"), Bindings::default());
    }

    #[test]
    fn listed_button_replaces_defaults() {
        let b = p("cross = KeyC\n");
        assert_eq!(b.mask_for(KeyCode::KeyC), BTN_CROSS);
        assert_eq!(b.mask_for(KeyCode::KeyX), 0);
        // others keep defaults
        assert_eq!(b.mask_for(KeyCode::KeyZ), BTN_CIRCLE);
        assert_eq!(b.mask_for(KeyCode::NumpadEnter), BTN_START);
    }

    #[test]
    fn unbind() {
        let b = p("start =\nselect = # nothing\n");
        assert_eq!(b.mask_for(KeyCode::Enter), 0);
        assert_eq!(b.mask_for(KeyCode::NumpadEnter), 0);
        assert_eq!(b.mask_for(KeyCode::Backspace), 0);
        assert_eq!(b.mask_for(KeyCode::KeyX), BTN_CROSS);
    }

    #[test]
    fn multi_key_and_shared_key() {
        let b = p("l1 = KeyQ, F1 ,Tab\nr1 = Tab\n");
        assert_eq!(b.mask_for(KeyCode::F1), BTN_L1);
        assert_eq!(b.mask_for(KeyCode::KeyQ), BTN_L1);
        assert_eq!(b.mask_for(KeyCode::Tab), BTN_L1 | BTN_R1);
        assert_eq!(b.mask_for(KeyCode::KeyE), 0);
        let mut h = HeldKeys::new(b);
        h.press(KeyCode::Tab);
        assert_eq!(h.mask(), BTN_L1 | BTN_R1);
        h.release(KeyCode::Tab);
        assert_eq!(h.mask(), 0);
    }

    #[test]
    fn case_comments_whitespace() {
        let b = p("  CROSS\t=  keyc , ARROWUP # why not\n# comment\nStArT = enter\n");
        assert_eq!(b.mask_for(KeyCode::KeyC), BTN_CROSS);
        assert_eq!(b.mask_for(KeyCode::ArrowUp), BTN_CROSS | BTN_UP);
        assert_eq!(b.mask_for(KeyCode::NumpadEnter), 0);
        assert_eq!(b.mask_for(KeyCode::Enter), BTN_START);
    }

    #[test]
    fn errors_name_the_line() {
        assert_eq!(
            err("cross = KeyX\ncross = KeyC\n"),
            "line 2: button cross listed twice"
        );
        assert_eq!(err("# c\n\ncross = Foo"), "line 3: unknown key \"Foo\"");
        assert!(err("jump = KeyX").starts_with("line 1: unknown button \"jump\""));
        assert!(err("cross KeyX").starts_with("line 1: expected"));
        assert_eq!(err("cross = KeyX,,KeyC"), "line 1: empty key name");
        assert_eq!(err("cross = KeyX,"), "line 1: empty key name");
    }

    #[test]
    fn limits() {
        let long = format!("# {}\n", "x".repeat(MAX_BYTES));
        assert!(err(&long).contains("too large"));
        let ok_lines = "\n".repeat(MAX_LINES);
        assert!(Bindings::parse(&ok_lines).is_ok());
        let many = "\n".repeat(MAX_LINES + 1);
        assert!(err(&many).contains("too many lines"));
    }

    #[test]
    fn round_trip() {
        let d = Bindings::default();
        assert_eq!(p(&d.to_file_text()), d);
        let c = p("cross = KeyC, Space\nstart =\nl1 = Tab\nr1 = Tab\n");
        assert_eq!(p(&c.to_file_text()), c);
        assert_ne!(c, d);
        let text = d.to_file_text();
        assert!(text.contains("cross = KeyX\n"));
        assert!(text.contains("l3 =\n"));
        assert_eq!(text.lines().filter(|l| !l.starts_with('#')).count(), 16);
    }

    #[test]
    fn key_table_names_unique_and_parse_back() {
        for (i, &(n, c)) in KEY_NAMES.iter().enumerate() {
            assert_eq!(key_by_name(n), Some(c), "{n}");
            assert_eq!(key_name(c), Some(n));
            assert!(KEY_NAMES[..i].iter().all(|&(m, d)| m != n && d != c), "{n}");
        }
    }

    #[test]
    fn help_lists_bound_buttons() {
        let h = Bindings::default().help();
        assert!(h.contains("cross = KeyX") && h.contains("start = Enter/NumpadEnter"));
        assert!(!p("start =").help().contains("start"));
    }

    #[test]
    fn short_tap_is_shown_for_min_hold_chunks() {
        let mut h = HeldKeys::default();
        // Press and release between two samples: still seen MIN_HOLD times.
        h.press(KeyCode::KeyX);
        h.release(KeyCode::KeyX);
        assert_eq!(h.mask(), 0);
        let seen: Vec<u16> = (0..MIN_HOLD + 2).map(|_| h.sample()).collect();
        let mut want = vec![BTN_CROSS; MIN_HOLD as usize];
        want.extend([0, 0]);
        assert_eq!(seen, want);
        // Held for 2 chunks, then released: 4 more chunks.
        h.press(KeyCode::KeyZ);
        assert_eq!((h.sample(), h.sample()), (BTN_CIRCLE, BTN_CIRCLE));
        h.release(KeyCode::KeyZ);
        let seen: Vec<u16> = (0..5).map(|_| h.sample()).collect();
        assert_eq!(seen, [BTN_CIRCLE, BTN_CIRCLE, BTN_CIRCLE, BTN_CIRCLE, 0]);
        // A long press ends exactly at release.
        h.press(KeyCode::KeyS);
        for _ in 0..MIN_HOLD {
            assert_eq!(h.sample(), BTN_SQUARE);
        }
        h.release(KeyCode::KeyS);
        assert_eq!(h.sample(), 0);
        // Focus loss drops taps too.
        h.press(KeyCode::KeyA);
        h.release(KeyCode::KeyA);
        h.clear();
        assert_eq!(h.sample(), 0);
    }
}
