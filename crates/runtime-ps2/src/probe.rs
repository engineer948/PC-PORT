// SPDX-License-Identifier: GPL-3.0-or-later
//! The headless probe loop (D77/D80, shared by CLI `run` and MCP `run_probe`
//! since D90): the run is split into chunks; after each chunk the audio is
//! drained, frames are handed out for VSyncs that have been reached, RAM
//! words are peeked, pcs are sampled, and the run may end (`stop_at`, a
//! wall-clock deadline or a cancel flag). Chunks are an exact split of one
//! run (D68), so none of this changes what the guest does; only the FPU watch
//! single-steps, which is also an exact split.

use crate::{intc::VSYNC_INTERVAL, Machine, Outcome, Session};
use pc_port_arch_mips as mips;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Instructions per chunk when audio is captured (the audio is drained after
/// each chunk; the session buffers at most 10 s).
pub const AUDIO_CHUNK: u64 = 10_000_000;

/// Chunk size when frames, a VSync stop, a deadline or a cancel flag are
/// used: a quarter VSync, so a frame is taken at most this many instructions
/// after its VSync and a deadline is noticed within ~1.2M instructions.
pub const CAPTURE_CHUNK: u64 = VSYNC_INTERVAL / 4;

/// Instructions between two pc samples (prime, so loops do not alias).
pub const PC_SAMPLE_CHUNK: u64 = 1009;

/// Most entries kept in each histogram of the report.
pub const HIST_TOP: usize = 30;

/// Most FPU events kept.
pub const MAX_FPU_EVENTS: usize = 32;

/// What to watch during the run. Frame VSyncs must strictly increase.
#[derive(Debug, Clone, Default)]
pub struct ProbeOpts {
    /// Guest VSyncs at which the displayed frame is handed to `on_frame`.
    pub frames: Vec<u64>,
    /// End the run at the first chunk boundary at or after this VSync.
    pub stop_at: Option<u64>,
    /// Sample pc and ra every [`PC_SAMPLE_CHUNK`] instructions once the guest
    /// VSync counter reaches this value.
    pub pc_from: Option<u64>,
    /// RAM words to read at every frame target and at the end.
    pub peek: Vec<u32>,
    /// From this guest VSync on, single-step and log FPU arithmetic whose
    /// result has exponent 255 (PS2 ±max) or that divides by zero.
    pub fpu_from: Option<u64>,
    /// Wall-clock limit, checked at chunk boundaries.
    pub deadline: Option<Instant>,
    /// Set from another thread to end the run at the next chunk boundary.
    pub cancel: Option<Arc<AtomicBool>>,
}

/// One logged FPU event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpuEvent {
    pub vsync: u64,
    pub pc: u32,
    pub insn: u32,
    pub fs: u32,
    pub ft: u32,
    pub fd: u32,
    pub ra: u32,
}

/// Why the probe ended a run that could have continued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// `stop_at` reached (guest VSync counter at that point).
    StopAt(u64),
    Deadline,
    Cancelled,
}

#[derive(Debug, Default, Clone)]
pub struct ProbeReport {
    /// `(index into ProbeOpts::frames, VSync counter when it was taken)` for
    /// every target that was reached (frame or not).
    pub reached: Vec<(usize, u64)>,
    /// Targets the run ended before.
    pub unreached: Vec<usize>,
    pub halt: Option<Halt>,
    /// Sampled guest pcs / return addresses: (address, samples), most
    /// frequent first, at most [`HIST_TOP`]; `samples` = total samples.
    pub pc_hist: Vec<(u32, u64)>,
    pub ra_hist: Vec<(u32, u64)>,
    pub samples: u64,
    /// (VSync, word per peek address) at each frame target and the end.
    pub peeks: Vec<(u64, Vec<u32>)>,
    pub fpu_events: Vec<FpuEvent>,
    /// Instructions executed by this call.
    pub steps: u64,
}

fn top(m: HashMap<u32, u64>) -> Vec<(u32, u64)> {
    let mut v: Vec<(u32, u64)> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(HIST_TOP);
    v
}

/// COP1 S-format arithmetic: add/sub/mul/div/sqrt/abs/mov/neg/rsqrt/madd...
pub fn fpu_arith(insn: u32) -> bool {
    insn >> 26 == 0x11
        && (insn >> 21) & 0x1F == 0x10
        && matches!(insn & 0x3F, 0..=0x16 | 0x18..=0x1F)
}

/// The 32-bit little-endian RAM word at `addr` (masked to the RAM size, so
/// any address is safe: KSEG0/1 mirrors read the same bytes).
pub fn peek_word(machine: &Machine, addr: u32) -> u32 {
    let mem = &machine.state.mem;
    let m = mem.len() - 1;
    (0..4).fold(0, |v, i| {
        v | (mem[(addr as usize + i) & m] as u32) << (8 * i)
    })
}

/// Receives the audio rendered by each chunk.
pub type AudioSink<'a> = dyn FnMut(&[i16]) + 'a;

/// Receives `(target index, VSync counter, displayed frame or None)` for
/// every frame target reached. An error ends the run and is returned.
pub type FrameSink<'a> =
    dyn FnMut(usize, u64, Option<pc_port_gpu_ps2::Frame>) -> Result<(), String> + 'a;

/// The one headless loop. `sink` receives the audio rendered by each chunk
/// (turn on `Session::set_audio_capture` first).
pub fn run(
    session: &mut Session,
    machine: &mut Machine,
    max_steps: u64,
    opts: &ProbeOpts,
    mut sink: Option<&mut AudioSink>,
    on_frame: &mut FrameSink,
) -> Result<(Option<Outcome>, ProbeReport), String> {
    if opts.frames.windows(2).any(|w| w[0] >= w[1]) {
        return Err("frame VSyncs must strictly increase".into());
    }
    let mut chunk = max_steps.max(1);
    if sink.is_some() {
        chunk = chunk.min(AUDIO_CHUNK);
    }
    // The Vulkan renderer (D82) replays each chunk's recorded GS ops: keep
    // chunks short so the record stays small and below its cap.
    if !opts.frames.is_empty()
        || opts.stop_at.is_some()
        || opts.pc_from.is_some()
        || opts.deadline.is_some()
        || opts.cancel.is_some()
        || session.hs.devices.gs.lock().hw_replay()
    {
        chunk = chunk.min(CAPTURE_CHUNK);
    }
    let (mut pcs, mut ras) = (HashMap::new(), HashMap::new());
    let mut sampling = false;
    let mut rep = ProbeReport::default();
    let mut next = 0usize;
    let mut left = max_steps;
    let mut outcome = None;
    // Single steps between two deadline/cancel checks while the FPU watch
    // runs (an `Instant::now` per step would dominate).
    let mut since_check = 0u64;
    while left > 0 && outcome.is_none() {
        let fpu = opts.fpu_from.is_some_and(|k| session.hs.intc.vblanks >= k)
            && rep.fpu_events.len() < MAX_FPU_EVENTS;
        let n = left.min(if fpu {
            1
        } else if sampling {
            PC_SAMPLE_CHUNK
        } else {
            chunk
        });
        let pre = fpu.then(|| {
            let pc = machine.state.reg(mips::PC) as u32;
            let insn = peek_word(machine, pc);
            let f = |i: u32| machine.state.reg(mips::fpr(i as u8)) as u32;
            (pc, insn, f(insn >> 11 & 31), f(insn >> 16 & 31))
        });
        let before = session.steps();
        outcome = session.run(machine, n);
        rep.steps += session.steps() - before;
        if let Some((pc, insn, fs, ft)) = pre.filter(|p| fpu_arith(p.1)) {
            let fd = machine.state.reg(mips::fpr((insn >> 6 & 31) as u8)) as u32;
            let div0 = insn & 0x3F == 3 && ft & 0x7FFF_FFFF < 0x0080_0000;
            if div0 || fd >> 23 & 0xFF == 0xFF {
                rep.fpu_events.push(FpuEvent {
                    vsync: session.hs.intc.vblanks,
                    pc,
                    insn,
                    fs,
                    ft,
                    fd,
                    ra: machine.state.reg(mips::RA) as u32,
                });
            }
        }
        left -= n;
        if sampling {
            let pc = machine.state.reg(mips::PC) as u32;
            let ra = machine.state.reg(mips::RA) as u32;
            *pcs.entry(pc).or_insert(0u64) += 1;
            *ras.entry(ra).or_insert(0u64) += 1;
            rep.samples += 1;
        }
        if let Some(s) = sink.as_mut() {
            s(&session.take_audio());
        }
        let vblanks = session.hs.intc.vblanks;
        sampling = opts.pc_from.is_some_and(|k| vblanks >= k);
        while next < opts.frames.len() && opts.frames[next] <= vblanks {
            if !opts.peek.is_empty() {
                let w = opts.peek.iter().map(|&a| peek_word(machine, a)).collect();
                rep.peeks.push((vblanks, w));
            }
            rep.reached.push((next, vblanks));
            on_frame(next, vblanks, session.frame())?;
            next += 1;
        }
        if opts.stop_at.is_some_and(|k| vblanks >= k) {
            rep.halt = Some(Halt::StopAt(vblanks));
            break;
        }
        // Single steps (FPU watch) check the clock every 4096 steps; chunks
        // check it every time.
        since_check += n;
        if n > 1 || since_check >= 4096 {
            since_check = 0;
            if outcome.is_none() && left > 0 {
                if opts
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::Relaxed))
                {
                    rep.halt = Some(Halt::Cancelled);
                    break;
                }
                if opts.deadline.is_some_and(|d| Instant::now() >= d) {
                    rep.halt = Some(Halt::Deadline);
                    break;
                }
            }
        }
    }
    rep.unreached = (next..opts.frames.len()).collect();
    if !opts.peek.is_empty() {
        let w = opts.peek.iter().map(|&a| peek_word(machine, a)).collect();
        rep.peeks.push((session.hs.intc.vblanks, w));
    }
    rep.pc_hist = top(pcs);
    rep.ra_hist = top(ras);
    Ok((outcome, rep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fpu_arith_known_values() {
        // div.s $f0, $f1, $f2 = 0x46020003; add.s = funct 0; c.eq.s = funct 0x32.
        assert!(fpu_arith(0x4602_0003));
        assert!(fpu_arith(0x4602_0000));
        assert!(!fpu_arith(0x4602_0032));
        // mfc1 (fmt 0) is not arithmetic.
        assert!(!fpu_arith(0x4400_0000));
        // funct 0x17 is not in the list.
        assert!(!fpu_arith(0x4602_0017));
    }

    #[test]
    fn top_orders_by_count_then_address() {
        let m: HashMap<u32, u64> = [(8, 2), (4, 2), (12, 5)].into_iter().collect();
        assert_eq!(top(m), vec![(12, 5), (4, 2), (8, 2)]);
        let big: HashMap<u32, u64> = (0..100u32).map(|i| (i, u64::from(i))).collect();
        let t = top(big);
        assert_eq!(t.len(), HIST_TOP);
        assert_eq!(t[0], (99, 99));
    }
}
