// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the IOP pad driver (`rom0:PADMAN` protocol, DECISIONS D67): one
//! DualShock 2 per port, connected, no buttons pressed.
//!
//! Protocol facts (server ids, command numbers, request/reply word offsets,
//! the 64-byte double-buffered DMA record) were read from ps2sdk's EE client
//! `ee/rpc/pad/src/libpad.c` (AFL-2.0, facts only, no code copied; see
//! CREDITS.md). The game's libpad calls RPC function 1 of server
//! [`SID_PAD`] with the command in word 0 of a 128-byte buffer and reads
//! the result back from the same buffer. The IOP side then DMAs a pad
//! record into the EE "pad area" every frame; libpad reads the copy with
//! the larger frame counter.

/// RPC server of the old padman (the client binds it after the new id
/// 0x8000_0100 fails; our HLE answers every bind, the game picks its own).
pub const SID_PAD: u32 = 0x8000_010F;
/// Second old-padman server (bound by `padInit`, never called by libpad).
pub const SID_PAD2: u32 = 0x8000_011F;
/// The only RPC function number libpad uses.
pub const PAD_RPC_FUNC: u32 = 1;

pub const CMD_OPEN: u32 = 0x8000_0100;
pub const CMD_INFO_ACT: u32 = 0x8000_0102;
pub const CMD_INFO_COMB: u32 = 0x8000_0103;
pub const CMD_INFO_MODE: u32 = 0x8000_0104;
pub const CMD_SET_MMODE: u32 = 0x8000_0105;
pub const CMD_SET_ACTDIR: u32 = 0x8000_0106;
pub const CMD_SET_ACTALIGN: u32 = 0x8000_0107;
pub const CMD_GET_BTNMASK: u32 = 0x8000_0108;
pub const CMD_SET_BTNINFO: u32 = 0x8000_0109;
pub const CMD_SET_VREF: u32 = 0x8000_010A;
pub const CMD_GET_PORTMAX: u32 = 0x8000_010B;
pub const CMD_GET_SLOTMAX: u32 = 0x8000_010C;
pub const CMD_CLOSE: u32 = 0x8000_010D;
pub const CMD_END: u32 = 0x8000_010E;

/// Pad states / request states as libpad defines them.
pub const PAD_STATE_STABLE: u8 = 6;
pub const PAD_RSTAT_COMPLETE: u8 = 0;

/// `padInfoMode` selectors.
const MODE_CUR_ID: u32 = 1;
const MODE_CUR_EXID: u32 = 2;
const MODE_CUR_OFFS: u32 = 3;
const MODE_TABLE: u32 = 4;

/// Controller ids: digital (type 4, 1 halfword of buttons) and DualShock
/// (type 7, buttons + 2 sticks = 3 halfwords).
pub const ID_DIGITAL: u8 = 0x41;
pub const ID_DUALSHOCK: u8 = 0x73;

/// Size of one DMA record (old padman) and of the reply buffer.
pub const RECORD_SIZE: u32 = 64;
const REPLY_WORDS: usize = 32;
const MAX_OPEN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenPad {
    pub port: u32,
    pub slot: u32,
    /// EE address of the pad area (two records).
    pub area: u32,
    pub frame: u32,
    /// Current controller id ([`ID_DIGITAL`] until the game selects the
    /// DualShock main mode).
    pub id: u8,
}

/// Button state fed to the game (active-low bit mask as the pad sends it;
/// 0xFFFF = nothing pressed) and stick positions (0x80 = centre).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadInput {
    pub buttons: u16,
    pub sticks: [u8; 4],
}

impl Default for PadInput {
    fn default() -> Self {
        PadInput {
            buttons: 0xFFFF,
            sticks: [0x80; 4],
        }
    }
}

impl PadInput {
    /// Input with the buttons of `pressed` (a mask of `BTN_*` bits, active
    /// high) held down and the sticks centred.
    pub fn pressed(pressed: u16) -> Self {
        PadInput {
            buttons: !pressed,
            ..PadInput::default()
        }
    }
}

/// Button bits as libpad reports them (`PAD_*` in ps2sdk `libpad.h`): the
/// little-endian halfword of data bytes 2..4, active low on the wire.
pub const BTN_SELECT: u16 = 0x0001;
pub const BTN_L3: u16 = 0x0002;
pub const BTN_R3: u16 = 0x0004;
pub const BTN_START: u16 = 0x0008;
pub const BTN_UP: u16 = 0x0010;
pub const BTN_RIGHT: u16 = 0x0020;
pub const BTN_DOWN: u16 = 0x0040;
pub const BTN_LEFT: u16 = 0x0080;
pub const BTN_L2: u16 = 0x0100;
pub const BTN_R2: u16 = 0x0200;
pub const BTN_L1: u16 = 0x0400;
pub const BTN_R1: u16 = 0x0800;
pub const BTN_TRIANGLE: u16 = 0x1000;
pub const BTN_CIRCLE: u16 = 0x2000;
pub const BTN_CROSS: u16 = 0x4000;
pub const BTN_SQUARE: u16 = 0x8000;

/// Button names accepted by [`parse_buttons`] (lower case).
pub const BUTTON_NAMES: [(&str, u16); 16] = [
    ("select", BTN_SELECT),
    ("l3", BTN_L3),
    ("r3", BTN_R3),
    ("start", BTN_START),
    ("up", BTN_UP),
    ("right", BTN_RIGHT),
    ("down", BTN_DOWN),
    ("left", BTN_LEFT),
    ("l2", BTN_L2),
    ("r2", BTN_R2),
    ("l1", BTN_L1),
    ("r1", BTN_R1),
    ("triangle", BTN_TRIANGLE),
    ("circle", BTN_CIRCLE),
    ("cross", BTN_CROSS),
    ("square", BTN_SQUARE),
];

/// Parses `"cross+start"` (names joined by `+`, case-insensitive) or
/// `"none"` into a pressed-button mask.
pub fn parse_buttons(s: &str) -> Result<u16, String> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return Ok(0);
    }
    let mut mask = 0;
    for name in s.split('+') {
        let name = name.trim();
        let bit = BUTTON_NAMES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|&(_, b)| b)
            .ok_or_else(|| {
                format!(
                    "unknown pad button {name:?} (use none or {})",
                    BUTTON_NAMES.map(|(n, _)| n).join(", ")
                )
            })?;
        mask |= bit;
    }
    Ok(mask)
}

/// Most events a pad script may hold.
pub const MAX_SCRIPT_EVENTS: usize = 4096;

/// A deterministic button script for port 0 (D71): at the start of guest
/// VSync `n` (counting from 1) the held buttons become `pressed` and stay
/// until the next event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PadScript {
    /// `(vsync, pressed mask)`, strictly increasing vsync.
    pub events: Vec<(u64, u16)>,
}

impl PadScript {
    /// Parses `"<vsync>:<buttons>,…"`, e.g. `"600:cross,606:none"`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut events: Vec<(u64, u16)> = Vec::new();
        for item in s.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let (v, b) = item
                .split_once(':')
                .ok_or_else(|| format!("pad script item {item:?}: expected <vsync>:<buttons>"))?;
            let v: u64 = v
                .trim()
                .parse()
                .map_err(|_| format!("pad script item {item:?}: bad VSync number"))?;
            if v == 0 {
                return Err(format!("pad script item {item:?}: VSyncs count from 1"));
            }
            if events.last().is_some_and(|&(last, _)| v <= last) {
                return Err(format!(
                    "pad script item {item:?}: VSync numbers must increase"
                ));
            }
            if events.len() == MAX_SCRIPT_EVENTS {
                return Err(format!("pad script: more than {MAX_SCRIPT_EVENTS} events"));
            }
            events.push((v, parse_buttons(b)?));
        }
        if events.is_empty() {
            return Err("pad script is empty".into());
        }
        Ok(PadScript { events })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pads {
    pub open: Vec<OpenPad>,
    /// Input of port 0 (host keyboard/gamepad or the script); port 1 is a
    /// connected pad with nothing pressed.
    pub input: PadInput,
    /// Commands seen that we answer with a neutral default (for reports).
    pub calls: u64,
    /// Guest VSyncs seen so far ([`Pads::vsync`] calls).
    pub vsyncs: u64,
    /// Scripted input (overrides `input` from its first event on).
    pub script: PadScript,
    /// Next script event to apply.
    script_pos: usize,
}

impl Pads {
    /// One libpad request (`req` = the 128-byte buffer as words). Returns
    /// the reply buffer and EE writes to make (the first frame record of a
    /// newly opened pad).
    pub fn call(&mut self, req: &[u32]) -> (Vec<u32>, Vec<(u32, Vec<u8>)>) {
        self.calls += 1;
        let w = |i: usize| req.get(i).copied().unwrap_or(0);
        let mut r: Vec<u32> = (0..REPLY_WORDS).map(w).collect();
        let mut writes = Vec::new();
        let (port, slot) = (w(1), w(2));
        match w(0) {
            // padOpenResult: result in word 3, IOP-side buffer in word 5.
            CMD_OPEN => {
                let area = w(4);
                self.open.retain(|p| (p.port, p.slot) != (port, slot));
                if port < 2 && slot == 0 && self.open.len() < MAX_OPEN {
                    self.open.push(OpenPad {
                        port,
                        slot,
                        area,
                        frame: 0,
                        id: ID_DIGITAL,
                    });
                    let i = self.open.len() - 1;
                    writes.push(self.next_record(i));
                    r[3] = 1;
                } else {
                    r[3] = 0;
                }
                r[5] = 0;
            }
            CMD_CLOSE => {
                self.open.retain(|p| (p.port, p.slot) != (port, slot));
                r[3] = 1;
            }
            CMD_END => {
                self.open.clear();
                r[3] = 1;
            }
            CMD_GET_PORTMAX => r[3] = 2,
            CMD_GET_SLOTMAX => r[3] = 1,
            CMD_GET_BTNMASK => r[3] = 0,
            // padSetButtonInfoResult: word 4; 0 = no pressure mode.
            CMD_SET_BTNINFO => r[4] = 0,
            // padModeResult (word 5) for the mode/actuator queries.
            CMD_INFO_MODE => {
                let id = self.find(port, slot).map_or(ID_DIGITAL, |p| p.id);
                let (info, index) = (w(3), w(4) as i32);
                r[5] = match info {
                    MODE_CUR_ID => (id >> 4) as u32,
                    // The current mode's mode-table entry (libpad's new-padman
                    // path returns `modeTable[modeCurOffs]`); nonzero means a
                    // DualShock-class pad, which games check.
                    MODE_CUR_EXID => {
                        if id == ID_DUALSHOCK {
                            7
                        } else {
                            4
                        }
                    }
                    MODE_CUR_OFFS => (id == ID_DUALSHOCK) as u32,
                    MODE_TABLE => match index {
                        -1 => 2,
                        0 => 4,
                        1 => 7,
                        _ => 0,
                    },
                    _ => 0,
                };
            }
            CMD_SET_MMODE => {
                let mode = w(3);
                match self
                    .open
                    .iter_mut()
                    .find(|p| (p.port, p.slot) == (port, slot))
                {
                    Some(p) => {
                        p.id = if mode == 1 { ID_DUALSHOCK } else { ID_DIGITAL };
                        r[5] = 1;
                    }
                    None => r[5] = 0,
                }
            }
            // No actuators, no combinations.
            CMD_INFO_ACT | CMD_INFO_COMB => r[5] = 0,
            CMD_SET_ACTDIR | CMD_SET_ACTALIGN | CMD_SET_VREF => r[5] = 1,
            _ => r[3] = 0,
        }
        (r, writes)
    }

    /// State after an IOP reboot: the driver forgets its open pads; host
    /// input, the script and the VSync count are kept.
    pub fn after_iop_reboot(self) -> Self {
        Pads {
            input: self.input,
            vsyncs: self.vsyncs,
            script: self.script,
            script_pos: self.script_pos,
            ..Pads::default()
        }
    }

    fn find(&self, port: u32, slot: u32) -> Option<&OpenPad> {
        self.open.iter().find(|p| (p.port, p.slot) == (port, slot))
    }

    /// The per-frame IOP → EE DMA of every open pad (call at each VSync).
    /// Script events due at this VSync are applied first, so the record of
    /// VSync `n` already carries the buttons of an event at `n`.
    pub fn vsync(&mut self) -> Vec<(u32, Vec<u8>)> {
        self.vsyncs += 1;
        while let Some(&(v, pressed)) = self.script.events.get(self.script_pos) {
            if v > self.vsyncs {
                break;
            }
            self.input = PadInput::pressed(pressed);
            self.script_pos += 1;
        }
        (0..self.open.len()).map(|i| self.next_record(i)).collect()
    }

    /// Advances pad `i`'s frame counter and builds its next record, written
    /// to the other half of the double buffer.
    fn next_record(&mut self, i: usize) -> (u32, Vec<u8>) {
        let p = &mut self.open[i];
        let input = if p.port == 0 {
            self.input
        } else {
            PadInput::default()
        };
        p.frame = p.frame.wrapping_add(1);
        let mut rec = vec![0u8; RECORD_SIZE as usize];
        // pad_data_old: frame u32 @0, state @4, reqState @5, ok @6,
        // data[32] @8, length u32 @40, model @46.
        rec[0..4].copy_from_slice(&p.frame.to_le_bytes());
        rec[4] = PAD_STATE_STABLE;
        rec[5] = PAD_RSTAT_COMPLETE;
        rec[6] = 1;
        let mut data = [0xFFu8; 32];
        data[0] = 0; // transfer ok
        data[1] = p.id;
        data[2..4].copy_from_slice(&input.buttons.to_le_bytes());
        data[4..8].copy_from_slice(&input.sticks);
        rec[8..40].copy_from_slice(&data);
        let len: u32 = if p.id == ID_DUALSHOCK { 8 } else { 4 };
        rec[40..44].copy_from_slice(&len.to_le_bytes());
        rec[46] = 3; // model: DualShock 2 (libpad: 1, 2 or 3)
        let addr = p.area.wrapping_add(RECORD_SIZE * (p.frame & 1));
        (addr, rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(words: &[u32]) -> Vec<u32> {
        let mut v = words.to_vec();
        v.resize(32, 0);
        v
    }

    #[test]
    fn open_reports_success_and_writes_a_stable_record() {
        let mut p = Pads::default();
        let (r, w) = p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x0010_0040]));
        assert_eq!(r[3], 1);
        assert_eq!(w.len(), 1);
        let (addr, rec) = &w[0];
        // frame 1 → second record (the client's copies both start at 0).
        assert_eq!(*addr, 0x0010_0040 + 64);
        assert_eq!(u32::from_le_bytes(rec[0..4].try_into().unwrap()), 1);
        assert_eq!(rec[4], PAD_STATE_STABLE);
        assert_eq!(rec[5], PAD_RSTAT_COMPLETE);
        assert_eq!(&rec[8..12], &[0, 0x41, 0xFF, 0xFF]);
        assert_eq!(u32::from_le_bytes(rec[40..44].try_into().unwrap()), 4);
        // Next frame goes to the first record with a larger counter.
        let v = p.vsync();
        assert_eq!(v[0].0, 0x0010_0040);
        assert_eq!(v[0].1[0], 2);
    }

    #[test]
    fn mode_queries_and_dualshock_switch() {
        let mut p = Pads::default();
        p.call(&req(&[CMD_OPEN, 1, 0, 0, 0x2000]));
        let q = |p: &mut Pads, info, index: i32| {
            p.call(&req(&[CMD_INFO_MODE, 1, 0, info, index as u32])).0[5]
        };
        assert_eq!(q(&mut p, MODE_CUR_ID, 0), 4);
        assert_eq!(q(&mut p, MODE_CUR_EXID, 0), 4);
        assert_eq!(q(&mut p, MODE_TABLE, -1), 2);
        assert_eq!(q(&mut p, MODE_TABLE, 1), 7);
        assert_eq!(p.call(&req(&[CMD_SET_MMODE, 1, 0, 1, 3])).0[5], 1);
        assert_eq!(q(&mut p, MODE_CUR_ID, 0), 7);
        assert_eq!(q(&mut p, MODE_CUR_OFFS, 0), 1);
        assert_eq!(q(&mut p, MODE_CUR_EXID, 0), 7);
        let v = p.vsync();
        assert_eq!(
            &v[0].1[8..16],
            &[0, 0x73, 0xFF, 0xFF, 0x80, 0x80, 0x80, 0x80]
        );
        assert_eq!(v[0].1[40], 8);
        // Unopened pad: mode switch refused.
        assert_eq!(p.call(&req(&[CMD_SET_MMODE, 0, 0, 1, 3])).0[5], 0);
    }

    #[test]
    fn port_limits_close_and_end() {
        let mut p = Pads::default();
        assert_eq!(p.call(&req(&[CMD_GET_PORTMAX])).0[3], 2);
        assert_eq!(p.call(&req(&[CMD_GET_SLOTMAX, 0])).0[3], 1);
        assert_eq!(p.call(&req(&[CMD_OPEN, 2, 0, 0, 0x2000])).0[3], 0);
        assert_eq!(p.call(&req(&[CMD_OPEN, 0, 1, 0, 0x2000])).0[3], 0);
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        p.call(&req(&[CMD_OPEN, 1, 0, 0, 0x3000]));
        // Re-opening replaces, it does not duplicate.
        p.call(&req(&[CMD_OPEN, 1, 0, 0, 0x3000]));
        assert_eq!(p.vsync().len(), 2);
        p.call(&req(&[CMD_CLOSE, 0, 0]));
        assert_eq!(p.vsync().len(), 1);
        p.call(&req(&[CMD_END]));
        assert!(p.vsync().is_empty());
    }

    #[test]
    fn buttons_are_active_low_little_endian() {
        let mut p = Pads::default();
        p.input.buttons = !0x0008; // START pressed (bit 3)
        let (_, w) = p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        assert_eq!(&w[0].1[10..12], &[0xF7, 0xFF]);
    }

    #[test]
    fn button_names_parse_to_libpad_bits() {
        assert_eq!(parse_buttons("none"), Ok(0));
        assert_eq!(parse_buttons("cross"), Ok(0x4000));
        assert_eq!(parse_buttons("Start+UP"), Ok(0x0018));
        assert_eq!(parse_buttons(" l1 + r2 "), Ok(0x0600));
        assert_eq!(parse_buttons("select+square"), Ok(0x8001));
        assert!(parse_buttons("x").is_err());
        assert!(parse_buttons("cross+").is_err());
        // Every bit exactly once.
        let all = BUTTON_NAMES.iter().fold(0u32, |m, &(_, b)| {
            assert_eq!(m & b as u32, 0);
            m | b as u32
        });
        assert_eq!(all, 0xFFFF);
    }

    #[test]
    fn script_parsing_rules() {
        let s = PadScript::parse("600:cross, 606:none,700:start+cross").unwrap();
        assert_eq!(s.events, vec![(600, 0x4000), (606, 0), (700, 0x4008)]);
        assert!(PadScript::parse("").is_err());
        assert!(PadScript::parse("0:cross").is_err());
        assert!(PadScript::parse("5:cross,5:none").is_err());
        assert!(PadScript::parse("6:cross,5:none").is_err());
        assert!(PadScript::parse("5cross").is_err());
        assert!(PadScript::parse("-1:cross").is_err());
        assert!(PadScript::parse("5:jump").is_err());
        let long: Vec<String> = (1..=MAX_SCRIPT_EVENTS as u64 + 1)
            .map(|v| format!("{v}:none"))
            .collect();
        assert!(PadScript::parse(&long[..MAX_SCRIPT_EVENTS].join(",")).is_ok());
        assert!(PadScript::parse(&long.join(",")).is_err());
    }

    /// Buttons (bytes 10..12) of the record each VSync writes for port 0.
    fn buttons_per_vsync(p: &mut Pads, n: usize) -> Vec<u16> {
        (0..n)
            .map(|_| {
                let v = p.vsync();
                u16::from_le_bytes([v[0].1[10], v[0].1[11]])
            })
            .collect()
    }

    #[test]
    fn script_applies_at_the_start_of_its_vsync() {
        let mut p = Pads {
            script: PadScript::parse("3:cross,5:none,6:start").unwrap(),
            ..Pads::default()
        };
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        let b = buttons_per_vsync(&mut p, 7);
        //            vsync 1  2       3       4       5       6       7
        assert_eq!(b, [0xFFFF, 0xFFFF, 0xBFFF, 0xBFFF, 0xFFFF, 0xFFF7, 0xFFF7]);
        assert_eq!(p.vsyncs, 7);
    }

    #[test]
    fn script_counts_vsyncs_before_any_pad_is_open() {
        let mut p = Pads {
            script: PadScript::parse("2:circle,4:none").unwrap(),
            ..Pads::default()
        };
        assert!(p.vsync().is_empty());
        assert!(p.vsync().is_empty());
        assert!(p.vsync().is_empty());
        // VSync 3 passed with circle held; the open writes it at once.
        let (_, w) = p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        assert_eq!(&w[0].1[10..12], &[0xFF, 0xDF]);
        assert_eq!(buttons_per_vsync(&mut p, 1), [0xFFFF]);
    }

    #[test]
    fn input_reaches_port_0_only() {
        let mut p = Pads {
            input: PadInput::pressed(BTN_CROSS | BTN_LEFT),
            ..Pads::default()
        };
        p.call(&req(&[CMD_OPEN, 1, 0, 0, 0x3000]));
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        let v = p.vsync();
        assert_eq!(
            (v[0].0 & !0x7F, &v[0].1[10..12]),
            (0x3000, &[0xFF, 0xFF][..])
        );
        assert_eq!(
            (v[1].0 & !0x7F, &v[1].1[10..12]),
            (0x2000, &[0x7F, 0xBF][..])
        );
    }

    #[test]
    fn iop_reboot_keeps_host_input_and_script() {
        let mut p = Pads {
            script: PadScript::parse("2:cross,4:none").unwrap(),
            ..Pads::default()
        };
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        p.vsync();
        p.vsync(); // VSync 2: cross applied
        let mut p = p.after_iop_reboot();
        assert!(p.open.is_empty());
        assert_eq!((p.vsyncs, p.input.buttons), (2, !BTN_CROSS));
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        assert_eq!(buttons_per_vsync(&mut p, 2), [0xBFFF, 0xFFFF]); // VSync 3, 4
    }
}
