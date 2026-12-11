// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port run --window` (D68): runs a [`Session`] one VSync interval per
//! chunk and presents the displayed frame in a winit window through Vulkan.

use anyhow::{anyhow, Result};
use pc_port_gpu_vk::WindowPresenter;
use pc_port_runtime_ps2::intc::VSYNC_INTERVAL;
use pc_port_runtime_ps2::{Machine, Outcome, Session};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 448;

struct App<'a> {
    machine: &'a mut Machine,
    session: &'a mut Session,
    max_steps: u64,
    outcome_text: &'a dyn Fn(Outcome) -> String,
    // Field order matters: the presenter must drop before the window.
    presenter: Option<WindowPresenter>,
    window: Option<Window>,
    /// The frame shown last (re-presented after resizes and exposes).
    last: Option<(Vec<u8>, u32, u32)>,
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
            p.present(rgba, *w, *h)
                .map_err(|e| anyhow!("--window: presenting the frame failed: {e}"))?;
        }
        Ok(())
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
            Ok(p) => {
                self.presenter = Some(p);
                self.window = Some(window);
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
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.present() {
                    self.fail(event_loop, e);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.presenter.is_none() || self.finished {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        let left = self.max_steps.saturating_sub(self.session.steps());
        let end = if left == 0 {
            Some(Outcome::StepLimit)
        } else {
            self.session
                .run(self.machine, left.min(VSYNC_INTERVAL))
                .or_else(|| (self.session.steps() >= self.max_steps).then_some(Outcome::StepLimit))
        };
        self.last = Some(match self.session.frame() {
            Some(f) => (f.rgba, f.width, f.height),
            None => (vec![0; (WIDTH * HEIGHT * 4) as usize], WIDTH, HEIGHT),
        });
        if let Err(e) = self.present() {
            return self.fail(event_loop, e);
        }
        match end {
            Some(o) => {
                self.finish(o);
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            None => event_loop.set_control_flow(ControlFlow::Poll),
        }
    }
}

/// Runs `session` in a window until the program ends (or `max_steps` is
/// reached) and the window is closed, or the window is closed earlier.
pub fn run_windowed(
    machine: &mut Machine,
    session: &mut Session,
    max_steps: u64,
    outcome_text: &dyn Fn(Outcome) -> String,
) -> Result<()> {
    let event_loop = new_event_loop()?;
    let mut app = App {
        machine,
        session,
        max_steps,
        outcome_text,
        presenter: None,
        window: None,
        last: None,
        finished: false,
        error: None,
    };
    let result = event_loop.run_app(&mut app);
    let error = app.error.take();
    drop(app);
    if let Some(e) = error {
        return Err(e);
    }
    result.map_err(|e| anyhow!("--window: event loop failed: {e}"))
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
