// SPDX-License-Identifier: GPL-3.0-or-later
//! Host audio output for `run --window` (D75).
//!
//! The queue, the resampler and the channel mapping are backend independent
//! and always compiled (and unit tested); only [`HostAudio`]'s device glue
//! talks to `cpal` (feature `audio`). The EE thread pushes the guest's 48 kHz
//! stereo s16 frames into a shared [`AudioQueue`]; the device callback pulls
//! from it, resampling to the device rate. The queue is capped at 200 ms so a
//! fast `--unthrottled` run drops audio instead of building latency.
// Without the feature only the tests use most of the core.
#![cfg_attr(not(feature = "audio"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

/// Guest output rate (`audsrv::OUT_RATE`).
pub const SRC_RATE: u32 = 48_000;
/// Queue cap: 200 ms of 48 kHz frames.
pub const MAX_FRAMES: usize = 9_600;

/// Linear resampler from [`SRC_RATE`] to a device rate. `pos` is the
/// fractional read position between the queue's first and second frame and
/// is kept across calls, so buffer boundaries are seamless.
#[derive(Debug, Default, Clone, Copy)]
pub struct Resampler {
    pos: f64,
}

impl Resampler {
    /// Produces the next output frame (in s16 scale) and advances the read
    /// position, consuming source frames from `src`. `None` when `src` does
    /// not hold enough frames (the position is left unchanged).
    pub fn next(&mut self, src: &mut VecDeque<[i16; 2]>, device_rate: u32) -> Option<[f32; 2]> {
        let a = *src.front()?;
        let out = if self.pos == 0.0 {
            [f32::from(a[0]), f32::from(a[1])]
        } else {
            let b = *src.get(1)?;
            let t = self.pos as f32;
            let mix = |x: i16, y: i16| f32::from(x) + (f32::from(y) - f32::from(x)) * t;
            [mix(a[0], b[0]), mix(a[1], b[1])]
        };
        self.pos += f64::from(SRC_RATE) / f64::from(device_rate.max(1));
        while self.pos >= 1.0 {
            // The frame may be missing (downsampling at the very end of the
            // queue); keep the surplus so the timeline stays exact.
            if src.pop_front().is_none() {
                break;
            }
            self.pos -= 1.0;
        }
        Some(out)
    }
}

/// Writes one stereo frame (s16 scale) into `out` (one device frame):
/// mono = average of L/R, two or more channels = L, R, then zeros.
pub fn map_channels(out: &mut [f32], frame: [f32; 2]) {
    match out.len() {
        0 => {}
        1 => out[0] = (frame[0] + frame[1]) * 0.5 / 32768.0,
        _ => {
            out[0] = frame[0] / 32768.0;
            out[1] = frame[1] / 32768.0;
            out[2..].fill(0.0);
        }
    }
}

/// Interleaved 48 kHz stereo i16 waiting for the device.
#[derive(Debug, Default)]
pub struct AudioQueue {
    frames: VecDeque<[i16; 2]>,
    resampler: Resampler,
}

impl AudioQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Frames currently queued (tests only).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Appends interleaved L/R samples (a trailing odd sample is ignored) and
    /// drops the oldest frames beyond [`MAX_FRAMES`].
    pub fn push(&mut self, samples: &[i16]) {
        self.frames
            .extend(samples.as_chunks::<2>().0.iter().copied());
        let excess = self.frames.len().saturating_sub(MAX_FRAMES);
        if excess > 0 {
            self.frames.drain(..excess);
        }
    }

    /// Fills `out` (interleaved, `channels` per frame) for a device running
    /// at `device_rate`. Missing audio (underrun) is silence. Returns the
    /// number of frames that came from the queue.
    pub fn pull(&mut self, out: &mut [f32], device_rate: u32, channels: usize) -> usize {
        if channels == 0 {
            return 0;
        }
        let mut got = 0;
        let mut chunks = out.chunks_exact_mut(channels);
        for dst in &mut chunks {
            match self.resampler.next(&mut self.frames, device_rate) {
                Some(f) => {
                    map_channels(dst, f);
                    got += 1;
                }
                None => dst.fill(0.0),
            }
        }
        chunks.into_remainder().fill(0.0);
        got
    }
}

fn lock(q: &Mutex<AudioQueue>) -> MutexGuard<'_, AudioQueue> {
    q.lock().unwrap_or_else(|e| e.into_inner())
}

/// The open host output device (with the `audio` feature) feeding from a
/// shared queue.
pub struct HostAudio {
    queue: Arc<Mutex<AudioQueue>>,
    // Kept alive: dropping the stream stops playback.
    #[cfg(feature = "audio")]
    _stream: cpal::Stream,
}

impl HostAudio {
    /// Hands guest samples (interleaved L/R s16, 48 kHz) to the device.
    pub fn push(&self, samples: &[i16]) {
        lock(&self.queue).push(samples);
    }
}

#[cfg(not(feature = "audio"))]
impl HostAudio {
    pub fn open() -> Result<HostAudio, String> {
        let _ = &lock;
        Err("built without the `audio` feature".into())
    }
}

#[cfg(feature = "audio")]
impl HostAudio {
    pub fn open() -> Result<HostAudio, String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        use cpal::SampleFormat;

        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no output device")?;
        let supported = device.default_output_config().map_err(|e| e.to_string())?;
        let format = supported.sample_format();
        let rate = supported.sample_rate();
        let channels = usize::from(supported.channels());
        let config: cpal::StreamConfig = supported.into();
        let queue = Arc::new(Mutex::new(AudioQueue::new()));
        let err_fn = |e: cpal::Error| eprintln!("audio: stream error: {e}");
        let q = Arc::clone(&queue);
        let stream = match format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    lock(&q).pull(out, rate, channels);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => {
                let mut tmp: Vec<f32> = Vec::new();
                device.build_output_stream(
                    config,
                    move |out: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        tmp.resize(out.len(), 0.0);
                        lock(&q).pull(&mut tmp, rate, channels);
                        for (o, f) in out.iter_mut().zip(&tmp) {
                            *o = (f * 32768.0).clamp(-32768.0, 32767.0) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
            }
            other => return Err(format!("unsupported sample format {other}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(HostAudio {
            queue,
            _stream: stream,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(v: &[[i16; 2]]) -> VecDeque<[i16; 2]> {
        v.iter().copied().collect()
    }

    fn resample_all(src: &[i16], rate: u32) -> Vec<f32> {
        let mut q = frames(&src.iter().map(|&s| [s, s]).collect::<Vec<_>>());
        let mut r = Resampler::default();
        let mut out = Vec::new();
        while let Some(f) = r.next(&mut q, rate) {
            out.push(f[0]);
        }
        out
    }

    #[test]
    fn resample_identity() {
        assert_eq!(resample_all(&[1, 2, 3, 4], 48_000), [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn resample_half_takes_every_second_frame() {
        // The last source frame has no successor, so only 0 and 2 come out
        // of 0..=3 before the queue runs dry.
        assert_eq!(resample_all(&[0, 1, 2, 3, 4], 24_000), [0.0, 2.0, 4.0]);
    }

    #[test]
    fn resample_double_interpolates_midpoints() {
        assert_eq!(resample_all(&[0, 100], 96_000), [0.0, 50.0, 100.0]);
        assert_eq!(
            resample_all(&[0, 100, 0], 96_000),
            [0.0, 50.0, 100.0, 50.0, 0.0]
        );
    }

    #[test]
    fn resample_position_survives_buffer_boundaries() {
        let src: Vec<i16> = (0..100).map(|i| i * 10).collect();
        let whole = resample_all(&src, 96_000);
        let mut q = frames(&src.iter().map(|&s| [s, s]).collect::<Vec<_>>());
        let mut r = Resampler::default();
        let mut split = Vec::new();
        // Pull in odd-sized batches, as a device would.
        'outer: loop {
            for _ in 0..7 {
                match r.next(&mut q, 96_000) {
                    Some(f) => split.push(f[0]),
                    None => break 'outer,
                }
            }
        }
        assert_eq!(whole, split);
    }

    #[test]
    fn mono_is_average() {
        let mut out = [0.0];
        map_channels(&mut out, [16384.0, -8192.0]);
        assert_eq!(out, [(16384.0 - 8192.0) / 2.0 / 32768.0]);
    }

    #[test]
    fn six_channels_are_l_r_then_zeros() {
        let mut out = [9.0; 6];
        map_channels(&mut out, [16384.0, -16384.0]);
        assert_eq!(out, [0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn queue_caps_dropping_oldest() {
        let mut q = AudioQueue::new();
        let n = MAX_FRAMES + 5;
        let samples: Vec<i16> = (0..n).flat_map(|i| [i as i16, i as i16]).collect();
        q.push(&samples);
        assert_eq!(q.len(), MAX_FRAMES);
        assert_eq!(q.frames.front(), Some(&[5, 5]));
        assert_eq!(q.frames.back(), Some(&[(n - 1) as i16; 2]));
    }

    #[test]
    fn underrun_is_silence() {
        let mut q = AudioQueue::new();
        let mut out = [1.0; 8];
        assert_eq!(q.pull(&mut out, 48_000, 2), 0);
        assert_eq!(out, [0.0; 8]);
    }

    #[test]
    fn partial_underrun_pads_with_zeros() {
        let mut q = AudioQueue::new();
        q.push(&[16384, -16384, 8192, 8192]);
        let mut out = [1.0; 8];
        assert_eq!(q.pull(&mut out, 48_000, 2), 2);
        assert_eq!(out, [0.5, -0.5, 0.25, 0.25, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn odd_sample_count_is_ignored_and_partial_frame_zeroed() {
        let mut q = AudioQueue::new();
        q.push(&[100, 200, 300]);
        assert_eq!(q.len(), 1);
        let mut out = [1.0; 5];
        assert_eq!(q.pull(&mut out, 48_000, 2), 1);
        assert_eq!(out[2..], [0.0; 3]);
    }

    #[test]
    fn open_without_device_is_not_a_panic() {
        // CI has no sound device (or no feature): both must be a plain Err.
        let _ = HostAudio::open();
    }
}
