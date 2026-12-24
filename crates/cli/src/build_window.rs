// SPDX-License-Identifier: GPL-3.0-or-later
//! Progress window for the native library build before play (D123).
//!
//! A (re)build takes minutes (6 for a small game, 10 for a big one) and used
//! to show nothing but terminal lines, so a double-clicked package looked
//! dead. [`run_with_window`] runs the build on a worker thread and, as soon
//! as the build log says that a real build starts (a cache hit never opens a
//! window), shows a small egui window with a progress bar fed by the log
//! lines. [`BuildProgress`] is the display-free state machine behind it.

use eframe::egui;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the build is, as far as the log lines say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing seen yet (lifting the code takes a few seconds).
    #[default]
    Starting,
    /// A cached library is being loaded; no build.
    Cached,
    /// A build started (cache miss).
    Building,
    /// Compiling the C parts (`done` of `total`).
    Compiling,
    Linking,
}

/// Progress derived from `native:` log lines of `load_or_build_with`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildProgress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

impl BuildProgress {
    /// Feeds one log line; unknown lines are ignored.
    pub fn feed(&mut self, line: &str) {
        let Some(rest) = line.trim().strip_prefix("native: ") else {
            return;
        };
        if rest.starts_with("using cached") {
            self.phase = Phase::Cached;
        } else if rest.starts_with("building ") {
            self.phase = Phase::Building;
        } else if rest == "linking" {
            self.phase = Phase::Linking;
        } else if let Some(r) = rest.strip_prefix("compiled ") {
            if let Some((done, total)) = parse_fraction(r) {
                self.phase = Phase::Compiling;
                self.done = done.min(total);
                self.total = total;
            }
        } else if let Some(total) = parse_to_compile(rest) {
            // "N functions, M MB of C in P parts (c cached, T to compile, ..."
            self.total = total;
            self.done = 0;
            if total > 0 {
                self.phase = Phase::Compiling;
            }
        }
    }

    /// A build (not a cache hit) is under way: time to show the window.
    pub fn needs_window(&self) -> bool {
        matches!(
            self.phase,
            Phase::Building | Phase::Compiling | Phase::Linking
        )
    }

    /// Bar fill; `None` = indeterminate.
    pub fn fraction(&self) -> Option<f32> {
        if self.phase == Phase::Compiling && self.total > 0 {
            Some((self.done as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
        } else {
            None
        }
    }

    /// Text under the bar.
    pub fn text(&self) -> String {
        match self.phase {
            Phase::Starting | Phase::Cached => "Reading the game ...".to_string(),
            Phase::Building => "Preparing the build ...".to_string(),
            Phase::Compiling if self.total > 0 => {
                format!("Compiled {} of {} parts", self.done, self.total)
            }
            Phase::Compiling => "Compiling ...".to_string(),
            Phase::Linking => "Linking ...".to_string(),
        }
    }
}

/// `"12/178 parts"` -> `(12, 178)`.
fn parse_fraction(s: &str) -> Option<(usize, usize)> {
    let word = s.split_whitespace().next()?;
    let (a, b) = word.split_once('/')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// The `T` of `"..., T to compile, ..."` in the plan line.
fn parse_to_compile(s: &str) -> Option<usize> {
    if !s.contains(" parts (") {
        return None;
    }
    s.split(", ").find_map(|seg| {
        seg.trim_end_matches(')')
            .strip_suffix(" to compile")?
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    })
}

/// State shared between the worker, the main thread and the window.
#[derive(Default)]
struct Shared {
    progress: BuildProgress,
    finished: bool,
    cancelled: bool,
}

/// How a build run with the progress window ended.
pub enum Outcome {
    /// The build function's result (the window, if any, is closed).
    Finished(Result<(), String>),
    /// The user pressed Cancel (or closed the window) before it finished.
    Cancelled,
}

/// Runs `work` on a worker thread. `work` gets the log callback of the
/// build. When the log shows that a real build starts, a progress window for
/// `game` opens on the calling thread (a cache hit never opens one); it
/// closes when `work` returns. Every log line is also printed to stderr.
/// If the window cannot be opened the build just continues with terminal
/// output.
pub fn run_with_window<F>(game: &str, work: F) -> Outcome
where
    F: FnOnce(&mut dyn FnMut(&str)) -> Result<(), String> + Send,
{
    let shared = Arc::new(Mutex::new(Shared::default()));
    let result = std::thread::scope(|sc| {
        let w = Arc::clone(&shared);
        let handle = sc.spawn(move || {
            let r = work(&mut |s| {
                eprintln!("{s}");
                if let Ok(mut g) = w.lock() {
                    g.progress.feed(s);
                }
            });
            if let Ok(mut g) = w.lock() {
                g.finished = true;
            }
            r
        });
        let mut shown = false;
        loop {
            let (finished, need) = {
                let g = shared.lock().expect("progress lock");
                (g.finished, g.progress.needs_window())
            };
            if finished {
                break;
            }
            if need && !shown {
                shown = true;
                if let Err(e) = show(game, Arc::clone(&shared)) {
                    eprintln!("native: no progress window ({e}); continuing in the terminal");
                }
                if shared.lock().expect("progress lock").cancelled {
                    return None;
                }
                continue;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(
            handle
                .join()
                .unwrap_or_else(|_| Err("build thread panicked".to_string())),
        )
    });
    match result {
        Some(r) => Outcome::Finished(r),
        None => Outcome::Cancelled,
    }
}

struct App {
    title: String,
    shared: Arc<Mutex<Shared>>,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (progress, finished) = {
            let g = self.shared.lock().expect("progress lock");
            (g.progress.clone(), g.finished)
        };
        if finished {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let mut cancel = ctx.input(|i| i.viewport().close_requested()) && !finished;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(&self.title);
            ui.label(
                "Compiling native code. The first start after an update takes a few minutes; \
                 the next starts are quick.",
            );
            ui.add_space(8.0);
            let mut bar = match progress.fraction() {
                Some(f) => egui::ProgressBar::new(f),
                None => egui::ProgressBar::new(0.0).animate(true),
            };
            bar = bar.text(progress.text());
            ui.add(bar);
            ui.add_space(8.0);
            if ui.button("Cancel (quit)").clicked() {
                cancel = true;
            }
        });
        if cancel {
            self.shared.lock().expect("progress lock").cancelled = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

fn show(game: &str, shared: Arc<Mutex<Shared>>) -> Result<(), String> {
    let title = format!("Preparing {game}");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("PC-PORT \u{2014} {title}"))
            .with_app_id("pc-port")
            .with_inner_size([520.0, 170.0])
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "PC-PORT",
        options,
        Box::new(move |_cc| Ok(Box::new(App { title, shared }))),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(lines: &[&str]) -> BuildProgress {
        let mut p = BuildProgress::default();
        for l in lines {
            p.feed(l);
        }
        p
    }

    #[test]
    fn cache_hit_never_needs_a_window() {
        let p = feed_all(&["native: using cached /x/lib.so"]);
        assert_eq!(p.phase, Phase::Cached);
        assert!(!p.needs_window());
    }

    #[test]
    fn plan_line_sets_total_and_compiled_lines_advance() {
        let mut p = feed_all(&[
            "native: building /x/lib.so",
            "native: 9000 functions, 40 MB of C in 178 parts (100 cached, 78 to compile, 8 parallel; largest part 3 MB)",
        ]);
        assert!(p.needs_window());
        assert_eq!((p.done, p.total), (0, 78));
        assert_eq!(p.fraction(), Some(0.0));
        p.feed("native: compiled 39/78 parts");
        assert_eq!(p.fraction(), Some(0.5));
        assert_eq!(p.text(), "Compiled 39 of 78 parts");
        p.feed("native: compiled 78/78 parts");
        assert_eq!(p.fraction(), Some(1.0));
        p.feed("native: linking");
        assert_eq!(p.phase, Phase::Linking);
        assert_eq!(p.fraction(), None);
        assert_eq!(p.text(), "Linking ...");
    }

    #[test]
    fn everything_cached_goes_straight_to_linking() {
        let p = feed_all(&[
            "native: building /x/lib.so",
            "native: 5 functions, 1 MB of C in 4 parts (4 cached, 0 to compile, 1 parallel; largest part 1 MB)",
        ]);
        assert_eq!(p.phase, Phase::Building);
        assert_eq!(p.fraction(), None);
    }

    #[test]
    fn junk_and_oversized_values_are_safe() {
        let p = feed_all(&[
            "hello",
            "native: compiled x/y parts",
            "native: compiled 5/0 parts",
            "native: compiled 9/4 parts",
            "native: learned entries",
        ]);
        assert_eq!((p.done, p.total), (4, 4));
        assert_eq!(p.fraction(), Some(1.0));
    }

    #[test]
    fn early_state_is_indeterminate() {
        let p = BuildProgress::default();
        assert_eq!(p.fraction(), None);
        assert!(!p.needs_window());
        assert_eq!(p.text(), "Reading the game ...");
    }
}
