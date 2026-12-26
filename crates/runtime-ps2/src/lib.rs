// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2-compatible hybrid runtime — skeleton (Phase 1, NEXT ORDER step 1).
//!
//! What exists now:
//! * [`Machine::new`] copies every segment of a loaded ELF ([`CodeImage`]) into
//!   32 MiB of guest RAM (addresses are masked like the EE's main-RAM mirrors)
//!   and sets up `pc`/`npc`/`sp`;
//! * [`Machine::run_interp`] executes the program with the reference
//!   interpreter (`pc_port_arch_mips::interp`) under a step budget;
//! * `SYSCALL` traps go to the HLE hook ([`hle`]): `Exit`, a PC-PORT debug
//!   print, the crt0 calls `SetupThread`/`SetupHeap`/`EndOfHeap`/`FlushCache`,
//!   and an "unimplemented syscall" log for everything else.
//!
//! * [`native`] lifts every function to C with a dispatcher `main` (part 2).
//!
//! Not yet: interpreter fallback inside the native program (part 3).
//!
//! Known limitation: the interpreter fetches instructions from the immutable
//! [`CodeImage`], not from guest RAM, so self-modifying / runtime-loaded code
//! is not executed correctly yet (stores to code only change data reads).

pub mod audsrv;
pub mod cdvd;
pub mod cdvd_stream;
pub mod devices;
pub mod diverge;
pub mod fileio;
pub mod hle;
pub mod intc;
pub mod iop;
#[cfg(test)]
mod iop_tests;
pub mod iopcpu;
pub mod ioplibs;
pub mod ipu;
pub mod irx;
pub mod iso9660;
pub mod libhle;
pub mod libsd;
pub mod native;
pub mod native_run;
pub mod nativelib;
pub mod pad;
pub mod perf;
pub mod port;
pub mod probe;
pub mod profile;
pub mod sio2;
pub mod spu2;
pub mod threads;
pub mod timers;
pub mod vif;
pub mod vuexec;

use pc_port_arch_mips::{gpr, interp, MipsArch, DS, NPC, PC, TRAP_SYSCALL};
use pc_port_core::{Arch, CodeImage, StepResult};
use pc_port_ir::{Endian, GuestState, MemModel, RegFile};

/// EE main RAM size.
pub const RAM_SIZE: u64 = 32 << 20;
/// Initial stack pointer (top of RAM minus a small red zone). Real ps2sdk
/// programs set their own stack through the kernel; this is only a default.
pub const INITIAL_SP: u64 = RAM_SIZE - 0x100;
/// COP0 Status a program starts with (D119): user mode (KSU 2) with IE, the
/// INTC and DMAC interrupt lines (IM2, IM3), EIE + EDI (EI/DI usable) and
/// COP0..2 usable — the value a loader leaves a launched ELF with on a real
/// PS2. Libraries test IE / EIE before entering critical sections.
pub const INITIAL_STATUS: u32 = 0x7003_0C11;
/// Maximum recorded hits of [`Machine::run_interp_traced`].
pub const MAX_TRACE: usize = 100_000;
pub use hle::{MAX_STDOUT, MAX_UNIMPLEMENTED};

const SP: u8 = 29;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("not a MIPS R5900 image (arch {0:?})")]
    WrongArch(String),
    #[error("segment at {addr:#x} ({len} bytes) does not fit into guest RAM")]
    SegmentTooLarge { addr: u64, len: usize },
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The program called `Exit(status)`.
    Exited(i32),
    /// The interpreter stopped on a trap it cannot continue from.
    Trap { code: u32, pc: u32 },
    /// The step budget ran out.
    StepLimit,
}

pub use hle::UnimplementedSyscall;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub outcome: Outcome,
    /// Instructions executed (syscalls count as one).
    pub steps: u64,
    /// Bytes written with the debug print syscall (capped at [`MAX_STDOUT`]).
    pub stdout: Vec<u8>,
    /// Sorted by first occurrence; capped at [`MAX_UNIMPLEMENTED`] entries.
    pub unimplemented: Vec<UnimplementedSyscall>,
    /// IOP RPC calls without an HLE server (input for the next task).
    pub rpc_calls: Vec<iop::RpcCall>,
    /// IOP modules loaded through the HLE LOADFILE server (D41) or by IOP
    /// code; how each was handled (D104).
    pub iop_modules: Vec<iop::LoadedModule>,
    /// IOP library functions called by module code that no HLE implements.
    pub unimplemented_iop_imports: Vec<iop::UnimplementedImport>,
    /// IOP CPU instructions executed and traps in IOP code (D104).
    pub iop_steps: u64,
    pub iop_faults: Vec<iopcpu::IopFault>,
    /// IOP threads at the end of the run: (id, entry, priority, state, pc).
    pub iop_threads: Vec<(u32, u32, u32, String, u32)>,
    /// SIO2 transfers by program-run pad / card drivers and memory-card
    /// write-data commands (D114).
    pub sio2_transfers: u64,
    pub memcard_writes: u64,
    /// EE thread register swaps (D43; 0 = the program used no threads).
    pub thread_switches: u64,
    /// EE threads and semaphores at the end of the run (stall diagnosis).
    pub threads: Vec<threads::ThreadInfo>,
    pub semas: Vec<threads::SemaInfo>,
    /// VSync (VBLANK start) events so far (D44).
    pub vblanks: u64,
    /// FILEIO open requests and their results (D42).
    pub file_opens: Vec<fileio::FileOpen>,
    /// IOP commands the HLE IOP does not understand.
    pub unknown_iop_commands: Vec<iop::UnknownCommand>,
    /// Qwords sent per DMA channel / completed transfers (D38).
    pub dma_qwords: [u64; 10],
    pub dma_transfers: [u64; 10],
    /// GS: primitives drawn, unsupported features met, displayed frame (D39).
    pub gs_prims: u64,
    pub gs_unsupported: pc_port_gpu_ps2::Unsupported,
    pub frame: Option<pc_port_gpu_ps2::Frame>,
    /// Wall-clock profile (`None` unless [`Session::set_profile`], D77).
    pub profile: Option<profile::Profile>,
}

pub struct Machine {
    rf: RegFile,
    mm: MemModel,
    image: CodeImage,
    pub state: GuestState,
    /// Library functions replaced by stubs at load time (D40).
    pub lib_patches: Vec<libhle::LibPatch>,
    /// Directory the HLE FILEIO server may read from (D42); `None` = none.
    pub host_root: Option<std::path::PathBuf>,
    /// Writable save directory for FILEIO (D69); `None` = read-only.
    pub save_root: Option<std::path::PathBuf>,
    /// User-supplied disc image for the CDVD servers and `cdrom0:` (D91).
    pub cd_image: Option<iso9660::CdImage>,
    /// When CDVD commands complete (D92; default real).
    pub cd_timing: cdvd::CdTiming,
    /// `argv` the kernel hands to `main` through `SetupThread` (D108); empty
    /// = `argc` stays 0. A disc boot passes its BOOT2 path as `argv[0]`.
    pub boot_argv: Vec<Vec<u8>>,
}

impl Machine {
    /// Loads `image` into fresh guest RAM. Bytes beyond a segment's file data
    /// (`.bss`) are zero because RAM starts zeroed.
    pub fn new(mut image: CodeImage) -> Result<Self, RuntimeError> {
        if image.arch != pc_port_arch_mips::ARCH_NAME {
            return Err(RuntimeError::WrongArch(image.arch.clone()));
        }
        let lib_patches = libhle::apply(&mut image);
        let rf = MipsArch::new().reg_file().clone();
        let mm = MemModel::new(RAM_SIZE, Endian::Little);
        let mut state = GuestState::new(&rf, &mm);
        for seg in &image.segments {
            if seg.bytes.len() as u64 > RAM_SIZE {
                return Err(RuntimeError::SegmentTooLarge {
                    addr: seg.addr,
                    len: seg.bytes.len(),
                });
            }
            for (i, b) in seg.bytes.iter().enumerate() {
                let a = (seg.addr.wrapping_add(i as u64) & mm.mask()) as usize;
                state.mem[a] = *b;
            }
        }
        let entry = image.entry as u32;
        state.set_reg(&rf, PC, entry as u64);
        state.set_reg(&rf, NPC, entry.wrapping_add(4) as u64);
        state.set_reg(&rf, DS, 0);
        state.set_reg(&rf, gpr(SP), INITIAL_SP);
        state.set_reg(
            &rf,
            pc_port_arch_mips::cop0(pc_port_arch_mips::COP0_STATUS),
            INITIAL_STATUS as u64,
        );
        Ok(Machine {
            rf,
            mm,
            image,
            state,
            lib_patches,
            host_root: None,
            save_root: None,
            cd_image: None,
            cd_timing: cdvd::CdTiming::Real,
            boot_argv: Vec::new(),
        })
    }

    pub fn image(&self) -> &CodeImage {
        &self.image
    }

    /// The guest register file (MIPS + pseudo-registers).
    pub fn reg_file(&self) -> &RegFile {
        &self.rf
    }

    /// The guest memory model (32 MiB RAM).
    pub fn mem_model(&self) -> &MemModel {
        &self.mm
    }

    /// Runs with the reference interpreter until exit, a fatal trap, or
    /// `max_steps` instructions.
    pub fn run_interp(&mut self, max_steps: u64) -> RunReport {
        self.run_interp_traced(max_steps, None).0
    }

    /// [`Machine::run_interp`], also recording `a0..a3` each time the pc
    /// reaches `trace_pc` (at most [`MAX_TRACE`] hits) — a debugging aid for
    /// finding out what a program does at a stop point.
    pub fn run_interp_traced(
        &mut self,
        max_steps: u64,
        trace_pc: Option<u32>,
    ) -> (RunReport, Vec<[u64; 4]>) {
        let mut trace = Vec::new();
        let mut s = Session::new(self);
        s.run_with(self, max_steps, &mut |st| {
            if Some(st.reg(PC) as u32) == trace_pc && trace.len() < MAX_TRACE {
                trace.push([4, 5, 6, 7].map(|r| st.reg(gpr(r))));
            }
            false
        });
        (s.report(), trace)
    }
}

/// A resumable interpreter run (D68): all runtime state of a run (HLE,
/// devices, clock, output) next to its [`Machine`], so a run can be split
/// into chunks — e.g. one per presented window frame — with the same result
/// as one long run. Always pass the same machine to [`Session::run`].
pub struct Session {
    pub hs: hle::HleState,
    stdout: Vec<u8>,
    steps: u64,
    end: Option<Outcome>,
    /// Called with the GS at the end of every [`Session::run`] chunk (D82:
    /// the Vulkan renderer replays the chunk's recorded draws there).
    gs_flush: Option<std::sync::Arc<std::sync::Mutex<GsFlush>>>,
    /// Lifted code run instead of the interpreter where possible (D84).
    native: Option<Box<dyn native_run::NativeCode>>,
}

/// Whether front ends should run the GS on its own thread (D110):
/// on unless the environment sets `PCPORT_GS_THREAD=0` (results are the
/// same either way; the switch is for A/B timing and bisecting).
pub fn gs_thread_from_env() -> bool {
    std::env::var("PCPORT_GS_THREAD").map_or(true, |v| v.trim() != "0")
}

/// See [`Session::set_gs_flush`].
/// `Send`: with the GS thread (D110) it runs there.
pub type GsFlush = Box<dyn FnMut(&mut pc_port_gpu_ps2::Gs) + Send>;

impl Session {
    /// Fresh runtime state for a run of `machine` from its current state
    /// (HLE FILEIO reads from `machine.host_root`).
    pub fn new(machine: &Machine) -> Self {
        let mut hs = hle::HleState::default();
        hs.iop.files.root = machine.host_root.clone();
        hs.iop.files.save_root = machine.save_root.clone();
        hs.iop.files.cd = machine.cd_image.clone();
        hs.iop.cdvd.timing = machine.cd_timing;
        hs.boot_argv = machine.boot_argv.clone();
        Session {
            hs,
            stdout: Vec::new(),
            steps: 0,
            end: None,
            gs_flush: None,
            native: None,
        }
    }

    /// Runs lifted code (e.g. a [`nativelib`] library built from the same
    /// ELF) wherever its entries are reached (D84); `None` = interpreter only.
    pub fn set_native(&mut self, code: Option<Box<dyn native_run::NativeCode>>) {
        self.native = code;
    }

    /// Installs (or removes) a hook that runs with the GS at the end of every
    /// run chunk, before frames are read (D82). With the GS in hardware
    /// replay mode (`Gs::set_hw_replay`) the hook must replay the recorded
    /// ops; time spent in it counts as GS drawing in `--profile`.
    ///
    /// With the GS thread (D110) the hook runs on that thread, in queue
    /// order, while the EE goes on; state it needs on the GS side belongs in
    /// a thread-local set up through `devices.gs.request` (the CLI keeps the
    /// Vulkan renderer there). Choose the GS thread mode before installing.
    pub fn set_gs_flush(&mut self, f: Option<GsFlush>) {
        self.gs_flush = f.map(|f| std::sync::Arc::new(std::sync::Mutex::new(f)));
    }

    /// Runs at most about `max_steps` more instructions (interrupt handlers and
    /// thread switches started inside the chunk may overshoot it slightly).
    /// Returns how the run ended, or `None` if it can continue. Once ended,
    /// further calls do nothing and return the same outcome.
    pub fn run(&mut self, machine: &mut Machine, max_steps: u64) -> Option<Outcome> {
        self.run_with(machine, max_steps, &mut |_| false)
    }

    fn run_with(
        &mut self,
        m: &mut Machine,
        max_steps: u64,
        stop: &mut dyn FnMut(&GuestState) -> bool,
    ) -> Option<Outcome> {
        if self.end.is_some() {
            return self.end;
        }
        let stdout = &mut self.stdout;
        let t0 = self
            .hs
            .devices
            .profile
            .is_some()
            .then(std::time::Instant::now);
        let (end, steps) = match self.native.as_mut() {
            Some(native) => native_run::native_loop(
                &m.image,
                &m.mm,
                &m.rf,
                &mut m.state,
                &mut self.hs,
                native.as_mut(),
                &mut |b| stdout.extend_from_slice(b),
                max_steps,
            ),
            None => interp_loop(
                &m.image,
                &m.mm,
                &m.rf,
                &mut m.state,
                &mut self.hs,
                &mut |b| stdout.extend_from_slice(b),
                max_steps,
                stop,
            ),
        };
        if let Some(f) = self.gs_flush.clone() {
            // At this chunk's end of the GS queue (D110): on the GS thread
            // without waiting, or here at once without it.
            let prof = self.hs.devices.profile.is_some();
            self.hs.devices.gs.run(move |gs| {
                let t = prof.then(std::time::Instant::now);
                (f.lock().unwrap())(gs);
                if let (Some(t), Some(g)) = (t, gs.timing.as_mut()) {
                    g.replay += t.elapsed();
                    g.replays += 1;
                }
            });
            self.hs.devices.prof_gs();
        }
        if let (Some(t0), Some(p)) = (t0, self.hs.devices.profile.as_mut()) {
            p.total += t0.elapsed();
        }
        self.steps += steps;
        match end {
            LoopEnd::Done(Outcome::StepLimit) | LoopEnd::Stopped => {}
            LoopEnd::Done(o) => self.end = Some(o),
        }
        self.end
    }

    /// How the run ended (`None` while it can continue).
    pub fn outcome(&self) -> Option<Outcome> {
        self.end
    }

    /// Instructions executed by all chunks so far.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// The frame the GS displays right now (D39), if any.
    pub fn frame(&self) -> Option<pc_port_gpu_ps2::Frame> {
        self.hs.devices.frame()
    }

    /// Turns the wall-clock profile on (fresh, zeroed) or off (D77). Call
    /// before running; it does not change what the guest does.
    pub fn set_profile(&mut self, on: bool) {
        self.hs.devices.profile = on.then(profile::Profile::default);
        self.hs.devices.gs.lock().timing = on.then(Default::default);
    }

    /// Sets the GS internal resolution factor (1, 2 or 4; D79): frames get
    /// N× larger, the guest sees no difference.
    pub fn set_scale(&mut self, n: u32) -> Result<(), String> {
        self.hs.devices.gs.lock().set_scale(n)
    }

    /// Forces bilinear texture sampling in the GS (D81), shadows included.
    pub fn set_texture_filter(&mut self, bilinear: bool) {
        self.hs.devices.gs.lock().set_texture_filter(bilinear);
    }

    /// Runs the GS on its own thread (D110) or on the EE thread (`false`,
    /// the default). Results are identical either way; only wall time
    /// changes. Can be switched between chunks.
    pub fn set_gs_thread(&mut self, on: bool) {
        self.hs.devices.gs.set_threaded(on);
    }

    /// Whether the GS runs on its own thread (D110).
    pub fn gs_thread(&self) -> bool {
        self.hs.devices.gs.is_threaded()
    }

    /// The frame the GS displays right now, delivered later (D110): with
    /// the GS thread the run can go on while the GS finishes drawing it.
    /// [`devices::FrameTicket::wait`] gives exactly what [`Session::frame`]
    /// gives at this point.
    pub fn request_frame(&mut self) -> devices::FrameTicket {
        self.hs.devices.request_frame()
    }

    /// Keep the audio the guest plays (D75) for [`Session::take_audio`].
    pub fn set_audio_capture(&mut self, on: bool) {
        self.hs.iop.audsrv.capture = on;
    }

    /// Audio rendered since the last call: interleaved L/R signed 16-bit
    /// samples at [`audsrv::OUT_RATE`] Hz (800.8 frames per guest VSync,
    /// silence included). Empty unless capture is on.
    pub fn take_audio(&mut self) -> Vec<i16> {
        self.hs.iop.audsrv.take_output()
    }

    /// Report of the run so far; a run that has not ended reports `StepLimit`.
    pub fn report(&self) -> RunReport {
        make_report(&self.hs, self.end, self.steps, self.stdout.clone())
    }
}

/// Builds a [`RunReport`] from the runtime state of a run.
pub(crate) fn make_report(
    hs: &hle::HleState,
    end: Option<Outcome>,
    steps: u64,
    stdout: Vec<u8>,
) -> RunReport {
    let (prims, unsupported, timing) = {
        let g = hs.devices.gs.lock();
        (g.prims_drawn, g.unsupported.clone(), g.timing)
    };
    let mut profile = hs.devices.profile.clone();
    if let (Some(p), true) = (profile.as_mut(), hs.devices.gs.is_threaded()) {
        // The GS thread's own (parallel) draw / transfer time (D110).
        p.gs_thread = true;
        if let Some(t) = timing {
            p.gs_draw.time += t.draw;
            p.gs_draw.calls += t.draws;
            p.gs_transfer.time += t.xfer;
            p.gs_transfer.calls += t.xfers;
            p.gs_vulkan.time += t.replay;
            p.gs_vulkan.calls += t.replays;
        }
    }
    RunReport {
        outcome: end.unwrap_or(Outcome::StepLimit),
        steps,
        stdout,
        unimplemented: hs.unimplemented.clone(),
        rpc_calls: hs.iop.rpc_calls.clone(),
        iop_modules: hs.iop.modules.clone(),
        unimplemented_iop_imports: hs.iop.unimplemented_imports.clone(),
        iop_steps: hs.iop.iop_steps,
        iop_faults: hs.iop.iop_faults.clone(),
        iop_threads: hs
            .iop
            .cpu
            .as_ref()
            .map_or_else(Vec::new, |c| c.thread_summary()),
        sio2_transfers: hs.iop.sio2.transfers,
        memcard_writes: hs.iop.sio2.cards.iter().map(|c| c.writes).sum(),
        file_opens: hs.iop.files.opens.clone(),
        thread_switches: hs.threads.switches,
        threads: hs.threads.snapshot(),
        semas: hs.threads.sema_snapshot(),
        vblanks: hs.intc.vblanks,
        unknown_iop_commands: hs.iop.unknown.clone(),
        dma_qwords: hs.devices.dma_qwords,
        dma_transfers: hs.devices.dma_transfers,
        gs_prims: prims,
        frame: hs.devices.frame(),
        gs_unsupported: unsupported,
        profile,
    }
}

/// Why [`interp_loop`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopEnd {
    Done(Outcome),
    /// `stop(state)` returned true after a completed step.
    Stopped,
}

/// The interpreter run loop shared by [`Machine::run_interp`] and the native
/// port runtime: steps the reference interpreter, routes `SYSCALL` to
/// [`hle::syscall`], and after every completed step asks `stop` whether to
/// hand control back (the port uses it to return to native code).
/// Returns the end reason and the number of instructions executed.
#[allow(clippy::too_many_arguments)]
pub fn interp_loop(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
    max_steps: u64,
    stop: &mut dyn FnMut(&GuestState) -> bool,
) -> (LoopEnd, u64) {
    let mut steps = 0;
    let count = pc_port_arch_mips::cop0(9);
    // Debugging aid (D119): `PCPORT_WATCH=<hex address>` logs every change
    // of that RAM word with the pc after the change (interpreter only).
    let watch: Option<usize> = std::env::var("PCPORT_WATCH")
        .ok()
        .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
        .map(|a| a as usize & (st.mem.len() - 4) & !3);
    let rd = |st: &GuestState, a: usize| {
        u32::from_le_bytes([st.mem[a], st.mem[a + 1], st.mem[a + 2], st.mem[a + 3]])
    };
    let mut wv = watch.map_or(0, |a| rd(st, a));
    while steps < max_steps {
        if let Some(a) = watch {
            let v = rd(st, a);
            if v != wv {
                eprintln!(
                    "[watch] {a:#x}: {wv:#010x} -> {v:#010x} pc {:#010x} ra {:#010x} vsync {}",
                    st.reg(PC) as u32,
                    st.reg(gpr(31)) as u32,
                    hs.intc.vblanks
                );
                wv = v;
            }
        }
        // A thread function returned: ExitThread (D43).
        if st.reg(PC) as u32 == threads::THREAD_EXIT && st.reg(DS) == 0 {
            hs.threads.exit_live();
            match schedule(image, mm, rf, st, hs, out) {
                Ok(n) => steps += n,
                Err(o) => return (LoopEnd::Done(o), steps),
            }
            continue;
        }
        // Interrupts due now (VSync, D44), between two instructions; held
        // back while the program has them disabled (D119).
        if hs.irq_deferred || hs.intc.clock >= next_event(hs) {
            match service_enabled(image, mm, rf, st, hs, out) {
                Ok(n) => steps += n,
                Err(o) => return (LoopEnd::Done(o), steps),
            }
        }
        steps += 1;
        hs.intc.clock += 1;
        hs.devices.clock = hs.intc.clock;
        // COP0 Count follows the instruction clock (D31: time belongs to the
        // runtime): MFC0 Count reads `clk + 1` (D106), so `clk` is the clock
        // before this step.
        st.regs[count.0 as usize] = hs.intc.clock & 0xFFFF_FFFF;
        st.regs[pc_port_arch_mips::CLK.0 as usize] = hs.intc.clock - 1;
        // Performance counters see the instruction about to run (D95).
        perf::count(st, 1);
        match interp::step_bus(mm, image, st, &mut hs.devices) {
            StepResult::Continue => {}
            StepResult::Halt => {
                // The MIPS oracle never halts; treat it like a trap.
                let pc = st.reg(PC) as u32;
                return (LoopEnd::Done(Outcome::Trap { code: u32::MAX, pc }), steps);
            }
            StepResult::Trap(TRAP_SYSCALL) => {
                match syscall(image, mm, rf, st, hs, out) {
                    Ok((hle::Action::Exit(s), _)) => {
                        return (LoopEnd::Done(Outcome::Exited(s)), steps)
                    }
                    Ok((_, n)) => steps += n,
                    Err(o) => return (LoopEnd::Done(o), steps),
                }
                match deliver_if_enabled(image, mm, rf, st, hs, out)
                    .and_then(|n| Ok(n + schedule(image, mm, rf, st, hs, out)?))
                {
                    Ok(n) => steps += n,
                    Err(o) => return (LoopEnd::Done(o), steps),
                }
            }
            StepResult::Trap(pc_port_arch_mips::TRAP_VU) => {
                // EE-started VU microprogram, run synchronously.
                if let Err(code) = vuexec::serve(image, st, rf, &mut hs.devices) {
                    let pc = st.reg(PC) as u32;
                    return (LoopEnd::Done(Outcome::Trap { code, pc }), steps);
                }
            }
            StepResult::Trap(code) => {
                let pc = st.reg(PC) as u32;
                return (LoopEnd::Done(Outcome::Trap { code, pc }), steps);
            }
        }
        // GS SIGNAL/FINISH from GIF DMA started by this instruction (D48).
        let ev = std::mem::take(&mut hs.devices.gs_irq);
        if ev != 0 {
            hs.intc.gs_event(ev);
        }
        // Device interrupts (VIF1 i-bit, D63) raised by this instruction.
        let causes = std::mem::take(&mut hs.devices.irq_causes);
        for c in (0..32).filter(|c| causes & 1 << c != 0) {
            hs.intc.raise(c);
        }
        // DMA-end interrupts of transfers this instruction finished (D55).
        if hs.devices.dma_irq != 0 {
            if interrupts_enabled(st) {
                match dma_end_interrupts(image, mm, rf, st, hs, out)
                    .and_then(|n| Ok(n + schedule(image, mm, rf, st, hs, out)?))
                {
                    Ok(n) => steps += n,
                    Err(o) => return (LoopEnd::Done(o), steps),
                }
            } else {
                hs.irq_deferred = true;
            }
        }
        if stop(st) {
            return (LoopEnd::Stopped, steps);
        }
    }
    (LoopEnd::Done(Outcome::StepLimit), steps)
}

/// Whether the running code takes interrupts (D119): COP0 Status has IE and
/// EIE set and neither EXL nor ERL. `DI` clears EIE, so a program's
/// critical sections are not entered by interrupt handlers or SIF packets.
pub fn interrupts_enabled(st: &GuestState) -> bool {
    let s = st.reg(pc_port_arch_mips::cop0(pc_port_arch_mips::COP0_STATUS)) as u32;
    s & 1 != 0 && s & pc_port_arch_mips::STATUS_EIE != 0 && s & 6 == 0
}

/// A service point (D44, D119): with interrupts enabled, the held-back
/// DMA-end handlers and SIF packets run, then the interrupts due now (with
/// the thread switch); with them disabled everything waits
/// ([`hle::HleState::irq_deferred`]). Returns handler instructions.
pub fn service_enabled(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    if !interrupts_enabled(st) {
        // The device side (VSync, I_STAT, IOP time) goes on; handlers wait.
        hs.irq_deferred = true;
        if hs.intc.clock >= next_event(hs) {
            return service_interrupts_as(image, mm, rf, st, hs, out, false);
        }
        return Ok(0);
    }
    let mut steps = take_deferred(image, mm, rf, st, hs, out)?;
    if hs.intc.clock >= next_event(hs) {
        steps += service_interrupts_as(image, mm, rf, st, hs, out, true)?;
    }
    Ok(steps + schedule(image, mm, rf, st, hs, out)?)
}

/// Runs what waited for interrupts to be enabled (D119): DMA-end
/// handlers, SIF packets, then the handlers of the INTC causes raised
/// meanwhile (once per cause, like a pending I_STAT bit).
fn take_deferred(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    let mut steps = 0;
    if hs.devices.dma_irq != 0 {
        steps += dma_end_interrupts(image, mm, rf, st, hs, out)?;
    }
    if !std::mem::take(&mut hs.irq_deferred) {
        return Ok(steps);
    }
    if !hs.iop.pending.is_empty() {
        steps += deliver_iop_packets(image, mm, rf, st, hs, out)?;
    }
    let causes = std::mem::take(&mut hs.deferred_causes);
    for cause in (0..32).filter(|c| causes & 1 << c != 0) {
        steps += intc_handlers(image, mm, rf, st, hs, out, cause)?;
    }
    Ok(steps)
}

/// [`deliver_iop_packets`] after a syscall, held back while interrupts are
/// disabled (D119).
pub fn deliver_if_enabled(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    if !interrupts_enabled(st) {
        hs.irq_deferred |= !hs.iop.pending.is_empty();
        return Ok(0);
    }
    deliver_iop_packets(image, mm, rf, st, hs, out)
}

/// Clock of the next interrupt event: VSync/INTC (D44) or a timer (D64).
pub fn next_event(hs: &hle::HleState) -> u64 {
    hs.intc
        .next_event()
        .min(hs.devices.timers.next)
        .min(hs.iop.next_due())
}

/// Idle VSync events allowed while every thread waits (about 10 s of guest
/// time) before the run is reported as deadlocked.
pub const MAX_IDLE_EVENTS: u32 = 1200;

/// Runs the highest-priority runnable thread (D43). While every thread
/// waits, time skips to the next interrupt event and its handlers run
/// (idle, D44); a wait no event ends within [`MAX_IDLE_EVENTS`] is a
/// deadlock. Returns the handler instructions executed.
pub fn schedule(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    let mut steps = 0;
    for _ in 0..=MAX_IDLE_EVENTS {
        if hs.threads.dispatch(st).is_ok() {
            return Ok(steps);
        }
        hs.intc.clock = hs.intc.clock.max(next_event(hs));
        // Idle: nothing runs, interrupts are taken (D119).
        steps += take_deferred(image, mm, rf, st, hs, out)?;
        steps += service_interrupts_as(image, mm, rf, st, hs, out, true)?;
    }
    Err(deadlock(st))
}

/// Raises the interrupts due at the current clock (D44): VSync sets GS CSR
/// VSINT/FIELD, every cause sets its I_STAT bit, and the enabled handlers of
/// enabled causes run as nested calls `handler(cause, arg, 0)` — or, while
/// the running code has interrupts disabled, once when it enables them
/// again (D119; the device side happens now either way).
pub fn service_interrupts(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    let enabled = interrupts_enabled(st);
    service_interrupts_as(image, mm, rf, st, hs, out, enabled)
}

/// [`service_interrupts`] with the interrupt-enable state given: the idle
/// loop (every thread waits) always takes interrupts.
fn service_interrupts_as(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
    enabled: bool,
) -> Result<u64, Outcome> {
    let mut steps = 0;
    // Delayed IOP completions due by now (D92 CD timing): data first, then
    // the RPC_END, delivered like any IOP answer.
    if hs.iop.next_due() <= hs.intc.clock {
        let mask = mm.mask();
        for d in hs.iop.take_due(hs.intc.clock) {
            for (addr, data) in d.ee_writes {
                for (k, b) in data.iter().enumerate() {
                    st.mem[(addr.wrapping_add(k as u32) as u64 & mask) as usize] = *b;
                }
            }
            hs.iop.queue(d.packet);
        }
        if enabled {
            steps += deliver_iop_packets(image, mm, rf, st, hs, out)?;
        } else {
            hs.irq_deferred = true;
        }
    }
    // Timer events due by now (D64) join the device causes.
    hs.devices.sync_timers(hs.intc.clock);
    let causes = std::mem::take(&mut hs.devices.irq_causes);
    for c in (0..32).filter(|c| causes & 1 << c != 0) {
        hs.intc.raise(c);
    }
    for cause in hs.intc.poll() {
        if cause == intc::INTC_VBLANK_S {
            let prof = hs.devices.prof_in(profile::Cat::IopVsync);
            hs.devices.vsync();
            hs.iop.audsrv_vsync();
            // IOP CPU threads (D104): a VSync's worth of IOP time; their
            // EE writes land now, their packets are delivered below.
            hs.iop.clock = hs.intc.clock;
            hs.iop.iop_vsync();
            hle::drain_iop_output(st, mm.mask(), hs, out);
            // The pad driver's per-frame DMA into the game's pad areas (D67).
            let mask = mm.mask();
            for (addr, data) in hs.iop.pads.vsync() {
                for (k, b) in data.iter().enumerate() {
                    st.mem[(addr.wrapping_add(k as u32) as u64 & mask) as usize] = *b;
                }
            }
            hs.devices.prof_out(prof);
            if hs.iop.cpu.is_some() && !hs.iop.pending.is_empty() {
                if enabled {
                    steps += deliver_iop_packets(image, mm, rf, st, hs, out)?;
                } else {
                    hs.irq_deferred = true;
                }
            }
        }
        hs.devices.raise(cause);
        if enabled {
            steps += intc_handlers(image, mm, rf, st, hs, out, cause)?;
        } else {
            hs.deferred_causes |= 1 << cause;
            hs.irq_deferred = true;
        }
    }
    Ok(steps)
}

/// Runs the INTC handlers of `cause` as nested calls; a negative return
/// value cancels the rest of the chain.
fn intc_handlers(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
    cause: u32,
) -> Result<u64, Outcome> {
    let mut steps = 0;
    for (addr, arg) in hs.intc.handlers_for(cause) {
        let n = call_handler(
            image,
            mm,
            rf,
            st,
            hs,
            out,
            addr,
            [cause, arg, 0, 0],
            HANDLER_MAX_STEPS,
        )?;
        hs.intc.clock += n;
        steps += n;
        if (hs.handler_ret as i32) < 0 {
            break; // a negative return cancels the rest of the chain
        }
    }
    Ok(steps)
}

/// DMA-end interrupts (D55): for every channel that finished a transfer and
/// whose D_STAT interrupt mask bit is set (`_EnableDmac`), the enabled DMAC
/// handlers of that channel run as nested calls `handler(channel, 0, 0)`,
/// then the channel's D_STAT status bit is acknowledged — what the kernel's
/// DMAC interrupt handler does. Masked channels keep their status bit for
/// polling code. Returns the handler instructions executed.
pub fn dma_end_interrupts(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    let mut steps = 0;
    let done = std::mem::take(&mut hs.devices.dma_irq);
    for ch in (0..16).filter(|c| done & 1 << c != 0) {
        if !hs.devices.dmac_enabled(ch) {
            continue;
        }
        let handlers: Vec<(u32, u32)> = hs
            .dmac_handlers
            .iter()
            .filter(|h| h.channel == ch && h.enabled)
            .map(|h| (h.addr, h.arg))
            .collect();
        for (h, arg) in handlers {
            let n = call_handler(
                image,
                mm,
                rf,
                st,
                hs,
                out,
                h,
                [ch, arg, 0, 0],
                HANDLER_MAX_STEPS,
            )?;
            hs.intc.clock += n;
            steps += n;
            if (hs.handler_ret as i32) < 0 {
                break; // a handler returning a negative value cancels the rest of the chain
            }
        }
        hs.devices.ack_dma(ch);
    }
    Ok(steps)
}

fn deadlock(st: &GuestState) -> Outcome {
    Outcome::Trap {
        code: TRAP_DEADLOCK,
        pc: st.reg(PC) as u32,
    }
}

/// Return address of a nested handler call (never a valid code address).
pub const HANDLER_RETURN: u32 = 0xFFFF_FFF0;
/// Instruction budget of one nested handler call.
pub const HANDLER_MAX_STEPS: u64 = 1_000_000;

/// Delivers the HLE IOP's queued answers (D32): writes each packet into the
/// EE receive buffer (`pktbuf`, first word of the structure registered in
/// SIF system register 1, else the buffer announced by SIF_CMD_INIT_CMD)
/// and runs every enabled SIF0 DMAC handler as a nested call with
/// `a0 = channel`. All registers are restored afterwards, as after an
/// interrupt; memory effects stay. Returns the instructions executed.
pub fn deliver_iop_packets(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<u64, Outcome> {
    let mut steps = 0;
    let mask = mm.mask();
    let rd = |st: &GuestState, a: u32| -> u32 {
        let m = |o: u32| st.mem[(a.wrapping_add(o) as u64 & mask) as usize] as u32;
        m(0) | m(1) << 8 | m(2) << 16 | m(3) << 24
    };
    while let Some(p) = hs.iop.pending.pop_front() {
        let cmd_data = hs.sif_get(hle::SIF_REG_SYSTEM | 1);
        let buf = if cmd_data != 0 {
            rd(st, cmd_data)
        } else if let Some(b) = hs.iop.ee_pktbuf {
            b
        } else {
            continue; // the EE has no receive buffer yet: dropped
        };
        for (i, b) in p.iter().enumerate() {
            st.mem[(buf.wrapping_add(i as u32) as u64 & mask) as usize] = *b;
        }
        let handlers: Vec<(u32, u32)> = hs
            .dmac_handlers
            .iter()
            .filter(|h| h.channel == iop::DMAC_SIF0 && h.enabled)
            .map(|h| (h.addr, h.arg))
            .collect();
        for (h, arg) in handlers {
            steps += call_handler(
                image,
                mm,
                rf,
                st,
                hs,
                out,
                h,
                [iop::DMAC_SIF0, arg, 0, 0],
                HANDLER_MAX_STEPS,
            )?;
            if (hs.handler_ret as i32) < 0 {
                break;
            }
        }
    }
    Ok(steps)
}

/// Runs the guest function at `entry` with `a0..a3 = args` until it returns to
/// [`HANDLER_RETURN`] (at most `max_steps` instructions); restores all
/// registers afterwards.
#[allow(clippy::too_many_arguments)]
fn call_handler(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
    entry: u32,
    args: [u32; 4],
    max_steps: u64,
) -> Result<u64, Outcome> {
    let saved = st.regs.clone();
    let sp = (st.reg(gpr(SP)) as u32).wrapping_sub(0x400) & !15;
    st.set_reg(rf, gpr(SP), sp as i32 as i64 as u64);
    for (i, a) in args.into_iter().enumerate() {
        st.set_reg(rf, gpr(4 + i as u8), a as i32 as i64 as u64);
    }
    st.set_reg(rf, gpr(31), HANDLER_RETURN as i32 as i64 as u64);
    st.set_reg(rf, PC, entry as u64);
    st.set_reg(rf, NPC, entry.wrapping_add(4) as u64);
    st.set_reg(rf, DS, 0);
    let mut steps = 0;
    let result = loop {
        if st.reg(PC) as u32 == HANDLER_RETURN && st.reg(DS) == 0 {
            break Ok(steps);
        }
        if steps >= max_steps {
            break Err(Outcome::Trap {
                code: TRAP_HANDLER_HANG,
                pc: st.reg(PC) as u32,
            });
        }
        steps += 1;
        hs.devices.clock = hs.intc.clock + steps;
        perf::count(st, 1);
        match interp::step_bus(mm, image, st, &mut hs.devices) {
            StepResult::Continue => {}
            StepResult::Trap(TRAP_SYSCALL) => match syscall(image, mm, rf, st, hs, out) {
                Ok((hle::Action::Exit(s), _)) => break Err(Outcome::Exited(s)),
                Ok((_, n)) => steps += n,
                Err(o) => break Err(o),
            },
            StepResult::Trap(pc_port_arch_mips::TRAP_VU) => {
                if let Err(code) = vuexec::serve(image, st, rf, &mut hs.devices) {
                    break Err(Outcome::Trap {
                        code,
                        pc: st.reg(PC) as u32,
                    });
                }
            }
            StepResult::Trap(code) => {
                break Err(Outcome::Trap {
                    code,
                    pc: st.reg(PC) as u32,
                })
            }
            StepResult::Halt => {
                break Err(Outcome::Trap {
                    code: u32::MAX,
                    pc: st.reg(PC) as u32,
                })
            }
        }
    };
    hs.handler_ret = st.reg(gpr(2)) as u32;
    if result.is_ok() {
        st.regs = saved;
    }
    result
}

/// Step limit of a `SetSyscall` handler (D100): kernel-side helpers may
/// search all of kernel RAM (512 KiB) word by word.
pub const USER_SYSCALL_MAX_STEPS: u64 = 16_000_000;

/// [`hle::syscall`] plus `SetSyscall` handlers (D100): when the number's
/// [`hle::SYSCALL_TABLE`] word points into the program's code, that guest
/// handler runs as a nested call with the syscall's `a0..a3`, its `v0`
/// becomes the result and every other register is restored (the kernel's
/// syscall return). Returns the action and the handler instructions executed
/// (already added to the clock).
pub(crate) fn syscall(
    image: &CodeImage,
    mm: &MemModel,
    rf: &RegFile,
    st: &mut GuestState,
    hs: &mut hle::HleState,
    out: &mut dyn FnMut(&[u8]),
) -> Result<(hle::Action, u64), Outcome> {
    let num = (st.reg(gpr(3)) as u32 as i32).unsigned_abs();
    if hs.user_syscalls && num < hle::SYSCALL_TABLE_LEN {
        let at = hle::SYSCALL_TABLE + 4 * num;
        let b = |k: u32| st.mem[(at.wrapping_add(k) as u64 & mm.mask()) as usize];
        let entry = u32::from_le_bytes([b(0), b(1), b(2), b(3)]);
        if entry != 0 && pc_port_arch_mips::isa::fetch(image, entry as u64).is_some() {
            hle::resume_after_syscall(st, rf);
            let a = |r: u8| st.reg(gpr(r)) as u32;
            let args = [a(4), a(5), a(6), a(7)];
            let n = call_handler(
                image,
                mm,
                rf,
                st,
                hs,
                out,
                entry,
                args,
                USER_SYSCALL_MAX_STEPS,
            )?;
            hs.intc.clock += n;
            st.set_reg(rf, gpr(2), hs.handler_ret as i32 as i64 as u64);
            let a = hle::Action::Continue {
                new_unimplemented: None,
            };
            return Ok((a, n));
        }
    }
    Ok((hle::syscall(st, rf, mm.mask(), hs, out), 0))
}

/// Trap code: a nested handler did not return within [`HANDLER_MAX_STEPS`].
pub const TRAP_HANDLER_HANG: u32 = 0x200;
/// Outcome trap code: every EE thread waits or is dormant and nothing can
/// wake them (no interrupts/alarms yet, D43). `pc` = the last live thread's.
pub const TRAP_DEADLOCK: u32 = 0x201;

/// The parts of a run report that a native port and the interpreter must
/// agree on for programs that synchronize properly (D83), one `key=value`
/// per line. Instruction counts are left out: native code takes interrupts
/// a few instructions later than the interpreter (polling loops may spin a
/// different number of times). Written by ports to `$PCPORT_REPORT`.
pub fn report_lines(r: &RunReport) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let outcome = match r.outcome {
        Outcome::Exited(c) => format!("exit {c}"),
        Outcome::Trap { code, pc } => format!("trap {code:#x} at {pc:#010x}"),
        Outcome::StepLimit => "step limit".into(),
    };
    let _ = writeln!(s, "outcome={outcome}");
    let _ = writeln!(s, "vblanks={}", r.vblanks);
    let _ = writeln!(s, "gs_prims={}", r.gs_prims);
    let _ = writeln!(s, "dma_qwords={:?}", r.dma_qwords);
    let _ = writeln!(s, "dma_transfers={:?}", r.dma_transfers);
    let _ = writeln!(s, "thread_switches={}", r.thread_switches);
    let nums: Vec<String> = r.unimplemented.iter().map(|u| u.num.to_string()).collect();
    let _ = writeln!(s, "unimplemented={}", nums.join(","));
    s
}
