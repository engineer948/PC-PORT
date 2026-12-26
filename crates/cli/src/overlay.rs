// SPDX-License-Identifier: GPL-3.0-or-later
//! F1 settings overlay of `run --window` (D79): menu state machine and
//! software drawing onto the RGBA frame (own 5×7 bitmap font).

use crate::settings::{
    cd_timing_str, Aspect, Renderer, Settings, Sharpness, TextureFilter, Upscale, CD_TIMINGS,
    SHARPNESS,
};
use pc_port_gpu_ps2::SCALES;

/// Keys the overlay understands (decoupled from winit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayKey {
    /// F1.
    Toggle,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Enter,
}

/// Maps a winit key code to an overlay key.
pub fn map_key(code: winit::keyboard::KeyCode) -> Option<OverlayKey> {
    use winit::keyboard::KeyCode as K;
    match code {
        K::F1 => Some(OverlayKey::Toggle),
        K::Escape => Some(OverlayKey::Escape),
        K::ArrowUp => Some(OverlayKey::Up),
        K::ArrowDown => Some(OverlayKey::Down),
        K::ArrowLeft => Some(OverlayKey::Left),
        K::ArrowRight => Some(OverlayKey::Right),
        K::Enter | K::NumpadEnter => Some(OverlayKey::Enter),
        _ => None,
    }
}

/// What a key press did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing for the overlay (closed: the game gets the key).
    None,
    Opened,
    /// A value changed: apply live.
    Applied(Settings),
    Closed {
        changed: bool,
        settings: Settings,
    },
}

/// One menu row: label plus how to read/write/format its value index.
struct Item {
    label: &'static str,
    count: fn() -> usize,
    get: fn(&Settings) -> usize,
    set: fn(&mut Settings, usize),
    text: fn(usize) -> String,
    /// Read at start only (D98): a change is saved but applies at the next start.
    restart: bool,
}

const ITEMS: &[Item] = &[
    Item {
        label: "Internal resolution",
        count: || SCALES.len(),
        get: |s| SCALES.iter().position(|&v| v == s.scale).unwrap_or(0),
        set: |s, i| s.scale = SCALES[i.min(SCALES.len() - 1)],
        text: |i| match SCALES.get(i) {
            Some(1) => "1x (native)".to_string(),
            Some(n) => format!("{n}x"),
            None => "?".to_string(),
        },
        restart: false,
    },
    Item {
        label: "Upscaling",
        count: || Upscale::ALL.len(),
        get: |s| index_of(&Upscale::ALL, s.upscale),
        set: |s, i| s.upscale = Upscale::ALL[i.min(Upscale::ALL.len() - 1)],
        text: |i| {
            match Upscale::ALL.get(i) {
                Some(Upscale::Nearest) => "Nearest",
                Some(Upscale::Linear) => "Bilinear",
                Some(Upscale::Fsr) => "FSR 1",
                None => "?",
            }
            .to_string()
        },
        restart: false,
    },
    Item {
        label: "FSR sharpness",
        count: || SHARPNESS.len(),
        get: |s| index_of(&SHARPNESS, s.sharpness),
        set: |s, i| s.sharpness = SHARPNESS[i.min(SHARPNESS.len() - 1)],
        text: |i| match SHARPNESS.get(i) {
            Some(Sharpness(0)) => "0 (sharpest)".to_string(),
            Some(v) => v.as_str().to_string(),
            None => "?".to_string(),
        },
        restart: false,
    },
    Item {
        label: "Aspect ratio",
        count: || Aspect::ALL.len(),
        get: |s| index_of(&Aspect::ALL, s.aspect),
        set: |s, i| s.aspect = Aspect::ALL[i.min(Aspect::ALL.len() - 1)],
        text: |i| {
            match Aspect::ALL.get(i) {
                Some(Aspect::Tv4x3) => "4:3",
                Some(Aspect::Wide16x9) => "16:9",
                Some(Aspect::Stretch) => "Stretch",
                Some(Aspect::Square) => "Square pixels",
                None => "?",
            }
            .to_string()
        },
        restart: false,
    },
    Item {
        label: "Texture filtering",
        count: || TextureFilter::ALL.len(),
        get: |s| index_of(&TextureFilter::ALL, s.texture_filter),
        set: |s, i| s.texture_filter = TextureFilter::ALL[i.min(TextureFilter::ALL.len() - 1)],
        text: |i| {
            match TextureFilter::ALL.get(i) {
                Some(TextureFilter::Original) => "Original",
                Some(TextureFilter::Bilinear) => "Bilinear",
                None => "?",
            }
            .to_string()
        },
        restart: false,
    },
    Item {
        label: "Frame limiter",
        count: || 2,
        get: |s| usize::from(!s.frame_limiter),
        set: |s, i| s.frame_limiter = i == 0,
        text: |i| if i == 0 { "On" } else { "Off" }.to_string(),
        restart: false,
    },
    Item {
        label: "Renderer",
        count: || Renderer::ALL.len(),
        get: |s| index_of(&Renderer::ALL, s.renderer),
        set: |s, i| s.renderer = Renderer::ALL[i.min(Renderer::ALL.len() - 1)],
        text: |i| {
            match Renderer::ALL.get(i) {
                Some(Renderer::Software) => "Software",
                Some(Renderer::Vulkan) => "Vulkan",
                None => "?",
            }
            .to_string()
        },
        restart: true,
    },
    Item {
        label: "Native code",
        count: || 2,
        get: |s| usize::from(s.native),
        set: |s, i| s.native = i == 1,
        text: |i| if i == 0 { "Off" } else { "On" }.to_string(),
        restart: true,
    },
    Item {
        label: "CD timing",
        count: || CD_TIMINGS.len(),
        get: |s| index_of(&CD_TIMINGS, s.cd_timing),
        set: |s, i| s.cd_timing = CD_TIMINGS[i.min(CD_TIMINGS.len() - 1)],
        text: |i| match CD_TIMINGS.get(i) {
            Some(t) if cd_timing_str(*t) == "real" => "Real".to_string(),
            Some(_) => "Instant".to_string(),
            None => "?".to_string(),
        },
        restart: true,
    },
];

fn index_of<T: PartialEq + Copy>(all: &[T], v: T) -> usize {
    all.iter().position(|&x| x == v).unwrap_or(0)
}

const RESTART_NOTE: &str = "Applies at next start";

const INFO_LINE: &str = "F1/Esc: close  Up/Down: select  Left/Right: change";

/// The overlay state.
#[derive(Debug, Clone)]
pub struct Overlay {
    open: bool,
    selected: usize,
    settings: Settings,
    changed: bool,
    message: Option<String>,
}

impl Overlay {
    pub fn new(settings: Settings) -> Self {
        Overlay {
            open: false,
            selected: 0,
            settings,
            changed: false,
            message: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    #[cfg_attr(not(test), allow(dead_code))] // item 17 reads it
    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// "Applies at next start" while the selected row is read at start only.
    pub fn restart_note(&self) -> Option<String> {
        ITEMS[self.selected]
            .restart
            .then(|| RESTART_NOTE.to_string())
    }

    /// Shows a line under the info lines (e.g. "saved to ..." or an error).
    pub fn set_message(&mut self, message: Option<String>) {
        self.message = message;
    }

    pub fn key(&mut self, key: OverlayKey) -> Action {
        if !self.open {
            if key == OverlayKey::Toggle {
                self.open = true;
                self.changed = false;
                return Action::Opened;
            }
            return Action::None;
        }
        match key {
            OverlayKey::Toggle | OverlayKey::Escape => {
                self.open = false;
                Action::Closed {
                    changed: self.changed,
                    settings: self.settings,
                }
            }
            OverlayKey::Up => {
                self.selected = (self.selected + ITEMS.len() - 1) % ITEMS.len();
                Action::None
            }
            OverlayKey::Down => {
                self.selected = (self.selected + 1) % ITEMS.len();
                Action::None
            }
            OverlayKey::Left => self.step(false, false),
            OverlayKey::Right => self.step(true, false),
            OverlayKey::Enter => self.step(true, true),
        }
    }

    fn step(&mut self, forward: bool, wrap: bool) -> Action {
        let item = &ITEMS[self.selected];
        let n = (item.count)();
        let cur = (item.get)(&self.settings);
        let next = match (forward, wrap) {
            (true, true) => (cur + 1) % n,
            (true, false) => (cur + 1).min(n - 1),
            (false, _) => cur.saturating_sub(1),
        };
        if next == cur {
            return Action::None;
        }
        (item.set)(&mut self.settings, next);
        self.changed = true;
        Action::Applied(self.settings)
    }

    /// Text lines under the items: (text). Message is capped to `cap` chars.
    fn footer(&self) -> Vec<String> {
        let mut v = vec![String::new(), INFO_LINE.to_string()];
        if ITEMS[self.selected].restart {
            v.push(RESTART_NOTE.to_string());
        }
        if self.settings.scale > 1 {
            let n = self.settings.scale;
            v.push(format!("Scale > 1 costs {n}*{n} times the GS drawing time"));
        }
        v
    }

    fn item_line(&self, i: usize) -> (String, String) {
        let item = &ITEMS[i];
        (
            format!("{}: ", item.label),
            (item.text)((item.get)(&self.settings)),
        )
    }

    /// Draws the overlay onto an RGBA8 frame; no-op when closed.
    pub fn draw(&self, rgba: &mut [u8], w: u32, h: u32) {
        if !self.open || w == 0 || h == 0 {
            return;
        }
        let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if rgba.len() < need {
            return;
        }
        let s = (h / 224).max(1) as i64;
        let footer = self.footer();
        // Width in characters.
        let mut chars = "PC-PORT SETTINGS".len().max(INFO_LINE.len());
        for i in 0..ITEMS.len() {
            let (l, v) = self.item_line(i);
            chars = chars.max(2 + l.len() + v.len());
        }
        for l in &footer {
            chars = chars.max(l.len());
        }
        let message = self
            .message
            .as_ref()
            .map(|m| m.chars().take(chars).collect::<String>());
        let rows = 1 + ITEMS.len() + footer.len() + usize::from(message.is_some());
        let pw = chars as i64 * 6 + 6; // font pixels: border 1 + padding 2 per side
        let ph = rows as i64 * 9 + 6;
        let mut fb = Frame {
            rgba,
            w: w as i64,
            h: h as i64,
        };
        let (ox, oy) = (8 * s, 8 * s);
        // Darken + border.
        for fy in 0..ph {
            for fx in 0..pw {
                let border = fx == 0 || fy == 0 || fx == pw - 1 || fy == ph - 1;
                if border {
                    fb.rect(ox + fx * s, oy + fy * s, s, [200, 200, 200]);
                } else {
                    fb.darken(ox + fx * s, oy + fy * s, s);
                }
            }
        }
        const WHITE: [u8; 3] = [255, 255, 255];
        const YELLOW: [u8; 3] = [255, 220, 0];
        let (tx, ty) = (ox + 3 * s, oy + 3 * s);
        let mut row = 0i64;
        let line = |fb: &mut Frame, col: i64, text: &str, color: [u8; 3], row: i64| {
            for (k, c) in text.chars().enumerate() {
                fb.glyph(
                    tx + (col + k as i64) * 6 * s,
                    ty + row * 9 * s,
                    s,
                    glyph(c),
                    color,
                );
            }
        };
        line(&mut fb, 0, "PC-PORT SETTINGS", WHITE, row);
        row += 1;
        for i in 0..ITEMS.len() {
            let (l, v) = self.item_line(i);
            let sel = i == self.selected;
            if sel {
                line(&mut fb, 0, ">", YELLOW, row);
            }
            line(&mut fb, 2, &l, WHITE, row);
            line(
                &mut fb,
                2 + l.len() as i64,
                &v,
                if sel { YELLOW } else { WHITE },
                row,
            );
            row += 1;
        }
        for l in &footer {
            line(&mut fb, 0, l, WHITE, row);
            row += 1;
        }
        if let Some(m) = &message {
            line(&mut fb, 0, m, WHITE, row);
        }
    }
}

/// Mutable view of an RGBA frame with clipped drawing.
struct Frame<'a> {
    rgba: &'a mut [u8],
    w: i64,
    h: i64,
}

impl Frame<'_> {
    /// Visits the clipped `s`×`s` block at (x, y).
    fn block(&mut self, x: i64, y: i64, s: i64, mut f: impl FnMut(&mut [u8])) {
        for py in y.max(0)..(y + s).min(self.h) {
            for px in x.max(0)..(x + s).min(self.w) {
                let o = ((py * self.w + px) * 4) as usize;
                f(&mut self.rgba[o..o + 4]);
            }
        }
    }

    fn rect(&mut self, x: i64, y: i64, s: i64, c: [u8; 3]) {
        self.block(x, y, s, |p| p[..3].copy_from_slice(&c));
    }

    fn darken(&mut self, x: i64, y: i64, s: i64) {
        self.block(x, y, s, |p| {
            for ch in &mut p[..3] {
                *ch >>= 2;
            }
        });
    }

    fn glyph(&mut self, x: i64, y: i64, s: i64, g: [u8; 7], c: [u8; 3]) {
        for (r, bits) in g.iter().enumerate() {
            for col in 0..5 {
                if bits >> (4 - col) & 1 != 0 {
                    self.rect(x + col * s, y + r as i64 * s, s, c);
                }
            }
        }
    }
}

const BOX: [u8; 7] = [0b11111; 7];

/// Glyph for a character (lower case aliases upper case; unknown = box).
fn glyph(c: char) -> [u8; 7] {
    let c = c.to_ascii_uppercase();
    FONT.iter().find(|(k, _)| *k == c).map_or(BOX, |(_, g)| *g)
}

/// 5×7 font, one `u8` per row, bit 4 = leftmost pixel.
#[rustfmt::skip]
const FONT: &[(char, [u8; 7])] = &[
    (' ', [0, 0, 0, 0, 0, 0, 0]),
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('B', [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110]),
    ('C', [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110]),
    ('D', [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100]),
    ('E', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111]),
    ('F', [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('G', [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111]),
    ('H', [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('I', [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('J', [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100]),
    ('K', [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('M', [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001]),
    ('N', [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001]),
    ('O', [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('P', [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000]),
    ('Q', [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('S', [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('T', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('V', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100]),
    ('W', [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001]),
    ('X', [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001]),
    ('Y', [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('Z', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111]),
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111]),
    ('3', [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
    ('6', [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100]),
    (':', [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100]),
    (',', [0, 0, 0, 0, 0b01100, 0b00100, 0b01000]),
    ('-', [0, 0, 0, 0b11111, 0, 0, 0]),
    ('+', [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0]),
    ('/', [0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000]),
    ('(', [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010]),
    (')', [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000]),
    ('<', [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010]),
    ('>', [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000]),
    ('=', [0, 0, 0b11111, 0, 0b11111, 0, 0]),
    ('%', [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011]),
    ('!', [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100]),
    ('?', [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100]),
    ('*', [0, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0]),
    ('#', [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_runtime_ps2::cdvd::CdTiming;

    fn ov() -> Overlay {
        Overlay::new(Settings::default())
    }

    fn opened() -> Overlay {
        let mut o = ov();
        assert_eq!(o.key(OverlayKey::Toggle), Action::Opened);
        o
    }

    fn sc(scale: u32) -> Settings {
        Settings {
            scale,
            ..Settings::default()
        }
    }

    #[test]
    fn open_close_and_escape() {
        let mut o = ov();
        assert!(!o.is_open());
        assert_eq!(o.key(OverlayKey::Toggle), Action::Opened);
        assert!(o.is_open());
        assert_eq!(
            o.key(OverlayKey::Toggle),
            Action::Closed {
                changed: false,
                settings: sc(1)
            }
        );
        assert!(!o.is_open());
        o.key(OverlayKey::Toggle);
        assert_eq!(
            o.key(OverlayKey::Escape),
            Action::Closed {
                changed: false,
                settings: sc(1)
            }
        );
    }

    #[test]
    fn closed_keys_pass_through() {
        let mut o = ov();
        for k in [
            OverlayKey::Escape,
            OverlayKey::Up,
            OverlayKey::Down,
            OverlayKey::Left,
            OverlayKey::Right,
            OverlayKey::Enter,
        ] {
            assert_eq!(o.key(k), Action::None);
            assert!(!o.is_open());
        }
        assert_eq!(o.settings(), sc(1));
    }

    #[test]
    fn up_down_wrap() {
        let mut o = opened();
        assert_eq!(o.selected, 0);
        assert_eq!(o.key(OverlayKey::Up), Action::None);
        assert_eq!(o.selected, ITEMS.len() - 1);
        assert_eq!(o.key(OverlayKey::Down), Action::None);
        assert_eq!(o.selected, 0);
        assert_eq!(o.key(OverlayKey::Down), Action::None);
        assert_eq!(o.selected, 1);
        assert!(ITEMS.len() >= 6);
        o.selected = ITEMS.len() - 1;
        o.key(OverlayKey::Down);
        assert_eq!(o.selected, 0);
    }

    fn select(o: &mut Overlay, row: usize) {
        while o.selected != row {
            o.key(OverlayKey::Down);
        }
    }

    #[test]
    fn each_row_changes_only_its_field() {
        let d = Settings::default();
        let expect: [Settings; 9] = [
            sc(2),
            Settings {
                upscale: Upscale::Linear,
                ..d
            },
            Settings {
                sharpness: SHARPNESS[2],
                ..d
            },
            Settings {
                aspect: Aspect::Wide16x9,
                ..d
            },
            Settings {
                texture_filter: TextureFilter::Bilinear,
                ..d
            },
            Settings {
                frame_limiter: false,
                ..d
            },
            Settings {
                renderer: Renderer::Vulkan,
                ..d
            },
            Settings { native: true, ..d },
            Settings {
                cd_timing: CdTiming::Instant,
                ..d
            },
        ];
        assert_eq!(ITEMS.len(), expect.len());
        for (row, want) in expect.iter().enumerate() {
            let mut o = opened();
            select(&mut o, row);
            assert_eq!(
                o.key(OverlayKey::Right),
                Action::Applied(*want),
                "row {row}"
            );
        }
    }

    #[test]
    fn every_row_cycles_all_values_and_back() {
        for (row, item) in ITEMS.iter().enumerate() {
            let mut o = opened();
            select(&mut o, row);
            let n = (item.count)();
            let start = (item.get)(&o.settings());
            let mut seen = vec![start];
            for _ in 1..n {
                assert!(matches!(o.key(OverlayKey::Enter), Action::Applied(_)));
                seen.push((item.get)(&o.settings()));
            }
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), n, "row {row}");
            // Enter wraps back to the start
            assert!(matches!(o.key(OverlayKey::Enter), Action::Applied(_)));
            assert_eq!((item.get)(&o.settings()), start, "row {row}");
            assert_eq!(o.settings(), Settings::default(), "row {row}");
        }
    }

    #[test]
    fn restart_rows_say_so() {
        let mut o = opened();
        // Live rows: no note.
        assert_eq!(o.restart_note(), None);
        assert!(!o.footer().iter().any(|l| l.contains("next start")));
        for (row, restart) in ITEMS.iter().map(|i| i.restart).enumerate() {
            let mut o = opened();
            select(&mut o, row);
            assert_eq!(o.restart_note().is_some(), restart, "row {row}");
            assert_eq!(
                o.footer()
                    .iter()
                    .any(|l| l.contains("Applies at next start")),
                restart,
                "row {row}"
            );
        }
        // Exactly the three start-only rows, last in the menu.
        let flags: Vec<bool> = ITEMS.iter().map(|i| i.restart).collect();
        assert_eq!(flags[..6], [false; 6]);
        assert_eq!(flags[6..], [true; 3]);
        // A restart row still reports Applied (saved by the window on close).
        select(&mut o, 7);
        assert!(matches!(o.key(OverlayKey::Right), Action::Applied(s) if s.native));
        assert_eq!(
            o.item_line(7),
            ("Native code: ".to_string(), "On".to_string())
        );
        select(&mut o, 8);
        assert_eq!(o.item_line(8).1, "Real");
        assert!(matches!(
            o.key(OverlayKey::Right),
            Action::Applied(s) if s.cd_timing == CdTiming::Instant
        ));
        assert_eq!(o.item_line(8).1, "Instant");
        assert_eq!(o.item_line(6).1, "Software");
    }

    #[test]
    fn sharpness_labels() {
        let t = ITEMS[2].text;
        assert_eq!(t(0), "0 (sharpest)");
        assert_eq!(t(1), "0.25");
        assert_eq!(t(4), "2");
    }

    #[test]
    fn full_menu_fits_frames() {
        for (w, h) in [(640u32, 448u32), (640, 224), (320, 240)] {
            let mut buf = vec![50u8; (w * h * 4) as usize];
            let mut o = opened();
            for _ in 0..3 {
                o.key(OverlayKey::Right);
            }
            o.set_message(Some("saved".into()));
            o.draw(&mut buf, w, h);
        }
        // 640x448: s = 2, rows = 1 + 6 + 3 (scale hint) + 1 message = 11 -> box 2*(11*9+6) high
        let (w, h) = (640u32, 448u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut o = opened();
        o.key(OverlayKey::Right);
        o.set_message(Some("m".into()));
        o.draw(&mut buf, w, h);
        let ph = (1 + ITEMS.len() + 3 + 1) as u32 * 9 + 6;
        assert!(16 + ph * 2 < h, "box {ph} too tall");
        // bottom border row of the box is drawn
        assert_eq!(px(&buf, w, 16, 16 + (ph - 1) * 2), [200, 200, 200, 0]);
    }

    #[test]
    fn left_right_clamped() {
        let mut o = opened();
        assert_eq!(o.key(OverlayKey::Left), Action::None);
        assert_eq!(o.key(OverlayKey::Right), Action::Applied(sc(2)));
        assert_eq!(o.key(OverlayKey::Right), Action::Applied(sc(4)));
        assert_eq!(o.key(OverlayKey::Right), Action::None);
        assert_eq!(o.settings(), sc(4));
        assert_eq!(o.key(OverlayKey::Left), Action::Applied(sc(2)));
        assert_eq!(o.key(OverlayKey::Left), Action::Applied(sc(1)));
        assert_eq!(o.key(OverlayKey::Left), Action::None);
    }

    #[test]
    fn enter_wraps() {
        let mut o = opened();
        assert_eq!(o.key(OverlayKey::Enter), Action::Applied(sc(2)));
        assert_eq!(o.key(OverlayKey::Enter), Action::Applied(sc(4)));
        assert_eq!(o.key(OverlayKey::Enter), Action::Applied(sc(1)));
    }

    #[test]
    fn closed_changed_flag() {
        let mut o = opened();
        o.key(OverlayKey::Right);
        assert_eq!(
            o.key(OverlayKey::Escape),
            Action::Closed {
                changed: true,
                settings: sc(2)
            }
        );
        // reopen: flag reset
        o.key(OverlayKey::Toggle);
        assert_eq!(
            o.key(OverlayKey::Toggle),
            Action::Closed {
                changed: false,
                settings: sc(2)
            }
        );
        // a change and back still counts as changed
        o.key(OverlayKey::Toggle);
        o.key(OverlayKey::Left);
        o.key(OverlayKey::Right);
        assert!(matches!(
            o.key(OverlayKey::Toggle),
            Action::Closed { changed: true, .. }
        ));
    }

    #[test]
    fn unknown_scale_starts_at_first() {
        let mut o = Overlay::new(sc(3));
        o.key(OverlayKey::Toggle);
        assert_eq!(o.key(OverlayKey::Right), Action::Applied(sc(2)));
    }

    #[test]
    fn map_keys() {
        use winit::keyboard::KeyCode as K;
        assert_eq!(map_key(K::F1), Some(OverlayKey::Toggle));
        assert_eq!(map_key(K::Escape), Some(OverlayKey::Escape));
        assert_eq!(map_key(K::ArrowUp), Some(OverlayKey::Up));
        assert_eq!(map_key(K::ArrowDown), Some(OverlayKey::Down));
        assert_eq!(map_key(K::ArrowLeft), Some(OverlayKey::Left));
        assert_eq!(map_key(K::ArrowRight), Some(OverlayKey::Right));
        assert_eq!(map_key(K::Enter), Some(OverlayKey::Enter));
        assert_eq!(map_key(K::NumpadEnter), Some(OverlayKey::Enter));
        assert_eq!(map_key(K::KeyA), None);
    }

    #[test]
    fn font_table_valid() {
        for (c, g) in FONT {
            assert!(g.iter().all(|r| *r < 32), "glyph {c:?} wider than 5 bits");
        }
        let chars: Vec<char> = ('A'..='Z')
            .chain('0'..='9')
            .chain(" :.,-+/()<>=%!?*#".chars())
            .collect();
        for &c in &chars {
            assert!(FONT.iter().any(|(k, _)| *k == c), "missing glyph {c:?}");
            assert_ne!(glyph(c), BOX, "{c:?} falls back to the box");
        }
        for (i, &a) in chars.iter().enumerate() {
            for &b in &chars[i + 1..] {
                assert_ne!(glyph(a), glyph(b), "{a:?} and {b:?} identical");
            }
        }
        assert_eq!(glyph('a'), glyph('A'));
        assert_eq!(glyph('x'), glyph('X'));
        assert_eq!(glyph('\u{1F600}'), BOX);
    }

    #[test]
    fn letter_l_exact_pixels() {
        let (w, h) = (5u32, 7u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut fb = Frame {
            rgba: &mut buf,
            w: w as i64,
            h: h as i64,
        };
        fb.glyph(0, 0, 1, glyph('L'), [255, 255, 255]);
        let mut white: Vec<(u32, u32)> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                if buf[o..o + 3] == [255, 255, 255] {
                    white.push((x, y));
                }
            }
        }
        let mut expect: Vec<(u32, u32)> = (0..7).map(|y| (0, y)).collect();
        expect.extend((1..5).map(|x| (x, 6)));
        expect.sort_by_key(|&(x, y)| (y, x));
        assert_eq!(white, expect);
    }

    #[test]
    fn closed_draw_is_noop() {
        let mut buf = vec![77u8; 640 * 448 * 4];
        let copy = buf.clone();
        ov().draw(&mut buf, 640, 448);
        assert_eq!(buf, copy);
    }

    fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * w + x) * 4) as usize;
        buf[o..o + 4].try_into().unwrap()
    }

    #[test]
    fn open_draw_darkens_panel_only() {
        let (w, h) = (640u32, 448u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for p in buf.as_chunks_mut::<4>().0.iter_mut() {
            p.copy_from_slice(&[200, 100, 50, 255]);
        }
        opened().draw(&mut buf, w, h);
        // s = 2: panel origin (16,16); this pixel is in the empty row gap
        assert_eq!(px(&buf, w, 30, 90), [50, 25, 12, 255]);
        assert_eq!(px(&buf, w, 5, 5), [200, 100, 50, 255]);
        assert_eq!(px(&buf, w, 600, 400), [200, 100, 50, 255]);
        // border (light) at the panel corner, 2x2 pixels
        assert_eq!(px(&buf, w, 16, 16), [200, 200, 200, 255]);
        assert_eq!(px(&buf, w, 17, 17), [200, 200, 200, 255]);
        assert_eq!(px(&buf, w, 18, 18)[..3], [50, 25, 12]);
        // a font pixel is 2x2: title 'P' top-left font pixel at (3,3) fp
        assert_eq!(px(&buf, w, 22, 22), [255, 255, 255, 255]);
        assert_eq!(px(&buf, w, 23, 23), [255, 255, 255, 255]);
        assert_eq!(px(&buf, w, 24, 22)[..3], [255, 255, 255]);
    }

    #[test]
    fn selected_value_is_yellow() {
        let (w, h) = (640u32, 448u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        opened().draw(&mut buf, w, h);
        let yellow = buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3] == [255, 220, 0])
            .count();
        assert!(yellow > 20);
    }

    #[test]
    fn hint_only_when_scaled() {
        let (w, h) = (640u32, 448u32);
        let count_white = |o: &Overlay| {
            let mut buf = vec![0u8; (w * h * 4) as usize];
            o.draw(&mut buf, w, h);
            buf.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] == [255; 3])
                .count()
        };
        let mut o = opened();
        let base = count_white(&o);
        o.key(OverlayKey::Right);
        assert!(count_white(&o) > base);
        assert_eq!(o.footer().len(), 3);
        assert!(o.footer()[2].contains("2*2"));
        o.set_message(Some("x".repeat(500)));
        let mut buf = vec![0u8; (w * h * 4) as usize];
        o.draw(&mut buf, w, h); // long message is capped, no panic
    }

    #[test]
    fn scale_follows_height() {
        // 4x frame (1792 high): s = 8; panel origin (64, 64)
        let (w, h) = (2560u32, 1792u32);
        let mut buf = vec![100u8; (w * h * 4) as usize];
        opened().draw(&mut buf, w, h);
        assert_eq!(px(&buf, w, 64, 64), [200, 200, 200, 100]);
        assert_eq!(px(&buf, w, 63, 64), [100, 100, 100, 100]);
    }

    #[test]
    fn tiny_and_short_buffers_do_not_panic() {
        for (w, h) in [(16u32, 16u32), (1, 1), (0, 0), (0, 5), (7, 0)] {
            let mut buf = vec![9u8; (w * h * 4) as usize];
            let mut o = opened();
            o.set_message(Some("hello".into()));
            o.draw(&mut buf, w, h);
            o.key(OverlayKey::Right);
            o.draw(&mut buf, w, h);
        }
        let mut short = vec![9u8; 100];
        let copy = short.clone();
        opened().draw(&mut short, 640, 448);
        assert_eq!(short, copy);
    }
}
