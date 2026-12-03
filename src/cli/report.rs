//! What ds-tool tells about a project: the clips of Video 1 in order, the other tracks, and what
//! looks wrong. As text for people, and as JSON for programs.

use crate::cli::pieces::{clips, find_video_track, ROUNDING, TRACK};
use crate::core::edit::{speed_text, Blend, Sequence, Span};
use crate::core::project::{file_label, Project};
use crate::media::probe::MediaInfo;
use crate::media::timecode::format;
use crate::ui::timeline::track_name;
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

/// The longest name the text shows whole.
const NAME_WIDTH: usize = 40;

/// A clip of Video 1, numbered as the commands number it.
pub struct Line {
    pub number: usize,
    pub name: String,
    pub start: f64,
    pub length: f64,
    pub file: String,
    /// The part of the file it plays; of a still, the moment of the frame it holds.
    pub from: f64,
    pub to: f64,
    /// It shows one picture all along: an image, or a frame held.
    pub still: bool,
    pub image: bool,
    /// How fast it plays that part: 2 is twice as fast, so half as long. Set in the editor.
    pub speed: f64,
    /// The parts of the file it plays in slow motion, each where it starts and ends in the file and
    /// how fast, in the order they come. Set in the editor.
    pub slow_motion: Vec<(f64, f64, f64)>,
    /// The frames it holds on the way, each the moment of the file and for how long, in the order
    /// they come. Set in the editor.
    pub holds: Vec<(f64, f64)>,
    /// All of its picture is in the frame, with black bars around it, as Fit makes it.
    pub bars: bool,
    /// The point of the frame its picture keeps to, when the editor made it smaller than the frame
    /// and put it there.
    pub anchor: Option<&'static str>,
    /// How much of its picture shows over what is under it, from 0 to 1. Set in the editor.
    pub opacity: f64,
    /// How its picture mixes with what is under it: Normal lays it over. Set in the editor.
    pub blend: Blend,
    /// How much is cut off the left, top, right and bottom of its picture, as fractions of its width
    /// and height, the sides as they are seen. Set in the editor.
    pub crop: [f64; 4],
}

/// What `show` tells, and every command after a change.
pub struct Summary {
    pub name: String,
    pub frame: String,
    pub ratio: String,
    pub lines: Vec<Line>,
    /// The tracks other than Video 1, top first, with how many clips each has.
    pub others: Vec<(String, usize)>,
    pub export: Span,
    pub warnings: Vec<String>,
}

pub fn summary(project: &Project) -> Summary {
    let sequence = &project.sequence;
    let track = find_video_track(sequence);
    let file_of = |source| project.sources.iter().find(|it| it.id == source).map_or_else(|| "(not among the sources)".to_owned(), |it| it.path.display().to_string());
    let lines = track
        .map(|track| {
            let clips = sequence.tracks[track].clips.iter().enumerate();
            clips
                .map(|(i, clip)| Line {
                    number: i + 1,
                    name: clip.name.clone(),
                    start: clip.start,
                    length: clip.span().len(),
                    file: file_of(clip.source),
                    from: clip.still.unwrap_or(clip.source_in),
                    to: clip.still.unwrap_or(clip.source_out),
                    still: clip.still.is_some(),
                    image: clip.is_image(),
                    speed: clip.speed(),
                    slow_motion: clip.slowed().iter().map(|part| (part.from, part.to, part.rate)).collect(),
                    holds: clip.holds().iter().map(|hold| (hold.at, hold.span.len())).collect(),
                    bars: clip.transform.bars && clip.transform.zoom < 1.0 - ROUNDING,
                    anchor: (!clip.transform.anchor.is_frame()).then(|| clip.transform.anchor.name()),
                    opacity: clip.own_opacity(),
                    blend: clip.blend,
                    crop: clip.transform.crop.seen(clip.transform.mirror),
                })
                .collect()
        })
        .unwrap_or_default();
    let others = (0..sequence.tracks.len()).rev().filter(|&other| Some(other) != track).map(|other| (track_name(sequence, other), sequence.tracks[other].clips.len())).collect();
    Summary {
        name: project.name.clone(),
        frame: format!("{:?}", sequence.output.preset),
        ratio: sequence.output.ratio().label(),
        lines,
        others,
        export: sequence.export,
        warnings: warnings(sequence, track),
    }
}

/// A part of a side as people write it: 25%, 12.5%.
fn percent(part: f64) -> String {
    let value = format!("{:.1}", part * 100.0);
    format!("{}%", value.strip_suffix(".0").unwrap_or(&value))
}

/// What may not be meant: black between the clips of Video 1, an export range that leaves clips out
/// or has nothing in a part of it.
fn warnings(sequence: &Sequence, track: Option<usize>) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(track) = track {
        for (i, pair) in sequence.tracks[track].clips.windows(2).enumerate() {
            let gap = pair[1].start - pair[0].end();
            if gap > ROUNDING {
                warnings.push(format!("{} of nothing between clips {} and {}: black in the video", format(gap), i + 1, i + 2));
            }
        }
    }
    if let Some(content) = sequence.content().filter(|_| !sequence.export_fits()) {
        let export = sequence.export;
        warnings.push(format!(
            "the export range is {} to {}, and the clips go from {} to {}: the video gets what is in the range",
            format(export.start),
            format(export.end),
            format(content.start),
            format(content.end)
        ));
    }
    warnings
}

impl Summary {
    /// Where the last clip of Video 1 ends.
    pub fn length(&self) -> f64 {
        self.lines.last().map_or(0.0, |line| line.start + line.length)
    }

    pub fn text(&self) -> String {
        let mut text = format!("{}: frame {} ({}), {TRACK} has {}, {} long.", self.name, self.frame, self.ratio, clips(self.lines.len()), format(self.length()));
        if !self.lines.is_empty() {
            let width = self.lines.iter().map(|line| line.name.chars().count()).max().unwrap_or(0).clamp(4, NAME_WIDTH);
            text.push_str(&format!("\n  {:>3}  {:<8}  {:<8}  {:<width$}  plays", "#", "start", "length", "name"));
            for line in &self.lines {
                let name = shortened(&line.name, width);
                let file = file_label(Path::new(&line.file));
                let mut at = if line.speed == 1.0 { String::new() } else { format!(", at {}", speed_text(line.speed)) };
                for (from, to, speed) in &line.slow_motion {
                    at += &format!(", {} to {} at tempo {}", format(*from), format(*to), speed_text(*speed));
                }
                for (moment, seconds) in &line.holds {
                    at += &format!(", holding its frame at {} for {}", format(*moment), format(*seconds));
                }
                let mut bars = if line.bars { ", with black bars".to_owned() } else { String::new() };
                if let Some(anchor) = line.anchor {
                    bars += &format!(", anchored to the {}", anchor.to_lowercase());
                }
                if line.opacity < 1.0 {
                    bars += &format!(", at {:.0}% opacity", line.opacity * 100.0);
                }
                if !line.blend.is_normal() {
                    bars += &format!(", blend mode {}", line.blend.name());
                }
                let cut: Vec<String> = ["left", "top", "right", "bottom"]
                    .iter()
                    .zip(line.crop)
                    .filter(|(_, part)| *part > 0.0)
                    .map(|(side, part)| format!("{} {side}", percent(part)))
                    .collect();
                if !cut.is_empty() {
                    bars += &format!(", cropped {}", cut.join(", "));
                }
                let plays = match (line.still, line.image) {
                    (true, true) => format!("{file}, an image"),
                    (true, false) => format!("{file}, its frame at {} held", format(line.from)),
                    (false, _) => format!("{file} {} to {}", format(line.from), format(line.to)),
                };
                text.push_str(&format!("\n  {:>3}  {}  {}  {name:<width$}  {plays}{at}{bars}", line.number, format(line.start), format(line.length)));
            }
        }
        if !self.others.is_empty() {
            let others: Vec<String> = self.others.iter().map(|(name, count)| format!("{name} ({})", clips(*count))).collect();
            text.push_str(&format!("\nOther tracks: {}. ds-tool changes {TRACK} only.", others.join(", ")));
        }
        text.push_str(&format!("\nExport range: {} to {}.", format(self.export.start), format(self.export.end)));
        for warning in &self.warnings {
            text.push_str(&format!("\nWarning: {warning}."));
        }
        text
    }

    /// The same, for programs: times in seconds, files with their whole paths.
    pub fn json(&self) -> Value {
        let clips: Vec<Value> = self
            .lines
            .iter()
            .map(|line| {
                let slow_motion: Vec<Value> = line.slow_motion.iter().map(|(from, to, speed)| json!({"from": from, "to": to, "speed": speed})).collect();
                let holds: Vec<Value> = line.holds.iter().map(|(at, seconds)| json!({"at": at, "seconds": seconds})).collect();
                json!({
                    "number": line.number, "name": line.name, "start": line.start, "length": line.length, "file": line.file, "from": line.from, "to": line.to,
                    "speed": line.speed, "slow_motion": slow_motion, "holds": holds, "still": line.still, "image": line.image, "bars": line.bars,
                    "anchor": line.anchor.map(str::to_lowercase), "opacity": line.opacity, "blend_mode": line.blend.name().to_lowercase(),
                    "crop": {"left": line.crop[0], "top": line.crop[1], "right": line.crop[2], "bottom": line.crop[3]},
                })
            })
            .collect();
        let others: Vec<Value> = self.others.iter().map(|(name, count)| json!({"name": name, "clips": count})).collect();
        json!({
            "name": self.name,
            "frame": self.frame,
            "ratio": self.ratio,
            "track": TRACK,
            "clips": clips,
            "length": self.length(),
            "export": {"start": self.export.start, "end": self.export.end},
            "other_tracks": others,
            "warnings": self.warnings,
        })
    }
}

/// A name cut to `width` characters, with an ellipsis when it is longer.
fn shortened(name: &str, width: usize) -> String {
    if name.chars().count() <= width {
        return name.to_owned();
    }
    let mut short: String = name.chars().take(width - 1).collect();
    short.push('…');
    short
}

/// What is wrong with the project as the files on the disk are now: recordings that are not there or
/// can't be read, clips that play past the end of theirs, clips that overlap. `probe` reads a file.
pub fn problems(project: &Project, probe: &dyn Fn(&Path) -> Result<MediaInfo>) -> Vec<String> {
    let sequence = &project.sequence;
    let mut problems = Vec::new();
    let mut lengths = HashMap::new();
    for source in project.sources.iter().filter(|source| sequence.uses(source.id) > 0) {
        if !source.path.is_file() {
            problems.push(format!("{} is not there", source.path.display()));
            continue;
        }
        match probe(&source.path) {
            Ok(info) => {
                lengths.insert(source.id, info.duration);
            }
            Err(error) => problems.push(format!("{} can't be read: {error:#}", source.path.display())),
        }
    }
    for (track, clips) in sequence.tracks.iter().enumerate().map(|(track, it)| (track, &it.clips)) {
        let at = |i: usize| format!("{}, clip {}", track_name(sequence, track), i + 1);
        for (i, clip) in clips.iter().enumerate() {
            match project.sources.iter().find(|source| source.id == clip.source) {
                None => problems.push(format!("{} plays a source the project does not have", at(i))),
                // A still holds a frame, and its length is its own.
                Some(source) if clip.still.is_some() => {
                    let held = clip.still.unwrap_or_default();
                    if let Some(&length) = lengths.get(&clip.source).filter(|&&length| held > length + ROUNDING) {
                        problems.push(format!("{} holds the frame of {} at {}, and the file is {} long: the editor holds its last frame", at(i), source.label(), format(held), format(length)));
                    }
                }
                Some(source) => {
                    if let Some(&length) = lengths.get(&clip.source).filter(|&&length| clip.source_out > length + ROUNDING) {
                        problems.push(format!(
                            "{} plays {} up to {}, and the file is {} long: the editor cuts the clip there",
                            at(i),
                            source.label(),
                            format(clip.source_out),
                            format(length)
                        ));
                    }
                }
            }
            if i > 0 && clip.start < clips[i - 1].end() - ROUNDING {
                problems.push(format!("{} starts before the clip before it ends", at(i)));
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::pieces::tests::{piece, video};
    use crate::cli::pieces::{new_project, put};
    use crate::core::preset::PresetId;

    fn lesson() -> Project {
        let mut project = new_project("Lesson 3", PresetId::Landscape);
        put(&mut project, &piece("intro.mp4", None, None, Some("Intro")), &video(12.5), None).unwrap();
        put(&mut project, &piece("install.mp4", Some(12.0), Some(245.0), Some("Installing the program, step by step, with all the settings")), &video(300.0), None).unwrap();
        project
    }

    #[test]
    fn the_text_lists_the_clips_in_order() {
        let text = summary(&lesson()).text();
        let pad = |name: &str| format!("{name:<40}");
        let expected = [
            "Lesson 3: frame Landscape (16:9), Video 1 has 2 clips, 04:05.50 long.".to_owned(),
            format!("    #  start     length    {}  plays", pad("name")),
            format!("    1  00:00.00  00:12.50  {}  intro.mp4 00:00.00 to 00:12.50", pad("Intro")),
            "    2  00:12.50  03:53.00  Installing the program, step by step, w…  install.mp4 00:12.00 to 04:05.00".to_owned(),
            "Export range: 00:00.00 to 04:05.50.".to_owned(),
        ]
        .join("\n");
        assert_eq!(text, expected);
    }

    #[test]
    fn a_cropped_clip_says_how_as_the_editor_shows_it() {
        use crate::media::geometry::Crop;
        let mut project = lesson();
        let transform = &mut project.sequence.tracks[0].clips[0].transform;
        transform.crop = Crop { left: 0.25, top: 0.1, right: 0.0, bottom: 0.125 };
        let summary = summary(&project);
        assert!(summary.text().contains("intro.mp4 00:00.00 to 00:12.50, cropped 25% left, 10% top, 12.5% bottom
"), "{}", summary.text());
        let crop = &summary.json()["clips"][0]["crop"];
        assert_eq!((crop["left"].as_f64(), crop["right"].as_f64(), crop["bottom"].as_f64()), (Some(0.25), Some(0.0), Some(0.125)));
        assert_eq!(summary.json()["clips"][1]["crop"]["left"].as_f64(), Some(0.0));
        // Mirrored, its left is what was cut off the right of the recording.
        project.sequence.tracks[0].clips[0].transform.mirror = true;
        assert!(super::summary(&project).text().contains(", cropped 10% top, 25% right, 12.5% bottom
"));
    }

    #[test]
    fn gaps_other_tracks_and_a_narrow_export_range_are_told() {
        let mut project = lesson();
        project.sequence.tracks[0].clips[1].start += 2.0;
        project.sequence.tracks[0].clips[0].transform = crate::media::geometry::Transform { zoom: 0.9, bars: true, ..Default::default() };
        project.sequence.export = Span { start: 0.0, end: 100.0 };
        project.sequence.add_track(0, crate::core::edit::TrackKind::Audio);
        let summary = summary(&project);
        assert_eq!(summary.warnings, [
            "00:02.00 of nothing between clips 1 and 2: black in the video",
            "the export range is 00:00.00 to 01:40.00, and the clips go from 00:00.00 to 04:07.50: the video gets what is in the range"
        ]);
        assert!(summary.text().contains("\nOther tracks: Audio 1 (no clips). ds-tool changes Video 1 only."));
        assert!(summary.text().contains("intro.mp4 00:00.00 to 00:12.50, with black bars\n"));
        let json = summary.json();
        assert_eq!(json["clips"][1]["start"], 14.5);
        assert_eq!((json["clips"][0]["bars"].as_bool(), json["clips"][1]["bars"].as_bool()), (Some(true), Some(false)));
        assert_eq!(json["clips"][1]["file"], "C:/rec/install.mp4");
        assert_eq!(json["other_tracks"][0]["name"], "Audio 1");
        assert_eq!(json["length"], 247.5);
        assert_eq!(json["clips"][0]["speed"], 1.0);
    }

    #[test]
    fn a_clip_at_another_speed_says_so() {
        let mut project = lesson();
        let install = crate::core::edit::ClipId { track: 0, index: 1 };
        assert!(project.sequence.set_speed(install, 2.0));
        let summary = summary(&project);
        assert!(summary.text().contains("install.mp4 00:12.00 to 04:05.00, at ×2\n") || summary.text().ends_with("install.mp4 00:12.00 to 04:05.00, at ×2"), "{}", summary.text());
        assert!(summary.text().contains("  00:12.50  01:56.50  "), "half as long: {}", summary.text());
        assert_eq!(summary.json()["clips"][1]["speed"], 2.0);
    }

    #[test]
    fn a_clip_seen_through_or_blending_says_so() {
        let mut project = lesson();
        let intro = &mut project.sequence.tracks[0].clips[0];
        (intro.opacity, intro.blend) = (0.6, Blend::SoftLight);
        let summary = summary(&project);
        assert!(summary.text().contains("intro.mp4 00:00.00 to 00:12.50, at 60% opacity, blend mode Soft light\n"), "{}", summary.text());
        let json = summary.json();
        assert_eq!((json["clips"][0]["opacity"].as_f64(), json["clips"][0]["blend_mode"].as_str()), (Some(0.6), Some("soft light")));
        assert_eq!((json["clips"][1]["opacity"].as_f64(), json["clips"][1]["blend_mode"].as_str()), (Some(1.0), Some("normal")));
    }

    #[test]
    fn a_frame_held_in_the_editor_is_told_and_cut_with_the_clip() {
        let mut project = lesson();
        let install = crate::core::edit::ClipId { track: 0, index: 1 };
        // At 20 s of the timeline the recording is at 19.5 s: held there for 2 s.
        assert!(project.sequence.freeze(install, 20.0, 2.0));
        let told = summary(&project);
        let text = told.text();
        assert!(text.contains("  00:12.50  03:55.00  "), "2 s longer: {text}");
        assert!(text.contains("install.mp4 00:12.00 to 04:05.00, holding its frame at 00:19.50 for 00:02.00"), "{text}");
        assert_eq!(told.json()["clips"][1]["holds"], json!([{"at": 19.5, "seconds": 2.0}]));
        assert_eq!(told.json()["clips"][0]["holds"], json!([]));
        // A cut where the frame starts to be held: the hold goes with the part after the cut.
        crate::cli::pieces::blade(&mut project, 2, 19.5).unwrap();
        let told = summary(&project);
        assert_eq!(told.json()["clips"][2]["holds"], json!([{"at": 19.5, "seconds": 2.0}]), "{}", told.text());
        assert_eq!(told.json()["clips"][1]["holds"], json!([]), "{}", told.text());
    }

    #[test]
    fn a_slow_motion_in_the_editor_is_told_and_cut_with_the_clip() {
        let mut project = lesson();
        let install = crate::core::edit::ClipId { track: 0, index: 1 };
        // At 20 s of the timeline the recording is at 19.5 s: a second of it from there half as fast.
        assert!(project.sequence.slow_motion(install, 20.0, 1.0, 0.5));
        let told = summary(&project);
        let text = told.text();
        assert!(text.contains("  00:12.50  03:54.00  "), "1 s longer: {text}");
        assert!(text.contains("install.mp4 00:12.00 to 04:05.00, 00:19.50 to 00:20.50 at tempo ×0.5"), "{text}");
        assert_eq!(told.json()["clips"][1]["slow_motion"], json!([{"from": 19.5, "to": 20.5, "speed": 0.5}]));
        assert_eq!(told.json()["clips"][0]["slow_motion"], json!([]));
        // A cut at 20 s of the recording, in it: each part has its part of it.
        crate::cli::pieces::blade(&mut project, 2, 20.0).unwrap();
        let told = summary(&project);
        assert_eq!(told.json()["clips"][1]["slow_motion"], json!([{"from": 19.5, "to": 20.0, "speed": 0.5}]), "{}", told.text());
        assert_eq!(told.json()["clips"][2]["slow_motion"], json!([{"from": 20.0, "to": 20.5, "speed": 0.5}]), "{}", told.text());
    }

    #[test]
    fn an_image_put_in_the_editor_is_shown_and_left_to_the_editor() {
        let mut project = lesson();
        let (logo, _) = crate::core::project::add_source(&mut project.sources, "C:/rec/logo.png".into(), Some("logo.png".into()), Default::default());
        let image = crate::core::edit::Clip::image(logo, "Logo".into());
        project.sequence.ripple_insert(0, 1, image).unwrap();
        let summary = summary(&project);
        assert!(summary.text().contains("  00:12.50  00:05.00  Logo"), "{}", summary.text());
        assert!(summary.text().contains("  logo.png, an image\n"), "{}", summary.text());
        assert!(summary.text().contains("  install.mp4 00:12.00 to 04:05.00"), "the next one moved along: {}", summary.text());
        let json = summary.json();
        assert_eq!((json["clips"][1]["still"].as_bool(), json["clips"][1]["image"].as_bool()), (Some(true), Some(true)));
        assert_eq!((json["clips"][1]["from"].as_f64(), json["clips"][1]["to"].as_f64()), (Some(0.0), Some(0.0)));
        assert_eq!(json["clips"][0]["still"], false);
        // Trimmed or cut, it has no recording time: the editor does that.
        let refused = crate::cli::pieces::retime(&mut project, 2, None, Some(3.0)).unwrap_err().to_string();
        assert_eq!(refused, "clip 2 is an image: it plays no part of a recording, so its times are changed in the editor");
        assert!(crate::cli::pieces::blade(&mut project, 2, 1.0).is_err());
        // An image is not put in by ds-tool.
        let info = MediaInfo { duration: 0.0, image: true, ..video(1.0) };
        let refused = put(&mut project, &piece("logo.png", None, None, None), &info, None).unwrap_err().to_string();
        assert!(refused.contains("logo.png is an image"), "{refused}");
    }

    #[test]
    fn a_still_is_wrong_only_when_its_frame_is_past_the_end_of_its_file() {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_report_stills_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (logo, recording) = (dir.join("logo.png"), dir.join("recording.mp4"));
        std::fs::write(&logo, "").unwrap();
        std::fs::write(&recording, "").unwrap();
        let mut project = new_project("Stills", PresetId::Landscape);
        let (image, _) = crate::core::project::add_source(&mut project.sources, logo, None, Default::default());
        let (held, _) = crate::core::project::add_source(&mut project.sources, recording, None, Default::default());
        let track = find_video_track(&project.sequence).unwrap();
        project.sequence.ripple_insert(track, 0, crate::core::edit::Clip::image(image, "Logo".into())).unwrap();
        let frame = crate::core::edit::Clip { still: Some(40.0), source_duration: 60.0, ..crate::core::edit::Clip::image(held, "Held".into()) };
        project.sequence.ripple_insert(track, 1, frame).unwrap();
        // The image has no length, and its clip is as long as it is made; the recording turned out
        // shorter than the moment its frame is held at.
        let probe = |path: &Path| -> Result<MediaInfo> {
            Ok(if path.ends_with("logo.png") { MediaInfo { duration: 0.0, image: true, ..video(1.0) } } else { video(30.0) })
        };
        assert_eq!(problems(&project, &probe), ["Video 1, clip 2 holds the frame of recording.mp4 at 00:40.00, and the file is 00:30.00 long: the editor holds its last frame"]);
        assert!(summary(&project).text().contains("  recording.mp4, its frame at 00:40.00 held"), "{}", summary(&project).text());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn problems_are_found_in_the_files_and_the_clips() {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_report_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut project = new_project("Lesson", PresetId::Landscape);
        let (here, gone) = (dir.join("here.mp4"), dir.join("gone.mp4"));
        std::fs::write(&here, "").unwrap();
        for file in [&here, &gone] {
            let piece = crate::cli::pieces::Piece { file: file.clone(), from: None, to: Some(60.0), name: None, fit: false };
            put(&mut project, &piece, &video(60.0), None).unwrap();
        }
        // The file turned out shorter than when it was put in.
        let probe = |_: &Path| -> Result<MediaInfo> { Ok(video(50.0)) };
        assert_eq!(problems(&project, &probe), [
            format!("{} is not there", gone.display()),
            "Video 1, clip 1 plays here.mp4 up to 01:00.00, and the file is 00:50.00 long: the editor cuts the clip there".to_owned(),
        ]);
        project.sequence.tracks[0].clips[1].start = 59.0;
        assert!(problems(&project, &probe).contains(&"Video 1, clip 2 starts before the clip before it ends".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
