// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port run --window` (D68): runs a [`Session`] one VSync interval per
//! chunk and presents the displayed frame in a winit window through Vulkan.

use crate::gamepad::{combine, Gamepads};
use crate::host_audio::HostAudio;
use crate::keys::{stick_bytes, Bindings, HeldKeys};
use crate::overlay::{map_key, Action, Overlay};
use crate::pacing::Pacer;
use crate::settings::{self, Aspect, Settings, TextureFilter, Upscale};
use anyhow::{anyhow, Result};
use pc_port_gpu_vk::{PresentOptions, WindowPresenter};
use pc_port_runtime_ps2::intc::VSYNC_INTERVAL;
use pc_port_runtime_ps2::{Machine, Outcome, Session};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::{Window, WindowId};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 448;

struct App<'a> {
    machine: &'a mut Machine,
    session: &'a mut Session,
    max_steps: u64,
    outcome_text: &'a dyn Fn(Outcome) -> String,
    /// Frame limiter off (`frame_limiter = off` or `--unthrottled`).
    unthrottled: bool,
    /// How frames are scaled into the window (D81).
    options: PresentOptions,
    held: HeldKeys,
    /// Host gamepads (D73); `None` without the `gamepad` feature or when
    /// the backend cannot start.
    gamepads: Option<Gamepads>,
    /// Host sound device (D75); `None` without the `audio` feature or device.
    audio: Option<HostAudio>,
    /// Extra sink for the captured samples (e.g. a WAV writer).
    extra_audio: Option<AudioSink<'a>>,
    help: String,
    /// F1 settings overlay (D79); the guest is paused while it is open.
    overlay: Overlay,
    /// Where the overlay saves changed settings (`None`: not saved).
    settings_path: Option<PathBuf>,
    origin: Instant,
    pacer: Option<Pacer>,
    /// Time (since `origin`) the next chunk may start.
    deadline: Option<Duration>,
    last_present: Option<Instant>,
    /// Game fps + emulation speed, shown in the title and the terminal.
    fps: crate::fps::FpsMeter,
    /// Host input by guest VSync, for `--record-pad` (replayable script).
    recorded: Vec<(u64, pc_port_runtime_ps2::pad::PadInput)>,
    // Field order matters: the presenter must drop before the window.
    presenter: Option<WindowPresenter>,
    window: Option<Window>,
    /// The frame shown last (re-presented after resizes and exposes).
    last: Option<(Vec<u8>, u32, u32)>,
    /// With the GS thread (D110): the frame requested at the end of the
    /// previous chunk, shown after the next chunk ran, so the GS finishes
    /// drawing it while the EE already emulates the next one.
    pending_frame: Option<pc_port_runtime_ps2::devices::FrameTicket>,
    finished: bool,
    error: Option<anyhow::Error>,
}

impl App<'_> {
    fn fail(&mut self, event_loop: &ActiveEventLoop, e: anyhow::Error) {
        self.error = Some(e);
        event_loop.exit();
    }

    fn present(&mut self) -> Result<()> {
        if let (Some(p), Some((rgba, w, h))) = (self.presenter.as_mut(), self.last.as_ref()) {
            let shown;
            let (rgba, w, h) = if self.overlay.is_open() {
                let (mut c, w, h) = enlarge_for_overlay(rgba, *w, *h);
                self.overlay.draw(&mut c, w, h);
                shown = c;
                (&shown, w, h)
            } else {
                (rgba, *w, *h)
            };
            p.present(rgba, w, h)
                .map_err(|e| anyhow!("--window: presenting the frame failed: {e}"))?;
        }
        Ok(())
    }

    /// Takes the frame on screen from the session (black when none).
    /// Takes the session's frame; returns whether the picture changed.
    fn grab_frame(&mut self) -> bool {
        self.pending_frame = None;
        self.show(self.session.frame())
    }

    /// [`App::grab_frame`] after a run chunk. With the GS thread (D110) the
    /// frame is requested now and shown one chunk later (`last`: the run
    /// ended, show the newest frame at once); every frame is still the one
    /// the single-threaded run shows at that chunk end.
    fn grab_frame_after_chunk(&mut self, last: bool) -> bool {
        if !self.session.gs_thread() || last {
            return self.grab_frame();
        }
        let t = self.session.request_frame();
        match self.pending_frame.replace(t) {
            Some(prev) => self.show(prev.wait()),
            None => false,
        }
    }

    fn show(&mut self, f: Option<pc_port_gpu_ps2::Frame>) -> bool {
        let new = match f {
            Some(f) => (f.rgba, f.width, f.height),
            None => (vec![0; (WIDTH * HEIGHT * 4) as usize], WIDTH, HEIGHT),
        };
        let changed = self.last.as_ref() != Some(&new);
        self.last = Some(new);
        changed
    }

    /// Handles an overlay key press; returns whether the overlay used it
    /// (otherwise it goes to the game).
    fn overlay_key(&mut self, code: winit::keyboard::KeyCode) -> bool {
        let was_open = self.overlay.is_open();
        let Some(k) = map_key(code) else {
            return was_open;
        };
        match self.overlay.key(k) {
            Action::None => return was_open,
            Action::Opened => self.held.clear(),
            Action::Applied(s) => {
                // Start-only rows (D98) are saved on close; say so.
                let msg = self.apply(s).err().or_else(|| self.overlay.restart_note());
                self.overlay.set_message(msg);
                self.grab_frame();
            }
            Action::Closed { changed, settings } => {
                if changed {
                    self.save(settings);
                }
                // Paused time is not caught up afterwards.
                self.pacer = None;
                self.fps.reset();
                self.deadline = None;
                self.overlay.set_message(None);
            }
        }
        true
    }

    /// Applies settings to the running session (D79).
    fn apply(&mut self, s: Settings) -> std::result::Result<(), String> {
        self.session
            .set_texture_filter(s.texture_filter == TextureFilter::Bilinear);
        self.unthrottled = !s.frame_limiter;
        self.pacer = None;
        self.deadline = None;
        self.options = present_options(&s);
        if let Some(p) = self.presenter.as_mut() {
            p.set_options(self.options);
        }
        self.session.set_scale(s.scale)
    }

    fn save(&mut self, s: Settings) {
        match &self.settings_path {
            Some(path) => match settings::save(path, &s) {
                Ok(()) => eprintln!("settings saved to {}", path.display()),
                Err(e) => eprintln!("settings not saved: {e:#}"),
            },
            None => eprintln!("settings not saved (no settings file path)"),
        }
    }

    fn finish(&mut self, outcome: Outcome) {
        self.finished = true;
        if let Some(w) = &self.window {
            w.set_title(&format!("pc-port - {}", (self.outcome_text)(outcome)));
        }
    }
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("pc-port")
            .with_inner_size(PhysicalSize::new(WIDTH, HEIGHT));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                return self.fail(event_loop, anyhow!("--window: cannot create a window: {e}"))
            }
        };
        let handles = window
            .display_handle()
            .map(|d| d.as_raw())
            .and_then(|d| window.window_handle().map(|w| (d, w.as_raw())));
        let (display, win) = match handles {
            Ok(h) => h,
            Err(e) => {
                return self.fail(
                    event_loop,
                    anyhow!("--window: no native window handle: {e}"),
                )
            }
        };
        let size = window.inner_size();
        // SAFETY: the window is stored in `self.window`, which is declared
        // after (and so dropped after) the presenter, and is never replaced.
        let presenter = unsafe { WindowPresenter::new(display, win, (size.width, size.height)) };
        match presenter {
            Ok(mut p) => {
                p.set_options(self.options);
                self.presenter = Some(p);
                self.window = Some(window);
                eprintln!("{}", self.help);
            }
            Err(e) => self.fail(
                event_loop,
                anyhow!("--window: cannot set up Vulkan presentation: {e}"),
            ),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(s) => {
                if let Some(p) = self.presenter.as_mut() {
                    p.resize(s.width, s.height);
                }
                if let Err(e) = self.present() {
                    self.fail(event_loop, e);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.repeat {
                    return;
                }
                if let PhysicalKey::Code(code) = event.physical_key {
                    match event.state {
                        ElementState::Pressed => {
                            if self.overlay_key(code) {
                                if let Err(e) = self.present() {
                                    self.fail(event_loop, e);
                                }
                            } else {
                                self.held.press(code);
                            }
                        }
                        ElementState::Released => self.held.release(code),
                    }
                }
            }
            WindowEvent::Focused(false) => self.held.clear(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.present() {
                    self.fail(event_loop, e);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.presenter.is_none() || self.finished || self.overlay.is_open() {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        let now = self.origin.elapsed();
        if let Some(d) = self.deadline {
            if now < d {
                event_loop.set_control_flow(ControlFlow::WaitUntil(self.origin + d));
                return;
            }
        }
        let pads = &mut self.session.hs.iop.pads;
        if pads.script.events.is_empty() {
            let pad = self.gamepads.as_mut().and_then(Gamepads::poll);
            let keys = self.held.sample();
            let mut input = combine(keys as u16, pad);
            for (byte, forced) in input.sticks.iter_mut().zip(stick_bytes(keys)) {
                if let Some(v) = forced {
                    *byte = v;
                }
            }
            pads.input = input;
            let at = pads.vsyncs + 1;
            if self.recorded.last().map(|r| r.1) != Some(input)
                && self.recorded.len() < pc_port_runtime_ps2::pad::MAX_SCRIPT_EVENTS
                && (!self.recorded.is_empty() || input != Default::default())
            {
                match self.recorded.last_mut() {
                    Some(last) if last.0 == at => last.1 = input,
                    _ => self.recorded.push((at, input)),
                }
            }
        }
        let left = self.max_steps.saturating_sub(self.session.steps());
        let end = if left == 0 {
            Some(Outcome::StepLimit)
        } else {
            self.session
                .run(self.machine, left.min(VSYNC_INTERVAL))
                .or_else(|| (self.session.steps() >= self.max_steps).then_some(Outcome::StepLimit))
        };
        if self.audio.is_some() || self.extra_audio.is_some() {
            let samples = self.session.take_audio();
            if let Some(a) = &self.audio {
                a.push(&samples);
            }
            if let Some(f) = self.extra_audio.as_mut() {
                f(&samples);
            }
        }
        let changed = self.grab_frame_after_chunk(end.is_some());
        if let Some(r) = self.fps.tick(Instant::now(), changed) {
            let t = r.text();
            eprintln!("{t}");
            if let Some(w) = &self.window {
                w.set_title(&format!("pc-port - {t}"));
            }
        }
        // Unthrottled: FIFO present blocks on the display refresh, so only
        // present about every 1/60 s (and always on the final frame).
        let due = !self.unthrottled
            || end.is_some()
            || self
                .last_present
                .is_none_or(|t| t.elapsed() >= Duration::from_nanos(1_000_000_000 / 60));
        if due {
            if let Err(e) = self.present() {
                return self.fail(event_loop, e);
            }
            self.last_present = Some(Instant::now());
        }
        match end {
            Some(o) => {
                self.finish(o);
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            None if self.unthrottled => event_loop.set_control_flow(ControlFlow::Poll),
            None => {
                let now = self.origin.elapsed();
                let pacer = self.pacer.get_or_insert_with(|| Pacer::new(now));
                let d = pacer.next_deadline(now);
                self.deadline = Some(d);
                event_loop.set_control_flow(ControlFlow::WaitUntil(self.origin + d));
            }
        }
    }
}

/// A copy of the frame, enlarged by an integer factor (nearest) when it is
/// narrower than the window's default width, so the overlay text fits even
/// on tiny guest frames.
fn enlarge_for_overlay(rgba: &[u8], w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    let k = WIDTH.div_ceil(w.max(1)).clamp(1, 16);
    if k == 1 || rgba.len() < (w * h * 4) as usize {
        return (rgba.to_vec(), w, h);
    }
    let mut out = Vec::with_capacity((w * k * h * k * 4) as usize);
    for row in rgba.chunks((w * 4) as usize).take(h as usize) {
        let mut line = Vec::with_capacity((w * k * 4) as usize);
        for px in row.as_chunks::<4>().0 {
            for _ in 0..k {
                line.extend_from_slice(px);
            }
        }
        for _ in 0..k {
            out.extend_from_slice(&line);
        }
    }
    (out, w * k, h * k)
}

/// The presentation options of a settings value (D81).
fn present_options(s: &Settings) -> PresentOptions {
    use pc_port_gpu_vk::{Aspect as A, Upscale as U};
    PresentOptions {
        upscale: match s.upscale {
            Upscale::Nearest => U::Nearest,
            Upscale::Linear => U::Linear,
            Upscale::Fsr => U::Fsr {
                sharpness: s.sharpness.stops(),
            },
        },
        aspect: match s.aspect {
            Aspect::Tv4x3 => A::Ratio(4, 3),
            Aspect::Wide16x9 => A::Ratio(16, 9),
            Aspect::Stretch => A::Stretch,
            Aspect::Square => A::Square,
        },
    }
}

/// Extra consumer of the captured guest samples (interleaved L/R s16, 48 kHz).
pub type AudioSink<'a> = &'a mut (dyn FnMut(&[i16]) + 'a);

/// Runs `session` in a window until the program ends (or `max_steps` is
/// reached) and the window is closed, or the window is closed earlier.
#[allow(clippy::too_many_arguments)]
pub fn run_windowed<'a>(
    machine: &'a mut Machine,
    session: &'a mut Session,
    max_steps: u64,
    outcome_text: &'a dyn Fn(Outcome) -> String,
    bindings: Bindings,
    extra_audio: Option<AudioSink<'a>>,
    settings: Settings,
    settings_path: Option<PathBuf>,
) -> Result<Vec<(u64, pc_port_runtime_ps2::pad::PadInput)>> {
    let event_loop = new_event_loop()?;
    let gamepads = match Gamepads::new() {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("gamepads: off ({e})");
            None
        }
    };
    let audio = match HostAudio::open() {
        Ok(a) => Some(a),
        Err(e) => {
            eprintln!("audio: off ({e})");
            None
        }
    };
    if audio.is_some() || extra_audio.is_some() {
        session.set_audio_capture(true);
    }
    let mut app = App {
        machine,
        session,
        max_steps,
        outcome_text,
        unthrottled: !settings.frame_limiter,
        options: present_options(&settings),
        help: format!(
            "{}\nF1: settings overlay (pauses the game)",
            bindings.help()
        ),
        held: HeldKeys::new(bindings),
        overlay: Overlay::new(settings),
        settings_path,
        gamepads,
        audio,
        extra_audio,
        origin: Instant::now(),
        pacer: None,
        deadline: None,
        last_present: None,
        fps: Default::default(),
        recorded: Vec::new(),
        presenter: None,
        window: None,
        last: None,
        pending_frame: None,
        finished: false,
        error: None,
    };
    let result = event_loop.run_app(&mut app);
    let error = app.error.take();
    let recorded = std::mem::take(&mut app.recorded);
    drop(app);
    if let Some(e) = error {
        return Err(e);
    }
    result.map_err(|e| anyhow!("--window: event loop failed: {e}"))?;
    Ok(recorded)
}

/// `EventLoop::new`, turning winit's panics into errors: on X11 winit panics
/// (instead of returning an error) when a system library such as
/// `libxkbcommon-x11` is missing.
fn new_event_loop() -> Result<EventLoop<()>> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let r = std::panic::catch_unwind(EventLoop::new);
    std::panic::set_hook(hook);
    match r {
        Ok(Ok(l)) => Ok(l),
        Ok(Err(e)) => Err(anyhow!(
            "--window: cannot open the window system (no display?): {e}"
        )),
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("unknown error");
            Err(anyhow!(
                "--window: the window system failed to start ({msg}); on Linux install libxkbcommon-x11 / libxkbcommon"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_map_to_present_options() {
        use pc_port_gpu_vk::{Aspect as A, Upscale as U};
        let d = present_options(&Settings::default());
        assert_eq!(d.upscale, U::Nearest);
        assert_eq!(d.aspect, A::Ratio(4, 3));
        let s = Settings {
            upscale: Upscale::Fsr,
            sharpness: settings::Sharpness(8),
            aspect: Aspect::Wide16x9,
            ..Settings::default()
        };
        let o = present_options(&s);
        assert_eq!(o.upscale, U::Fsr { sharpness: 2.0 });
        assert_eq!(o.aspect, A::Ratio(16, 9));
        let all: Vec<_> = Aspect::ALL
            .iter()
            .map(|&aspect| present_options(&Settings { aspect, ..s }).aspect)
            .collect();
        assert_eq!(
            all,
            [A::Ratio(4, 3), A::Ratio(16, 9), A::Stretch, A::Square]
        );
        let up: Vec<_> = Upscale::ALL
            .iter()
            .map(|&upscale| present_options(&Settings { upscale, ..s }).upscale)
            .collect();
        assert_eq!(up, [U::Nearest, U::Linear, U::Fsr { sharpness: 2.0 }]);
    }

    #[test]
    fn small_frames_are_enlarged_for_the_overlay() {
        // 2×1 frame: red, green → k = 320.clamp(..16) = 16.
        let f = [255, 0, 0, 255, 0, 255, 0, 255];
        let (c, w, h) = enlarge_for_overlay(&f, 2, 1);
        assert_eq!((w, h), (32, 16));
        assert_eq!(&c[0..4], &f[0..4]);
        assert_eq!(&c[15 * 4..16 * 4], &f[0..4]);
        assert_eq!(&c[16 * 4..17 * 4], &f[4..8]);
        assert_eq!(&c[(15 * 32 + 31) * 4..], &f[4..8]);
        // Wide frames stay as they are.
        let big = vec![7u8; 640 * 2 * 4];
        assert_eq!(enlarge_for_overlay(&big, 640, 2), (big.clone(), 640, 2));
        // 128 wide → ×5.
        assert_eq!(enlarge_for_overlay(&vec![0; 128 * 4], 128, 1).1, 640);
    }
}
