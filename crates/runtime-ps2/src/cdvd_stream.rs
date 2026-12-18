// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE of the EE CD stream (`sceCdSt*`, cdvdfsv NCMD 9 → cdvdstm), D92.
//!
//! Clean-room from public ps2sdk facts (command numbers, packet layout,
//! reply encoding); no ps2sdk code. The ring buffer is modelled, not stored:
//! sectors are read from the (read-only) image when the EE takes them.

use crate::cdvd::CdTiming;
use crate::iso9660::CdImage;

/// Stream sub-commands (send word 3).
pub const ST_START: u32 = 1;
pub const ST_READ: u32 = 2;
pub const ST_STOP: u32 = 3;
pub const ST_SEEK: u32 = 4;
pub const ST_INIT: u32 = 5;
pub const ST_STAT: u32 = 6;
pub const ST_PAUSE: u32 = 7;
pub const ST_RESUME: u32 = 8;
pub const ST_SEEKF: u32 = 9;
/// Error reported when the ring is empty at the end of the disc (UNVERIFIED).
pub const ERR_EOM: u32 = 0x38;

/// Stream state (lives in the IOP; reset with it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stream {}

/// Result of one stream call: the reply word and EE memory writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamReply {
    pub reply: u32,
    pub ee_writes: Vec<(u32, Vec<u8>)>,
}

impl Stream {
    /// Serves one NCMD 9 call at guest clock `now`. `args` = send data
    /// {lbn/size, sectors/banks, buf, cmd, rmode} (20 bytes, little-endian).
    pub fn call(
        &mut self,
        image: Option<&CdImage>,
        now: u64,
        timing: CdTiming,
        args: &[u8],
    ) -> StreamReply {
        let _ = (image, now, timing, args);
        todo!("D92 agent: stream model")
    }
}
