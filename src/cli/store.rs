//! Reading and writing projects for ds-tool. A project the editor has open is left alone. Before a
//! change, what was there is kept in a folder of ds-tool's own, so that `undo` can bring it back.

use crate::core::files;
use crate::core::lock;
use crate::core::project::{self, Project};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// A change: the command, the project's file, and what the file was before and after it.
#[derive(Serialize, Deserialize)]
struct Change {
    command: String,
    project: PathBuf,
    before: String,
    after: String,
}

/// The project's file that `place` names: the file, or a folder with one project in it.
pub fn file_of(place: &str) -> Result<PathBuf> {
    let path = std::path::absolute(place).unwrap_or_else(|_| PathBuf::from(place));
    if path.is_dir() {
        return project::file_for(&path);
    }
    if path.is_file() || project::is_project_file(&path) {
        return Ok(path);
    }
    bail!("there is no project {}: no such file or folder", path.display())
}

/// The project in `file`.
pub fn load(file: &Path) -> Result<Project> {
    if !file.is_file() {
        bail!("there is no project file {}", file.display());
    }
    Project::load(file)
}

/// An error if the editor has the project in `file` open.
pub fn refuse_if_open(file: &Path) -> Result<()> {
    if lock::held(file) {
        bail!("the project is open in the editor. Close it there first (Projects, at the top left), and run this again: the editor saves what it shows by itself, and would write over the change");
    }
    Ok(())
}

/// Where the last change to the project in `file` is kept, in the folder `undo`: a file named after
/// where the project is.
fn record_of(undo: &Path, file: &Path) -> PathBuf {
    let place = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    // FNV-1a: stable across runs and Rust versions, unlike `DefaultHasher`.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in place.to_string_lossy().to_lowercase().bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    undo.join(format!("{hash:016x}.json"))
}

/// Saves a new project into `file`, making its folder if it is not there. A file that is there
/// already is left as it is.
pub fn create(file: &Path, project: &Project, undo: &Path) -> Result<()> {
    if file.exists() {
        bail!("{} is there already", file.display());
    }
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).with_context(|| format!("can't make the folder {}", folder.display()))?;
    }
    project.save(file)?;
    // A change from before, to a project that was here, has nothing to do with the new one.
    let _ = fs::remove_file(record_of(undo, file));
    Ok(())
}

/// Changes the project in `file` with `change`, which says what it did, and saves it, keeping what
/// it was in `undo` for `undo`. When `change` fails, nothing is written. `command` names the change.
pub fn change(file: &Path, command: &str, undo: &Path, change: impl FnOnce(&mut Project) -> Result<String>) -> Result<(String, Project)> {
    refuse_if_open(file)?;
    let mut project = load(file)?;
    let before = fs::read_to_string(file).with_context(|| format!("can't read {}", file.display()))?;
    let done = change(&mut project)?;
    project.save(file)?;
    let after = fs::read_to_string(file).with_context(|| format!("can't read {}", file.display()))?;
    let change = Change { command: command.to_owned(), project: file.to_owned(), before, after };
    fs::create_dir_all(undo).with_context(|| format!("can't make the folder {}", undo.display()))?;
    files::write_atomic(&record_of(undo, file), &serde_json::to_vec_pretty(&change)?)?;
    Ok((done, project))
}

/// Brings the project in `file` back to what it was before the last change ds-tool made to it, if
/// nothing has changed it since. Says which change it took back.
pub fn undo(file: &Path, undo: &Path) -> Result<(String, Project)> {
    refuse_if_open(file)?;
    let record = record_of(undo, file);
    let nothing = || anyhow::anyhow!("there is nothing to undo: ds-tool has not changed the project since it was made or last undone");
    let text = fs::read_to_string(&record).map_err(|_| nothing())?;
    let change: Change = serde_json::from_str(&text).with_context(|| format!("{} is damaged", record.display()))?;
    if fs::canonicalize(&change.project).ok() != fs::canonicalize(file).ok() {
        return Err(nothing());
    }
    let now = fs::read_to_string(file).with_context(|| format!("can't read the project {}", file.display()))?;
    if now != change.after {
        bail!("the project has changed since `{}`, in the editor or otherwise: undo would lose that, so it does nothing", change.command);
    }
    files::write_atomic(file, change.before.as_bytes())?;
    fs::remove_file(&record).with_context(|| format!("can't remove {}", record.display()))?;
    Ok((format!("Took back `{}`.", change.command), load(file)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::pieces::tests::{laid_out, piece, video};
    use crate::cli::pieces::{new_project, put};
    use crate::core::lock::EditorLock;
    use crate::core::preset::PresetId;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_store_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn append(file: &Path, undo: &Path, name: &str) -> Result<(String, Project)> {
        change(file, &format!("append {name}"), undo, |project| {
            put(project, &piece(name, None, None, None), &video(10.0), None)?;
            Ok(format!("Put {name}."))
        })
    }

    #[test]
    fn a_change_is_saved_and_undo_takes_it_back() {
        let dir = temp_dir("undo");
        let (file, records) = (dir.join("Lesson.dspr"), dir.join("undo"));
        create(&file, &new_project("Lesson", PresetId::Landscape), &records).unwrap();
        assert!(create(&file, &new_project("Again", PresetId::Landscape), &records).unwrap_err().to_string().ends_with("is there already"));
        assert!(undo(&file, &records).unwrap_err().to_string().starts_with("there is nothing to undo"));
        append(&file, &records, "a.mp4").unwrap();
        let (done, project) = append(&file, &records, "b.mp4").unwrap();
        assert_eq!(done, "Put b.mp4.");
        assert_eq!(laid_out(&project).len(), 2);
        assert_eq!(laid_out(&load(&file).unwrap()).len(), 2, "saved");
        // Kept apart from the project: nothing but its file is next to it.
        assert_eq!(fs::read_dir(&dir).unwrap().filter_map(Result::ok).filter(|entry| entry.path().is_file()).count(), 1);
        let (done, project) = undo(&file, &records).unwrap();
        assert_eq!(done, "Took back `append b.mp4`.");
        assert_eq!(laid_out(&project).len(), 1);
        assert!(undo(&file, &records).is_err(), "one step only");
        // A failed change writes nothing, and leaves nothing to undo.
        let failed = change(&file, "append", &records, |_| anyhow::bail!("no"));
        assert_eq!(failed.unwrap_err().to_string(), "no");
        assert_eq!(laid_out(&load(&file).unwrap()).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_does_not_lose_what_changed_since() {
        let dir = temp_dir("since");
        let (file, records) = (dir.join("Lesson.dspr"), dir.join("undo"));
        create(&file, &new_project("Lesson", PresetId::Landscape), &records).unwrap();
        append(&file, &records, "a.mp4").unwrap();
        // The editor saved the project in the meantime.
        let mut project = load(&file).unwrap();
        project.view.playhead = 3.0;
        project.save(&file).unwrap();
        assert!(undo(&file, &records).unwrap_err().to_string().starts_with("the project has changed since `append a.mp4`"));
        assert_eq!(laid_out(&load(&file).unwrap()).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_open_in_the_editor_is_left_alone() {
        let dir = temp_dir("open");
        let (file, records) = (dir.join("Lesson.dspr"), dir.join("undo"));
        create(&file, &new_project("Lesson", PresetId::Landscape), &records).unwrap();
        let lock = EditorLock::take(&file).unwrap();
        assert!(append(&file, &records, "a.mp4").unwrap_err().to_string().starts_with("the project is open in the editor"));
        assert!(load(&file).is_ok(), "reading is fine");
        drop(lock);
        append(&file, &records, "a.mp4").unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_project_is_named_by_its_file_or_its_folder() {
        let dir = temp_dir("names");
        let records = dir.join("undo");
        let lesson = dir.join("lesson");
        create(&lesson.join("Lesson.dspr"), &new_project("Lesson", PresetId::Landscape), &records).unwrap();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        assert_eq!(file_of(&text(&lesson)).unwrap(), lesson.join("Lesson.dspr"));
        assert_eq!(file_of(&text(&lesson.join("Lesson.dspr"))).unwrap(), lesson.join("Lesson.dspr"));
        assert!(file_of(&text(&dir.join("nothing"))).unwrap_err().to_string().starts_with("there is no project"));
        // An older project: its folder, with project.json in it, is changed where it is.
        let older = dir.join("projects").join("clip");
        create(&older.join(project::OLD_FILE), &new_project("Clip: one", PresetId::Landscape), &records).unwrap();
        let file = file_of(&text(&older)).unwrap();
        assert_eq!(file, older.join(project::OLD_FILE));
        let (_, changed) = append(&file, &records, "a.mp4").unwrap();
        assert_eq!(changed.name, "Clip: one");
        assert_eq!(load(&file).unwrap().name, "Clip: one");
        // Two in one folder: which one is meant has to be said.
        create(&older.join("Other.dspr"), &new_project("Other", PresetId::Landscape), &records).unwrap();
        assert!(file_of(&text(&older)).unwrap_err().to_string().starts_with("there are several projects in"));
        let _ = fs::remove_dir_all(&dir);
    }
}
