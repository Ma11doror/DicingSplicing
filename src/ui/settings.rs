//! The settings window.

use crate::core::association::{self, State};
use crate::core::crash;
use crate::core::plugins::{OptionKind, Plugin};
use crate::core::settings::Settings;
use crate::core::tools;
use crate::media::cache::{self, Cleared};
use crate::ui::short_path;
use egui::{Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

const OK: Color32 = Color32::from_rgb(120, 190, 120);
const PROBLEM: Color32 = Color32::from_rgb(230, 80, 70);
/// How many words of a program's version line are worth showing.
const VERSION_WORDS: usize = 3;
const FIELD_WIDTH: f32 = 260.0;
const PATH_WIDTH: f32 = 330.0;

/// How much the prepared frames take, or what clearing them did: found in the background.
enum Frames {
    Measuring(Receiver<u64>),
    Measured(u64),
    Clearing(Receiver<Cleared>),
}

#[derive(Default)]
pub struct SettingsWindow {
    open: bool,
    /// What each program answers, from the last time they were asked.
    answers: Option<[Result<String, String>; 2]>,
    frames: Option<Frames>,
    /// What the last Clear did.
    cleared: Option<String>,
    problem: Option<String>,
    /// How project files open on a double click, as Windows said when the window opened.
    association: Option<State>,
    association_problem: Option<String>,
}

fn megabytes(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1024.0 / 1024.0;
    if megabytes >= 1024.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else {
        format!("{megabytes:.0} MB")
    }
}

/// A folder of the settings: where it is, a button to choose another, one to open it. Returns the
/// one chosen.
fn folder_line(ui: &mut egui::Ui, folder: &Path, title: &str, problem: &mut Option<String>) -> Option<PathBuf> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        let text = folder.display().to_string();
        ui.allocate_ui_with_layout(egui::vec2(PATH_WIDTH, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(PATH_WIDTH);
            ui.add(egui::Label::new(short_path(&text)).truncate()).on_hover_text(text.as_str());
        });
        if ui.button("Change…").clicked() {
            chosen = rfd::FileDialog::new().set_title(title).set_directory(folder).pick_folder();
        }
        if ui.button("Open").clicked() {
            *problem = std::fs::create_dir_all(folder).map_err(anyhow::Error::from).and_then(|()| tools::open_file(folder)).err().map(|error| format!("Can't open {}: {error:#}", folder.display()));
        }
    });
    chosen
}

fn ask(program: &str) -> Result<String, String> {
    match tools::check(program) {
        Ok(version) => Ok(version.split_whitespace().take(VERSION_WORDS).collect::<Vec<_>>().join(" ")),
        Err(error) => Err(format!("{error:#}")),
    }
}

impl SettingsWindow {
    pub fn open(&mut self) {
        self.open = true;
        self.answers = None;
        self.frames = None;
        self.cleared = None;
        self.problem = None;
        self.association = None;
        self.association_problem = None;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Finds out in the background how much the prepared frames take, or what Clear did.
    fn poll_frames(&mut self, ctx: &egui::Context, root: &Path) {
        match &self.frames {
            None => {
                let (sender, receiver) = mpsc::channel();
                let (root, ctx) = (root.to_owned(), ctx.clone());
                thread::spawn(move || {
                    let _ = sender.send(cache::frames_size(&root));
                    ctx.request_repaint();
                });
                self.frames = Some(Frames::Measuring(receiver));
            }
            Some(Frames::Measuring(receiver)) => {
                if let Ok(bytes) = receiver.try_recv() {
                    self.frames = Some(Frames::Measured(bytes));
                }
            }
            Some(Frames::Clearing(receiver)) => {
                if let Ok(cleared) = receiver.try_recv() {
                    let kept = match cleared.kept {
                        0 => String::new(),
                        1 => " The frames of one video are in use and stay.".to_owned(),
                        n => format!(" The frames of {n} videos are in use and stay."),
                    };
                    self.cleared = Some(format!("Freed {}.{kept}", megabytes(cleared.freed)));
                    self.frames = None;
                }
            }
            Some(Frames::Measured(_)) => {}
        }
    }

    /// Deletes the prepared frames in the background, all but those of the videos in `in_use`.
    fn clear_frames(&mut self, ctx: &egui::Context, root: &Path, in_use: &[PathBuf]) {
        let (sender, receiver) = mpsc::channel();
        let (root, in_use, ctx) = (root.to_owned(), in_use.to_vec(), ctx.clone());
        thread::spawn(move || {
            let keep: Vec<String> = in_use.iter().filter_map(|source| cache::folder_of(source)).collect();
            let _ = sender.send(cache::clear_frames(&root, &keep));
            ctx.request_repaint();
        });
        self.frames = Some(Frames::Clearing(receiver));
        self.cleared = None;
    }

    /// The folders of the settings. `in_use` are the videos of the open project: their frames stay
    /// when the others are cleared.
    fn folders(&mut self, ui: &mut egui::Ui, settings: &mut Settings, in_use: &[PathBuf]) {
        ui.heading("Downloaded videos");
        if let Some(folder) = folder_line(ui, &settings.downloads_folder(), "Folder for downloaded videos", &mut self.problem) {
            settings.downloads = Some(folder);
        }
        ui.label(RichText::new("The videos that plugins bring in, a folder for each plugin. Projects use them from there.").weak().small());
        ui.separator();

        ui.heading("Prepared frames");
        let root = settings.frames_folder();
        if let Some(folder) = folder_line(ui, &root, "Folder for prepared frames", &mut self.problem) {
            settings.frames = Some(folder);
            self.frames = None;
            self.cleared = None;
        }
        self.poll_frames(ui.ctx(), &root);
        ui.horizontal(|ui| {
            match &self.frames {
                Some(Frames::Measured(bytes)) => {
                    ui.label(format!("They take {}.", megabytes(*bytes)));
                    if ui.add_enabled(*bytes > 0, egui::Button::new("Clear")).on_hover_text("Delete them: they are made again when a video needs them").clicked() {
                        self.clear_frames(ui.ctx(), &root, in_use);
                    }
                }
                Some(Frames::Clearing(_)) => {
                    ui.spinner();
                    ui.label("Clearing…");
                }
                _ => {
                    ui.spinner();
                    ui.label("Counting…");
                }
            }
        });
        if let Some(cleared) = &self.cleared {
            ui.label(cleared);
        }
        ui.label(RichText::new("What the editor makes of the videos to play them smoothly. A project that is open goes on with the folder it opened with.").weak().small());
        if let Some(problem) = &self.problem {
            ui.colored_label(PROBLEM, problem);
        }
        ui.separator();
    }

    /// Whether project files open in this editor on a double click, and the button that makes them
    /// when they don't.
    fn project_files(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project files");
        let state = self.association.get_or_insert_with(association::current).clone();
        let (text, can_fix) = association::describe(&state);
        let mut fix = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(text);
            if can_fix {
                fix = ui.button("Associate").on_hover_text("Make .dspr files open in this copy of DicingSplicing on a double click").clicked();
            }
        });
        if fix {
            let associated = std::env::current_exe().and_then(|exe| association::associate(&exe));
            self.association_problem = associated.err().map(|error| format!("Can't associate them: {error}"));
            self.association = None;
        }
        if let Some(problem) = &self.association_problem {
            ui.colored_label(PROBLEM, problem);
        }
        ui.label(RichText::new("What a double click on a project's file opens. The editor tells Windows by itself, unless another program or copy of it opens them.").weak().small());
        ui.separator();
    }

    /// `in_use` are the videos of the open project.
    pub fn show(&mut self, ctx: &egui::Context, settings: &mut Settings, plugins: &[Plugin], in_use: &[PathBuf]) {
        if !self.open {
            return;
        }
        let answers = self.answers.get_or_insert_with(|| [ask(tools::FFMPEG), ask(tools::FFPROBE)]).clone();
        let mut ask_again = false;
        let mut open = self.open;
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            self.folders(ui, settings, in_use);
            self.project_files(ui);

            ui.heading("Programs");
            ui.label(RichText::new("Leave a line empty if the program is on the PATH.").weak().small());
            egui::Grid::new("programs").num_columns(3).spacing([10.0, 6.0]).show(ui, |ui| {
                let lines = [(tools::FFMPEG, &mut settings.ffmpeg), (tools::FFPROBE, &mut settings.ffprobe)];
                for ((name, path), answer) in lines.into_iter().zip(answers.iter()) {
                    ui.label(name);
                    let edit = ui.add_sized([FIELD_WIDTH, 20.0], egui::TextEdit::singleline(path).hint_text("Next to the editor, or from the PATH"));
                    ask_again |= edit.lost_focus();
                    match answer {
                        Ok(version) => ui.colored_label(OK, version),
                        Err(_) => ui.colored_label(PROBLEM, "Not found"),
                    }
                    .on_hover_text(answer.as_ref().map_or_else(String::clone, String::clone));
                    ui.end_row();
                }
            });

            ui.separator();
            ui.heading("Error reports");
            let logs = crash::logs_folder();
            ui.horizontal(|ui| {
                ui.label(logs.display().to_string());
                if ui.button("Open").clicked() {
                    let _ = std::fs::create_dir_all(&logs);
                    crash::show_in_folder(&logs);
                }
            });
            ui.label(RichText::new("When the editor runs into an error, it writes a report here. Send it along with what you did.").weak().small());

            for plugin in plugins.iter().filter(|plugin| !plugin.options.is_empty()) {
                ui.separator();
                ui.heading(&plugin.name);
                let values = settings.plugin_options.entry(plugin.id.clone()).or_default();
                egui::Grid::new(("plugin_options", &plugin.id)).num_columns(3).spacing([10.0, 6.0]).show(ui, |ui| {
                    for option in &plugin.options {
                        ui.label(&option.label);
                        let value = values.entry(option.key.clone()).or_default();
                        ui.add_sized([FIELD_WIDTH, 20.0], egui::TextEdit::singleline(value).hint_text(&option.hint)).on_hover_text(&option.hint);
                        if option.kind == OptionKind::File && ui.button("…").clicked() {
                            if let Some(path) = rfd::FileDialog::new().set_title(&option.label).pick_file() {
                                *value = path.display().to_string();
                            }
                        }
                        ui.end_row();
                    }
                });
            }
        });
        self.open = open;
        if ask_again {
            settings.apply_programs();
            self.answers = None;
        }
    }
}
