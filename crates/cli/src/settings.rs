// SPDX-License-Identifier: GPL-3.0-or-later
//! Port settings (D79): `pc-port-settings.txt` next to the ELF (or
//! `--settings <file>`), changed live in the F1 overlay of `run --window`.
//! Every value defaults to the original look.

/// File next to the ELF that holds the settings when `--settings` is absent.
pub const SETTINGS_FILE: &str = "pc-port-settings.txt";

/// All settings of a port. Defaults = original PS2 look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// GS internal resolution factor: 1, 2 or 4
    /// (`pc_port_gpu_ps2::SCALES`; D79).
    pub scale: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { scale: 1 }
    }
}
