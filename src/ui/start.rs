//! The screens before a project is open.

use crate::core::plugins::{Plugin, PluginKind};
use crate::core::project::Project;
use crate::ui::short_path;
use egui::{Button, RichText, Sense};
use std::path::{Path, PathBuf};

const COLUMN_WIDTH: f32 = 620.0;

/// A line of the recent projects.
pub struct RecentProject {
    pub file: PathBuf,
    pub name: String,
    /// The folder the file is in, as the list shows it.
    pub folder: String,
    /// The file is there. Trying to open a damaged one says what is wrong with it.
    pub found: bool,
}

impl RecentProject {
    pub fn read(file: &Path) -> Self {
        let folder = file.parent().map_or_else(String::new, |folder| short_path(&folder.display().to_string()));
        Self { file: file.to_owned(), name: Project::name_in(file), folder, found: file.is_file() }
    }
}

pub enum StartAction {
    NewProject,
    OpenProject,
    OpenPlugin(usize),
    OpenRecent(PathBuf),
    ShowRecent(PathBuf),
    ForgetRecent(PathBuf),
}

/// A centered column in the central panel.
fn column(ctx: &egui::Context, contents: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().show(ctx, |ui| {
        let width = ui.available_width().min(COLUMN_WIDTH);
        ui.horizontal_top(|ui| {
            ui.add_space((ui.available_width() - width) / 2.0);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(32.0);
                contents(ui);
            });
        });
    });
}

pub fn start_screen(ctx: &egui::Context, recent: &[RecentProject], plugins: &[Plugin]) -> Option<StartAction> {
    let mut action = None;
    column(ctx, |ui| {
        ui.label(RichText::new("DicingSplicing").size(26.0).strong());
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("New project from a video…").strong()).on_hover_text("Choose a video, then where to save the project").clicked() {
                action = Some(StartAction::NewProject);
            }
            if ui.button("Open a project…").clicked() {
                action = Some(StartAction::OpenProject);
            }
            for (i, plugin) in plugins.iter().enumerate().filter(|(_, plugin)| plugin.kind == PluginKind::Source) {
                if ui.button(format!("{}…", plugin.name)).clicked() {
                    action = Some(StartAction::OpenPlugin(i));
                }
            }
        });
        ui.label(RichText::new("Or drop a video, or a project's file, into this window.").weak());
        ui.add_space(16.0);

        if recent.is_empty() {
            return;
        }
        ui.heading("Recent projects");
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| {
            for project in recent {
                ui.horizontal(|ui| {
                    let forget = ui.small_button("✖").on_hover_text("Remove from this list. The project stays on the disk");
                    if forget.clicked() {
                        action = Some(StartAction::ForgetRecent(project.file.clone()));
                    }
                    let line = if project.found {
                        let open = ui.add(Button::new(project.name.as_str()).frame(false));
                        if open.clicked() {
                            action = Some(StartAction::OpenRecent(project.file.clone()));
                        }
                        open
                    } else {
                        ui.add(egui::Label::new(RichText::new(format!("{} (not found)", project.name)).weak()).sense(Sense::click()))
                    };
                    let line = line.on_hover_text(project.file.display().to_string());
                    line.context_menu(|ui| {
                        if project.found && ui.button("Show in folder").clicked() {
                            action = Some(StartAction::ShowRecent(project.file.clone()));
                            ui.close_menu();
                        }
                        if ui.button("Remove from this list").clicked() {
                            action = Some(StartAction::ForgetRecent(project.file.clone()));
                            ui.close_menu();
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(&project.folder).weak().small()).truncate());
                });
            }
        });
    });
    action
}

pub fn opening_screen(ctx: &egui::Context, label: &str) {
    column(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("Opening {label}…"));
        });
    });
}
