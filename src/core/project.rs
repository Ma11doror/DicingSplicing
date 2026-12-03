//! A project: what is edited, saved in a file of its own, `<name>.dspr`, wherever the user put it.

use crate::core::edit::{Clip, Sequence, SourceId, TrackId};
use crate::core::files;
use crate::core::preset::{FrameOptions, PresetId};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A project's file is `<name>.dspr`.
pub const EXTENSION: &str = "dspr";
/// The file of a project made before projects were files of their own: `project.json` in a folder
/// of the project's own. Such a project stays where it is and keeps its name inside the file.
pub const OLD_FILE: &str = "project.json";
/// Where the results go by default: a folder next to the project's file.
pub const RENDERS_FOLDER: &str = "renders";
/// 2: several tracks, each with an id of its own. 3: effects on clips. 4: curves of fades. 5: colour.
/// 6: audio tracks, detached sound and chained clips. 7: the speed of a clip. 8: images, clips that
/// hold one picture. 9: frames held inside a clip, the Freeze effect. 10: parts of a clip in slow
/// motion, the SlowMotion effect. 11: pictures anywhere on the frame, their anchor. 12: a clip's
/// opacity and blend mode. 13: a project is a file of its own and is called what the file is, so
/// only the `project.json` of an older project has its name inside. 14: a crop of a clip's picture.
/// An editor that knows less can't open such a file, and so can't lose what it does not know by
/// saving it, or show the picture whole where it is cut.
pub const VERSION: u32 = 14;

/// Whether `path` is the `project.json` of a project made before projects were files of their own.
pub fn is_old_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(OLD_FILE))
}

/// Whether `path` names a project's file: `<name>.dspr`, or an older project's `project.json`.
pub fn is_project_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION)) || is_old_file(path)
}

/// `name` as the file of a project in `folder`: `<folder>/<name>.dspr`, with what a file's name
/// can't have left out.
pub fn file_named(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{}.{EXTENSION}", files::safe_name(name)))
}

/// What the project in `file` is called: its file's name. An older project's `project.json` has the
/// name inside, `inside`; without one, the project is called what its folder is.
fn name_of(file: &Path, inside: &str) -> String {
    let stem = |path: &Path| path.file_stem().map(|stem| stem.to_string_lossy().into_owned());
    if !is_old_file(file) {
        return stem(file).unwrap_or_else(|| "project".to_owned());
    }
    if !inside.trim().is_empty() {
        return inside.to_owned();
    }
    file.parent().and_then(|folder| folder.file_name()).map_or_else(|| "project".to_owned(), |name| name.to_string_lossy().into_owned())
}

/// The projects in `folder`: its `.dspr` files and an older project's `project.json`, by name.
pub fn files_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_file() && is_project_file(path)).collect();
    found.sort();
    found
}

/// The project's file that `path` stands for: the file itself, or the one project in the folder
/// `path`.
pub fn file_for(path: &Path) -> Result<PathBuf> {
    if !path.is_dir() {
        return Ok(path.to_owned());
    }
    let mut found = files_in(path);
    match found.len() {
        0 => bail!("there is no project in {}: no .{EXTENSION} file, and no {OLD_FILE}", path.display()),
        1 => Ok(found.remove(0)),
        _ => {
            let names: Vec<String> = found.iter().map(|file| file_label(file)).collect();
            bail!("there are several projects in {}: {}. Name the file of the one meant", path.display(), names.join(", "))
        }
    }
}

/// A video the project uses. It is not copied: the project remembers where it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub id: SourceId,
    pub path: PathBuf,
    /// What it is called, when the file's name says little: a download is always `video.mp4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What the plugin that brought the video in said about it, if one did.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
}

impl Source {
    /// What the user sees it as.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| file_label(&self.path))
    }
}

/// A file's name, or the whole path if it has none.
pub fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// Adds a video to the sources, unless the same file is there already. Returns its id and whether
/// it is new.
pub fn add_source(sources: &mut Vec<Source>, path: PathBuf, name: Option<String>, meta: BTreeMap<String, String>) -> (SourceId, bool) {
    if let Some(existing) = sources.iter().find(|source| same_file(&source.path, &path)) {
        return (existing.id, false);
    }
    let id = sources.iter().map(|source| source.id + 1).max().unwrap_or(0);
    sources.push(Source { id, path, name, meta });
    (id, true)
}

/// Where the user left things. None of this changes the result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewState {
    pub playhead: f64,
    /// Pixels per second of the timeline, once it has been shown.
    pub timeline_scale: Option<f32>,
    pub frames: Vec<(PresetId, FrameOptions)>,
    pub ratio_locked: bool,
    /// The file to export to, when it is not the default one in the project's folder.
    pub export_path: Option<PathBuf>,
    pub export_shown_frames: bool,
    pub loop_export: bool,
    /// The tracks whose rows show their clips' effects and sound.
    pub expanded_tracks: Vec<TrackId>,
    /// How tall the timeline is, once its border has been dragged.
    pub timeline_height: Option<f32>,
    /// How the Sources list shows the sources, and in what order.
    pub sources_view: SourcesView,
    pub sources_sort: SourcesSort,
    /// How much room the Sources list gives the sources, once its corner has been dragged.
    pub sources_size: Option<[f32; 2]>,
    /// How sharp the preview is.
    pub preview_quality: PreviewQuality,
}

/// How sharp the preview is: the project's own choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewQuality {
    /// The frames prepared for the editor: the smoothest, and the least room on the disk.
    #[default]
    Low,
    /// Larger frames, prepared when asked for: sharper, at the same size on the screen.
    High,
    /// The frames as the export makes them: from the sources, at the output's size.
    Output,
}

/// How the Sources list shows the sources.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourcesView {
    /// A line for each: its name, and what is known about it.
    #[default]
    List,
    /// A frame of each, as a file explorer shows videos.
    Thumbnails,
}

/// What the Sources list orders the sources by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourcesOrder {
    Name,
    /// The order they came into the project in.
    #[default]
    Added,
    /// When their files were last changed.
    Modified,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourcesSort {
    pub by: SourcesOrder,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    /// What the project is called: the name of its file. Only an older project's `project.json`
    /// keeps it inside.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub sources: Vec<Source>,
    pub sequence: Sequence,
    #[serde(default)]
    pub view: ViewState,
}

impl Project {
    /// A new project of one file, its source 0, with `first` on the timeline: a clip of that file.
    pub fn new(name: String, video: PathBuf, first: Clip) -> Self {
        Self {
            version: VERSION,
            sources: vec![Source { id: 0, path: video, name: Some(name.clone()), meta: BTreeMap::new() }],
            sequence: Sequence::new(first),
            name,
            view: ViewState::default(),
        }
    }

    /// Reads the project in `file`. A file that can't be read stays exactly as it is.
    pub fn load(file: &Path) -> Result<Self> {
        let bytes = fs::read(file).with_context(|| format!("can't read {}", file.display()))?;
        let mut project = Self::parse(&bytes).with_context(|| format!("can't open {}", file.display()))?;
        project.name = name_of(file, &project.name);
        Ok(project)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let header: Header = serde_json::from_slice(bytes).context("the file is damaged")?;
        if header.version > VERSION {
            bail!("it was saved by a newer version of the editor (format {}, this one reads up to {VERSION})", header.version);
        }
        let mut project: Self = serde_json::from_slice(bytes).context("the file is damaged")?;
        // What came from the first version: one track with no id, a source without a name. The
        // project and its clip were named after the video then.
        project.version = VERSION;
        project.sequence.number_tracks();
        for source in project.sources.iter_mut().filter(|source| source.name.is_none()) {
            source.name = project.sequence.clips().find(|(_, clip)| clip.source == source.id).map(|(_, clip)| clip.name.clone());
        }
        Ok(project)
    }

    /// Writes the project into `file`. What is written is read back first, so that a value JSON
    /// can't hold never replaces a good file with one that won't open. The name goes into the file
    /// only when it is an older project's `project.json`: otherwise the file's name is the name.
    pub fn save(&self, file: &Path) -> Result<()> {
        let mut written = self.clone();
        written.version = VERSION;
        if !is_old_file(file) {
            written.name.clear();
        }
        let bytes = serde_json::to_vec_pretty(&written)?;
        Self::parse(&bytes).context("the project can't be saved")?;
        files::write_atomic(file, &bytes)
    }

    /// What the project in `file` is called, without reading the rest when the file's name says it.
    pub fn name_in(file: &Path) -> String {
        #[derive(Deserialize)]
        struct Named {
            #[serde(default)]
            name: String,
        }
        let inside = || fs::read(file).ok().and_then(|bytes| serde_json::from_slice::<Named>(&bytes).ok()).map(|named| named.name);
        let inside = if is_old_file(file) { inside().unwrap_or_default() } else { String::new() };
        name_of(file, &inside)
    }
}

/// Whether two paths lead to the same file, however they are written.
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::edit::{ClipId, Span};
    use crate::core::export::Rate;
    use crate::core::preset::Ratio;
    use crate::media::geometry::Transform;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_project_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A project with something non-default in every part of it.
    fn edited() -> Project {
        let mut project = Project::new("clip".into(), "C:/videos/clip.mp4".into(), Clip::new("clip".into(), 30.0));
        let id = ClipId { track: 0, index: 0 };
        let sequence = &mut project.sequence;
        sequence.trim_start(id, 2.0, 0.1);
        sequence.trim_end(id, 20.0, 0.1);
        sequence.export = Span { start: 3.0, end: 15.5 };
        sequence.output.preset = PresetId::Custom;
        sequence.output.custom = Ratio::new(5.0, 4.0);
        sequence.settings.rate = Rate::Bitrate(4000);
        sequence.settings.fades = (0.5, 2.0);
        let clip = sequence.clip_mut(id);
        clip.transform = Transform {
            cx: 0.25,
            cy: 0.75,
            zoom: 1.5,
            angle_deg: -33.5,
            mirror: true,
            bars: true,
            anchor: crate::media::geometry::Anchor::TopRight,
            crop: crate::media::geometry::Crop { left: 0.1, top: 0.05, right: 0.0, bottom: 0.2 },
        };
        clip.volume = 0.5;
        clip.muted = true;
        clip.add_fade(crate::core::edit::Edge::Out);
        project.view = ViewState {
            playhead: 7.25,
            timeline_scale: Some(44.0),
            frames: vec![(PresetId::Square, FrameOptions { shown: true, thirds: false, center: true, safe: false })],
            ratio_locked: true,
            export_path: Some("D:/out/final.mp4".into()),
            export_shown_frames: true,
            loop_export: true,
            expanded_tracks: vec![0],
            timeline_height: Some(360.0),
            sources_view: SourcesView::Thumbnails,
            sources_sort: SourcesSort { by: SourcesOrder::Modified, descending: true },
            sources_size: Some([720.0, 450.0]),
            preview_quality: PreviewQuality::High,
        };
        project
    }

    #[test]
    fn everything_comes_back() {
        let dir = temp_dir("roundtrip");
        let file = dir.join("clip.dspr");
        let project = edited();
        project.save(&file).unwrap();
        assert_eq!(Project::load(&file).unwrap(), project);
        assert_eq!(Project::name_in(&file), "clip");
        // The name is the file's: it is not written inside.
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(value.get("name"), None);
        assert_eq!(value["version"], VERSION);
        // Only the project file: the temporary one is gone.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_of_the_last_format_opens_and_is_saved_in_this_one() {
        let dir = temp_dir("format13");
        let file = dir.join("before crop.dspr");
        let mut value = serde_json::to_value(edited()).unwrap();
        value["version"] = 13.into();
        // A transform of then: no crop in it.
        let transform = &mut value["sequence"]["tracks"][0]["clips"][0]["transform"];
        transform.as_object_mut().unwrap().remove("crop");
        fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        let project = Project::load(&file).unwrap();
        assert!(project.sequence.tracks[0].clips[0].transform.crop.is_none());
        project.save(&file).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["version"], 14);
        // Nothing cut: nothing written about it.
        assert_eq!(written["sequence"]["tracks"][0]["clips"][0]["transform"].get("crop"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_view_from_before_the_preview_quality_shows_low() {
        let view: ViewState = serde_json::from_str(r#"{"playhead": 2.0, "loop_export": true}"#).unwrap();
        assert_eq!(view.preview_quality, PreviewQuality::Low);
        assert!(view.loop_export && view.playhead == 2.0);
        let written = serde_json::to_value(ViewState { preview_quality: PreviewQuality::Output, ..ViewState::default() }).unwrap();
        assert_eq!(written["preview_quality"], "Output");
    }

    #[test]
    fn a_project_is_called_what_its_file_is() {
        let dir = temp_dir("named");
        let file = dir.join("Lesson 3. Installing.dspr");
        edited().save(&file).unwrap();
        assert_eq!(Project::load(&file).unwrap().name, "Lesson 3. Installing");
        // Renamed in the file manager: the project has the new name.
        let renamed = dir.join("The final cut.dspr");
        fs::rename(&file, &renamed).unwrap();
        assert_eq!(Project::load(&renamed).unwrap().name, "The final cut");
        assert_eq!(Project::name_in(&renamed), "The final cut");
        // The temporary file of a write is named after the whole name of the file: another one, named
        // as if `.dspr` were left out, is not touched.
        let near = dir.join("The final cut.tmp");
        fs::write(&near, "someone else's").unwrap();
        edited().save(&renamed).unwrap();
        assert_eq!(fs::read_to_string(&near).unwrap(), "someone else's");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_project_keeps_its_name_inside() {
        let dir = temp_dir("older");
        let folder = dir.join("projects").join("clip 2");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(OLD_FILE);
        let mut project = edited();
        project.name = "Clip: the second".into();
        project.save(&file).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(value["name"], "Clip: the second");
        assert_eq!(Project::load(&file).unwrap().name, "Clip: the second");
        assert_eq!(Project::name_in(&file), "Clip: the second");
        // Without a name inside, it is called what its folder is.
        let mut value = value;
        value.as_object_mut().unwrap().remove("name");
        fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(Project::load(&file).unwrap().name, "clip 2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_stands_for_the_one_project_in_it() {
        let dir = temp_dir("folder");
        assert!(file_for(&dir).unwrap_err().to_string().starts_with("there is no project in"));
        fs::write(dir.join("notes.txt"), "").unwrap();
        fs::write(dir.join("list.json"), "{}").unwrap();
        assert!(file_for(&dir).is_err(), "neither is a project");
        edited().save(&dir.join(OLD_FILE)).unwrap();
        assert_eq!(file_for(&dir).unwrap(), dir.join(OLD_FILE));
        edited().save(&dir.join("Lesson.dspr")).unwrap();
        let error = file_for(&dir).unwrap_err().to_string();
        assert!(error.starts_with("there are several projects in") && error.contains("Lesson.dspr, project.json"), "{error}");
        assert_eq!(file_for(&dir.join("Lesson.dspr")).unwrap(), dir.join("Lesson.dspr"));
        assert_eq!(files_in(&dir), [dir.join("Lesson.dspr"), dir.join(OLD_FILE)]);
        assert!(is_project_file(Path::new("a.DSPR")) && is_project_file(Path::new("x/Project.json")) && !is_project_file(Path::new("list.json")));
        assert_eq!(file_named(&dir, "Clip: one?"), dir.join("Clip one.dspr"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_file_is_reported_and_not_touched() {
        let dir = temp_dir("damaged");
        let path = dir.join("broken.dspr");
        fs::write(&path, "{ \"version\": 1, \"name\": ").unwrap();
        let error = format!("{:#}", Project::load(&path).unwrap_err());
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ \"version\": 1, \"name\": ");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_of_the_first_version_opens() {
        let mut value = serde_json::to_value(edited()).unwrap();
        value["version"] = 1.into();
        value["sources"][0].as_object_mut().unwrap().remove("name");
        value["sequence"]["tracks"][0].as_object_mut().unwrap().remove("id");
        let mut second = value["sequence"]["tracks"][0].clone();
        second["clips"] = serde_json::json!([]);
        value["sequence"]["tracks"].as_array_mut().unwrap().push(second);

        let project = Project::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(project.version, VERSION);
        assert_eq!(project.sources[0].label(), "clip");
        assert_eq!(project.sequence.tracks.iter().map(|track| track.id).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(project.sequence.clips().count(), 1);
    }

    #[test]
    fn a_file_is_added_once() {
        let dir = temp_dir("pool");
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let mut sources = Project::new("first".into(), a.clone(), Clip::new("first".into(), 1.0)).sources;
        assert_eq!(add_source(&mut sources, b.clone(), None, BTreeMap::new()), (1, true));
        // The same file, written another way.
        let again = dir.join(".").join("a.mp4");
        assert_eq!(add_source(&mut sources, again, Some("x".into()), BTreeMap::new()), (0, false));
        assert_eq!(sources.len(), 2);
        assert_eq!((sources[0].label(), sources[1].label()), ("first".to_owned(), "b.mp4".to_owned()));
        // Ids are not given twice, even after a source is gone.
        sources.remove(0);
        assert_eq!(add_source(&mut sources, a, None, BTreeMap::new()), (2, true));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_format_is_refused_with_a_reason() {
        let dir = temp_dir("newer");
        let file = dir.join("new.dspr");
        fs::write(&file, format!("{{\"version\": {}, \"something_new\": true}}", VERSION + 1)).unwrap();
        let error = format!("{:#}", Project::load(&file).unwrap_err());
        assert!(error.contains("newer version"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_value_json_cant_hold_does_not_replace_a_good_file() {
        let dir = temp_dir("nan");
        let file = dir.join("clip.dspr");
        let good = edited();
        good.save(&file).unwrap();

        let mut broken = good.clone();
        broken.sequence.export.end = f64::NAN;
        assert!(broken.save(&file).is_err());
        assert_eq!(Project::load(&file).unwrap(), good);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fields_added_later_have_defaults() {
        // A file without the view, and a clip without the fields that came with sound and sources.
        let mut value = serde_json::to_value(edited()).unwrap();
        value.as_object_mut().unwrap().remove("view");
        let clip = value["sequence"]["tracks"][0]["clips"][0].as_object_mut().unwrap();
        clip.remove("volume");
        clip.remove("muted");
        clip.remove("source");
        let project = Project::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(project.view, ViewState::default());
        let clip = project.sequence.clip(ClipId { track: 0, index: 0 });
        assert_eq!((clip.volume, clip.muted, clip.source), (1.0, false, 0));
    }
}
