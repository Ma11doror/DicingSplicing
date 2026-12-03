pub mod editor;
pub mod export;
pub mod flash;
pub mod keys;
pub mod output;
pub mod framing;
pub mod picture;
pub mod plugins;
pub mod settings;
pub mod sources;
pub mod start;
pub mod thumbnails;
pub mod timeline;
pub mod viewer;

use crate::core::edit::{Curve, Edge};
use crate::core::files;
use crate::core::project;
use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, TextStyle, Ui};
use std::path::{Path, PathBuf};

pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mkv", "mov", "webm", "avi", "m4v"];
pub const SOUND_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus"];
/// A GIF of one frame is an image, an animated one a video: ffprobe tells which.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "apng", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif"];

/// How dots of a grip are apart, and how big they are.
const GRIP_STEP: f32 = 4.0;
const GRIP_DOT_RADIUS: f32 = 1.1;
/// How large the arrow that puts a value back is, across.
const RESET_SIZE: f32 = 16.0;

/// The button that puts a value back as it is at the start: an arrow going round to the left,
/// painted, level with `row` at the right edge `right` of the panel, so that these buttons make one
/// column whatever the rows hold. It is there, and can be clicked, only while the value is not what
/// it is at the start: it shows at a glance what was changed. `to` says what it puts back, for its
/// hint. Returns whether it was clicked.
pub fn reset_arrow(ui: &mut Ui, row: Rect, right: f32, id: impl std::hash::Hash, changed: bool, to: &str) -> bool {
    if !changed {
        return false;
    }
    let rect = Rect::from_center_size(pos2(right - RESET_SIZE / 2.0, row.center().y), vec2(RESET_SIZE, RESET_SIZE));
    let response = ui.interact(rect, ui.id().with(("back to the start", id)), Sense::click());
    let (color, width) = if response.hovered() { (flash::COLOR, 2.0) } else { (flash::COLOR.gamma_multiply(0.7), 1.5) };
    paint_reset_arrow(ui.painter(), rect.center(), RESET_SIZE / 2.0 - 3.0, Stroke::new(width, color));
    response.on_hover_text(format!("Back to {to}")).clicked()
}

/// An arrow going round to the left around `center`, its head at the top pointing left: what puts
/// a value back. Painted: the fonts have no arrows.
pub fn paint_reset_arrow(painter: &Painter, center: Pos2, radius: f32, stroke: Stroke) {
    const STEPS: usize = 24;
    // From the upper left round by the bottom and the right to the top: three hundred degrees.
    let (from, to) = (210f32.to_radians(), -90f32.to_radians());
    let at = |angle: f32| center + radius * vec2(angle.cos(), angle.sin());
    let arc: Vec<Pos2> = (0..=STEPS).map(|i| at(from + (to - from) * i as f32 / STEPS as f32)).collect();
    let tip = at(to);
    // Its barbs reach back to the right of the tip, up and down.
    let barb = |turn: f32| tip + radius * 0.8 * vec2(turn.cos(), turn.sin());
    painter.add(Shape::line(arc, stroke));
    painter.add(Shape::line(vec![barb(-0.65), tip, barb(0.65)], stroke));
}

/// The mark of anything that can be dragged, the same everywhere: dots, `across` by `down`. Six,
/// three in two rows, on a handle of its own; one row of three where there is little room, along
/// the longer side. Drawn, as the font may have no such characters.
pub fn grip_dots(painter: &Painter, center: Pos2, across: usize, down: usize, color: Color32) {
    let offset = |i: usize, count: usize| (i as f32 - (count as f32 - 1.0) / 2.0) * GRIP_STEP;
    for column in 0..across {
        for row in 0..down {
            painter.circle_filled(pos2(center.x + offset(column, across), center.y + offset(row, down)), GRIP_DOT_RADIUS, color);
        }
    }
}

/// An arrow up or down along `at.x`, the same everywhere: a line and a head, from 5 points on one
/// side of `at` to 6 on the other, the head's side. Drawn, as the font has no arrows.
pub fn paint_arrow(painter: &Painter, at: Pos2, up: bool, color: Color32) {
    let dir = if up { -1.0 } else { 1.0 };
    painter.line_segment([pos2(at.x, at.y - 5.0 * dir), pos2(at.x, at.y + 2.0 * dir)], Stroke::new(1.5, color));
    let head = vec![pos2(at.x - 3.5, at.y + dir), pos2(at.x + 3.5, at.y + dir), pos2(at.x, at.y + 6.0 * dir)];
    painter.add(Shape::convex_polygon(head, color, Stroke::NONE));
}

/// How big a curve's little graph is, in a list of curves.
const CURVE_ICON: [f32; 2] = [28.0, 16.0];

/// A fade at `edge` going by `curve`, drawn into `rect`: how much shows, from the left to the right.
pub fn paint_curve(painter: &Painter, rect: Rect, curve: Curve, edge: Edge, color: Color32) {
    let steps = 24;
    let points = (0..=steps)
        .map(|i| {
            let x = i as f64 / steps as f64;
            pos2(rect.left() + rect.width() * x as f32, rect.bottom() - rect.height() * curve.level(edge, x) as f32)
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.5, color)));
}

/// A curve in a list to choose from: its graph and its name, highlighted if it is the `selected` one.
pub fn curve_choice(ui: &mut Ui, curve: Curve, edge: Edge, selected: bool) -> Response {
    let visuals = ui.visuals().clone();
    let color = if selected { visuals.selection.stroke.color } else { visuals.text_color() };
    let text = ui.painter().layout_no_wrap(curve.name().to_owned(), TextStyle::Button.resolve(ui.style()), color);
    let (pad, gap) = (ui.spacing().button_padding, ui.spacing().item_spacing.x);
    let size = vec2(pad.x * 2.0 + CURVE_ICON[0] + gap + text.size().x, CURVE_ICON[1].max(text.size().y) + pad.y * 2.0);
    let (rect, response) = ui.allocate_exact_size(vec2(size.x.max(ui.available_width().min(240.0)), size.y), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, 3.0, visuals.selection.bg_fill);
        } else if response.hovered() {
            painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
        }
        let icon = Rect::from_min_size(pos2(rect.left() + pad.x, rect.center().y - CURVE_ICON[1] / 2.0), vec2(CURVE_ICON[0], CURVE_ICON[1]));
        painter.rect_stroke(icon, 2.0, Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color));
        paint_curve(painter, icon.shrink(2.0), curve, edge, visuals.text_color());
        painter.galley(pos2(icon.right() + gap, rect.center().y - text.size().y / 2.0), text, color);
    }
    response
}

/// Asks for a video file.
pub fn pick_video() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a video")
        .add_filter("Video", VIDEO_EXTENSIONS)
        .add_filter("All files", &["*"])
        .pick_file()
}

/// How long a path may be before its middle gives way to "…".
const PATH_CHARS: usize = 60;

/// A path as a list shows it: whole when it is short, otherwise its drive and the folders at its
/// end, with "…" for those between. What tells one from another is at the end.
pub fn short_path(folder: &str) -> String {
    if folder.chars().count() <= PATH_CHARS {
        return folder.to_owned();
    }
    let parts: Vec<&str> = folder.split(['\\', '/']).collect();
    let head = parts.first().copied().unwrap_or_default();
    let mut tail = Vec::new();
    let mut length = head.chars().count() + 3;
    for part in parts.iter().skip(1).rev() {
        let longer = length + part.chars().count() + 1;
        if longer > PATH_CHARS && !tail.is_empty() {
            break;
        }
        length = longer;
        tail.push(*part);
    }
    if tail.len() + 1 >= parts.len() {
        // Nothing to leave out: one folder takes all the room.
        return folder.to_owned();
    }
    tail.reverse();
    format!("{head}\\…\\{}", tail.join("\\"))
}

/// Asks where to save a project, with `title` on the dialog: `name` is the file's name to start
/// with, `folder` where the dialog opens. The file is a `.dspr` one, whatever was typed, and one that
/// is there already is written over only if the user says so.
pub fn ask_project_file(title: &str, name: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .set_title(title)
        .add_filter("DicingSplicing project", &[project::EXTENSION])
        .set_file_name(format!("{}.{}", files::safe_name(name), project::EXTENSION));
    if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(folder);
    }
    let chosen = dialog.save_file()?;
    if chosen.extension().is_some_and(|extension| extension.eq_ignore_ascii_case(project::EXTENSION)) {
        return Some(chosen);
    }
    // The dialog asked about the name as it was typed: this one is another.
    let file = files::beside(&chosen, project::EXTENSION);
    let replace = || {
        let question = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(title)
            .set_description(format!("{} is there already. Replace it?", file.display()))
            .set_buttons(rfd::MessageButtons::YesNo);
        question.show() == rfd::MessageDialogResult::Yes
    };
    (!file.exists() || replace()).then_some(file)
}

/// Asks for a project to open, in `folder` to start with: a `.dspr` file, or the `project.json` of
/// a project an older editor made.
pub fn ask_project_to_open(folder: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("Open a project").add_filter("DicingSplicing projects", &[project::EXTENSION, "json"]);
    if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(folder);
    }
    dialog.pick_file()
}

/// Every kind of file a source can be: videos, sound files and images.
fn media_extensions() -> Vec<&'static str> {
    VIDEO_EXTENSIONS.iter().chain(SOUND_EXTENSIONS).chain(IMAGE_EXTENSIONS).copied().collect()
}

/// Asks for a file a source can be: a video, sound only, or an image.
pub fn pick_media() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a video, a sound file or an image")
        .add_filter("Video, sound and images", &media_extensions())
        .add_filter("Video", VIDEO_EXTENSIONS)
        .add_filter("Sound", SOUND_EXTENSIONS)
        .add_filter("Images", IMAGE_EXTENSIONS)
        .add_filter("All files", &["*"])
        .pick_file()
}

/// Asks for files sources can be: any number of videos, sound files and images at once.
pub fn pick_media_files() -> Vec<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose videos, sound files or images")
        .add_filter("Video, sound and images", &media_extensions())
        .add_filter("Video", VIDEO_EXTENSIONS)
        .add_filter("Sound", SOUND_EXTENSIONS)
        .add_filter("Images", IMAGE_EXTENSIONS)
        .add_filter("All files", &["*"])
        .pick_files()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_folder_keeps_its_drive_and_its_end() {
        assert_eq!(short_path("D:\\Videos\\Lessons"), "D:\\Videos\\Lessons");
        let long = "C:\\Users\\someone\\AppData\\Local\\Temp\\1643a0d0-9086-431c-92d6-c908bb539c0f\\scratchpad\\m27\\run\\projects";
        let short = short_path(long);
        assert_eq!(short, "C:\\…\\scratchpad\\m27\\run\\projects");
        assert!(short.chars().count() <= PATH_CHARS);
        // One folder longer than the room: it shows all the same.
        let one = format!("E:\\{}", "x".repeat(80));
        assert_eq!(short_path(&one), one);
    }

    #[test]
    fn the_arrow_back_is_there_only_for_a_changed_value_and_takes_a_click() {
        let ctx = egui::Context::default();
        let (row, right) = (Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 20.0)), 300.0);
        let below = row.translate(vec2(0.0, 40.0));
        let mut clicked = [false; 2];
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    clicked[0] |= reset_arrow(ui, row, right, "changed", true, "100 %");
                    clicked[1] |= reset_arrow(ui, below, right, "as it is", false, "100 %");
                });
            });
        };
        let click = |at: Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            [vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![]]
        };
        frame(Vec::new());
        // Where the value is as it is at the start, there is nothing to click.
        for events in click(pos2(right - RESET_SIZE / 2.0, below.center().y)) {
            frame(events);
        }
        // Where it was changed, the arrow at the right edge, level with the row, takes the click.
        for events in click(pos2(right - RESET_SIZE / 2.0, row.center().y)) {
            frame(events);
        }
        assert_eq!(clicked, [true, false]);
    }
}
