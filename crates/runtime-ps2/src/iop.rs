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

use crate::fileio::{
    HostFiles, FIO_F_CLOSE, FIO_F_DCLOSE, FIO_F_DOPEN, FIO_F_DREAD, FIO_F_GETSTAT, FIO_F_LSEEK,
    FIO_F_MKDIR, FIO_F_OPEN, FIO_F_READ, FIO_F_REMOVE, FIO_F_RMDIR, FIO_F_WRITE, FIO_PATH_MAX,
    SID_CD_SCMD, SID_FILEIO,
};

pub const SIF_CMD_SYSTEM: u32 = 0x8000_0000;
pub const SIF_CMD_SET_SREG: u32 = SIF_CMD_SYSTEM | 1;
pub const SIF_CMD_INIT_CMD: u32 = SIF_CMD_SYSTEM | 2;
/// IOP reset/reboot request (`sceSifIopReset`); the HLE only reads the
/// `IOPRPnnn` image name in its argument string (D108).
pub const SIF_CMD_RESET_CMD: u32 = SIF_CMD_SYSTEM | 3;
pub const SIF_CMD_RPC_END: u32 = SIF_CMD_SYSTEM | 8;
pub const SIF_CMD_RPC_BIND: u32 = SIF_CMD_SYSTEM | 9;
pub const SIF_CMD_RPC_CALL: u32 = SIF_CMD_SYSTEM | 10;
/// `sceSifGetOtherData`: the EE asks the IOP to copy IOP memory to the EE.
pub const SIF_CMD_RPC_RDATA: u32 = SIF_CMD_SYSTEM | 12;
pub const SIF_SREG_RPCINIT: u32 = 0;
/// Placeholder IOP addresses handed out as RPC server handles / buffers
/// (IOP RAM is not modelled; the EE only stores and sends them back).
/// Server `n` gets `sd = BASE + n * STRIDE`; its receive buffer (where the
/// EE's send data lands) is `sd + 0x100` .. `sd + STRIDE` in IOP RAM.
pub const HLE_SERVER_BASE: u32 = 0x001C_0000;
pub const HLE_SERVER_STRIDE: u32 = 0x1000;
const MAX_SERVERS: usize = 64;
/// IOP RAM (2 MiB). Only data the EE sends there is stored; no IOP code runs.
pub const IOP_RAM_SIZE: usize = 2 << 20;
/// HLE IOP heap (`SifAllocIopHeap`): below the server area.
pub const IOP_HEAP_BASE: u32 = 0x0002_0000;
pub const IOP_HEAP_END: u32 = HLE_SERVER_BASE;
const MAX_HEAP_BLOCKS: usize = 1024;
const MAX_MODULES: usize = 256;
/// Longest module name / path kept for the report.
const MAX_MODULE_NAME: usize = 64;

/// RPC server ids and function numbers (ps2sdk `loadfile.c`, `iopheap.c`,
/// `loadfile-common.h`; facts only).
pub const SID_LOADFILE: u32 = 0x8000_0006;
pub const SID_IOPHEAP: u32 = 0x8000_0003;
pub const LF_F_MOD_LOAD: u32 = 0;
pub const LF_F_MOD_BUF_LOAD: u32 = 6;
/// `LF_F_GET_VERSION` (ps2sdk `loadfile.c`, facts only) and the answer of
/// the boot ROM's LOADFILE (D108): "3000". Sony's EE loadfile client refuses
/// to load modules when the word is not its own version; a disc that talks
/// to the ROM LOADFILE before any IOP reboot needs "3000" (ps2sdk's own IOP
/// LOADFILE answers "3100", but homebrew clients never ask).
pub const LF_F_GET_VERSION: u32 = 0xFF;
pub const LOADFILE_VERSION: u32 = 0x3030_3033;
/// Path / argument area size of LOADFILE requests (`LF_PATH_MAX`).
const LF_PATH_MAX: usize = 252;
/// Largest module file read for loading.
const MAX_MODULE_FILE: usize = 2 << 20;
pub const IH_ALLOC: u32 = 1;
pub const IH_FREE: u32 = 2;
/// Program header type of an IRX's `.iopmod` segment; the module name
/// starts 26 bytes into it (after id, entry, gp, 3 sizes, version).
const PT_SCE_IOPMOD: u32 = 0x7000_0080;
const IOPMOD_NAME_OFFSET: u32 = 26;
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

/// What happened to a loaded module (D104).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleRun {
    /// Emulated by the HLE servers (or a `rom0:` module): only recorded.
    Hle,
    /// A hardware driver we do not emulate (USB, network, HDD, ...):
    /// recorded, not run.
    NotRun,
    /// Loaded and started on the IOP CPU.
    Iop,
    /// Should run on the IOP CPU but could not be loaded.
    Failed,
}

impl ModuleRun {
    pub fn name(self) -> &'static str {
        match self {
            ModuleRun::Hle => "hle",
            ModuleRun::NotRun => "not_run",
            ModuleRun::Iop => "iop",
            ModuleRun::Failed => "failed",
        }
    }
}

/// An IOP module the EE (or IOP code) asked to load (D41, D104).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedModule {
    pub id: u32,
    /// Module name from the IRX `.iopmod` header (buffer loads) or the
    /// path (file loads). **Untrusted binary-derived bytes**: escape before
    /// showing them.
    pub name: Vec<u8>,
    /// LOADFILE function used ([`LF_F_MOD_LOAD`] or [`LF_F_MOD_BUF_LOAD`];
    /// `u32::MAX` = loaded by IOP code through modload).
    pub func: u32,
    pub run: ModuleRun,
    /// From the IRX header (modules run on the IOP CPU).
    pub version: u16,
    /// IOP load address (0 unless run on the IOP CPU).
    pub base: u32,
    /// `start` returned.
    pub started: bool,
    /// `start` returned RESIDENT_END / REMOVABLE_RESIDENT_END.
    pub resident: bool,
    pub start_result: Option<i32>,
}

/// Calls of one IOP library function no HLE implements (D104).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnimplementedImport {
    /// Library name, NUL padded. **Untrusted binary-derived bytes.**
    pub lib: [u8; 8],
    pub fno: u16,
    pub count: u64,
    pub first_pc: u32,
}

/// Distinct unimplemented imports kept.
pub const MAX_UNIMPLEMENTED_IMPORTS: usize = 256;

/// IRX module names (lower case) the HLE servers already emulate: such
/// modules are recorded, never run (D41/D104).
const HLE_MODULES: &[&str] = &[
    "sio2man",
    "padman",
    "xpadman",
    "freepad",
    "mtapman",
    "xmtapman",
    "mcman",
    "mcserv",
    "xmcman",
    "xmcserv",
    "libsd",
    "freesd",
    "sound_device_library",
    "audsrv",
    "cdvdman",
    "cdvdfsv",
    "cdvdstm",
    "iox/file_manager",
    "iox/file_manager_rpc",
    "iomanx",
    "filexio",
    "fileio",
    "ioman",
    "sifcmd",
    "sifman",
    "loadfile",
    "modload",
    "sysclib",
    "stdio",
    "threadman",
    "intrman",
    "sysmem",
    "loadcore",
    "timrman",
    "secrman",
];

/// Hardware drivers (lower case names) recorded but not run: their real
/// code would poke devices the runtime does not emulate (USB, network,
/// HDD, memory-card adapters), D104.
const NOT_RUN_MODULES: &[&str] = &[
    "usbd",
    "usb_driver",
    "bdm",
    "bdmff",
    "bdmfs_fatfs",
    "bdmfs_vfat",
    "usbmass_bd",
    "usbhdfsd",
    "usb_mass",
    "ps2dev9",
    "dev9",
    "dev9_driver",
    "netman",
    "smap",
    "ps2ip",
    "ps2ips",
    "ps2http",
    "poweroff",
    "atad",
    "ps2atad",
    "ps2hdd",
    "ps2fs",
    "hdd",
    "pfs",
    "mx4sio_bd",
    "mmceman",
    "ds34usb",
    "ds34bt",
    "ps2kbd",
    "ps2mouse",
    "ps2cam",
    "usbkbd",
    "usbmouse",
    "ilinkman",
];

/// How a module with this IRX name is handled (D104). An empty name (no
/// IRX header) is only recorded.
pub fn module_policy(name: &[u8]) -> ModuleRun {
    let lower: String = String::from_utf8_lossy(name).to_ascii_lowercase();
    if name.is_empty() || HLE_MODULES.contains(&lower.as_str()) {
        ModuleRun::Hle
    } else if NOT_RUN_MODULES.contains(&lower.as_str()) {
        ModuleRun::NotRun
    } else {
        ModuleRun::Iop
    }
}

/// Pending tty writes kept between two SIF DMA syscalls.
pub(crate) const MAX_TTY_WRITES: usize = 64;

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
    /// `sceSifGetOtherData` requests waiting for EE memory (D113).
    pub ee_reads: Vec<EeRead>,
    /// LOADFILE version word of the running IOP image (D108): set from the
    /// `IOPRPnnn` name of the reset that booted it; `None` = no such image.
    loadfile_version: Option<u32>,
    /// The same for the reset in progress (applied by [`Self::finish_reboot`]).
    next_loadfile_version: Option<u32>,
    /// Completed IOP reboots.
    pub reboots: u32,
    /// IOP RAM, allocated on first use ([`IOP_RAM_SIZE`] bytes). Moved
    /// into the IOP CPU's state during a session (D104).
    pub(crate) ram: Vec<u8>,
    /// Allocated heap blocks (address, size), sorted by address.
    pub(crate) heap: Vec<(u32, u32)>,
    pub modules: Vec<LoadedModule>,
    /// The IOP CPU running loaded modules (D104); created on first use.
    pub cpu: Option<Box<crate::iopcpu::IopCpu>>,
    /// IOP instructions executed (report; survives reboots).
    pub iop_steps: u64,
    /// Traps in IOP code (report; survives reboots).
    pub iop_faults: Vec<crate::iopcpu::IopFault>,
    /// IOP library functions called but not implemented (report).
    pub unimplemented_imports: Vec<UnimplementedImport>,
    /// IOP → EE memory writes (RPC return data, RPC_RDATA) that must land in
    /// EE RAM before the next pending packet is delivered. The SIF DMA
    /// syscall applies them right after [`HleIop::command`].
    pub ee_writes: Vec<(u32, Vec<u8>)>,
    /// Host files for the FILEIO server (D42, writable save root D69).
    pub files: HostFiles,
    /// FILEIO writes to fd 1/2 waiting to be shown: (head bytes sent in the
    /// packet, EE address of the rest, its length). Drained with `ee_writes`.
    pub tty: Vec<(Vec<u8>, u32, u32)>,
    /// FILEIO writes to host files, same shape plus the fd (D69): the SIF
    /// DMA syscall copies the EE bytes with [`HostFiles::write_data`].
    pub file_writes: Vec<FileWriteJob>,
    /// Pad driver HLE (D67).
    pub pads: crate::pad::Pads,
    /// SIO2 devices for program-run pad / memory-card drivers (D114).
    pub sio2: crate::sio2::Sio2,
    /// Audio server HLE (D71).
    pub audsrv: crate::audsrv::Audsrv,
    /// libsd state for programs' own sound modules (D122); the voices are
    /// `audsrv.spu`.
    pub sd: crate::libsd::Libsd,
    /// CDVD servers (D91); the disc image itself is `files.cd`.
    pub cdvd: crate::cdvd::Cdvd,
    /// EE clock of the SIF DMA being handled (set by the syscall, D92).
    pub clock: u64,
    /// Answers that complete later (D92 CD timing), sorted by due clock
    /// (FIFO on ties): released by [`HleIop::take_due`].
    pub delayed: VecDeque<Delayed>,
    /// Set by a served call that completes later: its due clock.
    defer: Option<u64>,
}

/// A delayed RPC completion: at `due` the EE writes land, then the packet
/// (RPC_END) is queued for delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delayed {
    pub due: u64,
    pub ee_writes: Vec<(u32, Vec<u8>)>,
    pub packet: Vec<u8>,
}

/// Delayed completions kept at most (more are answered at once).
const MAX_DELAYED: usize = 64;

/// A FILEIO host-file write job: fd, then (head bytes, EE address, length).
pub type FileWriteJob = (i32, (Vec<u8>, u32, u32));

/// LOADFILE version word for a reset packet that boots an `IOPRPnnn` image
/// (D108): its first two digits, then "00", as the four ASCII bytes Sony's EE
/// loadfile client compares (`IOPRP300` → "3000", `IOPRP310` → "3100").
/// `None` when the packet names no such image (the ROM LOADFILE answers).
pub fn ioprp_loadfile_version(p: &[u8]) -> Option<u32> {
    let body = p.get(16..)?;
    let at = body
        .windows(5)
        .position(|w| w.eq_ignore_ascii_case(b"IOPRP"))?;
    let d = body.get(at + 5..at + 7)?;
    d.iter()
        .all(u8::is_ascii_digit)
        .then(|| u32::from_le_bytes([d[0], d[1], b'0', b'0']))
}

/// `PCPORT_TRACE_IOP` set (non-empty): log every SIF command (D108).
pub(crate) fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PCPORT_TRACE_IOP").is_some_and(|v| !v.is_empty()))
}

/// One IOP-side read of EE memory (`sceSifGetOtherData`, D113).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EeRead {
    pub src: u32,
    pub dest: u32,
    pub size: u32,
    /// The waiting IOP thread.
    pub thread: u32,
}

/// Most pending EE reads (a thread waits for each, so few are ever queued).
pub const MAX_EE_READS: usize = 64;

impl HleIop {
    /// Copies the pending EE reads into IOP RAM and wakes their threads
    /// (D113); `ee` reads one EE byte. Call outside an IOP session.
    pub fn serve_ee_reads(&mut self, ee: &dyn Fn(u32) -> u8) {
        if self.ee_reads.is_empty() {
            return;
        }
        if self.ram.is_empty() {
            self.ram = vec![0; IOP_RAM_SIZE];
        }
        for r in std::mem::take(&mut self.ee_reads) {
            for k in 0..r.size {
                let d = (r.dest.wrapping_add(k) as usize) & (IOP_RAM_SIZE - 1);
                self.ram[d] = ee(r.src.wrapping_add(k));
            }
            if let Some(cpu) = self.cpu.as_mut() {
                if let Some(slot) = cpu.slot_of(r.thread) {
                    cpu.finish_wait(slot, 0);
                }
            }
        }
    }
}

fn word(p: &[u8], i: usize) -> u32 {
    p.get(i * 4..i * 4 + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// SIF_CMD_RPC_END answering request `req`: rec_id, pkt_addr, rpc_id and
/// cd are echoed, then the request's cid, the server and buffer.
pub(crate) fn rpc_end_packet(req: &[u8], cid: u32, sd: u32, buf: u32) -> Vec<u8> {
    let (rec, pkt, rpc, cd) = (word(req, 4), word(req, 5), word(req, 6), word(req, 7));
    packet(SIF_CMD_RPC_END, &[rec, pkt, rpc, cd, cid, sd, buf, 0])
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
        if trace_enabled() {
            // Debug aid (D108): one line per SIF command; words only, so no
            // program text reaches the terminal unescaped.
            let n = (p.len() / 4).min(16);
            let w: Vec<String> = (0..n).map(|i| format!("{:08x}", word(p, i))).collect();
            eprintln!(
                "[iop] cmd {cid:#010x} len {} words {}",
                p.len(),
                w.join(" ")
            );
        }
        match cid {
            // opt 0: sceSifInitCmd announces the EE receive buffer (word 4);
            // opt 1: sceSifInitRpc waits for SET_SREG(RPCINIT, 1), which the
            // IOP sends once its RPC layer is up (always, in the HLE).
            SIF_CMD_INIT_CMD if opt == 0 => self.ee_pktbuf = Some(word(p, 4)),
            SIF_CMD_RESET_CMD => {
                self.rebooting = true;
                self.next_loadfile_version = ioprp_loadfile_version(p);
            }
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
                // A server registered by a module on the IOP CPU (D104):
                // its real server data and receive buffer.
                self.run_ready_iop();
                if let Some(s) = self.cpu.as_ref().and_then(|c| c.server_by_sid(sid)) {
                    let (sd, buf) = (s.sd, s.buf);
                    self.rpc_end(p, SIF_CMD_RPC_BIND, sd, buf);
                    return;
                }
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
            // recv_size, rmode, sd (words 7..=13). The send data already
            // sits in the server's buffer (DMA'd before the packet).
            SIF_CMD_RPC_CALL => {
                let sd = word(p, 13);
                if self.cpu.as_ref().is_some_and(|c| c.server_at(sd).is_some()) {
                    self.module_call(p, sd);
                    return;
                }
                let slot = sd.wrapping_sub(HLE_SERVER_BASE) / HLE_SERVER_STRIDE;
                let sid = self.servers.get(slot as usize).copied().unwrap_or(0);
                let (func, recvbuf, recv_size) = (word(p, 8), word(p, 10), word(p, 11));
                let mark = self.ee_writes.len();
                self.defer = None;
                match self.serve(sid, func, sd + 0x100, word(p, 9)) {
                    Some(reply) => {
                        let n = (4 * reply.len()).min(recv_size as usize);
                        if n > 0 {
                            let bytes = reply.iter().flat_map(|w| w.to_le_bytes());
                            self.ee_writes.push((recvbuf, bytes.take(n).collect()));
                        }
                    }
                    None => self.count_unimplemented(sid, func),
                }
                let end = rpc_end_packet(p, SIF_CMD_RPC_CALL, sd, 0);
                match self.defer.take() {
                    Some(due) if self.delayed.len() < MAX_DELAYED => {
                        let ee_writes = self.ee_writes.split_off(mark);
                        let at = self.delayed.partition_point(|d| d.due <= due);
                        self.delayed.insert(
                            at,
                            Delayed {
                                due,
                                ee_writes,
                                packet: end,
                            },
                        );
                    }
                    _ => self.send(end),
                }
            }
            // Other-data packet: ..., recvbuf, src (IOP), dest (EE), size.
            SIF_CMD_RPC_RDATA => {
                let (src, dest, size) = (word(p, 8), word(p, 9), word(p, 10));
                let data = (0..(size as usize).min(IOP_RAM_SIZE) as u32)
                    .map(|i| self.read8(src.wrapping_add(i)))
                    .collect();
                self.ee_writes.push((dest, data));
                self.rpc_end(p, SIF_CMD_RPC_RDATA, 0, 0);
            }
            // The EE answers a packet the HLE IOP sent as an RPC client
            // (audsrv callback server, D75): cd (word 7), cid, sd.
            SIF_CMD_RPC_END if word(p, 7) == crate::audsrv::CB_CLIENT => {
                self.audsrv.rpc_end(word(p, 8), word(p, 9));
                for p in self.audsrv.take_packets() {
                    self.send(p);
                }
            }
            // A command a module registered a handler for (D104).
            _ if self
                .cpu
                .as_ref()
                .is_some_and(|c| c.cmd_handlers.iter().any(|h| h.0 == cid)) =>
            {
                self.module_command(p, cid);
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

    /// An RPC call to a module server: queued on its queue, the IOP runs
    /// until the server answered (or the budget ends: the answer then comes
    /// with a later IOP session).
    fn module_call(&mut self, p: &[u8], sd: u32) {
        let req = crate::iopcpu::Request {
            sd,
            fno: word(p, 8),
            size: word(p, 9),
            recvbuf: word(p, 10),
            rsize: word(p, 11),
            packet: p.to_vec(),
        };
        self.with_cpu(|s, cpu| {
            if cpu.queue_request(req) {
                s.run_threads(cpu, crate::iopcpu::IOP_CALL_BUDGET);
            } else {
                // Queue full: answered without data rather than lost.
                s.send(rpc_end_packet(p, SIF_CMD_RPC_CALL, sd, 0));
            }
        });
    }

    /// A SIF command with a module handler: the packet is copied into IOP
    /// RAM and `handler(packet, harg)` runs in interrupt context.
    fn module_command(&mut self, p: &[u8], cid: u32) {
        self.with_cpu(|s, cpu| {
            let Some(&(_, h, harg)) = cpu.cmd_handlers.iter().find(|h| h.0 == cid) else {
                return;
            };
            let buf = s.command_buffer(cpu);
            if buf == 0 {
                return;
            }
            cpu.write_bytes(buf, p);
            cpu.queue_isr(h, [buf, harg, 0, 0]);
            s.run_threads(cpu, crate::iopcpu::IOP_CALL_BUDGET);
        });
    }

    fn count_unimplemented(&mut self, sid: u32, func: u32) {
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
    }

    /// HLE RPC servers. `args` = IOP address of the call's send data.
    /// Returns the reply words, or `None` if the call is not implemented.
    fn serve(&mut self, sid: u32, func: u32, args: u32, send_size: u32) -> Option<Vec<u32>> {
        match (sid, func) {
            // _lf_module_buffer_load_arg: p.ptr = IRX image in IOP RAM.
            // Reply: p.result = module id, q.modres = 0 (start ok).
            // Modules the HLE emulates are only recorded; others run on the
            // IOP CPU (D104). Arguments: arg_len at +4, args at +260.
            (SID_LOADFILE, LF_F_MOD_BUF_LOAD) => {
                let ptr = self.read32(args);
                let name = self.irx_name(ptr).unwrap_or_default();
                let how = module_policy(&name);
                if how != ModuleRun::Iop {
                    return Some(vec![self.add_module(name, func, how), 0]);
                }
                let off = (ptr as usize) & (IOP_RAM_SIZE - 1);
                let bytes = self.ram.get(off..).unwrap_or_default().to_vec();
                let argv = self.lf_args(args, 4);
                Some(self.loadfile_run(&bytes, name, func, b"LBbyEE", &argv))
            }
            // _lf_module_load_arg: arg_len, modres, path[252], args[252].
            // `rom0:` and unreadable paths are HLE modules (recorded).
            (SID_LOADFILE, LF_F_MOD_LOAD) => {
                let path = self.cstr(args + 8, LF_PATH_MAX);
                if trace_enabled() {
                    let b: Vec<String> = (0..48)
                        .map(|i| format!("{:02x}", self.read8(args + i)))
                        .collect();
                    eprintln!("[iop] loadfile 0 args {args:#x}: {}", b.join(""));
                }
                let file = self.read_module_file(&path);
                let name = file
                    .as_deref()
                    .and_then(|b| crate::irx::parse(b).ok())
                    .map(|x| x.name);
                match (file, name) {
                    (Some(bytes), Some(name)) if module_policy(&name) == ModuleRun::Iop => {
                        let argv = self.lf_args(args, 0);
                        Some(self.loadfile_run(&bytes, name, func, &path, &argv))
                    }
                    (_, Some(name)) => {
                        let how = module_policy(&name);
                        Some(vec![self.add_module(name, func, how), 0])
                    }
                    _ => Some(vec![self.add_module(path, func, ModuleRun::Hle), 0]),
                }
            }
            // LF_F_GET_VERSION: the version of the LOADFILE in the IOPRP
            // image the IOP was rebooted with, else the ROM's (D108).
            (SID_LOADFILE, LF_F_GET_VERSION) => {
                Some(vec![self.loadfile_version.unwrap_or(LOADFILE_VERSION)])
            }
            (SID_IOPHEAP, IH_ALLOC) => Some(vec![self.heap_alloc(self.read32(args))]),
            (SID_IOPHEAP, IH_FREE) => {
                let addr = self.read32(args);
                Some(vec![match self.heap.iter().position(|b| b.0 == addr) {
                    Some(i) => {
                        self.heap.remove(i);
                        0
                    }
                    None => u32::MAX, // -1
                }])
            }
            // _fio_open_arg: mode, name[256]. Reply: fd or -errno.
            (SID_FILEIO, FIO_F_OPEN) => {
                let name = self.cstr(args + 4, FIO_PATH_MAX);
                Some(vec![self.files.open(&name, self.read32(args)) as u32])
            }
            (SID_FILEIO, FIO_F_CLOSE) => {
                Some(vec![self.files.close(self.read32(args) as i32) as u32])
            }
            // _fio_read_arg: fd, ptr, size, read_data. The data goes straight
            // to EE `ptr` (instant DMA); `read_data` gets size1 = size2 = 0 so
            // the EE completion handler copies no unaligned head/tail.
            (SID_FILEIO, FIO_F_READ) => {
                let (fd, ptr) = (self.read32(args) as i32, self.read32(args + 4));
                let (size, read_data) = (self.read32(args + 8) as i32, self.read32(args + 12));
                self.ee_writes.push((read_data, vec![0; 8]));
                Some(vec![match self.files.read(fd, size) {
                    Ok(data) => {
                        let n = data.len() as u32;
                        if n > 0 {
                            self.ee_writes.push((ptr, data));
                        }
                        n
                    }
                    Err(e) => -e as u32,
                }])
            }
            // _fio_write_arg: fd, ptr, size, mis, aligned[16]: the first `mis`
            // bytes travel in `aligned`, the rest is read from EE `ptr + mis`.
            (SID_FILEIO, FIO_F_WRITE) => {
                let (fd, ptr) = (self.read32(args) as i32, self.read32(args + 4));
                let (size, mis) = (self.read32(args + 8), self.read32(args + 12));
                let r = self.files.write(fd, size);
                let mis = mis.min(16).min(size);
                let head = (0..mis).map(|i| self.read8(args + 16 + i)).collect();
                let job = (head, ptr.wrapping_add(mis), size - mis);
                if r > 0 && self.files.is_host_file(fd) {
                    // The caller copies the EE bytes into the file (D69).
                    self.file_writes.push((fd, job));
                } else if r > 0 && self.tty.len() < MAX_TTY_WRITES {
                    self.tty.push(job);
                }
                Some(vec![r as u32])
            }
            // remove / mkdir / rmdir / dopen: union { name[256]; result }.
            (SID_FILEIO, FIO_F_REMOVE | FIO_F_RMDIR) => {
                let name = self.cstr(args, FIO_PATH_MAX);
                Some(vec![self.files.remove(&name, func == FIO_F_RMDIR) as u32])
            }
            (SID_FILEIO, FIO_F_MKDIR) => {
                let name = self.cstr(args, FIO_PATH_MAX);
                Some(vec![self.files.mkdir(&name) as u32])
            }
            (SID_FILEIO, FIO_F_DOPEN) => {
                let name = self.cstr(args, FIO_PATH_MAX);
                Some(vec![self.files.dopen(&name) as u32])
            }
            (SID_FILEIO, FIO_F_DCLOSE) => {
                Some(vec![self.files.dclose(self.read32(args) as i32) as u32])
            }
            // _fio_dread_arg: fd, buf (EE io_dirent_t). Reply: p.result =
            // > 0 entry written, 0 end of directory, < 0 errno.
            (SID_FILEIO, FIO_F_DREAD) => {
                let (fd, buf) = (self.read32(args) as i32, self.read32(args + 4));
                Some(vec![match self.files.dread(fd) {
                    Ok(Some((r, ent))) => {
                        self.ee_writes.push((buf, ent.to_vec()));
                        r as u32
                    }
                    Ok(None) => 0,
                    Err(e) => -e as u32,
                }])
            }
            // _fio_getstat_arg: EE stat pointer, name[256]. Reply: 0 / -errno.
            (SID_FILEIO, FIO_F_GETSTAT) => {
                let p = self.read32(args);
                let name = self.cstr(args + 4, FIO_PATH_MAX);
                Some(vec![match self.files.getstat(&name) {
                    Ok(st) => {
                        self.ee_writes.push((p, st.to_vec()));
                        0
                    }
                    Err(e) => -e as u32,
                }])
            }
            // _fio_lseek_arg: fd, offset, whence. Reply: position or -errno.
            (SID_FILEIO, FIO_F_LSEEK) => {
                let (fd, off) = (self.read32(args) as i32, self.read32(args + 4) as i32);
                Some(vec![self.files.lseek(fd, off, self.read32(args + 8)) as u32])
            }
            (crate::pad::SID_PAD, crate::pad::PAD_RPC_FUNC) => {
                let req: Vec<u32> = (0..32).map(|i| self.read32(args + 4 * i)).collect();
                let (reply, writes) = self.pads.call(&req);
                self.ee_writes.extend(writes);
                Some(reply)
            }
            (crate::pad::SID_PAD_NEW, crate::pad::PAD_RPC_FUNC) => {
                let req: Vec<u32> = (0..32).map(|i| self.read32(args + 4 * i)).collect();
                let (reply, writes) = self.pads.call_new(&req);
                self.ee_writes.extend(writes);
                Some(reply)
            }
            (crate::pad::SID_PAD2 | crate::pad::SID_PAD2_NEW, _) => Some(vec![]),
            (crate::audsrv::SID_AUDSRV, _) => {
                let mut audsrv = std::mem::take(&mut self.audsrv);
                let r = audsrv.call(
                    func,
                    |i| self.read32(args.wrapping_add(4 * i)),
                    |a| self.read32(a),
                );
                // Packets the call produced (the callback BIND during INIT)
                // go out before the call's own RPC_END (D75).
                for p in audsrv.take_packets() {
                    self.send(p);
                }
                self.audsrv = audsrv;
                r
            }
            // CDVD servers (D91). The clock runs with guest VSyncs (D74: NTSC
            // 59.94 Hz; the count survives IOP reboots).
            (
                crate::cdvd::SID_CD_INIT
                | SID_CD_SCMD
                | crate::cdvd::SID_CD_NCMD
                | crate::cdvd::SID_CD_SEARCHFILE
                | crate::cdvd::SID_CD_DISKREADY,
                _,
            ) => {
                let clock = crate::fileio::clock_at(self.pads.vsyncs * 1001 / 60_000);
                let n = send_size.min(HLE_SERVER_STRIDE - 0x100);
                let data: Vec<u8> = (0..n).map(|i| self.read8(args.wrapping_add(i))).collect();
                self.cdvd.now = self.clock;
                let s = self
                    .cdvd
                    .serve(self.files.cd.as_ref(), clock, sid, func, &data)?;
                self.ee_writes.extend(s.ee_writes);
                self.defer = s.due;
                Some(s.reply)
            }
            _ => None,
        }
    }

    pub(crate) fn add_module(&mut self, mut name: Vec<u8>, func: u32, run: ModuleRun) -> u32 {
        name.truncate(MAX_MODULE_NAME);
        let id = self.modules.len() as u32 + 1;
        if self.modules.len() < MAX_MODULES {
            self.modules.push(LoadedModule {
                id,
                name,
                func,
                run,
                version: 0,
                base: 0,
                started: false,
                resident: false,
                start_result: None,
            });
        }
        id
    }

    /// Marks module `id` as not loadable (bad IRX); stderr note.
    pub(crate) fn module_failed(&mut self, id: u32, e: crate::irx::IrxError) {
        eprintln!("[pc-port] IOP module {id} not loaded: {e}");
        if let Some(m) = self.modules.get_mut((id as usize).wrapping_sub(1)) {
            m.run = ModuleRun::Failed;
        }
    }

    /// LOADFILE argument bytes: `arg_len` at `args + len_at`, the bytes at
    /// `args + 260` (both argument layouts put them there).
    fn lf_args(&self, args: u32, len_at: u32) -> Vec<u8> {
        let n = self.read32(args + len_at).min(LF_PATH_MAX as u32);
        (0..n).map(|i| self.read8(args + 260 + i)).collect()
    }

    /// Reads a module file through the disc / host file layers (`rom0:` is
    /// never a file). `None` if it cannot be read.
    pub(crate) fn read_module_file(&mut self, path: &[u8]) -> Option<Vec<u8>> {
        if path.to_ascii_lowercase().starts_with(b"rom") {
            return None;
        }
        let fd = self.files.open(path, 1);
        if fd < 0 {
            return None;
        }
        let r = self.files.read(fd, MAX_MODULE_FILE as i32);
        self.files.close(fd);
        r.ok().filter(|b| !b.is_empty())
    }

    /// Loads an IRX on the IOP CPU and runs its `start` (D104). Reply
    /// words: module id and `start`'s result, or an error code.
    fn loadfile_run(
        &mut self,
        bytes: &[u8],
        name: Vec<u8>,
        func: u32,
        argv0: &[u8],
        args: &[u8],
    ) -> Vec<u32> {
        let id = self.add_module(name, func, ModuleRun::Iop);
        self.with_cpu(|s, cpu| match s.load_irx(cpu, bytes, id) {
            Ok(m) => {
                if !s.spawn_loader(cpu, m, argv0, args) {
                    return vec![crate::iopcpu::KE_NO_MEMORY as u32, 0];
                }
                s.run_threads(cpu, crate::iopcpu::IOP_CALL_BUDGET);
                let res = s
                    .modules
                    .get(id as usize - 1)
                    .and_then(|m| m.start_result)
                    .unwrap_or(0);
                vec![id, res as u32]
            }
            Err(e) => {
                s.module_failed(id, e);
                vec![crate::iopcpu::KE_ILLEGAL_OBJECT as u32, 0]
            }
        })
    }

    /// One guest VSync of the IOP CPU: its threads run for a VSync's worth
    /// of instructions (D104).
    pub fn iop_vsync(&mut self) {
        if self
            .cpu
            .as_ref()
            .is_some_and(|c| c.live_threads() > 0 || c.has_ready() || !c.vblank_handlers.is_empty())
        {
            self.with_cpu(|s, cpu| {
                cpu.vblank();
                s.run_threads(cpu, crate::iopcpu::IOP_VSYNC_BUDGET)
            });
        }
    }

    /// Runs ready IOP threads first (so module servers are registered
    /// before a bind is answered).
    fn run_ready_iop(&mut self) {
        if self.cpu.as_ref().is_some_and(|c| c.has_ready()) {
            self.with_cpu(|s, cpu| s.run_threads(cpu, crate::iopcpu::IOP_CALL_BUDGET));
        }
    }

    /// First-fit allocation, 16-byte aligned; 0 when the heap is full.
    pub(crate) fn heap_alloc(&mut self, size: u32) -> u32 {
        let size = (size.max(1) as u64).next_multiple_of(16);
        if self.heap.len() >= MAX_HEAP_BLOCKS {
            return 0;
        }
        let mut at = IOP_HEAP_BASE as u64;
        let mut index = self.heap.len();
        for (i, &(a, s)) in self.heap.iter().enumerate() {
            if at + size <= a as u64 {
                index = i;
                break;
            }
            at = a as u64 + s as u64;
        }
        if at + size > IOP_HEAP_END as u64 {
            return 0;
        }
        self.heap.insert(index, (at as u32, size as u32));
        at as u32
    }

    /// Highest-address fit (`AllocSysMemory` mode 1); 0 when full.
    pub(crate) fn heap_alloc_high(&mut self, size: u32) -> u32 {
        let size = (size.max(1) as u64).next_multiple_of(16);
        if self.heap.len() >= MAX_HEAP_BLOCKS {
            return 0;
        }
        // Gaps from the top: between block i-1 and block i (or the ends).
        for i in (0..=self.heap.len()).rev() {
            let start = match i {
                0 => IOP_HEAP_BASE as u64,
                _ => self.heap[i - 1].0 as u64 + self.heap[i - 1].1 as u64,
            };
            let end = self.heap.get(i).map_or(IOP_HEAP_END as u64, |b| b.0 as u64);
            if end >= start + size {
                let at = end - size;
                self.heap.insert(i, (at as u32, size as u32));
                return at as u32;
            }
        }
        0
    }

    /// Allocation at a fixed address (`AllocSysMemory` mode 2); 0 if taken.
    pub(crate) fn heap_alloc_at(&mut self, addr: u32, size: u32) -> u32 {
        let size = (size.max(1) as u64).next_multiple_of(16);
        let (a, e) = (addr as u64, addr as u64 + size);
        if !addr.is_multiple_of(16)
            || a < IOP_HEAP_BASE as u64
            || e > IOP_HEAP_END as u64
            || self.heap.len() >= MAX_HEAP_BLOCKS
            || self
                .heap
                .iter()
                .any(|&(b, s)| a < b as u64 + s as u64 && (b as u64) < e)
        {
            return 0;
        }
        let at = self.heap.partition_point(|b| b.0 < addr);
        self.heap.insert(at, (addr, size as u32));
        addr
    }

    /// (largest free block, total free bytes) of the heap.
    pub(crate) fn heap_free_space(&self) -> (u32, u32) {
        let mut at = IOP_HEAP_BASE;
        let (mut max, mut total) = (0, 0);
        for &(a, s) in self.heap.iter().chain([(IOP_HEAP_END, 0)].iter()) {
            let gap = a.saturating_sub(at);
            max = max.max(gap);
            total += gap;
            at = at.max(a + s);
        }
        (max, total)
    }

    /// Name in the `.iopmod` segment of the IRX image at `ptr` (ELF32 LE).
    fn irx_name(&self, ptr: u32) -> Option<Vec<u8>> {
        if self.read32(ptr) != u32::from_le_bytes(*b"\x7fELF") {
            return None;
        }
        let phoff = self.read32(ptr + 0x1C);
        let phnum = self.read32(ptr + 0x2C) & 0xFFFF;
        (0..phnum.min(16)).find_map(|i| {
            let ph = ptr.wrapping_add(phoff).wrapping_add(32 * i);
            (self.read32(ph) == PT_SCE_IOPMOD).then(|| {
                let seg = ptr.wrapping_add(self.read32(ph + 4));
                self.cstr(seg + IOPMOD_NAME_OFFSET, MAX_MODULE_NAME)
            })
        })
    }

    fn cstr(&self, addr: u32, max: usize) -> Vec<u8> {
        (0..max as u32)
            .map(|i| self.read8(addr.wrapping_add(i)))
            .take_while(|&b| b != 0)
            .collect()
    }

    fn read8(&self, addr: u32) -> u8 {
        self.ram
            .get(addr as usize & (IOP_RAM_SIZE - 1))
            .copied()
            .unwrap_or(0)
    }

    fn read32(&self, addr: u32) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|i| self.read8(addr.wrapping_add(i))))
    }

    /// SIF DMA from the EE into IOP RAM (anything but the command buffer).
    pub fn dma_to_iop(&mut self, dest: u32, data: &[u8]) {
        if trace_enabled() {
            eprintln!("[iop] dma -> {dest:#010x} len {}", data.len());
        }
        if self.ram.is_empty() {
            self.ram = vec![0; IOP_RAM_SIZE];
        }
        for (i, &b) in data.iter().take(IOP_RAM_SIZE).enumerate() {
            self.ram[dest.wrapping_add(i as u32) as usize & (IOP_RAM_SIZE - 1)] = b;
        }
    }

    /// SIF_CMD_RPC_END answering request `req`: rec_id, pkt_addr, rpc_id
    /// and cd are echoed, then the request's cid, the server and buffer.
    fn rpc_end(&mut self, req: &[u8], cid: u32, sd: u32, buf: u32) {
        self.send(rpc_end_packet(req, cid, sd, buf));
    }

    /// Clock of the first delayed completion (`u64::MAX` if none).
    pub fn next_due(&self) -> u64 {
        self.delayed.front().map_or(u64::MAX, |d| d.due)
    }

    /// Removes the delayed completions due at `now`, in order; the caller
    /// applies their EE writes and then queues their packets with
    /// [`HleIop::queue`].
    pub fn take_due(&mut self, now: u64) -> Vec<Delayed> {
        let n = self.delayed.partition_point(|d| d.due <= now);
        self.delayed.drain(..n).collect()
    }

    /// Queues a packet for delivery to the EE.
    pub fn queue(&mut self, p: Vec<u8>) {
        self.send(p);
    }

    /// The rebooted IOP forgets the EE buffer, its RPC state, bound servers,
    /// its RAM, heap and open pads; pending answers are dropped. The module list is kept
    /// for the run report (ids keep counting up).
    pub fn finish_reboot(&mut self) {
        *self = HleIop {
            unknown: std::mem::take(&mut self.unknown),
            rpc_calls: std::mem::take(&mut self.rpc_calls),
            modules: std::mem::take(&mut self.modules),
            // The IOP CPU and its modules die with the reboot; the report
            // counters stay (D104).
            iop_steps: self.iop_steps,
            iop_faults: std::mem::take(&mut self.iop_faults),
            unimplemented_imports: std::mem::take(&mut self.unimplemented_imports),
            files: {
                let mut f = std::mem::take(&mut self.files);
                f.reset();
                f
            },
            // Host input (keyboard state, pad script and its VSync count)
            // belongs to the host, not the IOP: it survives the reboot,
            // while the open pads are forgotten (D71 fix).
            pads: std::mem::take(&mut self.pads).after_iop_reboot(),
            // Controllers and memory cards are not part of the IOP.
            sio2: std::mem::take(&mut self.sio2),
            // Likewise the audio sink and its timeline (D75).
            audsrv: std::mem::take(&mut self.audsrv).after_iop_reboot(),
            // Run-report counters of the CDVD servers survive; the drive's
            // error state does not.
            // The timing setting is the host's (D92); head, queue and
            // stream belong to the IOP.
            cdvd: {
                let c = std::mem::take(&mut self.cdvd);
                crate::cdvd::Cdvd {
                    timing: c.timing,
                    sectors_read: c.sectors_read,
                    reads: c.reads,
                    searches: c.searches,
                    ..Default::default()
                }
            },
            clock: self.clock,
            reboots: self.reboots + 1,
            loadfile_version: self.next_loadfile_version,
            ..HleIop::default()
        };
    }

    /// One guest VSync of the audio server (D71/D75): SPU2 blocks, callback
    /// calls and bind retries; their packets are queued for the EE.
    pub fn audsrv_vsync(&mut self) {
        // libsd block transfers feed the frames this VSync renders; each
        // finished (half) buffer raises its transfer interrupt (D122).
        if self.sd.adma.iter().any(|a| a.active) {
            let frames = self.audsrv.blocks_next_vsync() as u32 * crate::audsrv::BLOCK_FRAMES;
            let done = self.sd.stream(&mut self.audsrv.spu, &self.ram, frames);
            if let Some(cpu) = self.cpu.as_mut() {
                for chan in done {
                    self.sd.interrupt(cpu, chan);
                }
            }
        }
        self.audsrv.vsync();
        for p in self.audsrv.take_packets() {
            self.send(p);
        }
    }

    fn send(&mut self, p: Vec<u8>) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push_back(p);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fileio::CD_SCMD_READCLOCK;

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

    /// A minimal IRX: ELF header (phoff 0x34, phnum 1) and one
    /// PT_SCE_IOPMOD program header pointing at an iopmod with `name`.
    pub(crate) fn fake_irx(name: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; 0xA0];
        v[..4].copy_from_slice(b"\x7fELF");
        v[0x1C..0x20].copy_from_slice(&0x34u32.to_le_bytes());
        v[0x2C..0x2E].copy_from_slice(&1u16.to_le_bytes());
        v[0x34..0x38].copy_from_slice(&PT_SCE_IOPMOD.to_le_bytes());
        v[0x38..0x3C].copy_from_slice(&0x60u32.to_le_bytes());
        v[0x60 + 26..0x60 + 26 + name.len()].copy_from_slice(name);
        v
    }

    fn bind(iop: &mut HleIop, sid: u32) -> u32 {
        iop.command(&packet(SIF_CMD_RPC_BIND, &[0, 0, 0, 0, sid]));
        words(&iop.pending.pop_back().unwrap())[9]
    }

    /// cd, rpc_number, send_size, recvbuf, recv_size, rmode, sd
    fn call(iop: &mut HleIop, sd: u32, func: u32, args: &[u32], recvbuf: u32, rsize: u32) {
        let a: Vec<u8> = args.iter().flat_map(|w| w.to_le_bytes()).collect();
        iop.dma_to_iop(sd + 0x100, &a);
        iop.command(&packet(
            SIF_CMD_RPC_CALL,
            &[0, 0, 0, 0, func, a.len() as u32, recvbuf, rsize, 1, sd],
        ));
    }

    fn reply(iop: &mut HleIop) -> (u32, Vec<u32>) {
        assert_eq!(iop.ee_writes.len(), 1, "{:?}", iop.ee_writes);
        let (a, d) = iop.ee_writes.pop().unwrap();
        (a, words(&d))
    }

    #[test]
    fn loadfile_buffer_load_records_the_irx_name_and_replies() {
        let mut iop = HleIop::default();
        let heap = bind(&mut iop, SID_IOPHEAP);
        let lf = bind(&mut iop, SID_LOADFILE);
        // SifExecModuleBuffer: alloc → DMA the IRX there → load from buffer.
        call(&mut iop, heap, IH_ALLOC, &[0x80], 0x3000, 4);
        let (at, w) = reply(&mut iop);
        assert_eq!((at, w[0]), (0x3000, IOP_HEAP_BASE));
        iop.dma_to_iop(IOP_HEAP_BASE, &fake_irx(b"sio2man"));
        call(
            &mut iop,
            lf,
            LF_F_MOD_BUF_LOAD,
            &[IOP_HEAP_BASE, 0],
            0x3100,
            8,
        );
        assert_eq!(reply(&mut iop), (0x3100, vec![1, 0]));
        // A second module gets the next id; a non-ELF buffer has no name.
        call(&mut iop, lf, LF_F_MOD_BUF_LOAD, &[0x1234, 0], 0x3100, 8);
        assert_eq!(reply(&mut iop).1, [2, 0]);
        assert_eq!(iop.modules[0].name, b"sio2man");
        assert!(iop.modules[1].name.is_empty());
        assert!(iop.rpc_calls.is_empty(), "{:?}", iop.rpc_calls);
        // Every call is still answered with RPC_END.
        let ends = iop.pending.iter().filter(|p| word(p, 2) == SIF_CMD_RPC_END);
        assert_eq!(ends.count(), 3);
    }

    #[test]
    fn loadfile_file_load_records_the_path() {
        let mut iop = HleIop::default();
        let lf = bind(&mut iop, SID_LOADFILE);
        // arg_len, modres, path "rom0:X"
        let path = u32::from_le_bytes(*b"rom0");
        let rest = u32::from_le_bytes(*b":X\0\0");
        call(&mut iop, lf, LF_F_MOD_LOAD, &[0, 0, path, rest], 0x3100, 8);
        assert_eq!(reply(&mut iop).1, [1, 0]);
        assert_eq!(iop.modules[0].name, b"rom0:X");
        assert_eq!(iop.modules[0].func, LF_F_MOD_LOAD);
    }

    #[test]
    fn iop_heap_allocates_first_fit_and_frees() {
        let mut iop = HleIop::default();
        let a = iop.heap_alloc(0x10);
        let b = iop.heap_alloc(0x11); // rounded to 0x20
        let c = iop.heap_alloc(0x10);
        assert_eq!(
            (a, b, c),
            (IOP_HEAP_BASE, IOP_HEAP_BASE + 0x10, IOP_HEAP_BASE + 0x30)
        );
        let h = bind(&mut iop, SID_IOPHEAP);
        call(&mut iop, h, IH_FREE, &[b], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [0]);
        call(&mut iop, h, IH_FREE, &[b], 0x3000, 4); // double free
        assert_eq!(reply(&mut iop).1, [u32::MAX]);
        assert_eq!(iop.heap_alloc(0x20), b); // the hole is reused
        assert_eq!(iop.heap_alloc(IOP_HEAP_END), 0); // too big

        // Reply data is cut to recv_size (0 → no write at all).
        call(&mut iop, h, IH_ALLOC, &[4], 0x3000, 0);
        assert!(iop.ee_writes.is_empty());
    }

    #[test]
    fn unknown_server_function_is_counted_and_rdata_copies_iop_memory() {
        let mut iop = HleIop::default();
        let fio = bind(&mut iop, 0x8000_0001);
        call(&mut iop, fio, 14, &[], 0x3000, 4); // FIO_F_FORMAT: not implemented
        assert!(iop.ee_writes.is_empty());
        assert_eq!(
            (iop.rpc_calls[0].sid, iop.rpc_calls[0].func),
            (0x8000_0001, 14)
        );
        iop.dma_to_iop(0x5000, &[1, 2, 3, 4, 5]);
        // rec_id, pkt_addr, rpc_id, recvbuf, src, dest, size
        iop.command(&packet(
            SIF_CMD_RPC_RDATA,
            &[0, 0, 0, 0x777, 0x5001, 0x4000, 3],
        ));
        assert_eq!(iop.ee_writes, [(0x4000, vec![2, 3, 4])]);
        let end = words(iop.pending.back().unwrap());
        assert_eq!((end[7], end[8]), (0x777, SIF_CMD_RPC_RDATA));
    }

    #[test]
    fn fileio_open_read_lseek_close_over_rpc() {
        let dir = std::env::temp_dir().join(format!("pcport-iop-fio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("A.BIN"), b"abcdefgh").unwrap();
        let mut iop = HleIop::default();
        iop.files.root = Some(dir);
        let fio = bind(&mut iop, SID_FILEIO);
        // _fio_open_arg: mode (O_RDONLY), name.
        let mut open = vec![1u32];
        let mut name = b"cdrom0:\\A.BIN;1".to_vec();
        name.resize(16, 0);
        open.extend(
            name.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c)),
        );
        call(&mut iop, fio, FIO_F_OPEN, &open, 0x3000, 4);
        let fd = reply(&mut iop).1[0];
        assert_eq!(fd, 3);
        // _fio_read_arg: fd, ptr, size, read_data.
        call(
            &mut iop,
            fio,
            FIO_F_READ,
            &[fd, 0x2010_0000, 5, 0x6000],
            0x3000,
            4,
        );
        assert_eq!(
            iop.ee_writes,
            [
                (0x6000, vec![0; 8]),
                (0x2010_0000, b"abcde".to_vec()),
                (0x3000, 5u32.to_le_bytes().to_vec())
            ]
        );
        iop.ee_writes.clear();
        call(
            &mut iop,
            fio,
            FIO_F_LSEEK,
            &[fd, (-1i32) as u32, 2],
            0x3000,
            4,
        );
        assert_eq!(reply(&mut iop).1, [7]);
        call(&mut iop, fio, FIO_F_CLOSE, &[fd], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [0]);
        call(
            &mut iop,
            fio,
            FIO_F_READ,
            &[fd, 0x100000, 5, 0x6000],
            0x3000,
            4,
        );
        let ebadf = (-crate::fileio::EBADF) as u32;
        assert_eq!(
            iop.ee_writes.pop().unwrap(),
            (0x3000, ebadf.to_le_bytes().to_vec())
        );
        iop.ee_writes.clear();
        assert!(iop.rpc_calls.is_empty());
        assert_eq!(iop.files.opens.len(), 1);
        // The CD clock starts at 2000-01-01 00:00:00 and runs with guest
        // VSyncs (D74): 60 VSyncs = 1.001 s → 1 s; 3600 → 60.06 s → 1 min.
        let cd = bind(&mut iop, SID_CD_SCMD);
        call(&mut iop, cd, CD_SCMD_READCLOCK, &[], 0x3000, 16);
        assert_eq!(reply(&mut iop).1, [1, 0, 0x0001_0100]);
        for (n, word0) in [(59, 0), (60, 0x0100), (3600, 0x0001_0000)] {
            iop.pads.vsyncs = n;
            call(&mut iop, cd, CD_SCMD_READCLOCK, &[], 0x3000, 16);
            assert_eq!(reply(&mut iop).1, [1, word0, 0x0001_0100], "{n} VSyncs");
        }
    }

    /// FILEIO write (D50): fd 1 is the tty — the head bytes from the packet
    /// and the EE address of the rest are queued; host files are read-only.
    /// GETSTAT: io_stat_t of a directory (the device root) and of a file,
    /// -ENOENT for a missing one.
    #[test]
    fn cdvd_search_and_read_over_rpc() {
        use crate::cdvd::*;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.iso");
        let file: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, crate::iso9660::build(&[("DIR/F.BIN", &file)])).unwrap();
        let mut iop = HleIop::default();
        iop.files.cd = Some(crate::iso9660::CdImage::open(&p).unwrap());
        iop.cdvd.timing = CdTiming::Instant;
        let sf = bind(&mut iop, SID_CD_SEARCHFILE);
        // EE libcdvd's SearchFilePkt: 32 bytes, name[256], dest (0x124 bytes).
        let mut pkt = vec![0u8; 0x124];
        pkt[32..44].copy_from_slice(b"\\DIR\\F.BIN;1");
        pkt[288..292].copy_from_slice(&0x9000u32.to_le_bytes());
        iop.dma_to_iop(sf + 0x100, &pkt);
        iop.command(&packet(
            SIF_CMD_RPC_CALL,
            &[0, 0, 0, 0, 0, 0x124, 0x3000, 4, 1, sf],
        ));
        let lsn = word(&iop.ee_writes[0].1, 0);
        assert_eq!(iop.ee_writes[0].0, 0x9000);
        assert_eq!(word(&iop.ee_writes[0].1, 1), 3000);
        assert_eq!(iop.ee_writes[1], (0x3000, vec![1, 0, 0, 0]));
        iop.ee_writes.clear();
        let nc = bind(&mut iop, SID_CD_NCMD);
        // sceCdRead: no reply buffer (NOWAIT), data + side packets only.
        call(
            &mut iop,
            nc,
            NCMD_READ,
            &[lsn, 2, 0x20_0000, 0, 0x5000, 0x6000],
            0,
            0,
        );
        let (a, d) = iop.ee_writes[0].clone();
        assert_eq!((a, &d[..3000]), (0x20_0000, &file[..]));
        assert_eq!(iop.ee_writes[2], (0x6000, 4096u32.to_le_bytes().to_vec()));
        assert_eq!(iop.cdvd.sectors_read, 2);
        // The reboot keeps the report counters and the image.
        iop.cdvd.error = 0x20;
        iop.finish_reboot();
        assert_eq!((iop.cdvd.error, iop.cdvd.sectors_read), (0, 2));
        assert!(iop.files.cd.is_some());
    }

    /// D92 timing: a read is served at once but its data and RPC_END wait
    /// for seek + transfer time; a sequential read has no seek; commands
    /// queue behind each other; non-disc calls answer at once meanwhile.
    #[test]
    fn cdvd_read_completes_after_seek_and_transfer() {
        use crate::cdvd::*;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.iso");
        let file: Vec<u8> = (0..9000u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(&p, crate::iso9660::build(&[("F.BIN", &file)])).unwrap();
        let mut iop = HleIop::default();
        let img = crate::iso9660::CdImage::open(&p).unwrap();
        let lsn = search(&img, b"\\F.BIN;1").unwrap().lba;
        iop.files.cd = Some(img);
        assert_eq!(iop.cdvd.timing, CdTiming::Real);
        let nc = bind(&mut iop, SID_CD_NCMD);
        let sc = bind(&mut iop, SID_CD_SCMD);
        iop.pending.clear();
        iop.clock = 1000;
        call(
            &mut iop,
            nc,
            NCMD_READ,
            &[lsn, 2, 0x20_0000, 0, 0, 0x6000],
            0,
            0,
        );
        assert!(iop.ee_writes.is_empty() && iop.pending.is_empty());
        let t = sector_clocks(false);
        let due1 = 1000 + FAR_SEEK_CLOCKS + 2 * t;
        assert_eq!(iop.next_due(), due1);
        // A second, sequential read queues behind the first: no seek.
        call(
            &mut iop,
            nc,
            NCMD_READ,
            &[lsn + 2, 1, 0x30_0000, 0, 0, 0],
            0,
            0,
        );
        let due2 = due1 + t;
        // A far one after that seeks.
        call(&mut iop, nc, NCMD_READ, &[16, 1, 0x40_0000, 0, 0, 0], 0, 0);
        let due3 = due2 + NEAR_SEEK_CLOCKS + t;
        let dues: Vec<u64> = iop.delayed.iter().map(|d| d.due).collect();
        assert_eq!(dues, [due1, due2, due3]);
        // S-commands answer at once while reads are in flight.
        call(&mut iop, sc, SCMD_GETDISKTYPE, &[], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [DISK_PS2CD]);
        assert!(iop.take_due(due1 - 1).is_empty());
        let d = iop.take_due(due1);
        assert_eq!(d.len(), 1);
        assert_eq!(
            (d[0].ee_writes[0].0, &d[0].ee_writes[0].1[..4096]),
            (0x20_0000, &file[..4096])
        );
        assert_eq!(d[0].ee_writes[1], (0x6000, 4096u32.to_le_bytes().to_vec()));
        assert_eq!(word(&d[0].packet, 2), SIF_CMD_RPC_END);
        assert_eq!(iop.take_due(u64::MAX).len(), 2);
        assert_eq!(iop.next_due(), u64::MAX);
        // Instant timing answers at once.
        iop.cdvd.timing = CdTiming::Instant;
        call(&mut iop, nc, NCMD_READ, &[lsn, 1, 0x20_0000, 0, 0, 0], 0, 0);
        assert!(iop.delayed.is_empty() && !iop.ee_writes.is_empty() && !iop.pending.is_empty());
        // A reboot drops delayed answers and keeps the timing setting.
        iop.cdvd.timing = CdTiming::Real;
        call(&mut iop, nc, NCMD_READ, &[lsn, 1, 0x20_0000, 0, 0, 0], 0, 0);
        assert_eq!(iop.delayed.len(), 1);
        iop.finish_reboot();
        assert!(iop.delayed.is_empty());
        assert_eq!(iop.cdvd.timing, CdTiming::Real);
        assert_eq!(iop.cdvd.head, None);
    }

    #[test]
    fn fileio_tty_write_and_getstat() {
        let dir = std::env::temp_dir().join(format!("pcport-iop-stat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("B.BIN"), b"0123456789").unwrap();
        let mut iop = HleIop::default();
        iop.files.root = Some(dir);
        let fio = bind(&mut iop, SID_FILEIO);
        // _fio_write_arg: fd 1, ptr 0x1003, size 20, mis 13, aligned "Hello, world!".
        let mut w = vec![1u32, 0x1003, 20, 13];
        let mut head = b"Hello, world!".to_vec();
        head.resize(16, 0);
        w.extend(
            head.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c)),
        );
        call(&mut iop, fio, FIO_F_WRITE, &w, 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [20]);
        assert_eq!(iop.tty, [(b"Hello, world!".to_vec(), 0x1010, 7)]);
        // fd 9 (not open) → -EBADF, nothing queued.
        call(&mut iop, fio, FIO_F_WRITE, &[9, 0x1000, 4, 0], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [(-crate::fileio::EBADF) as u32]);
        assert_eq!(iop.tty.len(), 1);
        // _fio_getstat_arg: EE stat pointer, name.
        let stat = |iop: &mut HleIop, name: &[u8]| {
            let mut a = vec![0x7000u32];
            let mut n = name.to_vec();
            n.resize(16, 0);
            a.extend(n.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)));
            iop.ee_writes.clear();
            call(iop, fio, FIO_F_GETSTAT, &a, 0x3000, 4);
            let i = iop.ee_writes.iter().position(|w| w.0 == 0x7000);
            let st = i.map(|i| iop.ee_writes.remove(i).1);
            (reply(iop).1[0], st)
        };
        let (r, st) = stat(&mut iop, b"mass:/");
        assert_eq!(r, 0);
        let st = st.unwrap();
        assert_eq!(st.len(), crate::fileio::IO_STAT_SIZE);
        assert_eq!(st[0..4], 0x27u32.to_le_bytes()); // FIO_SO_IFDIR | rwx (D69)
        let (r, st) = stat(&mut iop, b"mass:/B.BIN");
        assert_eq!(r, 0);
        let st = st.unwrap();
        assert_eq!(st[0..4], 0x17u32.to_le_bytes()); // FIO_SO_IFREG | rwx (D69)
        assert_eq!(st[8..12], 10u32.to_le_bytes());
        let (r, st) = stat(&mut iop, b"mass:/NONE.BIN");
        assert_eq!(r, (-crate::fileio::ENOENT) as u32);
        assert!(st.is_none());
        assert!(iop.rpc_calls.is_empty());
    }

    #[test]
    fn padman_rpc_open_replies_and_writes_the_pad_record() {
        use crate::pad::*;
        let mut iop = HleIop::default();
        let sd = bind(&mut iop, SID_PAD);
        call(
            &mut iop,
            sd,
            PAD_RPC_FUNC,
            &[CMD_OPEN, 0, 0, 0, 0x0010_0000],
            0x2000,
            128,
        );
        assert!(iop.rpc_calls.is_empty(), "pad RPC must be served");
        // Pad record (frame 1 → second half), then the 128-byte reply.
        assert_eq!(iop.ee_writes.len(), 2, "{:?}", iop.ee_writes);
        let (rec_addr, rec) = &iop.ee_writes[0];
        assert_eq!(*rec_addr, 0x0010_0040);
        assert_eq!(rec[4], PAD_STATE_STABLE);
        let (addr, data) = &iop.ee_writes[1];
        assert_eq!((*addr, data.len()), (0x2000, 128));
        // Result word 3.
        assert_eq!(data[12..16], 1u32.to_le_bytes());
        // Per-VSync records keep coming for the open pad.
        assert_eq!(iop.pads.vsync()[0].0, 0x0010_0000);
    }

    #[test]
    fn new_padman_rpc_is_served_on_its_own_server() {
        use crate::pad::*;
        let mut iop = HleIop::default();
        let sd = bind(&mut iop, SID_PAD_NEW);
        call(
            &mut iop,
            sd,
            PAD_RPC_FUNC,
            &[NCMD_INIT, 0, 0, 0, 0x0030_0000],
            0x2000,
            128,
        );
        call(
            &mut iop,
            sd,
            PAD_RPC_FUNC,
            &[NCMD_OPEN, 0, 0, 0, 0x0010_0000],
            0x2000,
            128,
        );
        assert!(iop.rpc_calls.is_empty(), "new pad RPC must be served");
        // open_slot record, INIT reply, pad record (frame 1 → +128), reply.
        let w: Vec<(u32, usize)> = iop.ee_writes.iter().map(|(a, d)| (*a, d.len())).collect();
        assert_eq!(
            w,
            [
                (0x0030_0000, 128),
                (0x2000, 128),
                (0x0010_0080, 128),
                (0x2000, 128)
            ]
        );
        assert_eq!(iop.ee_writes[3].1[12..16], 1u32.to_le_bytes());
        // The second server answers binds/calls with an empty reply.
        let sd2 = bind(&mut iop, SID_PAD2_NEW);
        call(&mut iop, sd2, 1, &[], 0x2000, 4);
        assert!(iop.rpc_calls.is_empty());
    }

    #[test]
    fn audsrv_init_and_load_adpcm_through_the_rpc_path() {
        use crate::audsrv::*;
        let mut iop = HleIop::default();
        let sd = bind(&mut iop, SID_AUDSRV);
        call(&mut iop, sd, F_INIT, &[], 0x2000, 4);
        assert!(iop.rpc_calls.is_empty(), "audsrv INIT must be served");
        assert_eq!(reply(&mut iop).1[0], 0);
        // Sample at IOP 0x8000: header words 1 and 2 = loop 1/ch 2, pitch 0x1000.
        let mut hdr = vec![0u8; 16];
        hdr[4..8].copy_from_slice(&0x0001_0200u32.to_le_bytes());
        hdr[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        iop.dma_to_iop(0x8000, &hdr);
        call(&mut iop, sd, F_LOAD_ADPCM, &[0x8000, 64, 5], 0x2000, 16);
        assert!(iop.rpc_calls.is_empty());
        assert_eq!(reply(&mut iop).1, [0, 0x1000, 1, 2]);
        // CD functions stay reported as unimplemented.
        call(&mut iop, sd, 0x09, &[], 0x2000, 4);
        assert_eq!(iop.rpc_calls.len(), 1);
    }

    #[test]
    fn audsrv_callback_packets_flow_through_the_iop() {
        use crate::audsrv::*;
        let mut iop = HleIop::default();
        let sd = bind(&mut iop, SID_AUDSRV);
        iop.pending.clear();
        call(&mut iop, sd, F_INIT, &[], 0x2000, 4);
        // The callback BIND goes out before INIT's own RPC_END (D75).
        let order: Vec<u32> = iop.pending.iter().map(|p| word(p, 2)).collect();
        assert_eq!(order, [SIF_CMD_RPC_BIND, SIF_CMD_RPC_END]);
        iop.pending.clear();
        // The EE's _request_bind answers: rec, pkt, rpc, cd, cid, sd, buf, cbuf.
        let end = |cid, sd| packet(SIF_CMD_RPC_END, &[0, CB_PKT, 1, CB_CLIENT, cid, sd, 0, 0]);
        iop.command(&end(SIF_CMD_RPC_BIND, 0x0040_0000));
        assert_eq!(iop.audsrv.cb, CbClient::Bound(0x0040_0000));
        assert!(iop.unknown.is_empty(), "RPC_END for our client is handled");
        // Threshold + playing: the next VSync's first block calls the EE.
        call(&mut iop, sd, F_SET_THRESHOLD, &[1024], 0x2000, 4);
        call(&mut iop, sd, F_PLAY_AUDIO, &[0], 0x2000, 4);
        iop.pending.clear();
        iop.audsrv_vsync();
        let calls: Vec<Vec<u32>> = iop.pending.iter().map(|p| words(p)).collect();
        assert_eq!(calls.len(), 1, "one call in flight at a time");
        assert_eq!(
            (calls[0][2], calls[0][8], calls[0][13]),
            (SIF_CMD_RPC_CALL, CB_FILLBUF, 0x0040_0000)
        );
        iop.command(&end(SIF_CMD_RPC_CALL, 0x0040_0000));
        assert!(!iop.audsrv.cb_in_flight);
        // Another client's RPC_END stays an unknown command.
        iop.command(&packet(
            SIF_CMD_RPC_END,
            &[0, 0, 0, 0x1234, SIF_CMD_RPC_CALL, 0, 0, 0],
        ));
        assert_eq!(iop.unknown.len(), 1);
    }

    /// One 16-byte ADPCM block: filter 0, shift 0, all 28 nibbles = `nib`
    /// (nibble 1 decodes to 4096), loop `flags` in byte 1.
    fn adpcm_block(flags: u8, nib: u8) -> [u8; 16] {
        let mut b = [nib * 0x11; 16];
        b[0] = 0;
        b[1] = flags;
        b
    }

    /// A sample as audsrv's client hands it over: 16-byte header (word 1 =
    /// loop << 16 | channels << 8, word 2 = pitch) followed by the blocks.
    fn adpcm_image(pitch: u32, loop_: u32, ch: u32, blocks: &[[u8; 16]]) -> Vec<u8> {
        let mut v = vec![0u8; 16];
        v[4..8].copy_from_slice(&((loop_ << 16) | (ch << 8)).to_le_bytes());
        v[8..12].copy_from_slice(&pitch.to_le_bytes());
        v.extend(blocks.iter().flatten());
        v
    }

    /// audsrv RPC returning one word, as a signed value.
    fn audsrv_ret(iop: &mut HleIop, sd: u32, func: u32, args: &[u32]) -> i32 {
        call(iop, sd, func, args, 0x2000, 4);
        let w = reply(iop).1;
        assert_eq!(w.len(), 1);
        w[0] as i32
    }

    /// INIT, then LOAD `image` (at IOP 0x8000) as sample `id`; returns `sd`.
    fn audsrv_with_sample(iop: &mut HleIop, id: u32, image: &[u8]) -> u32 {
        use crate::audsrv::*;
        iop.audsrv.capture = true;
        let sd = bind(iop, SID_AUDSRV);
        assert_eq!(audsrv_ret(iop, sd, F_INIT, &[]), 0);
        iop.dma_to_iop(0x8000, image);
        call(
            iop,
            sd,
            F_LOAD_ADPCM,
            &[0x8000, image.len() as u32, id],
            0x2000,
            16,
        );
        assert!(iop.rpc_calls.is_empty());
        assert_eq!(reply(iop).1[0], 0);
        sd
    }

    /// Output rendered so far as (L, R) frames.
    fn out_frames(iop: &mut HleIop) -> Vec<(i16, i16)> {
        iop.audsrv
            .take_output()
            .chunks(2)
            .map(|c| (c[0], c[1]))
            .collect()
    }

    #[test]
    fn audsrv_adpcm_sample_plays_end_to_end() {
        use crate::audsrv::*;
        use crate::spu2::FLAG_END;
        let mut iop = HleIop::default();
        // Two blocks of nibble 1 (= 4096 per sample), the second with END:
        // 56 samples at pitch 0x1000. Header: no loop, 2 channels.
        let img = adpcm_image(0x1000, 0, 2, &[adpcm_block(0, 1), adpcm_block(FLAG_END, 1)]);
        assert_eq!(img.len(), 48);
        let sd = audsrv_with_sample(&mut iop, 5, &img);
        // LOAD copied the data (not the header) to SPU2 RAM at 0x5010.
        assert_eq!(iop.audsrv.spu.ram_byte(0x5010), 0, "block 0 byte 0");
        assert_eq!(iop.audsrv.spu.ram_byte(0x5011), 0, "block 0 flags");
        assert_eq!(iop.audsrv.spu.ram_byte(0x5012), 0x11, "first nibbles");
        assert_eq!(iop.audsrv.spu.ram_byte(0x5021), FLAG_END, "block 1 flags");
        // Volume: left 0x2000 -> 4096 * 0x4000 >> 15 = 2048;
        // right 0x3fff -> 4096 * 0x7ffe >> 15 = 4095.
        assert_eq!(
            audsrv_ret(&mut iop, sd, F_SET_ADPCM_VOL, &[1, 0x2000, 0x3fff]),
            0
        );
        // "Any voice" (-1) picks the first free one from 1: voice 1.
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_ADPCM, &[u32::MAX, 5]), 1);
        assert_eq!(audsrv_ret(&mut iop, sd, F_IS_ADPCM_PLAYING, &[1, 5]), 1);
        // The first VSync renders one 512-frame block (800.8 >= 512).
        iop.audsrv_vsync();
        let f = out_frames(&mut iop);
        assert_eq!(f.len(), 512);
        assert!(f[..56].iter().all(|&x| x == (2048, 4095)), "{:?}", &f[..60]);
        assert!(f[56..].iter().all(|&x| x == (0, 0)), "silence after END");
        // The END block set ENDX: the voice is free again.
        assert_eq!(audsrv_ret(&mut iop, sd, F_IS_ADPCM_PLAYING, &[1, 5]), 0);
    }

    #[test]
    fn audsrv_adpcm_pitch_comes_from_the_header() {
        use crate::audsrv::*;
        use crate::spu2::FLAG_END;
        let mut iop = HleIop::default();
        // Pitch 0x800: each sample is held for two output frames, so the
        // 56 samples last 112 frames.
        let img = adpcm_image(0x800, 0, 1, &[adpcm_block(0, 1), adpcm_block(FLAG_END, 1)]);
        let sd = audsrv_with_sample(&mut iop, 1, &img);
        let slow = audsrv_ret(&mut iop, sd, F_SET_ADPCM_VOL, &[2, 0x3fff, 0x3fff]);
        assert_eq!(slow, 0);
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_ADPCM, &[2, 1]), 2);
        iop.audsrv_vsync();
        let f = out_frames(&mut iop);
        assert!(
            f[..112].iter().all(|&x| x == (4095, 4095)),
            "{:?}",
            &f[100..116]
        );
        assert!(f[112..].iter().all(|&x| x == (0, 0)));
    }

    #[test]
    fn audsrv_looping_adpcm_keeps_sounding_until_init_adpcm() {
        use crate::audsrv::*;
        use crate::spu2::{FLAG_END, FLAG_REPEAT, FLAG_START};
        let mut iop = HleIop::default();
        // One block, START | REPEAT | END: ENDX is set at every pass, the
        // voice jumps back to the loop start and never stops.
        let looped = adpcm_block(FLAG_START | FLAG_REPEAT | FLAG_END, 1);
        let img = adpcm_image(0x1000, 1, 1, &[looped]);
        let sd = audsrv_with_sample(&mut iop, 3, &img);
        assert_eq!(
            audsrv_ret(&mut iop, sd, F_SET_ADPCM_VOL, &[4, 0x3fff, 0x3fff]),
            0
        );
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_ADPCM, &[4, 3]), 4);
        assert_eq!(audsrv_ret(&mut iop, sd, F_IS_ADPCM_PLAYING, &[4, 3]), 1);
        let mut frames = 0;
        for _ in 0..4 {
            iop.audsrv_vsync();
            let f = out_frames(&mut iop);
            frames += f.len();
            // VSyncs render 1 or 2 blocks of 512 frames; every one of them
            // is full of 4095 (4096 * 0x7ffe >> 15) on both sides.
            assert!(!f.is_empty() && f.len().is_multiple_of(512));
            assert!(f.iter().all(|&x| x == (4095, 4095)));
        }
        // 4 VSyncs = 3203.2 frames -> 6 blocks (acc 800.8 / 1089.6 / ...).
        assert_eq!(frames, 6 * 512);
        // The loop end (after 28 frames) set ENDX: reported as not playing
        // although the voice keeps sounding.
        assert_eq!(audsrv_ret(&mut iop, sd, F_IS_ADPCM_PLAYING, &[4, 3]), 0);
        assert!(iop.audsrv.spu.any_active());
        // INIT_ADPCM keys every voice off.
        assert_eq!(audsrv_ret(&mut iop, sd, F_INIT_ADPCM, &[]), 0);
        iop.audsrv_vsync();
        let f = out_frames(&mut iop);
        assert!(!f.is_empty() && f.iter().all(|&x| x == (0, 0)));
    }

    #[test]
    fn audsrv_pcm_stream_and_adpcm_voice_add_then_clamp() {
        use crate::audsrv::*;
        use crate::spu2::FLAG_END;
        let mut iop = HleIop::default();
        let img = adpcm_image(0x1000, 0, 1, &[adpcm_block(FLAG_END, 1)]);
        let sd = audsrv_with_sample(&mut iop, 1, &img);
        // Voice 1 (28 samples of 4096): left 0x2000 -> 2048, right -> 4095.
        assert_eq!(
            audsrv_ret(&mut iop, sd, F_SET_ADPCM_VOL, &[1, 0x2000, 0x3fff]),
            0
        );
        // PCM stream, 48000/16/2: frame = (1000, 3000) = word 0x0bb8_03e8.
        let mut pcm = vec![2048 * 4]; // 2048 frames = 8192 bytes
        pcm.extend(std::iter::repeat_n(0x0bb8_03e8u32, 2048));
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_AUDIO, &pcm), 8192);
        // The read head starts mid-ring on zeros: point it at our data.
        iop.audsrv.readpos = 0;
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_ADPCM, &[1, 1]), 1);
        iop.audsrv_vsync();
        let f = out_frames(&mut iop);
        assert_eq!(f.len(), 512);
        // Sum without clamping: L 1000 + 2048, R 3000 + 4095; then PCM only.
        assert!(f[..28].iter().all(|&x| x == (3048, 7095)), "{:?}", &f[..30]);
        assert!(f[28..].iter().all(|&x| x == (1000, 3000)));
        // Overflow: PCM full scale (32767, 32767) + voice clamps to 32767.
        let at = iop.audsrv.writepos; // the second write lands here
        let mut pcm = vec![2048 * 4];
        pcm.extend(std::iter::repeat_n(0x7fff_7fffu32, 2048));
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_AUDIO, &pcm), 8192);
        iop.audsrv.readpos = at;
        assert_eq!(audsrv_ret(&mut iop, sd, F_PLAY_ADPCM, &[1, 1]), 1);
        iop.audsrv_vsync(); // 2 blocks this time (1089.6 accumulated)
        let f = out_frames(&mut iop);
        assert_eq!(f.len(), 1024);
        assert!(f[..28].iter().all(|&x| x == (32767, 32767)), "clamped");
        assert!(f[28..512].iter().all(|&x| x == (32767, 32767)), "PCM alone");
    }

    /// Packs `bytes` (NUL padded to whole words) into RPC argument words.
    fn name_words(bytes: &[u8]) -> Vec<u32> {
        let mut n = bytes.to_vec();
        n.resize(n.len().div_ceil(4) * 4 + 4, 0);
        n.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    }

    /// Fixture for the D69 RPC tests: assets `A.BIN` (8 bytes), save root
    /// not yet created.
    fn fio_iop(tag: &str) -> (HleIop, u32, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("pcport-iop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("assets")).unwrap();
        std::fs::write(base.join("assets/A.BIN"), b"abcdefgh").unwrap();
        let mut iop = HleIop::default();
        iop.files.root = Some(base.join("assets"));
        iop.files.save_root = Some(base.join("save"));
        let fio = bind(&mut iop, SID_FILEIO);
        (iop, fio, base.join("save"))
    }

    /// One FILEIO call taking a path; returns the reply result as i32.
    fn path_call(iop: &mut HleIop, fio: u32, func: u32, path: &[u8]) -> i32 {
        call(iop, fio, func, &name_words(path), 0x3000, 4);
        reply(iop).1[0] as i32
    }

    #[test]
    fn fileio_mkdir_dopen_dread_dclose_over_rpc() {
        use crate::fileio::{EBADF, EEXIST, ENOTDIR, EROFS, IO_DIRENT_SIZE};
        let (mut iop, fio, saves) = fio_iop("dir");
        assert_eq!(path_call(&mut iop, fio, FIO_F_MKDIR, b"host:SAVES"), 0);
        assert!(saves.join("SAVES").is_dir());
        assert_eq!(
            path_call(&mut iop, fio, FIO_F_MKDIR, b"host:SAVES"),
            -EEXIST
        );
        assert_eq!(
            path_call(&mut iop, fio, FIO_F_DOPEN, b"host:A.BIN"),
            -ENOTDIR
        );
        let dfd = path_call(&mut iop, fio, FIO_F_DOPEN, b"host:") as u32;
        assert_eq!(dfd, 0x100);
        // dread: reply = name length, the io_dirent_t goes to EE `buf`.
        for (name, mode, size) in [("A.BIN", 0x17u32, 8u32), ("SAVES", 0x27, 0)] {
            call(&mut iop, fio, FIO_F_DREAD, &[dfd, 0x5000], 0x3000, 4);
            assert_eq!(iop.ee_writes.len(), 2, "{:?}", iop.ee_writes);
            let (addr, ent) = iop.ee_writes.remove(0);
            assert_eq!((addr, ent.len()), (0x5000, IO_DIRENT_SIZE));
            assert_eq!(ent[0..4], mode.to_le_bytes());
            assert_eq!(ent[8..12], size.to_le_bytes());
            assert_eq!(ent[12..20], [0, 0, 0, 0, 1, 1, 0xD0, 0x07]);
            assert_eq!(&ent[40..40 + name.len()], name.as_bytes());
            assert_eq!(ent[40 + name.len()], 0);
            assert_eq!(reply(&mut iop), (0x3000, vec![name.len() as u32]));
        }
        // End of directory: result 0, no dirent written.
        call(&mut iop, fio, FIO_F_DREAD, &[dfd, 0x5000], 0x3000, 4);
        assert_eq!(reply(&mut iop), (0x3000, vec![0]));
        call(&mut iop, fio, FIO_F_DCLOSE, &[dfd], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [0]);
        // Closed / never opened / a file fd: -EBADF, nothing written to EE.
        for fd in [dfd, 0x105, 3, u32::MAX] {
            call(&mut iop, fio, FIO_F_DREAD, &[fd, 0x5000], 0x3000, 4);
            assert_eq!(reply(&mut iop).1, [(-EBADF) as u32], "fd {fd:#x}");
        }
        call(&mut iop, fio, FIO_F_DCLOSE, &[dfd], 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [(-EBADF) as u32]);
        // remove / rmdir: save entries only.
        assert_eq!(
            path_call(&mut iop, fio, FIO_F_REMOVE, b"host:A.BIN"),
            -EROFS
        );
        assert_eq!(path_call(&mut iop, fio, FIO_F_RMDIR, b"host:SAVES"), 0);
        assert!(!saves.join("SAVES").exists());
        assert!(iop.rpc_calls.is_empty(), "{:?}", iop.rpc_calls);
    }

    #[test]
    fn fileio_write_open_queues_a_file_write_not_tty() {
        use crate::fileio::{EBADF, EROFS};
        let (mut iop, fio, saves) = fio_iop("fwrite");
        // _fio_open_arg: mode O_WRONLY|O_CREAT, name.
        let mut open = vec![0x0202u32];
        open.extend(name_words(b"host:out.bin"));
        call(&mut iop, fio, FIO_F_OPEN, &open, 0x3000, 4);
        let fd = reply(&mut iop).1[0];
        assert_eq!(fd, 3);
        assert!(saves.join("out.bin").is_file());
        // _fio_write_arg: fd, ptr 0x1003, size 20, mis 13, head "Hello, world!".
        let write = |fd: u32| {
            let mut w = vec![fd, 0x1003, 20, 13];
            w.extend(name_words(b"Hello, world!").iter().take(4));
            w
        };
        call(&mut iop, fio, FIO_F_WRITE, &write(fd), 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [20]);
        assert!(iop.tty.is_empty());
        assert_eq!(
            iop.file_writes,
            [(3, (b"Hello, world!".to_vec(), 0x1010, 7))]
        );
        // What the SIF DMA syscall does with the job.
        let (fd, (mut bytes, _ee, _len)) = iop.file_writes.pop().unwrap();
        bytes.extend_from_slice(b"1234567");
        assert_eq!(iop.files.write_data(fd, &bytes), Ok(20));
        assert_eq!(
            std::fs::read(saves.join("out.bin")).unwrap(),
            b"Hello, world!1234567"
        );
        // fd 1 still goes to the tty queue.
        call(&mut iop, fio, FIO_F_WRITE, &write(1), 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [20]);
        assert_eq!(iop.tty.len(), 1);
        assert!(iop.file_writes.is_empty());
        // A read-only host fd: -EBADF and nothing queued.
        let mut ro = vec![1u32];
        ro.extend(name_words(b"host:A.BIN"));
        call(&mut iop, fio, FIO_F_OPEN, &ro, 0x3000, 4);
        let rfd = reply(&mut iop).1[0];
        call(&mut iop, fio, FIO_F_WRITE, &write(rfd), 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [(-EBADF) as u32]);
        assert!(iop.file_writes.is_empty() && iop.tty.len() == 1);
        // Without a save root a write open fails with -EROFS.
        iop.files.save_root = None;
        call(&mut iop, fio, FIO_F_OPEN, &open, 0x3000, 4);
        assert_eq!(reply(&mut iop).1, [(-EROFS) as u32]);
    }

    #[test]
    fn reboot_keeps_the_pad_script_but_closes_pads() {
        let mut iop = HleIop::default();
        iop.pads.script = crate::pad::PadScript::parse("3:start").unwrap();
        let (_, _) = iop.pads.call(&{
            let mut r = vec![crate::pad::CMD_OPEN, 0, 0, 0, 0x2000];
            r.resize(32, 0);
            r
        });
        iop.pads.vsync();
        iop.finish_reboot();
        assert_eq!(iop.reboots, 1);
        assert!(iop.pads.open.is_empty());
        assert_eq!(iop.pads.vsyncs, 1);
        assert_eq!(
            iop.pads.script.events,
            vec![(3, crate::pad::PadInput::pressed(crate::pad::BTN_START))]
        );
    }
}
