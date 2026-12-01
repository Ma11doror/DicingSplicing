//! The application's settings, in the user's own folder, and where the editor keeps what is not a
//! project: the videos plugins bring in, the frames it prepares, the plugins' notes.

use crate::core::files;
use crate::core::places;
use crate::core::project;
use crate::core::tools;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_RECENT: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The projects folder an older editor asked for. Read once: its videos, frames and plugins'
    /// notes stay where they are and are used from there. Never written again.
    #[serde(skip_serializing)]
    pub workspace: Option<PathBuf>,
    /// Project files, the last one opened first.
    pub recent: Vec<PathBuf>,
    /// Where plugins put the videos they bring in, a folder for each. None: the usual folder.
    pub downloads: Option<PathBuf>,
    /// Where the frames of the videos are prepared for the editor. None: the usual folder.
    pub frames: Option<PathBuf>,
    /// Where plugins keep their notes, a folder for each. None: the usual folder.
    pub plugin_data: Option<PathBuf>,
    /// Where the programs are, when they are not on the PATH. Empty means the PATH.
    pub ffmpeg: String,
    pub ffprobe: String,
    /// The options of each plugin, by its id. The editor keeps them and doesn't look into them.
    pub plugin_options: BTreeMap<String, BTreeMap<String, String>>,
    /// The name of the newest error report the user has been told about.
    pub crash_seen: Option<String>,
}

/// The editor's folder among the user's own files: `%APPDATA%\DicingSplicing`.
pub fn app_folder() -> PathBuf {
    user_files().join(APP_FOLDER)
}

/// The editor's folder for what it can make again: `%LOCALAPPDATA%\DicingSplicing`.
pub fn local_folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(APP_FOLDER)
}

/// Where the frames are prepared when the settings say nothing.
pub fn usual_frames_folder() -> PathBuf {
    local_folder().join("cache")
}

/// Where plugins put videos when the settings say nothing: `Videos\DicingSplicing`.
pub fn usual_downloads_folder() -> PathBuf {
    places::videos().join(APP_FOLDER)
}

/// The folder of the user's settings of programs, or a temporary one where there is none.
fn user_files() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

const APP_FOLDER: &str = "DicingSplicing";
/// What the editor was called before, and where its settings were.
const OLD_APP_FOLDER: &str = "simple_editor";
const SETTINGS_FILE: &str = "settings.json";

/// `%APPDATA%\DicingSplicing\settings.json`.
pub fn default_path() -> PathBuf {
    app_folder().join(SETTINGS_FILE)
}

/// The settings the editor had under its old name, copied to where they are now, once: the projects
/// folder, the recent projects and the plugins' options stay. Only when there are none yet under the
/// new name; the old ones stay where they are, for the old editor.
pub fn carry_over_old_settings() {
    carry_over(&user_files().join(OLD_APP_FOLDER).join(SETTINGS_FILE), &default_path());
}

/// Copies `old` to `new` if `old` is there and `new` is not. Returns whether it did.
fn carry_over(old: &Path, new: &Path) -> bool {
    if new.exists() || !old.is_file() {
        return false;
    }
    new.parent().is_some_and(|folder| fs::create_dir_all(folder).is_ok()) && fs::copy(old, new).is_ok()
}

impl Settings {
    /// Reads the settings. A damaged file must not keep the editor from starting: it is put aside
    /// and the second value says so.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let Ok(bytes) = fs::read(path) else { return (Self::default(), None) };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(mut settings) => {
                settings.keep_older_places();
                (settings, None)
            }
            Err(error) => {
                let aside = path.with_extension("json.bad");
                let _ = fs::rename(path, &aside);
                (Self::default(), Some(format!("The settings were damaged ({error}) and were put aside as {}.", aside.display())))
            }
        }
    }

    /// What an older editor kept in its projects folder stays there and is used from there: the
    /// videos plugins brought in, the prepared frames, the plugins' notes. Nothing is moved. Its
    /// recent projects were folders: each is the `project.json` in it.
    fn keep_older_places(&mut self) {
        if let Some(root) = self.workspace.take() {
            self.downloads.get_or_insert_with(|| root.join("downloads"));
            self.frames.get_or_insert_with(|| root.join("cache"));
            self.plugin_data.get_or_insert_with(|| root.join("plugins"));
        }
        let mut seen = Vec::new();
        for entry in std::mem::take(&mut self.recent) {
            let file = if project::is_project_file(&entry) { entry } else { entry.join(project::OLD_FILE) };
            if !seen.contains(&file) {
                seen.push(file);
            }
        }
        self.recent = seen;
    }

    /// Where plugins put the videos they bring in.
    pub fn downloads_folder(&self) -> PathBuf {
        self.downloads.clone().unwrap_or_else(usual_downloads_folder)
    }

    /// Where the frames of the videos are prepared.
    pub fn frames_folder(&self) -> PathBuf {
        self.frames.clone().unwrap_or_else(usual_frames_folder)
    }

    /// Where plugins keep their notes: not `plugins`, where the editor looks for the plugins
    /// themselves.
    pub fn plugin_data_folder(&self) -> PathBuf {
        self.plugin_data.clone().unwrap_or_else(|| app_folder().join("plugin-data"))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        files::write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// Moves a project, its file, to the top of the recent ones.
    pub fn remember_project(&mut self, file: &Path) {
        self.forget_project(file);
        self.recent.insert(0, file.to_owned());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn forget_project(&mut self, file: &Path) {
        self.recent.retain(|recent| recent != file);
    }

    /// Makes the program paths take effect.
    pub fn apply_programs(&self) {
        tools::set_program(tools::FFMPEG, &self.ffmpeg);
        tools::set_program(tools::FFPROBE, &self.ffprobe);
    }

    /// What a plugin should be told: the options that are set.
    pub fn options_of(&self, plugin: &str) -> BTreeMap<String, String> {
        let options = self.plugin_options.get(plugin).into_iter().flatten();
        options.filter(|(_, value)| !value.trim().is_empty()).map(|(key, value)| (key.clone(), value.trim().to_owned())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_of_the_old_name_come_along_once() {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_carry_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (old, new) = (dir.join("simple_editor").join("settings.json"), dir.join("DicingSplicing").join("settings.json"));
        assert!(!carry_over(&old, &new), "nothing to bring");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(&old, "{\"recent\": []}").unwrap();
        assert!(carry_over(&old, &new));
        assert_eq!(fs::read_to_string(&new).unwrap(), "{\"recent\": []}");
        assert!(old.exists(), "the old ones stay for the old editor");
        fs::write(&new, "{}").unwrap();
        assert!(!carry_over(&old, &new), "the new ones are not overwritten");
        assert_eq!(fs::read_to_string(&new).unwrap(), "{}");
        let _ = fs::remove_dir_all(&dir);
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_settings_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("settings.json")
    }

    #[test]
    fn settings_survive_a_restart() {
        let path = temp_file("restart");
        let settings = Settings {
            recent: vec!["D:/videos/Lesson.dspr".into()],
            downloads: Some("D:/downloads".into()),
            frames: Some("E:/frames".into()),
            ffmpeg: "C:/bin/ffmpeg.exe".into(),
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let (loaded, problem) = Settings::load(&path);
        assert_eq!(loaded, settings);
        assert_eq!(problem, None);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn what_an_older_editor_kept_stays_where_it_is() {
        let path = temp_file("older");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let older = r#"{"workspace": "D:\\work", "recent": ["D:\\work\\projects\\a", "D:\\videos\\New.dspr", "D:\\work\\projects\\a\\project.json"], "ffmpeg": ""}"#;
        fs::write(&path, older).unwrap();
        let (loaded, _) = Settings::load(&path);
        assert_eq!(loaded.workspace, None);
        assert_eq!(loaded.downloads_folder(), Path::new("D:\\work\\downloads"));
        assert_eq!(loaded.frames_folder(), Path::new("D:\\work\\cache"));
        assert_eq!(loaded.plugin_data_folder(), Path::new("D:\\work\\plugins"));
        let recent: Vec<PathBuf> = vec!["D:\\work\\projects\\a\\project.json".into(), "D:\\videos\\New.dspr".into()];
        assert_eq!(loaded.recent, recent, "a folder is its project.json, once");
        // Written again, it has no projects folder, and reads the same.
        loaded.save(&path).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("workspace"));
        assert_eq!(Settings::load(&path).0, loaded);
        // What was set already stays.
        fs::write(&path, r#"{"workspace": "D:\\work", "frames": "E:\\frames"}"#).unwrap();
        assert_eq!(Settings::load(&path).0.frames_folder(), Path::new("E:\\frames"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn without_an_older_editor_the_usual_folders() {
        let settings = Settings::default();
        assert_eq!(settings.frames_folder(), usual_frames_folder());
        assert_eq!(settings.downloads_folder(), usual_downloads_folder());
        assert!(settings.frames_folder().ends_with("DicingSplicing\\cache") || settings.frames_folder().ends_with("DicingSplicing/cache"));
        assert!(settings.downloads_folder().ends_with("DicingSplicing"));
        assert!(settings.plugin_data_folder().ends_with("plugin-data"));
    }

    #[test]
    fn a_missing_file_is_a_first_start() {
        let (loaded, problem) = Settings::load(&temp_file("missing"));
        assert_eq!(loaded, Settings::default());
        assert_eq!(problem, None);
    }

    #[test]
    fn a_damaged_file_is_put_aside() {
        let path = temp_file("damaged");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        let (loaded, problem) = Settings::load(&path);
        assert_eq!(loaded, Settings::default());
        assert!(problem.is_some());
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(path.with_extension("json.bad")).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unknown_and_missing_fields_are_fine() {
        let settings: Settings = serde_json::from_str(r#"{"recent": ["a.dspr"], "from_a_newer_version": 1}"#).unwrap();
        assert_eq!(settings.recent, [PathBuf::from("a.dspr")]);
        assert_eq!(settings.frames, None);
    }

    #[test]
    fn a_plugin_is_told_only_the_options_that_are_set() {
        let mut settings = Settings::default();
        let options = settings.plugin_options.entry("plugin".into()).or_default();
        options.insert("set".into(), " value ".into());
        options.insert("empty".into(), "  ".into());
        assert_eq!(settings.options_of("plugin"), BTreeMap::from([("set".to_owned(), "value".to_owned())]));
        assert!(settings.options_of("other").is_empty());
    }

    #[test]
    fn recent_projects_keep_their_order_and_limit() {
        let mut settings = Settings::default();
        for i in 0..MAX_RECENT + 5 {
            settings.remember_project(Path::new(&format!("p{i}")));
        }
        assert_eq!(settings.recent.len(), MAX_RECENT);
        assert_eq!(settings.recent[0], PathBuf::from(format!("p{}", MAX_RECENT + 4)));

        let old = settings.recent[5].clone();
        settings.remember_project(&old);
        assert_eq!(settings.recent[0], old);
        assert_eq!(settings.recent.len(), MAX_RECENT);

        settings.forget_project(&old);
        assert!(!settings.recent.contains(&old));
    }
}
