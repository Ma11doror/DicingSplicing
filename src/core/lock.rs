//! Which projects the editor has open. Next to the file of the project it shows, it keeps
//! `<file>.lock`, hidden, and holds a lock on it: ds-tool leaves such a project alone, since the
//! editor saves what it shows by itself and would write over what ds-tool changed, and another
//! window of the editor does not open it a second time. The system lets the lock go when the editor
//! closes the project, and also when it ends in any other way, a crash too.
//!
//! The editor also holds the project's file itself open: other programs can read and copy it, but
//! not write, rename, move or delete it while the project is open. Renamed under the editor, it
//! would be saved again under its old name.

use crate::core::files;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// What a project's lock is called: the name of its file, and this.
pub const LOCK_EXTENSION: &str = "lock";

/// The editor's hold on the project it has open. Dropping it lets the project go.
pub struct EditorLock {
    /// The project's file, open so that nothing else changes, renames or deletes it.
    hold: Option<File>,
    project: PathBuf,
    lock: Option<File>,
    path: PathBuf,
}

/// The lock of the project in `project`.
fn lock_path(project: &Path) -> PathBuf {
    files::beside(project, LOCK_EXTENSION)
}

/// Opens the project's file so that others can only read it. None if it can't.
fn hold(project: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(project).ok()
}

impl EditorLock {
    /// Holds the project in `project`, the project's file. None if it can't, as in a folder that
    /// can't be written to: the editor works on without it.
    pub fn take(project: &Path) -> Option<Self> {
        let path = lock_path(project);
        let mut options = OpenOptions::new();
        // Never truncated: a hidden file can't be made again in its place, it can only be opened.
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Hidden: the file manager shows the project, not this.
            const FILE_ATTRIBUTE_HIDDEN: u32 = 2;
            options.attributes(FILE_ATTRIBUTE_HIDDEN);
        }
        let lock = options.open(&path).ok()?;
        // Shared: other programs can still read the file, and so copy the folder.
        lock.try_lock_shared().ok()?;
        Some(Self { hold: hold(project), project: project.to_owned(), lock: Some(lock), path })
    }

    /// Lets the project's file go while `replace` writes a new one in its place, and holds that one
    /// after.
    pub fn while_replacing<T>(&mut self, replace: impl FnOnce() -> T) -> T {
        self.hold = None;
        let result = replace();
        self.hold = hold(&self.project);
        result
    }

    /// Whether the project's file is held: nothing else can change it.
    #[cfg(test)]
    pub fn holds_file(&self) -> bool {
        self.hold.is_some()
    }
}

impl Drop for EditorLock {
    fn drop(&mut self) {
        // Closing the files lets them go; then the lock's file itself goes.
        drop(self.hold.take());
        drop(self.lock.take());
        let _ = fs::remove_file(&self.path);
    }
}

/// Whether an editor has the project in `project`, its file, open.
pub fn held(project: &Path) -> bool {
    let Ok(file) = OpenOptions::new().read(true).write(true).open(lock_path(project)) else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_lock_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_project_is_held_while_the_lock_lives() {
        let dir = temp_dir("held");
        let project = dir.join("Lesson.dspr");
        fs::write(&project, "{}").unwrap();
        assert!(!held(&project));
        let lock = EditorLock::take(&project).unwrap();
        assert!(held(&project));
        let lock_file = dir.join("Lesson.dspr.lock");
        assert!(lock_file.is_file());
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            assert_ne!(fs::metadata(&lock_file).unwrap().file_attributes() & 2, 0, "hidden");
        }
        drop(lock);
        assert!(!held(&project));
        assert!(!lock_file.exists(), "the file goes with the lock");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_left_behind_holds_nothing_and_is_taken_again() {
        let dir = temp_dir("left");
        let project = dir.join("Lesson.dspr");
        fs::write(&project, "{}").unwrap();
        // What a crash leaves: the hidden file, with no lock on it any more.
        let lock_file = dir.join("Lesson.dspr.lock");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.attributes(2);
        }
        drop(options.open(&lock_file).unwrap());
        assert!(!held(&project));
        let lock = EditorLock::take(&project).unwrap();
        assert!(held(&project));
        drop(lock);
        assert!(!lock_file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn the_file_of_an_open_project_can_be_read_but_not_changed() {
        let dir = temp_dir("hold");
        let project = dir.join("Lesson.dspr");
        fs::write(&project, "{\"one\": 1}").unwrap();
        let mut lock = EditorLock::take(&project).unwrap();
        assert!(lock.holds_file());
        // Read and copied: by ds-tool, scripts and backups.
        assert_eq!(fs::read_to_string(&project).unwrap(), "{\"one\": 1}");
        fs::copy(&project, dir.join("copy.dspr")).unwrap();
        // Not changed, renamed or deleted: "used by another process".
        let refused = |result: std::io::Result<()>| result.unwrap_err().raw_os_error() == Some(32);
        assert!(refused(OpenOptions::new().write(true).open(&project).map(drop)));
        assert!(refused(fs::rename(&project, dir.join("Renamed.dspr"))));
        assert!(refused(fs::remove_file(&project)));
        assert!(files::write_atomic(&project, b"{}").is_err());
        // The editor's own save goes through, and the file is held again after it.
        lock.while_replacing(|| files::write_atomic(&project, b"{\"two\": 2}")).unwrap();
        assert_eq!(fs::read_to_string(&project).unwrap(), "{\"two\": 2}");
        assert!(lock.holds_file());
        assert!(refused(fs::rename(&project, dir.join("Renamed.dspr"))));
        drop(lock);
        fs::rename(&project, dir.join("Renamed.dspr")).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
