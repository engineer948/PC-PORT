// SPDX-License-Identifier: GPL-3.0-or-later
//! EE kernel syscall HLE (high-level emulation) hook.
//!
//! Syscall and SIF register numbers are facts from ps2sdk's public headers
//! (AFL-2.0; numbers only, no code copied — see CREDITS.md).
//!
//! Calling convention (EE kernel, public ps2sdk ABI): the syscall number is in
//! `v1` (r3), arguments in `a0..a3` (r4..r7), the result goes to `v0` (r2).
//! Negative numbers are the interrupt-context variants of the same call.
//!
//! Only a handful of calls exist yet. Every other number is reported as
//! "unimplemented" and returns 0 in `v0`, so a program keeps running and the
//! missing call shows up in the run report (input for `missing_report`).

/// `Exit(int status)`. Number from the public ps2sdk kernel syscall list;
/// UNVERIFIED until the generated syscall table (NEXT accelerator C) exists.
pub const SYS_EXIT: i32 = 4;

/// `SetupThread(gp, stack, stack_size, args, root)` → initial stack pointer.
/// Called by ps2sdk's crt0 (`RFU060` in the public list). `stack == -1` puts
/// the stack at the top of RAM. Sets `gp` and records the stack bottom (for
/// `SetupHeap(.., -1)`); `args` is left untouched (argc stays 0 in `.bss`).
pub const SYS_SETUP_THREAD: i32 = 60;
/// `SetupHeap(heap_start, heap_size)` → heap end; `heap_size == -1` means
/// "up to the stack bottom" (`RFU061`).
pub const SYS_SETUP_HEAP: i32 = 61;
/// `EndOfHeap()` → heap end recorded by `SetupHeap`.
pub const SYS_END_OF_HEAP: i32 = 62;
/// `FlushCache(op)`: no caches are modelled → no-op, returns 0.
pub const SYS_FLUSH_CACHE: i32 = 100;
/// `AddDmacHandler(channel, handler, next)` → handler id (> 0).
pub const SYS_ADD_DMAC_HANDLER: i32 = 18;
/// `RemoveDmacHandler(channel, id)` → id, or -1 if there is no such handler.
pub const SYS_REMOVE_DMAC_HANDLER: i32 = 19;
/// `_EnableDmac(channel)`: enables the channel's handlers and its D_STAT
/// interrupt mask bit (D55).
pub const SYS_ENABLE_DMAC: i32 = 22;
/// `_DisableDmac(channel)`: the reverse of `_EnableDmac`.
pub const SYS_DISABLE_DMAC: i32 = 23;
/// `SetGsCrt(interlace, mode, ffmd)`: the video mode is recorded, nothing
/// else happens (the frame size comes from the GS display registers).
pub const SYS_SET_GS_CRT: i32 = 2;
/// `sceSifDmaStat(id)`: < 0 = transfer finished (always, in the HLE).
pub const SYS_SIF_DMA_STAT: i32 = 118;
/// `sceSifSetDma(transfers, count)` → transfer id (> 0); see [`crate::iop`].
pub const SYS_SIF_SET_DMA: i32 = 119;
/// `sceSifSetDChain()`: no SIF DMA is modelled yet → no-op.
pub const SYS_SIF_SET_DCHAIN: i32 = 120;
/// `sceSifSetReg(reg, value)`.
pub const SYS_SIF_SET_REG: i32 = 121;
/// `sceSifGetReg(reg)`.
pub const SYS_SIF_GET_REG: i32 = 122;
/// `SetSyscall(number, handler)` (`RFU116`): installs a guest function as the
/// kernel's handler of `number` (D100). The HLE writes it into
/// [`SYSCALL_TABLE`]; programs that add their own kernel calls search kernel
/// RAM for these words to find the table.
pub const SYS_SET_SYSCALL: i32 = 116;
/// `GetEntryAddress(number)` (`0x5B`): the number's [`SYSCALL_TABLE`] word,
/// 0 for the HLE's built-in calls (D100).
pub const SYS_GET_ENTRY_ADDRESS: i32 = 91;
/// `Deci2Call(op, param)` (`0x7C`): the DECI2 debug channel of development
/// kits. A retail console has no DECI2 host, so every operation fails with
/// -1 and programs skip their debug output (D103). Answering 0 made a
/// program wait forever for a send to complete.
pub const SYS_DECI2_CALL: i32 = 124;
/// `SetOsdConfigParam(ConfigParam *)` / `GetOsdConfigParam(ConfigParam *)`
/// (`0x4A`/`0x4B`): the console's system settings word (D115).
pub const SYS_SET_OSD_CONFIG: i32 = 74;
pub const SYS_GET_OSD_CONFIG: i32 = 75;
/// Default `ConfigParam` (ps2sdk `osd_config.h` bit layout, facts only): 4:3
/// screen, RGB, non-Japanese (bit 4), OSD version 2 (bits 13–15), English
/// (language 1, bits 16–20), GMT. Programs that read 0 see Japanese.
pub const DEFAULT_OSD_CONFIG: u32 = 1 << 4 | 2 << 13 | 1 << 16;
/// `sceSifStopDma()` (`0x6B`): SIF DMA always finishes at once in the HLE.
pub const SYS_SIF_STOP_DMA: i32 = 107;
/// Kernel (kseg0) address of the HLE's syscall table: one word per number,
/// 0 = the HLE's built-in call (D100). Handlers outside the program's code
/// (kernel code a program copied into kernel RAM, as ps2sdk's kernel patches
/// do) cannot run, so their numbers keep the built-in call. Low physical RAM is kernel space on the
/// real console, so no user program keeps data there.
pub const SYSCALL_TABLE: u32 = 0x8000_1000;
/// Syscall numbers the table covers (`0..SYSCALL_TABLE_LEN`).
pub const SYSCALL_TABLE_LEN: u32 = 256;
// Numbers verified 2026-12-01 against ps2sdk's public `syscallnr.h` (facts
// only; 60/61 are listed as RFU060/RFU061 there). Argument conventions of
// SetupThread/SetupHeap are still from memory (UNVERIFIED).

/// SIF registers (facts from ps2sdk's public `sifdma.h`): hardware registers
/// 1..=4 (MAINADDR, SUBADDR, MSFLAG, SMFLAG) and software "system" registers
/// `0x8000_0000 | n`. No IOP runs yet, so the HLE answers as if the IOP had
/// finished booting: SMFLAG reports SIFINIT | CMDINIT | BOOTEND, SUBADDR a
/// placeholder IOP command-buffer address (DECISIONS D32).
pub const SIF_REG_SUBADDR: u32 = 2;
pub const SIF_REG_SMFLAG: u32 = 4;
pub const SIF_REG_SYSTEM: u32 = 0x8000_0000;
pub const SIF_STAT_SIFINIT: u32 = 0x1_0000;
pub const SIF_STAT_CMDINIT: u32 = 0x2_0000;
pub const SIF_STAT_BOOTEND: u32 = 0x4_0000;
/// Placeholder IOP-side command buffer address (IOP RAM is not modelled).
pub const HLE_IOP_CMD_BUFFER: u32 = 0x0001_F000;
/// Number of hardware / system SIF registers kept (indices beyond are ignored).
const SIF_REGS: usize = 32;

/// PC-PORT private debug print: `a0` = guest address, `a1` = byte length.
/// Deliberately far outside the kernel's syscall number range, so it can never
/// collide with a real call. Used by our own test programs only.
pub const SYS_PCPORT_DEBUG_PRINT: i32 = 0x5043_5054; // "PCPT"

/// Maximum bytes one debug print may write (longer requests are truncated).
pub const MAX_PRINT_LEN: u64 = 4096;

/// Maximum total debug output per run.
pub const MAX_STDOUT: usize = 1 << 20;
/// Maximum distinct unimplemented-syscall entries kept per run.
pub const MAX_UNIMPLEMENTED: usize = 256;

use pc_port_arch_mips::{gpr, DS, NPC, PC};
use pc_port_ir::{GuestState, RegFile};

/// One syscall number that has no HLE implementation yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnimplementedSyscall {
    pub num: i32,
    /// pc of the first call.
    pub first_pc: u32,
    pub count: u64,
}

/// Per-run HLE bookkeeping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HleState {
    /// Debug output bytes written so far (capped at [`MAX_STDOUT`]).
    pub stdout_total: usize,
    /// Sorted by first occurrence; capped at [`MAX_UNIMPLEMENTED`] entries.
    pub unimplemented: Vec<UnimplementedSyscall>,
    /// `run --native` (D86): pcs (with `ds = 0`) where native code handed
    /// over to the interpreter → instructions interpreted from there.
    /// Capped at `native::MAX_KNOWN_ENTRIES` distinct pcs.
    pub native_fallbacks: std::collections::BTreeMap<u32, u64>,
    /// Lowest address of the main thread's stack (set by `SetupThread`).
    pub stack_bottom: Option<u32>,
    /// Heap end (set by `SetupHeap`, read by `EndOfHeap`).
    pub heap_end: u32,
    /// SIF registers written by the program (`None` = never written).
    pub sif_hw: [Option<u32>; SIF_REGS],
    pub sif_sys: [Option<u32>; SIF_REGS],
    /// SMFLAG bits cleared by the EE (see [`HleState::sif_get`]).
    pub smflag_cleared: u32,
    /// EE threads and semaphores (D43).
    pub threads: crate::threads::Threads,
    /// Interrupt controller + VSync clock (D44).
    pub intc: crate::intc::Intc,
    /// Last SIF DMA transfer id handed out.
    pub dma_id: u32,
    /// DMAC interrupt handlers in call order.
    pub dmac_handlers: Vec<DmacHandler>,
    /// Last DMAC handler id handed out.
    pub dmac_id: u32,
    /// `v0` of the last nested interrupt handler call (negative = cancels the chain).
    pub handler_ret: u32,
    /// Last `SetGsCrt(interlace, mode, ffmd)` arguments.
    pub gs_crt: Option<(u32, u32, u32)>,
    /// Memory-mapped devices (D38).
    pub devices: crate::devices::Devices,
    /// The HLE IOP (SIF command channel).
    pub iop: crate::iop::HleIop,
    /// `SetOsdConfigParam` value; `None` = [`DEFAULT_OSD_CONFIG`] (D115).
    pub osd_config: Option<u32>,
    /// `argv` for `main`, written into `SetupThread`'s argument block (D108).
    pub boot_argv: Vec<Vec<u8>>,
    /// `SetSyscall` was called: [`SYSCALL_TABLE`] in guest RAM is consulted
    /// before the built-in calls (D100, `crate::syscall`).
    pub user_syscalls: bool,
    /// Interrupt work (DMA-end handlers, SIF packets, due INTC causes) was
    /// held back because the running code had interrupts disabled; it runs
    /// at the first service point with them enabled again (D119).
    pub irq_deferred: bool,
    /// INTC causes raised while interrupts were disabled; their handlers
    /// run once when they are enabled again (D119).
    pub deferred_causes: u32,
}

/// One `AddDmacHandler` registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmacHandler {
    pub id: u32,
    pub channel: u32,
    pub addr: u32,
    /// `AddDmacHandler2`'s argument (a3), passed as the handler's second
    /// argument (D126); 0 for `AddDmacHandler`.
    pub arg: u32,
    pub enabled: bool,
}

/// Where `AddIntcHandler`/`AddDmacHandler` put a new handler (`next`
/// argument, observed on hardware): 0 = front, -1 = back, a handler id =
/// directly before that handler. An unknown id appends.
pub fn insert_position(len: usize, next: u32, index_of: impl Fn(u32) -> Option<usize>) -> usize {
    match next {
        0 => 0,
        u32::MAX => len,
        id => index_of(id).unwrap_or(len),
    }
}

/// Maximum DMAC handlers kept / SIF DMA transfers read per call.
const MAX_DMAC_HANDLERS: usize = 32;
const MAX_SIF_DMA: u64 = 32;

impl HleState {
    fn sif_slot(&mut self, reg: u32) -> Option<&mut Option<u32>> {
        let (bank, i) = if reg & SIF_REG_SYSTEM != 0 {
            (&mut self.sif_sys, reg & !SIF_REG_SYSTEM)
        } else {
            (&mut self.sif_hw, reg)
        };
        bank.get_mut(i as usize)
    }

    /// `sceSifGetReg`: a written value, else the "IOP booted" defaults.
    /// SMFLAG is a flag register: EE writes clear bits (ps2sdk's IOP reset
    /// clears BOOTEND/SIFINIT/CMDINIT and waits for them); an IOP reboot
    /// started by SIF_CMD_RESET_CMD completes on the next SMFLAG read and
    /// sets all three again (D32).
    pub fn sif_get(&mut self, reg: u32) -> u32 {
        if reg == SIF_REG_SMFLAG {
            if self.iop.rebooting {
                self.iop.finish_reboot();
                self.smflag_cleared = 0;
            }
            return (SIF_STAT_SIFINIT | SIF_STAT_CMDINIT | SIF_STAT_BOOTEND) & !self.smflag_cleared;
        }
        if let Some(Some(v)) = self.sif_slot(reg).map(|s| *s) {
            return v;
        }
        match reg {
            SIF_REG_SMFLAG => SIF_STAT_SIFINIT | SIF_STAT_CMDINIT | SIF_STAT_BOOTEND,
            SIF_REG_SUBADDR => HLE_IOP_CMD_BUFFER,
            _ => 0,
        }
    }

    /// `sceSifSetReg`: stores the value (unknown registers are ignored).
    pub fn sif_set(&mut self, reg: u32, v: u32) {
        if reg == SIF_REG_SMFLAG {
            self.smflag_cleared |= v;
            return;
        }
        if let Some(s) = self.sif_slot(reg) {
            *s = Some(v);
        }
    }
}

/// What the caller must do after [`syscall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The program called `Exit(status)`; state is left at the syscall.
    Exit(i32),
    /// Continue at the instruction after the syscall (`pc` already advanced).
    /// `new_unimplemented` is set the first time an unknown number is seen.
    Continue { new_unimplemented: Option<i32> },
}

const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const GP: u8 = 28;

/// Sign-extends a 32-bit kernel result into a 64-bit GPR value.
fn sx(v: u32) -> u64 {
    v as i32 as i64 as u64
}

/// Handles the `SYSCALL` at `pc` (the interpreter/lifted code left the state
/// exactly as before the instruction). Debug output goes to `out`.
/// The single HLE implementation, used by the interpreter runner and by
/// native ports (through the `port-rt` library).
pub fn syscall(
    st: &mut GuestState,
    rf: &RegFile,
    mem_mask: u64,
    hs: &mut HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Action {
    let prof = hs.devices.prof_in(crate::profile::Cat::Syscall);
    let a = syscall_inner(st, rf, mem_mask, hs, out);
    hs.devices.prof_out(prof);
    a
}

fn syscall_inner(
    st: &mut GuestState,
    rf: &RegFile,
    mem_mask: u64,
    hs: &mut HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Action {
    let pc = st.reg(PC) as u32;
    let num = st.reg(gpr(V1)) as u32 as i32;
    let mut new_unimplemented = None;
    // Negative numbers are the interrupt-context variants (`isce…`) of the
    // same call; the HLE treats both alike.
    let key = if num < 0 { num.wrapping_neg() } else { num };
    let rd = |st: &GuestState, a: u32| -> u32 {
        let m = |o: u32| st.mem[((a.wrapping_add(o)) as u64 & mem_mask) as usize] as u32;
        m(0) | m(1) << 8 | m(2) << 16 | m(3) << 24
    };
    // Threads and semaphores (D43): state changes only; the run loop
    // switches registers afterwards ([`crate::threads::Threads::dispatch`]).
    hs.threads.note_syscall(num);
    let thread_call = hs
        .threads
        .syscall(num, st, rf, mem_mask, &mut hs.devices.scratchpad)
        .is_some()
        || hs.intc.syscall(num, st, rf).is_some(); // interrupts (D44)
    match key {
        _ if thread_call => {}
        SYS_EXIT => return Action::Exit(st.reg(gpr(A0)) as u32 as i32),
        SYS_SETUP_THREAD => {
            let ram_top = (mem_mask as u32).wrapping_add(1);
            let (stack, size) = (st.reg(gpr(A1)) as u32, st.reg(gpr(A2)) as u32);
            let (bottom, top) = if stack == u32::MAX {
                (ram_top.wrapping_sub(size), ram_top)
            } else {
                (stack, stack.wrapping_add(size))
            };
            hs.stack_bottom = Some(bottom);
            write_boot_args(st, mem_mask, st.reg(gpr(A3)) as u32, &hs.boot_argv);
            let gp = st.reg(gpr(A0));
            st.set_reg(rf, gpr(GP), gp);
            st.set_reg(rf, gpr(V0), sx(top & !15));
        }
        SYS_SETUP_HEAP => {
            let (start, size) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)) as u32);
            hs.heap_end = if size == u32::MAX {
                hs.stack_bottom
                    .unwrap_or_else(|| (mem_mask as u32).wrapping_add(1))
            } else {
                start.wrapping_add(size)
            };
            st.set_reg(rf, gpr(V0), sx(hs.heap_end));
        }
        SYS_END_OF_HEAP => st.set_reg(rf, gpr(V0), sx(hs.heap_end)),
        SYS_FLUSH_CACHE | SYS_SIF_SET_DCHAIN => st.set_reg(rf, gpr(V0), 0),
        SYS_ADD_DMAC_HANDLER => {
            let (ch, handler, next) = (
                st.reg(gpr(A0)) as u32,
                st.reg(gpr(A1)) as u32,
                st.reg(gpr(A2)) as u32,
            );
            let id = if hs.dmac_handlers.len() < MAX_DMAC_HANDLERS {
                hs.dmac_id += 1;
                let at = insert_position(hs.dmac_handlers.len(), next, |id| {
                    hs.dmac_handlers.iter().position(|h| h.id == id)
                });
                let h = DmacHandler {
                    id: hs.dmac_id,
                    channel: ch,
                    addr: handler,
                    arg: st.reg(gpr(A3)) as u32,
                    enabled: false,
                };
                hs.dmac_handlers.insert(at, h);
                hs.dmac_id as u64
            } else {
                u32::MAX as i32 as i64 as u64
            };
            st.set_reg(rf, gpr(V0), id);
        }
        SYS_REMOVE_DMAC_HANDLER => {
            let (ch, id) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)) as u32);
            let n = hs.dmac_handlers.len();
            hs.dmac_handlers
                .retain(|h| !(h.channel == ch && h.id == id));
            let ok = hs.dmac_handlers.len() != n;
            st.set_reg(rf, gpr(V0), if ok { id as u64 } else { sx(u32::MAX) });
        }
        SYS_ENABLE_DMAC | SYS_DISABLE_DMAC => {
            let ch = st.reg(gpr(A0)) as u32;
            let on = key == SYS_ENABLE_DMAC;
            for h in hs.dmac_handlers.iter_mut().filter(|h| h.channel == ch) {
                h.enabled = on;
            }
            hs.devices.set_dmac_mask(ch, on);
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_SET_GS_CRT => {
            let a = |r: u8| st.reg(gpr(r)) as u32;
            hs.gs_crt = Some((a(A0), a(A1), a(A2)));
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_SIF_DMA_STAT => st.set_reg(rf, gpr(V0), sx(u32::MAX)),
        SYS_SIF_SET_DMA => {
            // SifDmaTransfer_t[count]: src, dest, size, attr (16 bytes each).
            let (arr, n) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)).min(MAX_SIF_DMA));
            let cmd_buf = hs.sif_get(SIF_REG_SUBADDR);
            for i in 0..n as u32 {
                let e = arr.wrapping_add(16 * i);
                let (src, dest, size) = (rd(st, e), rd(st, e + 4), rd(st, e + 8));
                if crate::iop::trace_enabled() {
                    let attr = rd(st, e + 12);
                    eprintln!("[iop] sif dma src {src:#010x} dest {dest:#010x} size {size:#x} attr {attr:#x}");
                    if size <= 0x100 && attr == 0 {
                        let b: Vec<u8> = (0..size)
                            .map(|k| st.mem[(src.wrapping_add(k) as u64 & mem_mask) as usize])
                            .collect();
                        // Printable ASCII only; everything else as \xNN.
                        let t: String = b
                            .iter()
                            .map(|&c| {
                                if (0x20..0x7f).contains(&c) {
                                    (c as char).to_string()
                                } else {
                                    format!("\\x{c:02x}")
                                }
                            })
                            .collect();
                        eprintln!("[iop]   data {t}");
                    }
                }
                if dest == cmd_buf {
                    let len = (size as usize).min(crate::iop::MAX_PACKET);
                    let p: Vec<u8> = (0..len as u32)
                        .map(|k| st.mem[(src.wrapping_add(k) as u64 & mem_mask) as usize])
                        .collect();
                    hs.iop.clock = hs.intc.clock;
                    hs.iop.command(&p);
                    drain_iop_output(st, mem_mask, hs, out);
                } else {
                    // Send data (RPC arguments, IRX images) into IOP RAM.
                    let len = (size as usize).min(crate::iop::IOP_RAM_SIZE) as u32;
                    let data: Vec<u8> = (0..len)
                        .map(|k| st.mem[(src.wrapping_add(k) as u64 & mem_mask) as usize])
                        .collect();
                    hs.iop.dma_to_iop(dest, &data);
                }
            }
            hs.dma_id = hs.dma_id.wrapping_add(1).max(1);
            st.set_reg(rf, gpr(V0), hs.dma_id as u64);
        }
        SYS_SIF_SET_REG => {
            let (reg, v) = (st.reg(gpr(A0)) as u32, st.reg(gpr(A1)) as u32);
            hs.sif_set(reg, v);
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_SET_SYSCALL => {
            let n = (st.reg(gpr(A0)) as u32 as i32).unsigned_abs();
            if n < SYSCALL_TABLE_LEN {
                let entry = st.reg(gpr(A1)) as u32;
                let at = SYSCALL_TABLE + 4 * n;
                for (k, b) in entry.to_le_bytes().into_iter().enumerate() {
                    st.mem[(at.wrapping_add(k as u32) as u64 & mem_mask) as usize] = b;
                }
                hs.user_syscalls = true;
            }
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_DECI2_CALL => st.set_reg(rf, gpr(V0), sx(u32::MAX)),
        SYS_SET_OSD_CONFIG => {
            hs.osd_config = Some(rd(st, st.reg(gpr(A0)) as u32));
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_GET_OSD_CONFIG => {
            let v = hs.osd_config.unwrap_or(DEFAULT_OSD_CONFIG);
            let p = st.reg(gpr(A0)) as u32;
            for (k, b) in v.to_le_bytes().into_iter().enumerate() {
                st.mem[(p.wrapping_add(k as u32) as u64 & mem_mask) as usize] = b;
            }
            st.set_reg(rf, gpr(V0), 0);
        }
        SYS_SIF_STOP_DMA => st.set_reg(rf, gpr(V0), 0),
        SYS_GET_ENTRY_ADDRESS => {
            let n = (st.reg(gpr(A0)) as u32 as i32).unsigned_abs();
            let v = if n < SYSCALL_TABLE_LEN {
                rd(st, SYSCALL_TABLE + 4 * n)
            } else {
                0
            };
            st.set_reg(rf, gpr(V0), sx(v));
        }
        SYS_SIF_GET_REG => {
            let v = hs.sif_get(st.reg(gpr(A0)) as u32);
            st.set_reg(rf, gpr(V0), sx(v));
        }
        SYS_PCPORT_DEBUG_PRINT => {
            let addr = st.reg(gpr(A0));
            let len = st.reg(gpr(A1)).min(MAX_PRINT_LEN);
            let room = MAX_STDOUT.saturating_sub(hs.stdout_total) as u64;
            let bytes: Vec<u8> = (0..len.min(room))
                .map(|i| st.mem[(addr.wrapping_add(i) & mem_mask) as usize])
                .collect();
            hs.stdout_total += bytes.len();
            if !bytes.is_empty() {
                out(&bytes);
            }
            st.set_reg(rf, gpr(V0), len);
        }
        _ => {
            if let Some(e) = hs.unimplemented.iter_mut().find(|e| e.num == num) {
                e.count += 1;
            } else if hs.unimplemented.len() < MAX_UNIMPLEMENTED {
                hs.unimplemented.push(UnimplementedSyscall {
                    num,
                    first_pc: pc,
                    count: 1,
                });
                new_unimplemented = Some(num);
            }
            st.set_reg(rf, gpr(V0), 0);
        }
    }
    resume_after_syscall(st, rf);
    Action::Continue { new_unimplemented }
}

/// `argv` slots and string bytes of `SetupThread`'s argument block (the crt0
/// layout: `int argc; char *argv[16]; char payload[256]`, D108).
pub const BOOT_ARGV_SLOTS: usize = 16;
pub const BOOT_ARGS_PAYLOAD: usize = 256;

/// Fills the argument block at `args` with `argv` (NUL-terminated strings in
/// the payload). Nothing is written for `args == 0` or an empty `argv`;
/// arguments that do not fit in the slots or the payload are dropped.
fn write_boot_args(st: &mut GuestState, mem_mask: u64, args: u32, argv: &[Vec<u8>]) {
    if args == 0 || argv.is_empty() {
        return;
    }
    let mut put = |a: u32, b: u8| st.mem[(a as u64 & mem_mask) as usize] = b;
    let payload = args + 4 + 4 * BOOT_ARGV_SLOTS as u32;
    let (mut used, mut argc) = (0usize, 0u32);
    for arg in argv.iter().take(BOOT_ARGV_SLOTS) {
        if used + arg.len() + 1 > BOOT_ARGS_PAYLOAD {
            break;
        }
        let at = payload + used as u32;
        for (k, &b) in arg.iter().chain(&[0]).enumerate() {
            put(at + k as u32, b);
        }
        for (k, b) in at.to_le_bytes().into_iter().enumerate() {
            put(args + 4 + 4 * argc + k as u32, b);
        }
        used += arg.len() + 1;
        argc += 1;
    }
    for (k, b) in argc.to_le_bytes().into_iter().enumerate() {
        put(args + k as u32, b);
    }
}

/// Resumes after the syscall exactly like a normal sequential step (also
/// correct in a branch delay slot: npc already holds the branch target).
pub fn resume_after_syscall(st: &mut GuestState, rf: &RegFile) {
    let npc = st.reg(NPC) as u32;
    st.set_reg(rf, PC, npc as u64);
    st.set_reg(rf, NPC, npc.wrapping_add(4) as u64);
    st.set_reg(rf, DS, 0);
}

/// Applies what the IOP produced for the EE: tty text (FILEIO writes to
/// fd 1/2, IOP `printf`) to `out` under the debug-print cap, host-file
/// writes, then IOP → EE memory writes (RPC reply data, RPC_RDATA, IOP
/// `sceSifSetDma`), which must land before the pending packets are
/// delivered. Used by the SIF DMA syscall and the VSync IOP work (D104).
pub fn drain_iop_output(
    st: &mut GuestState,
    mem_mask: u64,
    hs: &mut HleState,
    out: &mut dyn FnMut(&[u8]),
) {
    // FILEIO tty writes: the guest's printf output, shown like the debug
    // print (same cap).
    for (head, ee, len) in std::mem::take(&mut hs.iop.tty) {
        let room = MAX_STDOUT.saturating_sub(hs.stdout_total);
        let mut bytes = head;
        bytes.extend(
            (0..len.min(MAX_PRINT_LEN as u32))
                .map(|k| st.mem[(ee.wrapping_add(k) as u64 & mem_mask) as usize]),
        );
        bytes.truncate(room);
        hs.stdout_total += bytes.len();
        if !bytes.is_empty() {
            out(&bytes);
        }
    }
    // FILEIO writes to host files (D69): the reply already promised the
    // full size; a failing host write is lost.
    for (fd, (mut bytes, ee, len)) in std::mem::take(&mut hs.iop.file_writes) {
        bytes.extend(
            (0..len.min(crate::fileio::MAX_SAVE_FILE as u32))
                .map(|k| st.mem[(ee.wrapping_add(k) as u64 & mem_mask) as usize]),
        );
        let _ = hs.iop.files.write_data(fd, &bytes);
    }
    // RPC return data / RPC_RDATA: instant IOP -> EE DMA.
    for (addr, data) in std::mem::take(&mut hs.iop.ee_writes) {
        if crate::iop::trace_enabled() {
            let head = &data[..data.len().min(64)];
            eprintln!("[iop] ee write {addr:#010x} len {} {head:02x?}", data.len());
        }
        for (k, b) in data.iter().enumerate() {
            let a = addr.wrapping_add(k as u32) as u64 & mem_mask;
            st.mem[a as usize] = *b;
        }
    }
    // IOP reads of EE memory (sceSifGetOtherData, D113).
    let mem = &st.mem;
    hs.iop
        .serve_ee_reads(&|a| mem[(a as u64 & mem_mask) as usize]);
}

/// Human-readable name of a known syscall number (our own static strings).
pub fn syscall_name(num: i32) -> Option<&'static str> {
    if let Some(n) = crate::threads::name(num).or_else(|| crate::intc::name(num)) {
        return Some(n);
    }
    match num.checked_abs()? {
        SYS_EXIT => Some("Exit"),
        SYS_SETUP_THREAD => Some("SetupThread"),
        SYS_SETUP_HEAP => Some("SetupHeap"),
        SYS_END_OF_HEAP => Some("EndOfHeap"),
        SYS_FLUSH_CACHE => Some("FlushCache"),
        SYS_SIF_SET_DCHAIN => Some("sceSifSetDChain"),
        SYS_ADD_DMAC_HANDLER => Some("AddDmacHandler"),
        SYS_ENABLE_DMAC => Some("_EnableDmac"),
        SYS_DISABLE_DMAC => Some("_DisableDmac"),
        SYS_SET_GS_CRT => Some("SetGsCrt"),
        SYS_SIF_DMA_STAT => Some("sceSifDmaStat"),
        SYS_SIF_SET_DMA => Some("sceSifSetDma"),
        SYS_SIF_SET_REG => Some("sceSifSetReg"),
        SYS_SIF_GET_REG => Some("sceSifGetReg"),
        SYS_SET_SYSCALL => Some("SetSyscall"),
        SYS_GET_ENTRY_ADDRESS => Some("GetEntryAddress"),
        SYS_DECI2_CALL => Some("Deci2Call"),
        SYS_SET_OSD_CONFIG => Some("SetOsdConfigParam"),
        SYS_GET_OSD_CONFIG => Some("GetOsdConfigParam"),
        SYS_SIF_STOP_DMA => Some("sceSifStopDma"),
        SYS_PCPORT_DEBUG_PRINT => Some("pcport_debug_print"),
        _ => None,
    }
}

#[cfg(test)]
mod chain_tests {
    use super::insert_position;

    /// `next`: 0 = front, -1 = back, an id = directly before that handler.
    #[test]
    fn insert_position_follows_next() {
        let ids = [10u32, 20, 30];
        let find = |id: u32| ids.iter().position(|&i| i == id);
        assert_eq!(insert_position(3, 0, find), 0);
        assert_eq!(insert_position(3, u32::MAX, find), 3);
        assert_eq!(insert_position(3, 20, find), 1);
        assert_eq!(insert_position(3, 99, find), 3);
    }
}
