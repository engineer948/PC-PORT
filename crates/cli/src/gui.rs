// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port gui` (D98): the port builder window. Drawing only; the logic
//! (form, validation, progress text, remembered options) is in `gui_state`.
//!
//! Built with egui on its glow (OpenGL) backend. `build_package` runs on a
//! worker thread; progress and the final result come back over a channel.

use crate::gui_state::{self as st, Form, Log};
use crate::package::{self, PackageReport, Progress};
use crate::settings::{Aspect, Renderer, TextureFilter, Upscale, SHARPNESS};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Window title.
pub const TITLE: &str = "PC-PORT \u{2014} Port builder";

#[allow(clippy::large_enum_variant)] // one message per build, sent once
enum Msg {
    Progress(Progress),
    Done(Result<PackageReport, String>),
}

/// Which path field a file dialog fills in.
#[derive(Clone, Copy)]
enum Pick {
    Game,
    Assets,
    Out,
}

struct Running {
    rx: Receiver<Msg>,
    progress: Option<Progress>,
}

struct App {
    form: Form,
    config: Option<PathBuf>,
    log: Log,
    running: Option<Running>,
    result: Option<PackageReport>,
    error: Option<String>,
    /// A file dialog open on its own thread.
    dialog: Option<(Pick, Receiver<Option<PathBuf>>)>,
    /// Last problem when opening the folder or starting the game.
    note: Option<String>,
    /// Packages built here, newest first, with their names (`None` = the
    /// folder is no longer a playable package).
    library: Vec<(PathBuf, Option<String>)>,
    library_file: Option<PathBuf>,
    /// Where packages go when the output folder is left empty.
    games_dir: Option<PathBuf>,
}

impl App {
    fn new() -> App {
        let config = st::default_config_path();
        let form = config.as_deref().map(st::load_config).unwrap_or_default();
        let library_file = config.as_deref().map(st::library_path);
        let library = library_file
            .as_deref()
            .map(st::load_library)
            .unwrap_or_default();
        let games_dir = st::games_dir(st::HostOs::current(), &|k| std::env::var_os(k));
        let mut app = App {
            form,
            config,
            log: Log::default(),
            running: None,
            result: None,
            error: None,
            dialog: None,
            note: None,
            library: Vec::new(),
            library_file,
            games_dir,
        };
        app.set_library(library);
        app
    }

    /// Replaces the library (names read from each folder's manifest).
    fn set_library(&mut self, dirs: Vec<PathBuf>) {
        self.library = dirs
            .into_iter()
            .map(|d| {
                let name = package::find_launch(&d)
                    .ok()
                    .flatten()
                    .map(|l| l.manifest.name);
                (d, name)
            })
            .collect();
    }

    fn save_library(&mut self, dirs: Vec<PathBuf>) {
        if let Some(path) = &self.library_file {
            if let Err(e) = st::save_library(path, &dirs) {
                self.log
                    .push(format!("(could not save the game list: {e})"));
            }
        }
        self.set_library(dirs);
    }

    fn library_dirs(&self) -> Vec<PathBuf> {
        self.library.iter().map(|(d, _)| d.clone()).collect()
    }

    /// The form with the default output folder filled in.
    fn build_form(&self) -> Form {
        self.form.with_default_out(self.games_dir.as_deref())
    }

    fn library_ui(&mut self, ui: &mut egui::Ui) {
        if self.library.is_empty() {
            return;
        }
        ui.heading("Your games");
        let mut remove = None;
        egui::Grid::new("library")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for (i, (dir, name)) in self.library.iter().enumerate() {
                    match name {
                        Some(n) => ui.label(egui::RichText::new(n).strong()),
                        None => ui.label(format!("(missing) {}", dir.display())),
                    }
                    .on_hover_text(dir.display().to_string());
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(name.is_some(), egui::Button::new("Play"))
                            .clicked()
                        {
                            if let Err(e) = st::play_package(dir) {
                                self.note = Some(format!("Could not start the game: {e}"));
                            }
                        }
                        if name.is_some() && ui.button("Open folder").clicked() {
                            if let Err(e) = st::open_folder(dir) {
                                self.note = Some(format!("Could not open the folder: {e}"));
                            }
                        }
                        if ui
                            .button("Remove")
                            .on_hover_text("Removes it from this list; the folder stays.")
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(i) = remove {
            let mut dirs = self.library_dirs();
            dirs.remove(i);
            self.save_library(dirs);
        }
        if self.result.is_none() {
            if let Some(n) = &self.note {
                ui.colored_label(ui.visuals().error_fg_color, n);
            }
        }
        ui.add_space(6.0);
        ui.separator();
    }

    fn start_build(&mut self, ctx: &egui::Context) {
        let opts = match self.build_form().to_options() {
            Ok(o) => o,
            Err(p) => {
                self.error = Some(p.join(" "));
                return;
            }
        };
        if let Some(path) = &self.config {
            if let Err(e) = st::save_config(path, &self.form) {
                self.log
                    .push(format!("(could not remember the options: {e})"));
            }
        }
        self.result = None;
        self.error = None;
        self.note = None;
        self.log = Log::default();
        self.log
            .push("Starting. The native build can take a while.".into());
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let ctx_p = ctx.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                package::build_package(&opts, &mut |p| {
                    let _ = tx_p.send(Msg::Progress(p));
                    ctx_p.request_repaint();
                })
            }));
            let done = match r {
                Ok(Ok(rep)) => Ok(rep),
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err("internal error: the build stopped unexpectedly".to_string()),
            };
            let _ = tx.send(Msg::Done(done));
            ctx.request_repaint();
        });
        self.running = Some(Running { rx, progress: None });
    }

    fn poll_worker(&mut self) {
        let Some(run) = &mut self.running else {
            return;
        };
        let mut finished = false;
        loop {
            match run.rx.try_recv() {
                Ok(Msg::Progress(p)) => {
                    self.log.push_progress(&p);
                    run.progress = Some(p);
                }
                Ok(Msg::Done(r)) => {
                    finished = true;
                    match r {
                        Ok(rep) => {
                            self.log.push(format!("Done: {}", rep.out_dir));
                            let mut dirs = self.library_dirs();
                            st::library_add(&mut dirs, PathBuf::from(&rep.out_dir));
                            self.save_library(dirs);
                            self.result = Some(rep);
                        }
                        Err(e) => {
                            self.log.push(format!("Failed: {e}"));
                            self.error = Some(e);
                        }
                    }
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    self.error = Some("the build stopped unexpectedly".into());
                    break;
                }
            }
        }
        if finished {
            self.running = None;
        }
    }

    fn poll_dialog(&mut self) {
        let Some((pick, rx)) = &self.dialog else {
            return;
        };
        let pick = *pick;
        match rx.try_recv() {
            Ok(Some(path)) => {
                let text = path.display().to_string();
                match pick {
                    Pick::Game => {
                        self.form.game = text;
                        self.form.refresh_kind();
                    }
                    Pick::Assets => self.form.assets = text,
                    Pick::Out => self.form.out = text,
                }
                self.dialog = None;
            }
            Ok(None) | Err(TryRecvError::Disconnected) => self.dialog = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Opens a native file dialog on its own thread (it can block, and
    /// without a desktop portal it returns nothing: the text field still works).
    fn open_dialog(&mut self, pick: Pick, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let start = match pick {
            Pick::Game => &self.form.game,
            Pick::Assets => &self.form.assets,
            Pick::Out => &self.form.out,
        }
        .clone();
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new();
            if let Some(dir) = std::path::Path::new(start.trim()).parent() {
                if dir.is_dir() {
                    d = d.set_directory(dir);
                }
            }
            let picked = match pick {
                Pick::Game => d
                    .set_title("Choose the game file")
                    .add_filter(
                        "Game (ELF or disc image)",
                        &["elf", "iso", "bin", "img", "cue"],
                    )
                    .add_filter("All files", &["*"])
                    .pick_file(),
                Pick::Assets => d.set_title("Choose the assets folder").pick_folder(),
                Pick::Out => d.set_title("Choose the output folder").pick_folder(),
            };
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.dialog = Some((pick, rx));
    }

    fn path_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        label: &str,
        pick: Pick,
        enabled: bool,
    ) {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.label(format!("{label:<13}"));
                let field = match pick {
                    Pick::Game => &mut self.form.game,
                    Pick::Assets => &mut self.form.assets,
                    Pick::Out => &mut self.form.out,
                };
                let r = ui.add(
                    egui::TextEdit::singleline(field).desired_width(ui.available_width() - 90.0),
                );
                let changed = r.changed();
                if ui.button("Browse...").clicked() {
                    self.open_dialog(pick, ctx);
                }
                if changed && matches!(pick, Pick::Game) {
                    self.form.refresh_kind();
                }
            });
        });
    }

    fn form_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let disc = self.form.is_disc();
        ui.heading("1. Your game");
        self.path_row(ui, ctx, "Game file", Pick::Game, true);
        help(ui, st::HELP_GAME);
        self.path_row(ui, ctx, "Assets folder", Pick::Assets, !disc);
        help(
            ui,
            if disc {
                st::HELP_ASSETS_DISC
            } else {
                st::HELP_ASSETS
            },
        );
        self.path_row(ui, ctx, "Output folder", Pick::Out, true);
        help(ui, st::HELP_OUT);
        let default_name = self.form.effective_name();
        ui.horizontal(|ui| {
            ui.label("Package name");
            ui.add(
                egui::TextEdit::singleline(&mut self.form.name)
                    .hint_text(default_name)
                    .desired_width(260.0),
            );
        });
        match self.form.name_problem() {
            Some(p) => {
                ui.colored_label(ui.visuals().error_fg_color, p);
            }
            None => help(ui, st::HELP_NAME),
        }
        ui.add_space(6.0);

        ui.heading("2. Defaults for the package");
        egui::Grid::new("options")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                let s = &mut self.form.settings;

                ui.label("Renderer");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "renderer",
                        st::renderer_label(s.renderer),
                        &mut s.renderer,
                        &Renderer::ALL,
                        st::renderer_label,
                    );
                    help(ui, st::HELP_RENDERER);
                });
                ui.end_row();

                ui.label("Native code");
                ui.vertical(|ui| {
                    ui.add_enabled_ui(!disc, |ui| {
                        let mut on = self.form.native && !disc;
                        if ui.checkbox(&mut on, "Build native code").changed() {
                            self.form.native = on;
                        }
                    });
                    help(
                        ui,
                        if disc {
                            st::HELP_NATIVE_DISC
                        } else {
                            st::HELP_NATIVE
                        },
                    );
                });
                ui.end_row();

                ui.label("Scale");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "scale",
                        &format!("{}x", s.scale),
                        &mut s.scale,
                        &pc_port_gpu_ps2::SCALES,
                        |v| match v {
                            1 => "1x (original)",
                            2 => "2x",
                            _ => "4x",
                        },
                    );
                    help(ui, st::HELP_SCALE);
                });
                ui.end_row();

                ui.label("Upscale");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "upscale",
                        st::upscale_label(s.upscale),
                        &mut s.upscale,
                        &Upscale::ALL,
                        st::upscale_label,
                    );
                    help(ui, st::HELP_UPSCALE);
                });
                ui.end_row();

                ui.label("Sharpness");
                ui.vertical(|ui| {
                    ui.add_enabled_ui(s.upscale == Upscale::Fsr, |ui| {
                        let cur = st::sharpness_label(s.sharpness);
                        combo(
                            ui,
                            "sharpness",
                            &cur,
                            &mut s.sharpness,
                            &SHARPNESS,
                            st::sharpness_label,
                        );
                    });
                    help(ui, st::HELP_SHARPNESS);
                });
                ui.end_row();

                ui.label("Aspect ratio");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "aspect",
                        st::aspect_label(s.aspect),
                        &mut s.aspect,
                        &Aspect::ALL,
                        st::aspect_label,
                    );
                    help(ui, st::HELP_ASPECT);
                });
                ui.end_row();

                ui.label("Textures");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "filter",
                        st::filter_label(s.texture_filter),
                        &mut s.texture_filter,
                        &TextureFilter::ALL,
                        st::filter_label,
                    );
                    help(ui, st::HELP_FILTER);
                });
                ui.end_row();

                ui.label("Frame limiter");
                ui.vertical(|ui| {
                    ui.checkbox(&mut s.frame_limiter, "Run at real-time speed");
                    help(ui, st::HELP_LIMITER);
                });
                ui.end_row();

                ui.label("Disc timing");
                ui.vertical(|ui| {
                    combo(
                        ui,
                        "cd",
                        st::cd_timing_label(s.cd_timing),
                        &mut s.cd_timing,
                        &crate::settings::CD_TIMINGS,
                        st::cd_timing_label,
                    );
                    help(ui, st::HELP_CD);
                });
                ui.end_row();

                ui.label("Zip file");
                ui.vertical(|ui| {
                    ui.checkbox(&mut self.form.zip, "Also create a .zip");
                    help(ui, st::HELP_ZIP);
                });
                ui.end_row();
            });
    }

    fn build_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.running.is_some();
        let form = self.build_form();
        let problems = form.problems();
        ui.horizontal(|ui| {
            let go = ui.add_enabled(!busy && form.can_build(), egui::Button::new("Build"));
            if go.clicked() {
                self.start_build(ctx);
            }
            if busy {
                ui.spinner();
                ui.label("Building. The native build can take a while.");
            }
        });
        if !busy {
            if let Some(p) = problems.first() {
                ui.colored_label(ui.visuals().warn_fg_color, p);
            }
        }
        if let Some(run) = &self.running {
            match &run.progress {
                Some(p) => {
                    match st::progress_fraction(p) {
                        Some(f) => ui.add(egui::ProgressBar::new(f).show_percentage()),
                        None => ui.add(egui::ProgressBar::new(0.0).animate(true)),
                    };
                    ui.label(st::progress_text(p));
                }
                None => {
                    ui.add(egui::ProgressBar::new(0.0).animate(true));
                }
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, format!("Build failed: {e}"));
        }
        if !self.log.lines.is_empty() {
            ui.label("Log");
            egui::ScrollArea::vertical()
                .id_salt("log")
                .max_height(110.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for l in &self.log.lines {
                        ui.monospace(l);
                    }
                });
        }
    }

    fn result_ui(&mut self, ui: &mut egui::Ui) {
        let Some(r) = self.result.clone() else {
            return;
        };
        ui.separator();
        ui.heading("Done");
        let mode = if r.mode == "native" {
            "native code"
        } else {
            "interpreter"
        };
        ui.label(format!("Mode: {mode}"));
        if let Some(n) = &r.native_note {
            ui.label(format!("Note: {n}"));
        }
        for n in &r.notes {
            ui.label(format!("Note: {n}"));
        }
        ui.label(format!("Package folder: {}", r.out_dir));
        if let Some(z) = &r.zip {
            ui.label(format!("Zip: {z}"));
        }
        ui.horizontal(|ui| {
            if ui.button("Open folder").clicked() {
                if let Err(e) = st::open_folder(std::path::Path::new(&r.out_dir)) {
                    self.note = Some(format!("Could not open the folder: {e}"));
                }
            }
            if ui.button("Play").clicked() {
                if let Err(e) = st::play_package(std::path::Path::new(&r.out_dir)) {
                    self.note = Some(format!("Could not start the game: {e}"));
                }
            }
        });
        if let Some(n) = &self.note {
            ui.colored_label(ui.visuals().error_fg_color, n);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        self.poll_dialog();
        if self.running.is_some() || self.dialog.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        egui::TopBottomPanel::bottom("legal").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(st::LEGAL_LINE).small());
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let busy = self.running.is_some();
                self.library_ui(ui);
                ui.add_enabled_ui(!busy, |ui| self.form_ui(ui, ctx));
                ui.add_space(6.0);
                ui.heading("3. Build");
                self.build_ui(ui, ctx);
                self.result_ui(ui);
            });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(path) = &self.config {
            let _ = st::save_config(path, &self.form);
        }
    }
}

fn help(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().weak());
}

/// A drop-down that edits `value` from `all`, labelled by `label`.
fn combo<T: Copy + PartialEq, L: Into<String>>(
    ui: &mut egui::Ui,
    id: &str,
    current: &str,
    value: &mut T,
    all: &[T],
    label: impl Fn(T) -> L,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(current)
        .show_ui(ui, |ui| {
            for &v in all {
                ui.selectable_value(value, v, label(v).into());
            }
        });
}

/// Opens the port builder window; returns when it is closed.
pub fn run() -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id("pc-port")
            .with_inner_size([760.0, 780.0])
            .with_min_inner_size([520.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(TITLE, options, Box::new(|_cc| Ok(Box::new(App::new()))))
        .map_err(|e| anyhow::anyhow!("the window could not be opened: {e}"))
}
