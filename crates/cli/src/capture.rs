// SPDX-License-Identifier: GPL-3.0-or-later
//! Headless `run` loop (D77): the run is split into chunks; after each chunk
//! the audio is drained (`--audio-out`), frames are written for VSyncs that
//! have been reached (`--frame-at`) and the run may end (`--stop-at-vsync`).
//! Chunks are an exact split of one run, so none of this changes the run.

use anyhow::{Context, Result};
use pc_port_runtime_ps2::{intc::VSYNC_INTERVAL, Machine, Outcome, Session};
use std::path::PathBuf;

/// Instructions per chunk when audio is captured (the audio is drained after
/// each chunk; the session buffers at most 10 s).
pub const AUDIO_CHUNK: u64 = 10_000_000;

/// Chunk size when frames or a VSync stop are wanted: a quarter VSync, so a
/// frame is taken at most this many instructions after its VSync.
pub const CAPTURE_CHUNK: u64 = VSYNC_INTERVAL / 4;

/// Most `--frame-at` items.
pub const MAX_FRAME_TARGETS: usize = 256;

/// One `--frame-at` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTarget {
    pub vsync: u64,
    pub path: PathBuf,
}

/// Parses `--frame-at "<vsync>:<png path>,..."`: VSyncs count from 1 and
/// strictly increase, at most [`MAX_FRAME_TARGETS`] items, paths non-empty.
/// The first `:` of an item separates the VSync (so `C:\x.png` paths work);
/// paths cannot contain `,`.
pub fn parse_frame_at(s: &str) -> Result<Vec<FrameTarget>, String> {
    let mut out: Vec<FrameTarget> = Vec::new();
    if s.trim().is_empty() {
        return Err("empty list".into());
    }
    for (i, item) in s.split(',').enumerate() {
        let n = i + 1;
        let item = item.trim();
        if item.is_empty() {
            return Err(format!("item {n}: empty item"));
        }
        let Some((v, path)) = item.split_once(':') else {
            return Err(format!("item {n}: expected <vsync>:<path>, got `{item}`"));
        };
        let v = v.trim();
        let vsync: u64 = v
            .parse()
            .map_err(|_| format!("item {n}: `{v}` is not a VSync number"))?;
        if vsync < 1 {
            return Err(format!("item {n}: VSync numbers count from 1"));
        }
        let path = path.trim();
        if path.is_empty() {
            return Err(format!("item {n}: empty path"));
        }
        if let Some(last) = out.last() {
            if vsync <= last.vsync {
                return Err(format!(
                    "item {n}: VSync {vsync} does not come after {}",
                    last.vsync
                ));
            }
        }
        if out.len() == MAX_FRAME_TARGETS {
            return Err(format!("more than {MAX_FRAME_TARGETS} items"));
        }
        out.push(FrameTarget {
            vsync,
            path: PathBuf::from(path),
        });
    }
    Ok(out)
}

/// A PNG written for a `--frame-at` item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFrame {
    pub vsync: u64,
    /// Guest VSync counter when the frame was taken (>= `vsync`).
    pub taken_at: u64,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Default)]
pub struct CaptureReport {
    pub frames: Vec<WrittenFrame>,
    pub notes: Vec<String>,
    /// Guest VSync counter when `--stop-at-vsync` ended the run.
    pub stopped_at: Option<u64>,
    /// Sampled guest pcs and return addresses (`--pc-histogram-from`):
    /// (address, samples), most frequent first; `samples` = total samples.
    pub pc_hist: Vec<(u32, u64)>,
    pub ra_hist: Vec<(u32, u64)>,
    pub samples: u64,
    /// (VSync, word per `--peek` address) at each frame target and the end.
    pub peeks: Vec<(u64, Vec<u32>)>,
    pub fpu_events: Vec<FpuEvent>,
}

/// Instructions between two pc samples (prime, so loops do not alias).
pub const PC_SAMPLE_CHUNK: u64 = 1009;

/// Most entries kept in each histogram of the report.
const HIST_TOP: usize = 30;

fn top(m: std::collections::HashMap<u32, u64>) -> Vec<(u32, u64)> {
    let mut v: Vec<(u32, u64)> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(HIST_TOP);
    v
}

pub struct CaptureOpts {
    pub frames: Vec<FrameTarget>,
    pub stop_at: Option<u64>,
    /// Sample pc and ra every [`PC_SAMPLE_CHUNK`] instructions once the guest
    /// VSync counter reaches this value (north-star debugging, NEXT 1a).
    pub pc_from: Option<u64>,
    /// RAM words to log at every frame target and at the end (`--peek`).
    pub peek: Vec<u32>,
    /// From this guest VSync on, single-step and log FPU arithmetic whose
    /// result has exponent 255 (PS2 ±max) or that divides by zero.
    pub fpu_from: Option<u64>,
}

/// One logged FPU event (`--fpu-watch-from`).
#[derive(Debug, Clone)]
pub struct FpuEvent {
    pub vsync: u64,
    pub pc: u32,
    pub insn: u32,
    pub fs: u32,
    pub ft: u32,
    pub fd: u32,
    pub ra: u32,
}

/// Most FPU events kept.
pub const MAX_FPU_EVENTS: usize = 32;

/// COP1 S-format arithmetic: add/sub/mul/div/sqrt/abs/mov/neg/rsqrt/madd...
fn fpu_arith(insn: u32) -> bool {
    insn >> 26 == 0x11
        && (insn >> 21) & 0x1F == 0x10
        && matches!(insn & 0x3F, 0..=0x16 | 0x18..=0x1F)
}

/// The 32-bit little-endian RAM word at `addr` (masked to 32 MiB RAM).
pub fn peek_word(machine: &Machine, addr: u32) -> u32 {
    let mem = &machine.state.mem;
    let m = mem.len() - 1;
    (0..4).fold(0, |v, i| {
        v | (mem[(addr as usize + i) & m] as u32) << (8 * i)
    })
}

/// Receives the audio rendered by each chunk.
pub type AudioSink<'a> = dyn FnMut(&[i16]) + 'a;

/// The one headless loop. `sink` receives the audio rendered by each chunk
/// (turn on `Session::set_audio_capture` first).
pub fn run_headless(
    session: &mut Session,
    machine: &mut Machine,
    max_steps: u64,
    cap: &CaptureOpts,
    mut sink: Option<&mut AudioSink>,
) -> Result<(Option<Outcome>, CaptureReport)> {
    let mut chunk = max_steps.max(1);
    if sink.is_some() {
        chunk = chunk.min(AUDIO_CHUNK);
    }
    // The Vulkan renderer (D82) replays each chunk's recorded GS ops: keep
    // chunks short so the record stays small and below its cap.
    if !cap.frames.is_empty()
        || cap.stop_at.is_some()
        || cap.pc_from.is_some()
        || session.hs.devices.gs.hw_replay()
    {
        chunk = chunk.min(CAPTURE_CHUNK);
    }
    let (mut pcs, mut ras) = (
        std::collections::HashMap::new(),
        std::collections::HashMap::new(),
    );
    let mut sampling = false;
    let mut rep = CaptureReport::default();
    let mut next = 0usize;
    let mut left = max_steps;
    let mut outcome = None;
    while left > 0 && outcome.is_none() {
        let fpu = cap.fpu_from.is_some_and(|k| session.hs.intc.vblanks >= k)
            && rep.fpu_events.len() < MAX_FPU_EVENTS;
        let n = left.min(if fpu {
            1
        } else if sampling {
            PC_SAMPLE_CHUNK
        } else {
            chunk
        });
        let pre = fpu.then(|| {
            let pc = machine.state.reg(pc_port_arch_mips::PC) as u32;
            let insn = peek_word(machine, pc);
            let f = |i: u32| machine.state.reg(pc_port_arch_mips::fpr(i as u8)) as u32;
            (pc, insn, f(insn >> 11 & 31), f(insn >> 16 & 31))
        });
        outcome = session.run(machine, n);
        if let Some((pc, insn, fs, ft)) = pre.filter(|p| fpu_arith(p.1)) {
            let fd = machine
                .state
                .reg(pc_port_arch_mips::fpr((insn >> 6 & 31) as u8)) as u32;
            let div0 = insn & 0x3F == 3 && ft & 0x7FFF_FFFF < 0x0080_0000;
            if div0 || fd >> 23 & 0xFF == 0xFF {
                rep.fpu_events.push(FpuEvent {
                    vsync: session.hs.intc.vblanks,
                    pc,
                    insn,
                    fs,
                    ft,
                    fd,
                    ra: machine.state.reg(pc_port_arch_mips::RA) as u32,
                });
            }
        }
        left -= n;
        if sampling {
            let pc = machine.state.reg(pc_port_arch_mips::PC) as u32;
            let ra = machine.state.reg(pc_port_arch_mips::RA) as u32;
            *pcs.entry(pc).or_insert(0u64) += 1;
            *ras.entry(ra).or_insert(0u64) += 1;
            rep.samples += 1;
        }
        if let Some(s) = sink.as_mut() {
            s(&session.take_audio());
        }
        let vblanks = session.hs.intc.vblanks;
        sampling = cap.pc_from.is_some_and(|k| vblanks >= k);
        while next < cap.frames.len() && cap.frames[next].vsync <= vblanks {
            let t = &cap.frames[next];
            next += 1;
            if !cap.peek.is_empty() {
                let w = cap.peek.iter().map(|&a| peek_word(machine, a)).collect();
                rep.peeks.push((vblanks, w));
            }
            match session.frame() {
                Some(f) => {
                    std::fs::write(
                        &t.path,
                        pc_port_gpu_ps2::png::encode(f.width, f.height, &f.rgba),
                    )
                    .with_context(|| format!("writing {}", t.path.display()))?;
                    rep.frames.push(WrittenFrame {
                        vsync: t.vsync,
                        taken_at: vblanks,
                        path: t.path.clone(),
                        width: f.width,
                        height: f.height,
                    });
                }
                None => rep.notes.push(format!(
                    "VSync {}: no frame yet (display not set up), {} not written",
                    t.vsync,
                    t.path.display()
                )),
            }
        }
        if cap.stop_at.is_some_and(|k| vblanks >= k) {
            rep.stopped_at = Some(vblanks);
            break;
        }
    }
    for t in &cap.frames[next..] {
        rep.notes.push(format!(
            "VSync {}: run ended before it, {} not written",
            t.vsync,
            t.path.display()
        ));
    }
    if !cap.peek.is_empty() {
        let w = cap.peek.iter().map(|&a| peek_word(machine, a)).collect();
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
    fn parses_known_values() {
        let v = parse_frame_at("1:a.png, 600:dir/b.png,601:C:\\x\\c.png").unwrap();
        assert_eq!(
            v,
            vec![
                FrameTarget {
                    vsync: 1,
                    path: "a.png".into()
                },
                FrameTarget {
                    vsync: 600,
                    path: "dir/b.png".into()
                },
                FrameTarget {
                    vsync: 601,
                    path: "C:\\x\\c.png".into()
                },
            ]
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "  ",
            "1",
            "1:",
            ":a.png",
            "x:a.png",
            "0:a.png",
            "-1:a.png",
            "1:a.png,",
            ",1:a.png",
            "2:a.png,2:b.png",
            "3:a.png,2:b.png",
            "1:a.png,,2:b.png",
            "99999999999999999999:a.png",
        ] {
            assert!(parse_frame_at(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn item_limit() {
        let ok: Vec<String> = (1..=256).map(|i| format!("{i}:f{i}.png")).collect();
        assert_eq!(parse_frame_at(&ok.join(",")).unwrap().len(), 256);
        let bad: Vec<String> = (1..=257).map(|i| format!("{i}:f{i}.png")).collect();
        assert!(parse_frame_at(&bad.join(",")).unwrap_err().contains("256"));
    }

    #[test]
    fn errors_name_the_item() {
        assert!(parse_frame_at("1:a.png,x:b.png")
            .unwrap_err()
            .contains("item 2"));
    }
}
