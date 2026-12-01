// SPDX-License-Identifier: GPL-3.0-or-later
//! HLE IOP, step 1: the SIF command channel (DECISIONS D32).
//!
//! No IOP CPU runs. The EE sends command packets with `sceSifSetDma` to the
//! IOP command buffer; we decode them here and queue the IOP's answers. An
//! answer is delivered the way the hardware does it: the packet is written
//! into the EE's receive buffer and the EE program's own SIF0 DMAC handler
//! (registered with `AddDmacHandler`) is run as a nested guest call
//! ([`crate::deliver_iop_packets`]).
//!
//! Protocol facts (packet layout, command ids, sreg index) are from
//! ps2sdk's public headers and sources, AFL-2.0: facts only, no code copied
//! (CREDITS.md). Header (16 bytes): `psize:8 | dsize:24`, `dest`, `cid`, `opt`.

use std::collections::VecDeque;

pub const SIF_CMD_SYSTEM: u32 = 0x8000_0000;
pub const SIF_CMD_SET_SREG: u32 = SIF_CMD_SYSTEM | 1;
pub const SIF_CMD_INIT_CMD: u32 = SIF_CMD_SYSTEM | 2;
/// IOP reset/reboot request (`sceSifIopReset`); the module path in the
/// packet is not used by the HLE.
pub const SIF_CMD_RESET_CMD: u32 = SIF_CMD_SYSTEM | 3;
pub const SIF_CMD_RPC_END: u32 = SIF_CMD_SYSTEM | 8;
pub const SIF_CMD_RPC_BIND: u32 = SIF_CMD_SYSTEM | 9;
pub const SIF_CMD_RPC_CALL: u32 = SIF_CMD_SYSTEM | 10;
pub const SIF_SREG_RPCINIT: u32 = 0;
/// Placeholder IOP addresses handed out as RPC server handles / buffers
/// (IOP RAM is not modelled; the EE only stores and sends them back).
pub const HLE_SERVER_BASE: u32 = 0x0010_0000;
pub const HLE_SERVER_STRIDE: u32 = 0x1000;
const MAX_SERVERS: usize = 64;
const MAX_RPC_STATS: usize = 256;
/// DMAC channel of SIF0 (IOP → EE).
pub const DMAC_SIF0: u32 = 5;

/// Maximum queued IOP → EE packets / distinct unknown commands kept.
const MAX_PENDING: usize = 64;
const MAX_UNKNOWN: usize = 64;
/// Largest command packet accepted (the EE side copies at most 128 bytes).
pub const MAX_PACKET: usize = 128;

/// One IOP command id the HLE does not handle yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownCommand {
    pub cid: u32,
    pub count: u64,
}

/// Calls of one RPC function (`sid`, `func`) that no HLE server implements yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpcCall {
    pub sid: u32,
    pub func: u32,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HleIop {
    /// Server ids bound so far; index = handle slot.
    pub servers: Vec<u32>,
    /// Unimplemented RPC calls (sorted by first occurrence).
    pub rpc_calls: Vec<RpcCall>,
    /// EE receive buffer for IOP → EE packets (from SIF_CMD_INIT_CMD, opt 0).
    pub ee_pktbuf: Option<u32>,
    /// Answers waiting to be delivered to the EE.
    pub pending: VecDeque<Vec<u8>>,
    pub unknown: Vec<UnknownCommand>,
    /// SIF_CMD_SET_SREG(RPCINIT) was already sent.
    rpc_ready: bool,
    /// A reset was requested and the IOP has not come back yet.
    pub rebooting: bool,
    /// Completed IOP reboots.
    pub reboots: u32,
}

fn word(p: &[u8], i: usize) -> u32 {
    p.get(i * 4..i * 4 + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Builds an IOP → EE command packet (`payload` follows the 16-byte header).
pub fn packet(cid: u32, payload: &[u32]) -> Vec<u8> {
    let psize = 16 + 4 * payload.len() as u32;
    let mut v = Vec::with_capacity(psize as usize);
    for w in [psize & 0xFF, 0, cid, 0].iter().chain(payload) {
        v.extend_from_slice(&w.to_le_bytes());
    }
    v
}

impl HleIop {
    /// Handles one EE → IOP command packet (`p` = header + payload).
    pub fn command(&mut self, p: &[u8]) {
        let (cid, opt) = (word(p, 2), word(p, 3));
        match cid {
            // opt 0: sceSifInitCmd announces the EE receive buffer (word 4);
            // opt 1: sceSifInitRpc waits for SET_SREG(RPCINIT, 1), which the
            // IOP sends once its RPC layer is up (always, in the HLE).
            SIF_CMD_INIT_CMD if opt == 0 => self.ee_pktbuf = Some(word(p, 4)),
            SIF_CMD_RESET_CMD => self.rebooting = true,
            SIF_CMD_INIT_CMD => {
                if !self.rpc_ready {
                    self.rpc_ready = true;
                    self.send(packet(SIF_CMD_SET_SREG, &[SIF_SREG_RPCINIT, 1]));
                }
            }
            // Bind packet: rec_id, pkt_addr, rpc_id, cd, sid (words 4..=8).
            // Every server id is accepted with a placeholder handle so the
            // program goes on and its calls show up in the report.
            SIF_CMD_RPC_BIND => {
                let sid = word(p, 8);
                let slot = match self.servers.iter().position(|&s| s == sid) {
                    Some(i) => i,
                    None if self.servers.len() < MAX_SERVERS => {
                        self.servers.push(sid);
                        self.servers.len() - 1
                    }
                    None => return, // no answer: the EE keeps retrying
                };
                let sd = HLE_SERVER_BASE + HLE_SERVER_STRIDE * slot as u32;
                self.rpc_end(p, SIF_CMD_RPC_BIND, sd, sd + 0x100);
            }
            // Call packet: ..., cd, rpc_number, send_size, recvbuf,
            // recv_size, rmode, sd (words 7..=13). No HLE server exists yet:
            // the call is counted and finished without return data.
            SIF_CMD_RPC_CALL => {
                let sd = word(p, 13);
                let slot = sd.wrapping_sub(HLE_SERVER_BASE) / HLE_SERVER_STRIDE;
                let sid = self.servers.get(slot as usize).copied().unwrap_or(0);
                let func = word(p, 8);
                if let Some(c) = self
                    .rpc_calls
                    .iter_mut()
                    .find(|c| c.sid == sid && c.func == func)
                {
                    c.count += 1;
                } else if self.rpc_calls.len() < MAX_RPC_STATS {
                    self.rpc_calls.push(RpcCall {
                        sid,
                        func,
                        count: 1,
                    });
                }
                self.rpc_end(p, SIF_CMD_RPC_CALL, sd, 0);
            }
            _ => {
                if let Some(u) = self.unknown.iter_mut().find(|u| u.cid == cid) {
                    u.count += 1;
                } else if self.unknown.len() < MAX_UNKNOWN {
                    self.unknown.push(UnknownCommand { cid, count: 1 });
                }
            }
        }
    }

    /// SIF_CMD_RPC_END answering request `req`: rec_id, pkt_addr, rpc_id
    /// and cd are echoed, then the request's cid, the server and buffer.
    fn rpc_end(&mut self, req: &[u8], cid: u32, sd: u32, buf: u32) {
        let (rec, pkt, rpc, cd) = (word(req, 4), word(req, 5), word(req, 6), word(req, 7));
        self.send(packet(
            SIF_CMD_RPC_END,
            &[rec, pkt, rpc, cd, cid, sd, buf, 0],
        ));
    }

    /// The rebooted IOP forgets the EE buffer, its RPC state and bound
    /// servers; pending answers are dropped.
    pub fn finish_reboot(&mut self) {
        *self = HleIop {
            unknown: std::mem::take(&mut self.unknown),
            rpc_calls: std::mem::take(&mut self.rpc_calls),
            reboots: self.reboots + 1,
            ..HleIop::default()
        };
    }

    fn send(&mut self, p: Vec<u8>) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push_back(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(p: &[u8]) -> Vec<u32> {
        (0..p.len() / 4).map(|i| word(p, i)).collect()
    }

    #[test]
    fn init_cmd_records_buffer_then_rpc_init_answers_once() {
        let mut iop = HleIop::default();
        iop.command(&packet(SIF_CMD_INIT_CMD, &[0x0012_3440])); // opt 0
        assert_eq!(iop.ee_pktbuf, Some(0x0012_3440));
        assert!(iop.pending.is_empty());
        let mut rpc = packet(SIF_CMD_INIT_CMD, &[]);
        rpc[12] = 1; // opt = 1
        iop.command(&rpc);
        iop.command(&rpc);
        assert_eq!(iop.pending.len(), 1);
        assert_eq!(
            words(&iop.pending[0]),
            [24, 0, SIF_CMD_SET_SREG, 0, SIF_SREG_RPCINIT, 1]
        );
    }

    #[test]
    fn bind_gets_a_handle_and_calls_are_counted() {
        let mut iop = HleIop::default();
        // rec_id, pkt_addr, rpc_id, cd, sid
        iop.command(&packet(
            SIF_CMD_RPC_BIND,
            &[7, 0x500, 3, 0x600, 0x8000_0001],
        ));
        iop.command(&packet(
            SIF_CMD_RPC_BIND,
            &[8, 0x500, 4, 0x700, 0x8000_0006],
        ));
        let end = words(&iop.pending.pop_front().unwrap());
        let sd = HLE_SERVER_BASE;
        assert_eq!(
            end,
            [
                48,
                0,
                SIF_CMD_RPC_END,
                0,
                7,
                0x500,
                3,
                0x600,
                SIF_CMD_RPC_BIND,
                sd,
                sd + 0x100,
                0
            ]
        );
        let sd2 = words(&iop.pending.pop_front().unwrap())[9];
        assert_eq!(sd2, HLE_SERVER_BASE + HLE_SERVER_STRIDE);
        // cd, rpc_number 2, send_size, recvbuf, recv_size, rmode, sd
        let call = packet(SIF_CMD_RPC_CALL, &[1, 2, 3, 0x600, 2, 0, 0, 0, 0, sd2]);
        iop.command(&call);
        iop.command(&call);
        assert_eq!(
            iop.rpc_calls,
            [RpcCall {
                sid: 0x8000_0006,
                func: 2,
                count: 2
            }]
        );
        assert_eq!(words(&iop.pending[0])[8], SIF_CMD_RPC_CALL);
        iop.command(&packet(0x1234, &[]));
        assert_eq!(
            iop.unknown,
            [UnknownCommand {
                cid: 0x1234,
                count: 1
            }]
        );
    }
}
