//! Writing the files the editor keeps, and naming them.

use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_NAME_CHARS: usize = 60;

/// Replaces the file in one step: a crash leaves either the old contents or the new ones.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = beside(path, "tmp");
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    };
    write()
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
        .with_context(|| format!("can't write {}", path.display()))
}

/// The file next to `path` that is named after all of its name: `a.dspr` gives `a.dspr.lock`.
pub fn beside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

/// A name that any file system takes. Titles of videos can contain just about anything.
pub fn safe_name(name: &str) -> String {
    let kept: String = name.chars().map(|c| if c.is_alphanumeric() || " -_.,()".contains(c) { c } else { ' ' }).collect();
    let words = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(MAX_NAME_CHARS).collect();
    // Windows drops dots and spaces at the end, and a leading dot hides a file elsewhere.
    let trimmed = short.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        return "project".to_owned();
    }
    let stem = trimmed.split('.').next().unwrap_or_default().to_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_file_and_leaves_nothing_else() {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_files_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.json");

        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        assert!(write_atomic(&dir.join("no_such_folder").join("data.json"), b"x").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_beside_is_named_after_the_whole_name() {
        assert_eq!(beside(Path::new("C:/p/Lesson 3. Intro.dspr"), "lock"), Path::new("C:/p/Lesson 3. Intro.dspr.lock"));
        assert_eq!(beside(Path::new("settings.json"), "tmp"), Path::new("settings.json.tmp"));
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("Песня - Исполнитель"), "Песня - Исполнитель");
        assert_eq!(safe_name("a/b\\c:d*e?f\"g<h>i|j"), "a b c d e f g h i j");
        assert_eq!(safe_name("..\\..\\evil"), "evil");
        assert_eq!(safe_name("  dots at the end... "), "dots at the end");
        assert_eq!(safe_name("???"), "project");
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("nul.mp4"), "_nul.mp4");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("Console"), "Console");
        assert_eq!(safe_name(&"x".repeat(200)).chars().count(), MAX_NAME_CHARS);
    }
}
