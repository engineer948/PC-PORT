// SPDX-License-Identifier: GPL-3.0-or-later
//! Headless `run` loop (D77): the run is split into chunks; after each chunk
//! the audio is drained (`--audio-out`), frames are written for VSyncs that
//! have been reached (`--frame-at`) and the run may end (`--stop-at-vsync`).
//! Chunks are an exact split of one run, so none of this changes the run.

use anyhow::{Context, Result};
use pc_port_runtime_ps2::probe::{self, ProbeOpts};
pub use pc_port_runtime_ps2::probe::{AudioSink, FpuEvent};
use pc_port_runtime_ps2::{Machine, Outcome, Session};
use std::path::PathBuf;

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

pub struct CaptureOpts {
    pub frames: Vec<FrameTarget>,
    pub stop_at: Option<u64>,
    /// Sample pc and ra once the guest VSync counter reaches this value
    /// (north-star debugging, NEXT 1a).
    pub pc_from: Option<u64>,
    /// RAM words to log at every frame target and at the end (`--peek`).
    pub peek: Vec<u32>,
    /// From this guest VSync on, single-step and log FPU arithmetic whose
    /// result has exponent 255 (PS2 ±max) or that divides by zero.
    pub fpu_from: Option<u64>,
}

/// The headless `run` loop: [`probe::run`] (shared with MCP `run_probe`,
/// D90) with frames written as PNG files.
pub fn run_headless(
    session: &mut Session,
    machine: &mut Machine,
    max_steps: u64,
    cap: &CaptureOpts,
    sink: Option<&mut AudioSink>,
) -> Result<(Option<Outcome>, CaptureReport)> {
    let opts = ProbeOpts {
        frames: cap.frames.iter().map(|t| t.vsync).collect(),
        stop_at: cap.stop_at,
        pc_from: cap.pc_from,
        peek: cap.peek.clone(),
        fpu_from: cap.fpu_from,
        deadline: None,
        cancel: None,
    };
    let mut written = Vec::new();
    let mut notes = Vec::new();
    let mut on_frame = |i: usize, vblanks: u64, f: Option<pc_port_gpu_ps2::Frame>| {
        let t = &cap.frames[i];
        match f {
            Some(f) => {
                std::fs::write(
                    &t.path,
                    pc_port_gpu_ps2::png::encode(f.width, f.height, &f.rgba),
                )
                .map_err(|e| format!("writing {}: {e}", t.path.display()))?;
                written.push(WrittenFrame {
                    vsync: t.vsync,
                    taken_at: vblanks,
                    path: t.path.clone(),
                    width: f.width,
                    height: f.height,
                });
            }
            None => notes.push(format!(
                "VSync {}: no frame yet (display not set up), {} not written",
                t.vsync,
                t.path.display()
            )),
        }
        Ok(())
    };
    let (outcome, rep) = probe::run(session, machine, max_steps, &opts, sink, &mut on_frame)
        .map_err(anyhow::Error::msg)
        .context("headless run")?;
    for &i in &rep.unreached {
        let t = &cap.frames[i];
        notes.push(format!(
            "VSync {}: run ended before it, {} not written",
            t.vsync,
            t.path.display()
        ));
    }
    Ok((
        outcome,
        CaptureReport {
            frames: written,
            notes,
            stopped_at: match rep.halt {
                Some(probe::Halt::StopAt(v)) => Some(v),
                _ => None,
            },
            pc_hist: rep.pc_hist,
            ra_hist: rep.ra_hist,
            samples: rep.samples,
            peeks: rep.peeks,
            fpu_events: rep.fpu_events,
        },
    ))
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
