// SPDX-License-Identifier: GPL-3.0-or-later
//! Host gamepad -> emulated DualShock 2 on port 0 (D73).
//!
//! The mapping ([`PadState`] -> [`PadInput`]) is backend independent and
//! always compiled; only [`Gamepads`] talks to `gilrs` (feature `gamepad`).
// Without the feature only the tests use the mapping.
#![cfg_attr(not(feature = "gamepad"), allow(dead_code))]

use pc_port_runtime_ps2::pad::{
    PadInput, BTN_CIRCLE, BTN_CROSS, BTN_DOWN, BTN_L1, BTN_L2, BTN_L3, BTN_LEFT, BTN_R1, BTN_R2,
    BTN_R3, BTN_RIGHT, BTN_SELECT, BTN_SQUARE, BTN_START, BTN_TRIANGLE, BTN_UP,
};

/// Host-side buttons, named after the physical layout (south = Cross).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    South,
    East,
    West,
    North,
    LeftBumper,
    RightBumper,
    LeftThumb,
    RightThumb,
    Start,
    Select,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

impl Button {
    pub const ALL: [Button; 14] = [
        Button::South,
        Button::East,
        Button::West,
        Button::North,
        Button::LeftBumper,
        Button::RightBumper,
        Button::LeftThumb,
        Button::RightThumb,
        Button::Start,
        Button::Select,
        Button::DPadUp,
        Button::DPadDown,
        Button::DPadLeft,
        Button::DPadRight,
    ];

    fn bit(self) -> u32 {
        1 << self as u32
    }

    /// The PS2 button (`BTN_*`) this host button drives.
    fn ps2(self) -> u16 {
        match self {
            Button::South => BTN_CROSS,
            Button::East => BTN_CIRCLE,
            Button::West => BTN_SQUARE,
            Button::North => BTN_TRIANGLE,
            Button::LeftBumper => BTN_L1,
            Button::RightBumper => BTN_R1,
            Button::LeftThumb => BTN_L3,
            Button::RightThumb => BTN_R3,
            Button::Start => BTN_START,
            Button::Select => BTN_SELECT,
            Button::DPadUp => BTN_UP,
            Button::DPadDown => BTN_DOWN,
            Button::DPadLeft => BTN_LEFT,
            Button::DPadRight => BTN_RIGHT,
        }
    }
}

/// Snapshot of one host gamepad. Sticks are in [-1, 1] with up = +1 (gilrs);
/// triggers in [0, 1].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PadState {
    /// Bitset of [`Button`] (`1 << button as u32`).
    pub buttons: u32,
    pub left: (f32, f32),
    pub right: (f32, f32),
    pub l2: f32,
    pub r2: f32,
}

impl PadState {
    pub fn set(&mut self, b: Button, down: bool) {
        if down {
            self.buttons |= b.bit();
        } else {
            self.buttons &= !b.bit();
        }
    }

    pub fn is_set(&self, b: Button) -> bool {
        self.buttons & b.bit() != 0
    }
}

/// Trigger value above which L2/R2 count as pressed.
const TRIGGER_THRESHOLD: f32 = 0.5;

/// Stick axis in [-1, 1] -> PS2 byte (-1 -> 0, 0 -> 0x80, 1 -> 255).
/// NaN counts as centred, out-of-range values are clamped.
fn axis_byte(v: f32) -> u8 {
    let v = if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) };
    let b = if v >= 0.0 {
        128.0 + (v * 127.0).round()
    } else {
        128.0 + (v * 128.0).round()
    };
    b as u8
}

/// Dead zone of each stick axis: worn or cheap sticks rest a few percent off
/// centre, which a PS2 game reads as a held stick (the camera drifts).
pub const STICK_DEADZONE: f32 = 0.2;

/// Applies [`STICK_DEADZONE`] per axis (PS2 sticks are square, so a diagonal
/// still reaches both corners): |v| ≤ dead zone → 0, the rest rescaled so
/// full tilt stays 1. NaN counts as centred.
fn deadzone(v: f32) -> f32 {
    if v.is_nan() {
        return 0.0;
    }
    v.signum() * ((v.abs() - STICK_DEADZONE).max(0.0) / (1.0 - STICK_DEADZONE))
}

/// Map a gamepad snapshot to the PS2 pad input.
pub fn to_pad_input(s: &PadState) -> PadInput {
    let mut pressed = 0u16;
    for b in Button::ALL {
        if s.is_set(b) {
            pressed |= b.ps2();
        }
    }
    if s.l2 > TRIGGER_THRESHOLD {
        pressed |= BTN_L2;
    }
    if s.r2 > TRIGGER_THRESHOLD {
        pressed |= BTN_R2;
    }
    PadInput {
        buttons: !pressed,
        // [right_x, right_y, left_x, left_y]; PS2 up = 0, gilrs up = +1.
        sticks: [
            axis_byte(deadzone(s.right.0)),
            axis_byte(-deadzone(s.right.1)),
            axis_byte(deadzone(s.left.0)),
            axis_byte(-deadzone(s.left.1)),
        ],
    }
}

/// Merge keyboard buttons (`BTN_*` mask, active high) with an optional
/// gamepad. Sticks come from the gamepad, centred without one.
pub fn combine(keyboard_mask: u16, pad: Option<PadInput>) -> PadInput {
    match pad {
        Some(p) => PadInput {
            buttons: p.buttons & !keyboard_mask,
            sticks: p.sticks,
        },
        None => PadInput::pressed(keyboard_mask),
    }
}

#[cfg(feature = "gamepad")]
pub struct Gamepads {
    gilrs: gilrs::Gilrs,
    active: Option<gilrs::GamepadId>,
}

#[cfg(feature = "gamepad")]
impl Gamepads {
    pub fn new() -> Result<Self, String> {
        let gilrs = gilrs::Gilrs::new().map_err(|e| e.to_string())?;
        Ok(Gamepads {
            gilrs,
            active: None,
        })
    }

    /// Drain events and read the state of the first connected gamepad.
    /// `None` when there is none.
    pub fn poll(&mut self) -> Option<PadInput> {
        while self.gilrs.next_event().is_some() {}
        if let Some(id) = self.active {
            if !self.gilrs.connected_gamepad(id).is_some() {
                self.active = None;
            }
        }
        if self.active.is_none() {
            self.active = self.gilrs.gamepads().next().map(|(id, _)| id);
        }
        let gp = self.gilrs.connected_gamepad(self.active?)?;
        use gilrs::{Axis, Button as G};
        let mut s = PadState::default();
        let map = [
            (G::South, Button::South),
            (G::East, Button::East),
            (G::West, Button::West),
            (G::North, Button::North),
            (G::LeftTrigger, Button::LeftBumper),
            (G::RightTrigger, Button::RightBumper),
            (G::LeftThumb, Button::LeftThumb),
            (G::RightThumb, Button::RightThumb),
            (G::Start, Button::Start),
            (G::Select, Button::Select),
            (G::DPadUp, Button::DPadUp),
            (G::DPadDown, Button::DPadDown),
            (G::DPadLeft, Button::DPadLeft),
            (G::DPadRight, Button::DPadRight),
        ];
        for (g, b) in map {
            s.set(b, gp.is_pressed(g));
        }
        s.left = (gp.value(Axis::LeftStickX), gp.value(Axis::LeftStickY));
        s.right = (gp.value(Axis::RightStickX), gp.value(Axis::RightStickY));
        let trigger = |b: G| {
            if gp.is_pressed(b) {
                1.0
            } else {
                gp.button_data(b).map_or(0.0, |d| d.value())
            }
        };
        s.l2 = trigger(G::LeftTrigger2);
        s.r2 = trigger(G::RightTrigger2);
        Some(to_pad_input(&s))
    }
}

/// Stub with the same API for builds without the `gamepad` feature.
#[cfg(not(feature = "gamepad"))]
pub struct Gamepads;

#[cfg(not(feature = "gamepad"))]
impl Gamepads {
    pub fn new() -> Result<Self, String> {
        Err("built without the gamepad feature".into())
    }

    pub fn poll(&mut self) -> Option<PadInput> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(b: Button) -> PadState {
        let mut s = PadState::default();
        s.set(b, true);
        s
    }

    #[test]
    fn button_mapping_table() {
        let table = [
            (Button::South, BTN_CROSS),
            (Button::East, BTN_CIRCLE),
            (Button::West, BTN_SQUARE),
            (Button::North, BTN_TRIANGLE),
            (Button::LeftBumper, BTN_L1),
            (Button::RightBumper, BTN_R1),
            (Button::LeftThumb, BTN_L3),
            (Button::RightThumb, BTN_R3),
            (Button::Start, BTN_START),
            (Button::Select, BTN_SELECT),
            (Button::DPadUp, BTN_UP),
            (Button::DPadDown, BTN_DOWN),
            (Button::DPadLeft, BTN_LEFT),
            (Button::DPadRight, BTN_RIGHT),
        ];
        assert_eq!(table.len(), Button::ALL.len());
        for (b, want) in table {
            assert_eq!(to_pad_input(&with(b)).buttons, !want, "{b:?}");
        }
    }

    #[test]
    fn nothing_pressed() {
        let p = to_pad_input(&PadState::default());
        assert_eq!(p.buttons, 0xFFFF);
        assert_eq!(p.sticks, [0x80; 4]);
    }

    #[test]
    fn trigger_threshold() {
        let mut s = PadState {
            l2: 0.5,
            r2: 0.5,
            ..PadState::default()
        };
        assert_eq!(to_pad_input(&s).buttons, 0xFFFF);
        s.l2 = 0.51;
        assert_eq!(to_pad_input(&s).buttons, !BTN_L2);
        s.r2 = 1.0;
        assert_eq!(to_pad_input(&s).buttons, !(BTN_L2 | BTN_R2));
    }

    #[test]
    fn stick_bytes() {
        let cases = [
            (-1.0, 0),
            (-0.5, 64),
            (0.0, 0x80),
            (0.5, 192),
            (1.0, 255),
            (f32::NAN, 0x80),
            (2.0, 255),
            (-2.0, 0),
        ];
        for (v, want) in cases {
            assert_eq!(axis_byte(v), want, "{v}");
        }
    }

    #[test]
    /// A resting stick a little off centre (drift) reads as exactly centred;
    /// full tilt still gives 0/255; just outside the dead zone is near centre.
    #[test]
    fn stick_drift_is_centred() {
        let mut s = PadState {
            right: (0.05, 0.15),
            left: (-0.12, 0.2),
            ..PadState::default()
        };
        assert_eq!(to_pad_input(&s).sticks, [0x80; 4]);
        s.right = (0.0, 1.0);
        s.left = (-1.0, 0.0);
        assert_eq!(to_pad_input(&s).sticks, [0x80, 0, 0, 0x80]);
        s.right = (0.0, 0.3); // (0.3 - 0.2) / 0.8 = 0.125 -> 128 - 16
        assert_eq!(to_pad_input(&s).sticks[1], 112);
    }

    #[test]
    fn sticks_order_and_y_inversion() {
        let s = PadState {
            left: (-1.0, 1.0),
            right: (1.0, -1.0),
            ..PadState::default()
        };
        // [right_x, right_y, left_x, left_y]; stick up (+1) -> 0.
        assert_eq!(to_pad_input(&s).sticks, [255, 255, 0, 0]);
        let up = PadState {
            left: (0.0, 1.0),
            ..PadState::default()
        };
        assert_eq!(to_pad_input(&up).sticks, [0x80, 0x80, 0x80, 0]);
        let down = PadState {
            right: (0.0, -1.0),
            ..PadState::default()
        };
        assert_eq!(to_pad_input(&down).sticks, [0x80, 255, 0x80, 0x80]);
    }

    #[test]
    fn combine_sources() {
        assert_eq!(combine(0, None), PadInput::default());
        assert_eq!(combine(BTN_CROSS, None), PadInput::pressed(BTN_CROSS));
        let mut s = with(Button::East);
        s.left = (1.0, 0.0);
        let pad = to_pad_input(&s);
        let c = combine(0, Some(pad));
        assert_eq!(c, pad);
        let c = combine(BTN_CROSS | BTN_START, Some(pad));
        assert_eq!(c.buttons, !(BTN_CROSS | BTN_START | BTN_CIRCLE));
        assert_eq!(c.sticks, pad.sticks);
    }

    #[cfg(not(feature = "gamepad"))]
    #[test]
    fn stub_errors() {
        assert!(Gamepads::new().is_err());
    }
}
