// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the IOP pad driver: the old `rom0:PADMAN` protocol (DECISIONS
//! D67) and the new-padman protocol (D73); one DualShock 2 per port.
//!
//! Protocol facts (server ids, command numbers, request/reply word offsets,
//! the 64-byte double-buffered DMA record) were read from ps2sdk's EE client
//! `ee/rpc/pad/src/libpad.c` (AFL-2.0, facts only, no code copied; see
//! CREDITS.md). The game's libpad calls RPC function 1 of server
//! [`SID_PAD`] with the command in word 0 of a 128-byte buffer and reads
//! the result back from the same buffer. The IOP side then DMAs a pad
//! record into the EE "pad area" every frame; libpad reads the copy with
//! the larger frame counter.

/// RPC server of the old padman. Our HLE answers every bind, so a libpad
/// that tries the new id [`SID_PAD_NEW`] first talks the new protocol; an
/// older libpad binds this one.
pub const SID_PAD: u32 = 0x8000_010F;
/// Second old-padman server (bound by `padInit`, never called by libpad).
pub const SID_PAD2: u32 = 0x8000_011F;
/// The only RPC function number libpad uses.
pub const PAD_RPC_FUNC: u32 = 1;

/// New-padman RPC servers (D73); a current libpad binds these first.
pub const SID_PAD_NEW: u32 = 0x8000_0100;
pub const SID_PAD2_NEW: u32 = 0x8000_0101;

/// New-padman commands (word 0 of the request, D73).
pub const NCMD_OPEN: u32 = 0x01;
pub const NCMD_SET_MMODE: u32 = 0x06;
pub const NCMD_SET_ACTDIR: u32 = 0x07;
pub const NCMD_SET_ACTALIGN: u32 = 0x08;
pub const NCMD_GET_BTNMASK: u32 = 0x09;
pub const NCMD_SET_BTNINFO: u32 = 0x0A;
pub const NCMD_SET_VREF: u32 = 0x0B;
pub const NCMD_GET_PORTMAX: u32 = 0x0C;
pub const NCMD_GET_SLOTMAX: u32 = 0x0D;
pub const NCMD_CLOSE: u32 = 0x0E;
pub const NCMD_END: u32 = 0x0F;
pub const NCMD_INIT: u32 = 0x10;
pub const NCMD_GET_MODVER: u32 = 0x12;
/// Module version answered to GET_MODVER (no fact; UNVERIFIED).
pub const NEW_MODVER: u32 = 0x0100;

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
/// DualShock 2 with button pressures switched on (type 7, 9 halfwords; D96).
pub const ID_DUALSHOCK2: u8 = 0x79;

/// `padGetButtonMask` answer of a pad with pressure-sensitive buttons (12
/// pressures + 6 button/stick bytes); libpad's `padInfoPressMode` tests for
/// exactly this value (D96).
pub const PRESSURE_MASK: u32 = 0x3FFFF;
/// `padSetButtonInfo` argument of `padEnterPressMode` (`padExitPressMode`: 0).
const PRESS_ON: u32 = 0xFFF;
/// Button bit of each pressure byte, in `padButtonStatus` order (data bytes
/// 8..20): right, left, up, down, triangle, circle, cross, square, L1, R1,
/// L2, R2.
pub const PRESSURE_ORDER: [u16; 12] = [
    0x0020, 0x0080, 0x0010, 0x0040, 0x1000, 0x2000, 0x4000, 0x8000, 0x0400, 0x0800, 0x0100, 0x0200,
];

/// Size of one DMA record (old padman) and of the reply buffer.
pub const RECORD_SIZE: u32 = 64;
/// Size of one `pad_data_new` record and of the `open_slot` status record.
pub const NEW_RECORD_SIZE: u32 = 128;
const REPLY_WORDS: usize = 32;
const MAX_OPEN: usize = 8;

/// Which padman protocol a pad was opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protocol {
    #[default]
    Old,
    New,
}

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
    pub proto: Protocol,
    /// `padSetMainMode` lock argument (new records carry it).
    pub lock: u8,
    /// Button pressures requested (`padEnterPressMode`, D96).
    pub pressure: bool,
}

impl OpenPad {
    /// Pressures are only sent in the DualShock main mode.
    fn sends_pressure(&self) -> bool {
        self.pressure && self.id == ID_DUALSHOCK
    }

    /// Controller id and data length of the records sent now.
    fn wire_id_len(&self) -> (u8, u32) {
        match self.id {
            ID_DUALSHOCK if self.pressure => (ID_DUALSHOCK2, 20),
            ID_DUALSHOCK => (ID_DUALSHOCK, 8),
            id => (id, 4),
        }
    }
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

/// Stick names accepted in a pad script (D77), as indices into
/// [`PadInput::sticks`] (`[right_x, right_y, left_x, left_y]`).
pub const STICK_NAMES: [(&str, usize); 4] = [("rx", 0), ("ry", 1), ("lx", 2), ("ly", 3)];

/// Parses one pad-script state (D77): `+`-joined tokens, each a button name
/// ([`parse_buttons`]), `none`, or `<stick>=<0..255>` with stick `lx`, `ly`,
/// `rx`, `ry` (0 = left/up, 128 = centre, 255 = right/down). The state is
/// complete: buttons not named are released, sticks not named are centred.
pub fn parse_pad_state(s: &str) -> Result<PadInput, String> {
    let mut pressed = 0u16;
    let mut sticks = [0x80u8; 4];
    let mut seen = [false; 4];
    for tok in s.split('+').map(str::trim) {
        if let Some((name, val)) = tok.split_once('=') {
            let i = STICK_NAMES
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
                .map(|&(_, i)| i)
                .ok_or_else(|| format!("unknown stick {name:?} (use lx, ly, rx, ry)"))?;
            if std::mem::replace(&mut seen[i], true) {
                return Err(format!("stick {name:?} given twice"));
            }
            sticks[i] = val
                .trim()
                .parse()
                .map_err(|_| format!("stick {tok:?}: value must be 0..255"))?;
        } else {
            pressed |= parse_buttons(tok)?;
        }
    }
    Ok(PadInput {
        buttons: !pressed,
        sticks,
    })
}

/// Formats a pad state in [`parse_pad_state`] syntax (`none`, `cross+l1`,
/// `lx=0+cross`; centred sticks are left out): the inverse of the parser,
/// used to record window input as a replayable script.
pub fn format_pad_state(p: &PadInput) -> String {
    let pressed = !p.buttons;
    let mut toks: Vec<String> = BUTTON_NAMES
        .iter()
        .filter(|&&(_, b)| pressed & b != 0)
        .map(|&(n, _)| n.to_string())
        .collect();
    for &(n, i) in &STICK_NAMES {
        if p.sticks[i] != 0x80 {
            toks.push(format!("{n}={}", p.sticks[i]));
        }
    }
    if toks.is_empty() {
        "none".into()
    } else {
        toks.join("+")
    }
}

/// A deterministic input script for port 0 (D71, sticks D77): at the start
/// of guest VSync `n` (counting from 1) the pad state becomes the event's
/// state (held buttons + stick positions) and stays until the next event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PadScript {
    /// `(vsync, state)`, strictly increasing vsync.
    pub events: Vec<(u64, PadInput)>,
}

impl PadScript {
    /// Parses `"<vsync>:<state>,…"`, e.g. `"600:cross,606:none,700:lx=0+square"`
    /// (state syntax: [`parse_pad_state`]).
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut events: Vec<(u64, PadInput)> = Vec::new();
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
            events.push((v, parse_pad_state(b)?));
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
                    writes.push(self.open_pad(port, slot, area, Protocol::Old));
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
            CMD_GET_BTNMASK => r[3] = self.button_mask(port, slot),
            // padSetButtonInfoResult: word 4; 1 = accepted.
            CMD_SET_BTNINFO => r[4] = self.set_button_info(port, slot, w(3)),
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
            CMD_SET_MMODE => r[5] = self.set_main_mode(port, slot, w(3), w(4)),
            // No actuators, no combinations.
            CMD_INFO_ACT | CMD_INFO_COMB => r[5] = 0,
            CMD_SET_ACTDIR | CMD_SET_ACTALIGN | CMD_SET_VREF => r[5] = 1,
            _ => r[3] = 0,
        }
        (r, writes)
    }

    /// One new-padman request (server [`SID_PAD_NEW`], D73). Mode and
    /// actuator queries are not RPCs in this protocol: libpad reads them
    /// from the pad record, so only commands that change state come here.
    pub fn call_new(&mut self, req: &[u32]) -> (Vec<u32>, Vec<(u32, Vec<u8>)>) {
        self.calls += 1;
        let w = |i: usize| req.get(i).copied().unwrap_or(0);
        let mut r: Vec<u32> = (0..REPLY_WORDS).map(w).collect();
        let mut writes = Vec::new();
        let (port, slot) = (w(1), w(2));
        match w(0) {
            // INIT: word 4 = EE address of the two `open_slot` records;
            // the newer frame wins, openSlots[port] bit slot = connected.
            NCMD_INIT => {
                let mut rec = vec![0u8; NEW_RECORD_SIZE as usize];
                rec[0..4].copy_from_slice(&1u32.to_le_bytes());
                rec[4..8].copy_from_slice(&1u32.to_le_bytes());
                rec[8..12].copy_from_slice(&1u32.to_le_bytes());
                writes.push((w(4), rec));
                r[3] = 1;
            }
            NCMD_GET_MODVER => r[3] = NEW_MODVER,
            // padOpenResult: result in word 3, IOP-side buffer in word 5.
            // The new client checks 64-byte alignment itself.
            NCMD_OPEN => {
                self.open.retain(|p| (p.port, p.slot) != (port, slot));
                if port < 2 && slot == 0 && self.open.len() < MAX_OPEN {
                    writes.push(self.open_pad(port, slot, w(4), Protocol::New));
                    r[3] = 1;
                } else {
                    r[3] = 0;
                }
                r[5] = 0;
            }
            NCMD_CLOSE => {
                self.open.retain(|p| (p.port, p.slot) != (port, slot));
                r[3] = 1;
            }
            NCMD_END => {
                self.open.clear();
                r[3] = 1;
            }
            NCMD_GET_PORTMAX => r[3] = 2,
            NCMD_GET_SLOTMAX => r[3] = 1,
            NCMD_GET_BTNMASK => r[3] = self.button_mask(port, slot),
            NCMD_SET_BTNINFO => r[4] = self.set_button_info(port, slot, w(3)),
            NCMD_SET_MMODE => r[5] = self.set_main_mode(port, slot, w(3), w(4)),
            NCMD_SET_ACTDIR | NCMD_SET_ACTALIGN | NCMD_SET_VREF => r[5] = 1,
            _ => r[3] = 0,
        }
        (r, writes)
    }

    /// Opens (port, slot) and returns its first record.
    fn open_pad(&mut self, port: u32, slot: u32, area: u32, proto: Protocol) -> (u32, Vec<u8>) {
        self.open.push(OpenPad {
            port,
            slot,
            area,
            frame: 0,
            id: ID_DIGITAL,
            proto,
            lock: 0,
            pressure: false,
        });
        let i = self.open.len() - 1;
        self.next_record(i)
    }

    /// `padSetMainMode`: mode 1 = DualShock (analog), else digital.
    /// Returns the reply's result word (0 = pad not open).
    fn set_main_mode(&mut self, port: u32, slot: u32, mode: u32, lock: u32) -> u32 {
        match self
            .open
            .iter_mut()
            .find(|p| (p.port, p.slot) == (port, slot))
        {
            Some(p) => {
                p.id = if mode == 1 { ID_DUALSHOCK } else { ID_DIGITAL };
                p.lock = lock as u8;
                p.pressure &= p.id == ID_DUALSHOCK;
                1
            }
            None => 0,
        }
    }

    /// `padGetButtonMask`: a DualShock 2 in its DualShock mode has pressure
    /// buttons; 0 in digital mode (UNVERIFIED) or for a pad not open (D96).
    fn button_mask(&self, port: u32, slot: u32) -> u32 {
        match self.find(port, slot) {
            Some(p) if p.id == ID_DUALSHOCK => PRESSURE_MASK,
            _ => 0,
        }
    }

    /// `padSetButtonInfo`: switches the pressure bytes on or off (D96).
    fn set_button_info(&mut self, port: u32, slot: u32, info: u32) -> u32 {
        match self
            .open
            .iter_mut()
            .find(|p| (p.port, p.slot) == (port, slot) && p.id == ID_DUALSHOCK)
        {
            Some(p) => {
                p.pressure = info & PRESS_ON == PRESS_ON;
                1
            }
            None => 0,
        }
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
        while let Some(&(v, state)) = self.script.events.get(self.script_pos) {
            if v > self.vsyncs {
                break;
            }
            self.input = state;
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
        let mut data = [0xFFu8; 32];
        data[0] = 0; // transfer ok
        let (id, len) = p.wire_id_len();
        data[1] = id;
        data[2..4].copy_from_slice(&input.buttons.to_le_bytes());
        data[4..8].copy_from_slice(&input.sticks);
        // A key is fully pressed or not at all.
        if p.sends_pressure() {
            for (b, bit) in data[8..20].iter_mut().zip(PRESSURE_ORDER) {
                *b = if input.buttons & bit == 0 { 0xFF } else { 0 };
            }
        }
        if p.proto == Protocol::New {
            return (
                p.area.wrapping_add(NEW_RECORD_SIZE * (p.frame & 1)),
                new_record(p, &data, len),
            );
        }
        let mut rec = vec![0u8; RECORD_SIZE as usize];
        // pad_data_old: frame u32 @0, state @4, reqState @5, ok @6,
        // data[32] @8, length u32 @40, model @46.
        rec[0..4].copy_from_slice(&p.frame.to_le_bytes());
        rec[4] = PAD_STATE_STABLE;
        rec[5] = PAD_RSTAT_COMPLETE;
        rec[6] = 1;
        rec[8..40].copy_from_slice(&data);
        rec[40..44].copy_from_slice(&len.to_le_bytes());
        rec[46] = 3; // model: DualShock 2 (libpad: 1, 2 or 3)
        let addr = p.area.wrapping_add(RECORD_SIZE * (p.frame & 1));
        (addr, rec)
    }
}

/// Builds a 128-byte `pad_data_new` record (D73 layout). libpad answers
/// `padInfoMode`/`padInfoAct` from these fields: currentTask must be 1,
/// modeConfig 2 (modes + actuator info), two modes {digital 4, DualShock 7}.
fn new_record(p: &OpenPad, data: &[u8; 32], len: u32) -> Vec<u8> {
    let mut rec = vec![0u8; NEW_RECORD_SIZE as usize];
    rec[0..32].copy_from_slice(data);
    // actDirData/actAlignData/actData stay 0 (no actuators).
    rec[80..82].copy_from_slice(&4u16.to_le_bytes());
    rec[82..84].copy_from_slice(&7u16.to_le_bytes());
    rec[88..92].copy_from_slice(&p.frame.to_le_bytes());
    // findPadRetries @92 = 0.
    rec[96..100].copy_from_slice(&len.to_le_bytes());
    rec[100] = 2; // modeConfig
    rec[101] = data[1]; // modeCurId
    rec[102] = 3; // model: DualShock 2
    rec[103] = 1; // buttonDataReady
    rec[104] = 2; // nrOfModes
    rec[105] = (p.id == ID_DUALSHOCK) as u8; // modeCurOffs
    rec[106] = 0; // nrOfActuators
    rec[109] = (p.id == ID_DUALSHOCK) as u8; // mode
    rec[110] = p.lock;
    rec[112] = PAD_STATE_STABLE;
    rec[113] = PAD_RSTAT_COMPLETE;
    rec[114] = 1; // currentTask
    rec
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(words: &[u32]) -> Vec<u32> {
        let mut v = words.to_vec();
        v.resize(32, 0);
        v
    }

    /// D96: TyraCraft reads "held" buttons from the pressure bytes. Without
    /// them libpad leaves stale bytes in the game's buffer, so every button
    /// looked held for ever (the player flew up by itself).
    #[test]
    fn pressure_mode_reports_held_buttons_and_their_release() {
        for new in [false, true] {
            let (open, mode, mask, info) = if new {
                (
                    NCMD_OPEN,
                    NCMD_SET_MMODE,
                    NCMD_GET_BTNMASK,
                    NCMD_SET_BTNINFO,
                )
            } else {
                (CMD_OPEN, CMD_SET_MMODE, CMD_GET_BTNMASK, CMD_SET_BTNINFO)
            };
            let mut p = Pads::default();
            let call = |p: &mut Pads, w: &[u32]| {
                if new {
                    p.call_new(&req(w)).0
                } else {
                    p.call(&req(w)).0
                }
            };
            let (off, len_at) = if new { (0, 96) } else { (8, 40) };
            call(&mut p, &[open, 0, 0, 0, 0x1000]);
            // Digital mode: no pressures.
            assert_eq!(call(&mut p, &[mask, 0, 0])[3], 0);
            assert_eq!(call(&mut p, &[info, 0, 0, 0xFFF])[4], 0);
            call(&mut p, &[mode, 0, 0, 1, 3]);
            assert_eq!(call(&mut p, &[mask, 0, 0])[3], 0x3FFFF);
            assert_eq!(call(&mut p, &[mask, 1, 0])[3], 0); // not open
            let rec = p.vsync()[0].1.clone();
            assert_eq!((rec[off + 1], rec[len_at]), (0x73, 8));
            assert_eq!(call(&mut p, &[info, 0, 0, 0xFFF])[4], 1);
            // One button at a time: exactly its pressure byte is 0xFF.
            for (i, name) in [
                "right", "left", "up", "down", "triangle", "circle", "cross", "square", "l1", "r1",
                "l2", "r2",
            ]
            .iter()
            .enumerate()
            {
                p.input = PadInput::pressed(parse_buttons(name).unwrap());
                let rec = p.vsync()[0].1.clone();
                assert_eq!((rec[off + 1], rec[len_at]), (0x79, 20), "{name}");
                let want: Vec<u8> = (0..12).map(|k| if k == i { 0xFF } else { 0 }).collect();
                assert_eq!(rec[off + 8..off + 20], want[..], "{name}");
            }
            p.input = PadInput::default();
            assert_eq!(p.vsync()[0].1[off + 8..off + 20], [0; 12]);
            // Exit press mode; digital mode also drops the pressures.
            assert_eq!(call(&mut p, &[info, 0, 0, 0])[4], 1);
            assert_eq!(p.vsync()[0].1[len_at], 8);
            call(&mut p, &[info, 0, 0, 0xFFF]);
            call(&mut p, &[mode, 0, 0, 0, 3]);
            assert_eq!(p.vsync()[0].1[len_at], 4);
        }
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
        let ev: Vec<(u64, u16)> = s.events.iter().map(|&(v, i)| (v, !i.buttons)).collect();
        assert_eq!(ev, vec![(600, 0x4000), (606, 0), (700, 0x4008)]);
        assert!(s.events.iter().all(|e| e.1.sticks == [0x80; 4]));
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

    #[test]
    fn script_stick_items() {
        // Known values: the state is complete, sticks default to centre.
        let s = PadScript::parse("10:lx=0+ly=255+cross, 20:RX=7+ry=128, 30:none").unwrap();
        let st = |i: usize| (!s.events[i].1.buttons, s.events[i].1.sticks);
        assert_eq!(st(0), (BTN_CROSS, [0x80, 0x80, 0, 255]));
        assert_eq!(st(1), (0, [7, 128, 0x80, 0x80]));
        assert_eq!(st(2), (0, [0x80; 4]));
        let st = parse_pad_state("square + lx = 200").unwrap();
        assert_eq!(
            (st.buttons, st.sticks),
            (!BTN_SQUARE, [0x80, 0x80, 200, 0x80])
        );
        for bad in [
            "5:lx=256",
            "5:lx=-1",
            "5:lx=",
            "5:zx=3",
            "5:lx=1+lx=2",
            "5:lx=0x10",
        ] {
            assert!(PadScript::parse(bad).is_err(), "{bad} accepted");
        }
    }

    #[test]
    fn script_sticks_reach_the_record_at_their_vsync() {
        let mut p = Pads {
            script: PadScript::parse("2:ly=0+cross,3:none").unwrap(),
            ..Pads::default()
        };
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        // Record bytes 12..16 = data bytes 4..8 = rx, ry, lx, ly.
        let sticks: Vec<[u8; 4]> = (0..3)
            .map(|_| p.vsync()[0].1[12..16].try_into().unwrap())
            .collect();
        assert_eq!(sticks, [[0x80; 4], [0x80, 0x80, 0x80, 0], [0x80; 4]]);
        assert_eq!(p.input, PadInput::default());
    }

    // ---- New-padman protocol (D73) -------------------------------------
    // An independent model of what libpad's new path reads, with the
    // `pad_data_new` field offsets written out from the struct order.

    /// EE memory as a sparse byte map, filled by the HLE's writes.
    #[derive(Default)]
    struct Ee(std::collections::HashMap<u32, u8>);

    impl Ee {
        fn apply(&mut self, writes: &[(u32, Vec<u8>)]) {
            for (a, d) in writes {
                for (k, b) in d.iter().enumerate() {
                    self.0.insert(a + k as u32, *b);
                }
            }
        }
        fn u8(&self, a: u32) -> u8 {
            self.0.get(&a).copied().unwrap_or(0)
        }
        fn u16(&self, a: u32) -> u16 {
            u16::from_le_bytes([self.u8(a), self.u8(a + 1)])
        }
        fn u32(&self, a: u32) -> u32 {
            u32::from_le_bytes([self.u8(a), self.u8(a + 1), self.u8(a + 2), self.u8(a + 3)])
        }
        /// padGetDmaStrNew: the record with the larger frame (u32 @ 88).
        fn newest(&self, area: u32) -> u32 {
            if self.u32(area + 88) < self.u32(area + 128 + 88) {
                area + 128
            } else {
                area
            }
        }
        /// padRead: `length` (@96) bytes of `data` (@0).
        fn read(&self, area: u32) -> Vec<u8> {
            let r = self.newest(area);
            (0..self.u32(r + 96)).map(|k| self.u8(r + k)).collect()
        }
        /// padGetState (new path): ERROR with retries → FINDPAD, STABLE
        /// with reqState BUSY (2) → EXECCMD (5).
        fn state(&self, area: u32) -> u8 {
            let r = self.newest(area);
            let (st, req) = (self.u8(r + 112), self.u8(r + 113));
            if st == 7 && self.u32(r + 92) != 0 {
                1
            } else if st == 6 && req == 2 {
                5
            } else {
                st
            }
        }
        /// padInfoMode (new path), read from the record only.
        fn info_mode(&self, area: u32, info: u32, index: i32) -> i32 {
            let r = self.newest(area);
            let (task, req) = (self.u8(r + 114), self.u8(r + 113));
            if task != 1 || req == 2 {
                return 0;
            }
            let (cfg, cur_id, nmodes, offs) = (
                self.u8(r + 100),
                self.u8(r + 101),
                self.u8(r + 104),
                self.u8(r + 105),
            );
            let table = |i: u8| self.u16(r + 80 + 2 * i as u32) as i32;
            match info {
                1 => {
                    if cur_id == 0xF3 {
                        0
                    } else {
                        (cur_id >> 4) as i32
                    }
                }
                2 => {
                    if cfg == task || offs >= 4 {
                        0
                    } else {
                        table(offs)
                    }
                }
                3 => {
                    if cfg == 0 {
                        0
                    } else {
                        offs as i32
                    }
                }
                4 if cfg != 0 => {
                    if index == -1 {
                        nmodes as i32
                    } else if index < nmodes as i32 && index <= 4 {
                        table(index as u8)
                    } else {
                        0
                    }
                }
                _ => 0,
            }
        }
        /// padInfoAct (new path): modeConfig < 2 → 0; -1 → actuator count.
        fn info_act(&self, area: u32, act: i32) -> i32 {
            let r = self.newest(area);
            if self.u8(r + 114) != 1 || self.u8(r + 100) < 2 {
                return 0;
            }
            let n = self.u8(r + 106) as i32;
            if act >= n {
                0
            } else if act == -1 {
                n
            } else {
                1
            }
        }
    }

    fn ncall(p: &mut Pads, ee: &mut Ee, words: &[u32]) -> Vec<u32> {
        let (r, w) = p.call_new(&req(words));
        ee.apply(&w);
        r
    }

    #[test]
    fn new_open_writes_a_record_libpad_reads_as_a_stable_digital_pad() {
        let (mut p, mut ee) = (Pads::default(), Ee::default());
        let area = 0x0010_0040;
        let r = ncall(&mut p, &mut ee, &[NCMD_OPEN, 0, 0, 0, area]);
        assert_eq!((r[3], r[5]), (1, 0));
        // frame 1 lands in the second 128-byte record.
        assert_eq!(ee.newest(area), area + 128);
        assert_eq!(ee.u32(area + 128 + 88), 1);
        assert_eq!(ee.state(area), PAD_STATE_STABLE);
        assert_eq!(ee.read(area), [0, 0x41, 0xFF, 0xFF]);
        assert_eq!(ee.info_mode(area, MODE_CUR_ID, 0), 4);
        assert_eq!(ee.info_mode(area, MODE_CUR_EXID, 0), 4);
        assert_eq!(ee.info_mode(area, MODE_CUR_OFFS, 0), 0);
        assert_eq!(ee.info_mode(area, MODE_TABLE, -1), 2);
        assert_eq!(ee.info_mode(area, MODE_TABLE, 0), 4);
        assert_eq!(ee.info_mode(area, MODE_TABLE, 1), 7);
        assert_eq!(ee.info_mode(area, MODE_TABLE, 2), 0);
        assert_eq!(ee.info_act(area, -1), 0);
        // The next VSync goes to the first record with frame 2.
        ee.apply(&p.vsync());
        assert_eq!((ee.newest(area), ee.u32(area + 88)), (area, 2));
    }

    #[test]
    fn new_dualshock_mode_and_buttons_reach_padread() {
        let (mut p, mut ee) = (Pads::default(), Ee::default());
        let area = 0x0020_0000;
        ncall(&mut p, &mut ee, &[NCMD_OPEN, 0, 0, 0, area]);
        let r = ncall(&mut p, &mut ee, &[NCMD_SET_MMODE, 0, 0, 1, 3]);
        assert_eq!(r[5], 1);
        p.input = PadInput {
            buttons: !(BTN_CROSS | BTN_START),
            sticks: [1, 2, 3, 4],
        };
        ee.apply(&p.vsync());
        assert_eq!(ee.read(area), [0, 0x73, 0xF7, 0xBF, 1, 2, 3, 4]);
        assert_eq!(ee.info_mode(area, MODE_CUR_ID, 0), 7);
        assert_eq!(ee.info_mode(area, MODE_CUR_EXID, 0), 7);
        assert_eq!(ee.info_mode(area, MODE_CUR_OFFS, 0), 1);
        let rec = ee.newest(area);
        assert_eq!((ee.u8(rec + 109), ee.u8(rec + 110)), (1, 3)); // mode, lock
                                                                  // Back to digital.
        ncall(&mut p, &mut ee, &[NCMD_SET_MMODE, 0, 0, 0, 0]);
        ee.apply(&p.vsync());
        assert_eq!(ee.read(area), [0, 0x41, 0xF7, 0xBF]);
        // Not open: refused.
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_SET_MMODE, 1, 0, 1, 0])[5], 0);
    }

    #[test]
    fn new_init_status_record_and_misc_commands() {
        let (mut p, mut ee) = (Pads::default(), Ee::default());
        let stat = 0x0030_0000;
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_INIT, 0, 0, 0, stat])[3], 1);
        // padGetConnection: openSlots[port] >> slot & 1 of the newest record.
        assert_eq!(ee.u32(stat), 1);
        assert_eq!((ee.u32(stat + 4), ee.u32(stat + 8)), (1, 1));
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_GET_MODVER])[3], NEW_MODVER);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_GET_PORTMAX])[3], 2);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_GET_SLOTMAX, 0])[3], 1);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_GET_BTNMASK, 0, 0])[3], 0);
        assert_eq!(
            ncall(&mut p, &mut ee, &[NCMD_SET_BTNINFO, 0, 0, 0xFFF])[4],
            0
        );
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_SET_ACTALIGN, 0, 0])[5], 1);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_OPEN, 2, 0, 0, 0x4000])[3], 0);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_OPEN, 0, 1, 0, 0x4000])[3], 0);
        ncall(&mut p, &mut ee, &[NCMD_OPEN, 0, 0, 0, 0x4000]);
        ncall(&mut p, &mut ee, &[NCMD_OPEN, 1, 0, 0, 0x5000]);
        assert_eq!(p.vsync().len(), 2);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_CLOSE, 0, 0, 0, 1])[3], 1);
        assert_eq!(p.vsync().len(), 1);
        assert_eq!(ncall(&mut p, &mut ee, &[NCMD_END])[3], 1);
        assert!(p.vsync().is_empty());
        // Old-protocol command numbers are unknown on the new server.
        assert_eq!(ncall(&mut p, &mut ee, &[CMD_GET_PORTMAX, 0, 0, 7])[3], 0);
    }

    #[test]
    fn old_and_new_pads_coexist_with_their_own_record_sizes() {
        let mut p = Pads::default();
        p.call(&req(&[CMD_OPEN, 0, 0, 0, 0x2000]));
        p.call_new(&req(&[NCMD_OPEN, 1, 0, 0, 0x3000]));
        let v = p.vsync();
        assert_eq!((v[0].0, v[0].1.len()), (0x2000, 64));
        assert_eq!((v[1].0, v[1].1.len()), (0x3000, 128));
        let v = p.vsync();
        assert_eq!((v[0].0, v[1].0), (0x2040, 0x3080));
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn format_round_trips_through_the_parser() {
        for text in [
            "none",
            "cross",
            "l1+r1",
            "lx=0+cross",
            "up+ry=255+ly=7",
            "start+square",
        ] {
            let p = parse_pad_state(text).unwrap();
            let f = format_pad_state(&p);
            assert_eq!(parse_pad_state(&f).unwrap(), p, "{text} -> {f}");
        }
        assert_eq!(format_pad_state(&PadInput::default()), "none");
        let p = parse_pad_state("cross+lx=0").unwrap();
        assert_eq!(format_pad_state(&p), "cross+lx=0");
    }
}
