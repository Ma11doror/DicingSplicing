//! The window: settings, opening projects and hosting the editor.

use crate::core::association;
use crate::core::crash;
use crate::core::edit::Clip;
use crate::core::lock;
use crate::core::places;
use crate::core::plugins::{self, Fetched, Plugin};
use crate::core::project::{self, Project};
use crate::core::settings::{self, Settings};
use crate::core::tools;
use crate::media::probe;
use crate::media::Notify;
use crate::ui::editor::Editor;
use crate::ui::keys::KeysWindow;
use crate::ui::plugins::SourceWindow;
use crate::ui::settings::SettingsWindow;
use crate::ui::start::{self, RecentProject, StartAction};
use crate::ui::{ask_project_file, ask_project_to_open, pick_video};
use anyhow::Result;
use egui::Color32;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;

const ERROR: Color32 = Color32::from_rgb(230, 80, 70);
const WARNING: Color32 = Color32::from_rgb(230, 170, 60);

/// The window's title: the editor and its version, which feedback should mention.
pub fn title() -> String {
    format!("DicingSplicing {}", crash::VERSION)
}

/// The editor's icon, for its window and the taskbar. The file manager shows the one inside the
/// program, made from the same emblem.
fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-64.png")).unwrap_or_default()
}

/// Runs the editor until its window is closed.
pub fn run() -> eframe::Result<()> {
    // Before anything can go wrong: without a console, the report is all that is left of it.
    crash::install(crash::logs_folder());
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title())
            .with_icon(window_icon())
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 560.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "DicingSplicing",
        native_options,
        Box::new(|cc| Ok(Box::new(EditorApp::new(cc)))),
    )
}

/// A project's file, an older project's `project.json`, or a folder with a project in it.
fn is_project(path: &Path) -> bool {
    path.is_dir() || project::is_project_file(path)
}

/// A project made in the background: its video has to be read first.
struct Opened {
    project: Project,
    file: PathBuf,
}

/// A project to make from a video, in the background, into `file`.
struct NewProject {
    video: PathBuf,
    file: PathBuf,
    /// What the video is called, when its file's name says little, as for a download.
    name: Option<String>,
    meta: BTreeMap<String, String>,
}

impl NewProject {
    /// The project's file is written only when its video has turned out to open.
    fn run(self) -> Result<Opened> {
        let Self { video, file, name, meta } = self;
        let video = std::path::absolute(&video).unwrap_or(video);
        let info = probe::probe(&video)?;
        let name = name.unwrap_or_else(|| video.file_stem().map_or_else(|| "video".to_owned(), |stem| stem.to_string_lossy().into_owned()));
        let first = Clip::whole(0, name.clone(), &info);
        let mut project = Project::new(name, video, first);
        project.name = Project::name_in(&file);
        if let Some(source) = project.sources.first_mut() {
            source.meta = meta;
        }
        project.save(&file)?;
        Ok(Opened { project, file })
    }
}

pub struct EditorApp {
    settings: Settings,
    settings_on_disk: Settings,
    settings_path: PathBuf,
    settings_window: SettingsWindow,
    editor: Option<Editor>,
    opening: Option<(String, Receiver<Result<Opened>>)>,
    recent: Vec<RecentProject>,
    /// What to open once the window is there: what the editor was started with.
    starting_with: Option<PathBuf>,
    /// Videos dropped along with the one a project is being opened for: they join it once it is open.
    pending_sources: Vec<PathBuf>,
    plugins: Vec<Plugin>,
    /// The plugins, while they are still being looked for.
    finding_plugins: Option<Receiver<(Vec<Plugin>, Vec<String>)>>,
    source_window: SourceWindow,
    /// What the plugin's window brings in goes into the open project, not a new one.
    fetch_into_editor: bool,
    errors: Vec<String>,
    /// Something worth knowing that is not an error, as where a video stays.
    notice: Option<String>,
    /// An error report written since the user last looked: something broke last time.
    crash_report: Option<PathBuf>,
    keys_window: KeysWindow,
}

impl EditorApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        settings::carry_over_old_settings();
        let settings_path = settings::default_path();
        let (settings, problem) = Settings::load(&settings_path);
        settings.apply_programs();
        let mut errors: Vec<String> = problem.into_iter().collect();
        errors.extend([tools::FFMPEG, tools::FFPROBE].into_iter().filter_map(|tool| tools::check(tool).err()).map(|e| format!("{e:#}")));

        // A double click on a project's file opens it in the editor: Windows is told so, unless it
        // knows already, or the files open in another copy of the editor or another program.
        thread::spawn(association::on_start);

        // In the background: a plugin is a program that has to be run to find out what it is.
        let (found, finding_plugins) = mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        thread::spawn(move || {
            let _ = found.send(plugins::discover(&plugins::default_folders()));
            ctx.request_repaint();
        });

        let mut app = Self {
            settings_on_disk: settings.clone(),
            settings,
            settings_path,
            settings_window: SettingsWindow::default(),
            editor: None,
            opening: None,
            recent: Vec::new(),
            // `dicing_splicing <file>`: also what "Open with" and dropping a file on the exe do.
            starting_with: std::env::args_os().nth(1).map(PathBuf::from),
            pending_sources: Vec::new(),
            plugins: Vec::new(),
            finding_plugins: Some(finding_plugins),
            source_window: SourceWindow::default(),
            fetch_into_editor: false,
            errors,
            notice: None,
            crash_report: None,
            keys_window: KeysWindow::default(),
        };
        app.crash_report = crash::newest_report(&crash::logs_folder()).filter(|report| {
            let name = report.file_name().map(|name| name.to_string_lossy().into_owned());
            name != app.settings.crash_seen
        });
        app.refresh_recent();
        app
    }

    fn refresh_recent(&mut self) {
        self.recent = self.settings.recent.iter().map(|file| RecentProject::read(file)).collect();
    }

    fn start_opening(&mut self, label: String, job: NewProject, ctx: &egui::Context) {
        let (sender, receiver) = mpsc::channel();
        let notify: Notify = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        thread::spawn(move || {
            let _ = sender.send(job.run());
            notify();
        });
        self.opening = Some((label, receiver));
    }

    /// Where the frames are prepared: the folder of the settings, or the usual one while that is
    /// not there, as on a drive that is not connected. The settings stay as they are.
    fn frames_root(&mut self) -> PathBuf {
        let wanted = self.settings.frames_folder();
        let usual = settings::usual_frames_folder();
        if wanted == usual || fs::create_dir_all(&wanted).is_ok() {
            return wanted;
        }
        self.errors.push(format!(
            "The folder for prepared frames, {}, is not there. Is it on a drive that's not connected? For now they are prepared in {}.",
            wanted.display(),
            usual.display()
        ));
        usual
    }

    fn show_project(&mut self, project: Project, file: PathBuf, ctx: &egui::Context) {
        let cache_root = self.frames_root();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{} — {}", project.name, title())));
        self.settings.remember_project(&file);
        self.editor = Some(Editor::new(project, file, cache_root, ctx));
        let pending = std::mem::take(&mut self.pending_sources);
        if let Some(editor) = self.editor.as_mut().filter(|_| !pending.is_empty()) {
            editor.add_sources(pending);
        }
    }

    fn close_project(&mut self, ctx: &egui::Context) {
        if let Some(mut editor) = self.editor.take() {
            editor.flush();
            self.errors.extend(editor.save_error.take());
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title()));
        self.refresh_recent();
    }

    /// What was dropped on the window. Videos dropped on an open project join its sources. Otherwise
    /// what was dropped opens: a project, or a new one made from the first video, and the other
    /// videos join it once it is open.
    fn open_dropped(&mut self, dropped: Vec<PathBuf>, ctx: &egui::Context) {
        let (projects, files): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|path| is_project(path));
        if let Some(editor) = self.editor.as_mut().filter(|_| !files.is_empty()) {
            editor.add_sources(files);
            return;
        }
        let mut files = files.into_iter();
        let Some(first) = projects.into_iter().next().or_else(|| files.next()) else { return };
        self.pending_sources = files.collect();
        self.open_path(first, ctx);
    }

    /// Opens whatever was dropped or asked for: a project, a folder with one in it, or a video, for
    /// a new project.
    fn open_path(&mut self, path: PathBuf, ctx: &egui::Context) {
        if !is_project(&path) {
            self.new_project(path, None, BTreeMap::new(), false, ctx);
            return;
        }
        match project::file_for(&path) {
            Ok(file) => self.open_project(file, ctx),
            Err(error) => {
                self.errors.push(format!("{error:#}."));
                self.pending_sources.clear();
            }
        }
    }

    /// Opens what a plugin brought in, like any other video.
    fn open_fetched(&mut self, fetched: Fetched, ctx: &egui::Context) {
        let Fetched { path, name, meta } = fetched;
        self.new_project(path, name, meta, true, ctx);
    }

    /// Where the dialog for a new project opens: the folder of the last project. The first time,
    /// the video's, or Documents for a video a plugin brought in.
    fn folder_for_new(&self, video: &Path, downloaded: bool) -> PathBuf {
        let last = self.settings.recent.iter().find(|file| !project::is_old_file(file)).and_then(|file| file.parent()).filter(|folder| folder.is_dir());
        match last {
            Some(folder) => folder.to_owned(),
            None if downloaded => places::documents(),
            None => video.parent().map_or_else(places::documents, Path::to_owned),
        }
    }

    /// Makes a project of a video: first asks where to save it, and makes nothing if the user does
    /// not say.
    fn new_project(&mut self, video: PathBuf, name: Option<String>, meta: BTreeMap<String, String>, downloaded: bool, ctx: &egui::Context) {
        let label = name.clone().unwrap_or_else(|| video.file_stem().map_or_else(|| project::file_label(&video), |stem| stem.to_string_lossy().into_owned()));
        let folder = self.folder_for_new(&video, downloaded);
        let Some(file) = ask_project_file("Save the new project", &label, Some(&folder)) else {
            if downloaded {
                let folder = video.parent().unwrap_or(&video);
                self.notice = Some(format!("No project was made. The video stays in {}.", folder.display()));
            }
            self.pending_sources.clear();
            return;
        };
        self.close_project(ctx);
        if lock::held(&file) {
            self.errors.push(format!("{} is open in another window of the editor. The new project needs another name.", file.display()));
            self.pending_sources.clear();
            return;
        }
        self.start_opening(label, NewProject { video, file, name, meta }, ctx);
    }

    fn poll_plugins(&mut self) {
        let Some(receiver) = &self.finding_plugins else { return };
        if let Ok((plugins, problems)) = receiver.try_recv() {
            self.plugins = plugins;
            self.errors.extend(problems);
            self.finding_plugins = None;
        }
    }

    fn open_project(&mut self, file: PathBuf, ctx: &egui::Context) {
        self.close_project(ctx);
        let file = std::path::absolute(&file).unwrap_or(file);
        if lock::held(&file) {
            self.errors.push(format!("{} is open in another window of the editor.", file.display()));
            self.pending_sources.clear();
            return;
        }
        match Project::load(&file) {
            // Its videos are looked at in the editor: one that is not there is marked, not in the way.
            Ok(project) => self.show_project(project, file, ctx),
            Err(error) => {
                self.errors.push(format!("{error:#}"));
                self.pending_sources.clear();
            }
        }
    }

    fn poll_opening(&mut self, ctx: &egui::Context) {
        let result = match &self.opening {
            Some((_, receiver)) => receiver.try_recv(),
            None => return,
        };
        if let Err(TryRecvError::Empty) = result {
            return;
        }
        let Some((label, _)) = self.opening.take() else { return };
        match result {
            Ok(Ok(Opened { project, file })) => self.show_project(project, file, ctx),
            Ok(Err(error)) => {
                self.errors.push(format!("Can't open {label}: {error:#}"));
                self.pending_sources.clear();
                self.refresh_recent();
            }
            Err(_) => {}
        }
    }

    fn handle_start_action(&mut self, action: StartAction, ctx: &egui::Context) {
        match action {
            StartAction::NewProject => {
                if let Some(video) = pick_video() {
                    self.new_project(video, None, BTreeMap::new(), false, ctx);
                }
            }
            StartAction::OpenPlugin(i) => {
                if let Some(plugin) = self.plugins.get(i) {
                    self.source_window.open(plugin.clone());
                    self.fetch_into_editor = false;
                }
            }
            StartAction::OpenProject => {
                let folder = self.settings.recent.first().and_then(|file| file.parent()).map(Path::to_owned);
                if let Some(file) = ask_project_to_open(folder.as_deref()) {
                    self.open_project(file, ctx);
                }
            }
            StartAction::OpenRecent(file) => self.open_project(file, ctx),
            StartAction::ShowRecent(file) => {
                if let Err(error) = tools::reveal_file(&file) {
                    self.errors.push(format!("{error:#}"));
                }
            }
            StartAction::ForgetRecent(file) => {
                self.settings.forget_project(&file);
                self.refresh_recent();
            }
        }
    }

    fn top_panel(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let mut open_settings = false;
        let mut open_keys = false;
        let mut moved = None;
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some(editor) = &mut self.editor {
                    close = ui.button("◀ Projects").on_hover_text("Close this project. It is saved").clicked();
                    if let Some(plugin) = editor.top_bar(ui, &self.plugins).and_then(|i| self.plugins.get(i)) {
                        self.source_window.open(plugin.clone());
                        self.fetch_into_editor = true;
                    }
                    if std::mem::take(&mut editor.moved) {
                        moved = Some((editor.file().to_owned(), editor.name.clone()));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    open_settings = ui.button("Settings").clicked();
                    open_keys = ui.button("Keys").on_hover_text("What the keys and the mouse do (F1)").clicked();
                });
            });
            if let Some(report) = self.crash_report.clone() {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("✖").on_hover_text("Don't remind about this one").clicked() {
                        self.settings.crash_seen = report.file_name().map(|name| name.to_string_lossy().into_owned());
                        self.crash_report = None;
                    }
                    ui.colored_label(WARNING, "Last time something went wrong in the editor. Its report helps to fix it:");
                    if ui.small_button("Show the report").on_hover_text(report.display().to_string()).clicked() {
                        crash::show_in_folder(&report);
                    }
                });
            }
            let mut dismissed = None;
            for (i, error) in self.errors.iter().enumerate() {
                // Errors name long paths: they wrap, and the button stays in sight.
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("✖").clicked() {
                        dismissed = Some(i);
                    }
                    ui.colored_label(ERROR, error);
                });
            }
            if let Some(i) = dismissed {
                self.errors.remove(i);
            }
            if let Some(notice) = self.notice.clone() {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("✖").clicked() {
                        self.notice = None;
                    }
                    ui.label(notice);
                });
            }
            ui.add_space(4.0);
        });
        if let Some((file, name)) = moved {
            // Save as: the project goes on in another file.
            self.settings.remember_project(&file);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} — {}", title())));
        }
        if close {
            self.close_project(ctx);
        }
        if open_settings {
            self.settings_window.open();
        }
        if open_keys || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
            self.keys_window.toggle();
        }
        self.keys_window.show(ctx);
    }

    fn save_settings(&mut self) {
        if self.settings != self.settings_on_disk {
            match self.settings.save(&self.settings_path) {
                Ok(()) => self.settings_on_disk = self.settings.clone(),
                Err(error) => {
                    // Once: the next change tries again.
                    self.settings_on_disk = self.settings.clone();
                    self.errors.push(format!("The settings can't be saved: {error:#}"));
                }
            }
        }
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(path) = self.starting_with.take() {
            self.open_path(path, ctx);
        }
        self.poll_opening(ctx);
        self.poll_plugins();
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());

        self.top_panel(ctx);
        // The frames of the open project's videos stay when the others are cleared.
        let in_use = match &self.editor {
            Some(editor) if self.settings_window.is_open() => editor.source_paths(),
            _ => Vec::new(),
        };
        self.settings_window.show(ctx, &mut self.settings, &self.plugins, &in_use);
        if let Some(fetched) = self.source_window.show(ctx, &self.settings) {
            match &mut self.editor {
                Some(editor) if self.fetch_into_editor => {
                    editor.add_source(fetched.path, fetched.name, fetched.meta);
                }
                _ => self.open_fetched(fetched, ctx),
            }
        }

        if !dropped.is_empty() {
            self.open_dropped(dropped, ctx);
        }
        if let Some(editor) = &mut self.editor {
            editor.ui(ctx, &self.plugins, &self.settings);
        } else if let Some((label, _)) = &self.opening {
            start::opening_screen(ctx, label);
        } else {
            let action = start::start_screen(ctx, &self.recent, &self.plugins);
            if let Some(action) = action {
                self.handle_start_action(action, ctx);
            }
        }
        self.save_settings();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(editor) = &mut self.editor {
            editor.flush();
        }
        self.save_settings();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_has_the_editors_icon() {
        let icon = super::window_icon();
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        // The tile is opaque in its middle, and the corners are clear.
        assert_eq!(icon.rgba[(32 * 64 + 32) * 4 + 3], 255);
        assert_eq!(icon.rgba[3], 0);
    }
}
