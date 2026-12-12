// SPDX-License-Identifier: GPL-3.0-or-later
//! Keyboard → pad mapping for `run --window` (D71). Physical keys, so the
//! bindings do not depend on the keyboard layout.

use pc_port_runtime_ps2::pad::*;
use winit::keyboard::KeyCode;

/// One-line key help printed when the window opens.
pub const HELP: &str = "keys: arrows = D-pad, X/Z/S/A = Cross/Circle/Square/Triangle, \
Enter = Start, Backspace = Select, Q/E = L1/R1, 1/3 = L2/R2";

/// The pad button bit a physical key is bound to.
pub fn button_for(code: KeyCode) -> Option<u16> {
    Some(match code {
        KeyCode::ArrowUp => BTN_UP,
        KeyCode::ArrowDown => BTN_DOWN,
        KeyCode::ArrowLeft => BTN_LEFT,
        KeyCode::ArrowRight => BTN_RIGHT,
        KeyCode::KeyX => BTN_CROSS,
        KeyCode::KeyZ => BTN_CIRCLE,
        KeyCode::KeyS => BTN_SQUARE,
        KeyCode::KeyA => BTN_TRIANGLE,
        KeyCode::Enter | KeyCode::NumpadEnter => BTN_START,
        KeyCode::Backspace => BTN_SELECT,
        KeyCode::KeyQ => BTN_L1,
        KeyCode::KeyE => BTN_R1,
        KeyCode::Digit1 => BTN_L2,
        KeyCode::Digit3 => BTN_R2,
        _ => return None,
    })
}

/// The bound keys currently held. The mask is computed from the set, so two
/// keys bound to one button keep it pressed until both are released.
#[derive(Default)]
pub struct HeldKeys {
    held: Vec<KeyCode>,
}

impl HeldKeys {
    pub fn press(&mut self, code: KeyCode) {
        if button_for(code).is_some() && !self.held.contains(&code) {
            self.held.push(code);
        }
    }

    pub fn release(&mut self, code: KeyCode) {
        self.held.retain(|&c| c != code);
    }

    pub fn clear(&mut self) {
        self.held.clear();
    }

    pub fn mask(&self) -> u16 {
        self.held
            .iter()
            .filter_map(|&c| button_for(c))
            .fold(0, |m, b| m | b)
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
            assert_eq!(button_for(k), Some(b), "{k:?}");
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
}
