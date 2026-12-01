//! Opening a project with a double click in the file manager. Windows has to know that `.dspr`
//! files open in this editor: that is written among the user's own settings of Windows, in the
//! registry under `HKEY_CURRENT_USER\Software\Classes`, with no administrator rights. The editor
//! writes it itself when it starts, if nothing is written yet, or what is written leads to a copy of
//! the editor that is not there any more; Settings writes it again when asked. A file the user chose
//! a program for in Open with is left to that choice: Windows keeps it apart, and no program can
//! change it.
//!
//! The icon of project files is the program's own, and the file manager keeps the icons it has seen:
//! when the program has changed since it was told (a new build, a new version), it is told again.

use crate::core::project::EXTENSION;
use std::path::{Path, PathBuf};

/// The type `.dspr` files are of, to Windows.
pub const PROG_ID: &str = "DicingSplicing.Project";
/// What the file manager calls them.
const DESCRIPTION: &str = "DicingSplicing project";

/// How `.dspr` files open now.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// In this copy of the editor.
    Here,
    /// Nothing says how.
    Missing,
    /// In a copy of the editor that is not there any more: its folder was moved or deleted.
    Gone(PathBuf),
    /// In another copy of the editor, as one built from the source next to the package.
    OtherCopy(PathBuf),
    /// In another program, which says it opens them.
    OtherProgram(String),
    /// In the program the user chose in Open with.
    Chosen(String),
}

/// What Windows has about `.dspr` files.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Found {
    /// The type the user chose for them in Open with, if they did, and the program it runs.
    pub chosen: Option<String>,
    pub chosen_name: Option<String>,
    pub chosen_program: Option<PathBuf>,
    /// The type of `.dspr` files, and what it is called.
    pub kind: Option<String>,
    pub kind_name: Option<String>,
    /// The command that opens files of this editor's type.
    pub command: Option<String>,
    /// When the program the file manager was last told about had been written: see `program_time`.
    pub program_time: Option<String>,
}

/// When the program in `exe` was written, as a mark of which one the file manager was told about.
pub fn program_time(exe: &Path) -> Option<String> {
    let written = std::fs::metadata(exe).ok()?.modified().ok()?;
    Some(written.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().to_string())
}

/// The command that opens a project in the copy of the editor in `exe`.
pub fn command_for(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// The program a command runs: its first word, in quotes or not.
pub fn program_in(command: &str) -> Option<PathBuf> {
    let command = command.trim_start();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => command.split_whitespace().next()?,
    };
    (!program.is_empty()).then(|| PathBuf::from(program))
}

/// Whether two paths are the same program, however they are written.
fn same_program(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

/// How `.dspr` files open, by what Windows has, for the copy of the editor in `exe`.
pub fn state(found: &Found, exe: &Path) -> State {
    if let Some(chosen) = found.chosen.as_deref().filter(|chosen| *chosen != PROG_ID) {
        // Chosen in Open with: maybe this very editor.
        if found.chosen_program.as_deref().is_some_and(|program| same_program(program, exe)) {
            return State::Here;
        }
        return State::Chosen(found.chosen_name.clone().unwrap_or_else(|| chosen.to_owned()));
    }
    match found.kind.as_deref() {
        None | Some("") => return State::Missing,
        Some(kind) if kind != PROG_ID => return State::OtherProgram(found.kind_name.clone().unwrap_or_else(|| kind.to_owned())),
        Some(_) => {}
    }
    let Some(program) = found.command.as_deref().and_then(program_in) else { return State::Missing };
    if same_program(&program, exe) {
        State::Here
    } else if program.is_file() {
        State::OtherCopy(program)
    } else {
        State::Gone(program)
    }
}

/// Whether the editor writes it when it starts, the copy in `exe`: when nothing is written, or what
/// is written leads nowhere; and when it is this copy's, but the program has changed since the file
/// manager was told, which would go on showing the old icon. Another copy, another program and the
/// user's choice stay.
pub fn writes_on_start(state: &State, found: &Found, exe: &Path) -> bool {
    match state {
        State::Missing | State::Gone(_) => true,
        State::Here => found.program_time != program_time(exe),
        _ => false,
    }
}

/// What Settings says about it, and whether Associate can change it.
pub fn describe(state: &State) -> (String, bool) {
    match state {
        State::Here => (format!(".{EXTENSION} files open in DicingSplicing."), false),
        State::Missing => (format!(".{EXTENSION} files are not associated with DicingSplicing."), true),
        State::Gone(program) => (format!(".{EXTENSION} files are associated with DicingSplicing at {}, which is not there any more.", program.display()), true),
        State::OtherCopy(program) => (format!(".{EXTENSION} files open in another copy of DicingSplicing: {}.", program.display()), true),
        State::OtherProgram(name) => (format!(".{EXTENSION} files open in {name}."), true),
        State::Chosen(name) => (
            format!("Windows opens .{EXTENSION} files with {name}, chosen in Open with. To change it, right-click a .{EXTENSION} file, then Open with, Choose another app."),
            false,
        ),
    }
}

/// How `.dspr` files open now, for this copy of the editor.
pub fn current() -> State {
    match std::env::current_exe() {
        Ok(exe) => state(&find(), &exe),
        Err(_) => State::Missing,
    }
}

/// When the editor starts: writes it if nothing is written, or what is written leads to a copy that
/// is gone, or this copy has changed since.
pub fn on_start() {
    let Ok(exe) = std::env::current_exe() else { return };
    let found = find();
    if writes_on_start(&state(&found, &exe), &found, &exe) {
        let _ = associate(&exe);
    }
}

/// What Windows has about `.dspr` files now.
pub fn find() -> Found {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
        registry::find_in(HKEY_CLASSES_ROOT, "", HKEY_CURRENT_USER)
    }
    #[cfg(not(windows))]
    Found::default()
}

/// Tells Windows that `.dspr` files open in the copy of the editor in `exe`, and the file manager
/// to look again.
pub fn associate(exe: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
        use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
        registry::associate_in(HKEY_CURRENT_USER, r"Software\Classes", exe)?;
        // SAFETY: a notice with no items, as SHCNE_ASSOCCHANGED asks.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    }
    #[cfg(not(windows))]
    let _ = exe;
    Ok(())
}

#[cfg(windows)]
mod registry {
    use super::{command_for, program_in, program_time, Found, DESCRIPTION, PROG_ID};
    use crate::core::project::EXTENSION;
    use std::io;
    use std::path::Path;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// `key` under `path`, which may be empty.
    fn join(path: &str, key: &str) -> String {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!(r"{path}\{key}")
        }
    }

    /// A text value of `key` under `root`: `value`, or the key's own.
    pub fn read(root: HKEY, key: &str, value: Option<&str>) -> Option<String> {
        let key = wide(key);
        let value = value.map(wide);
        let value = value.as_ref().map_or(std::ptr::null(), |value| value.as_ptr());
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut size = 0u32;
        // SAFETY: the texts end with 0 and outlive the calls; the system writes at most `size` bytes
        // into `buffer`, which holds that many.
        unsafe {
            if RegGetValueW(root, key.as_ptr(), value, flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != ERROR_SUCCESS {
                return None;
            }
            let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
            size = (buffer.len() * 2) as u32;
            if RegGetValueW(root, key.as_ptr(), value, flags, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size) != ERROR_SUCCESS {
                return None;
            }
            let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            Some(String::from_utf16_lossy(&buffer[..length]))
        }
    }

    /// Writes a text value into `key` under `root`, making the key if it is not there: `value`, or
    /// the key's own.
    pub fn write(root: HKEY, key: &str, value: Option<&str>, data: &str) -> io::Result<()> {
        let key = wide(key);
        let value = value.map(wide);
        let data = wide(data);
        let mut handle: HKEY = std::ptr::null_mut();
        // SAFETY: the texts end with 0 and outlive the calls; the key the system opens is closed.
        unsafe {
            let made = RegCreateKeyExW(root, key.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut handle, std::ptr::null_mut());
            if made != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(made as i32));
            }
            let name = value.as_ref().map_or(std::ptr::null(), |value| value.as_ptr());
            let set = RegSetValueExW(handle, name, 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32);
            RegCloseKey(handle);
            if set != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(set as i32));
            }
        }
        Ok(())
    }

    /// What there is about `.dspr` files: the types under `classes` (a path under `classes_root`),
    /// the user's choice of Open with under `user`.
    pub fn find_in(classes_root: HKEY, classes: &str, user: HKEY) -> Found {
        let extension = format!(".{EXTENSION}");
        let choices = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{extension}");
        let choice = |key: &str| read(user, &format!(r"{choices}\{key}"), Some("ProgId")).filter(|id| !id.is_empty());
        let chosen = choice("UserChoice").or_else(|| choice("UserChoiceLatest"));
        let name_of = |id: &str| {
            let described = || read(classes_root, &join(classes, id), None).filter(|name| !name.trim().is_empty());
            id.strip_prefix(r"Applications\").map(str::to_owned).or_else(described).unwrap_or_else(|| id.to_owned())
        };
        let command_of = |id: &str| read(classes_root, &join(classes, &format!(r"{id}\shell\open\command")), None);
        let kind = read(classes_root, &join(classes, &extension), None).filter(|kind| !kind.is_empty());
        Found {
            chosen_name: chosen.as_deref().map(name_of),
            chosen_program: chosen.as_deref().and_then(command_of).as_deref().and_then(program_in),
            chosen,
            kind_name: kind.as_deref().map(name_of),
            kind,
            command: command_of(PROG_ID),
            program_time: read(classes_root, &join(classes, PROG_ID), Some(PROGRAM_TIME)),
        }
    }

    /// The value of the editor's type that says when the program the file manager was told about had
    /// been written.
    const PROGRAM_TIME: &str = "ProgramTime";

    /// Writes under `classes` (a path under `root`) that `.dspr` files are of this editor's type,
    /// which the copy in `exe` opens.
    pub fn associate_in(root: HKEY, classes: &str, exe: &Path) -> io::Result<()> {
        let extension = format!(".{EXTENSION}");
        write(root, &join(classes, &extension), None, PROG_ID)?;
        write(root, &join(classes, &format!(r"{extension}\OpenWithProgids")), Some(PROG_ID), "")?;
        write(root, &join(classes, PROG_ID), None, DESCRIPTION)?;
        write(root, &join(classes, PROG_ID), Some(PROGRAM_TIME), &program_time(exe).unwrap_or_default())?;
        write(root, &join(classes, &format!(r"{PROG_ID}\DefaultIcon")), None, &format!("\"{}\",0", exe.display()))?;
        write(root, &join(classes, &format!(r"{PROG_ID}\shell\open\command")), None, &command_for(exe))
    }

    #[cfg(test)]
    mod tests {
        use super::super::{state, State};
        use super::*;
        use windows_sys::Win32::System::Registry::{RegLoadAppKeyW, KEY_ALL_ACCESS};

        /// A registry of its own, in a file: the user's registry is not touched.
        struct Hive {
            root: HKEY,
            folder: std::path::PathBuf,
        }

        impl Hive {
            fn new(name: &str) -> Self {
                let folder = std::env::temp_dir().join(format!("dicing_splicing_hive_{}_{name}", std::process::id()));
                let _ = std::fs::remove_dir_all(&folder);
                std::fs::create_dir_all(&folder).unwrap();
                let file = wide(&folder.join("hive.dat").to_string_lossy());
                let mut root: HKEY = std::ptr::null_mut();
                // SAFETY: the name ends with 0; the key is closed when the hive goes.
                let loaded = unsafe { RegLoadAppKeyW(file.as_ptr(), &mut root, KEY_ALL_ACCESS, 0, 0) };
                assert_eq!(loaded, ERROR_SUCCESS, "a registry in a file");
                Self { root, folder }
            }
        }

        impl Drop for Hive {
            fn drop(&mut self) {
                // SAFETY: the key was opened by RegLoadAppKeyW.
                unsafe { RegCloseKey(self.root) };
                let _ = std::fs::remove_dir_all(&self.folder);
            }
        }

        #[test]
        fn what_is_written_is_read_back() {
            let hive = Hive::new("written");
            let exe = std::env::current_exe().unwrap();
            assert_eq!(find_in(hive.root, "Classes", hive.root), Found::default());
            associate_in(hive.root, "Classes", &exe).unwrap();
            let found = find_in(hive.root, "Classes", hive.root);
            assert_eq!(found.kind.as_deref(), Some(PROG_ID));
            assert_eq!(found.kind_name.as_deref(), Some(DESCRIPTION));
            assert_eq!(found.command, Some(command_for(&exe)));
            assert_eq!(state(&found, &exe), State::Here);
            // Told about this very program: nothing to write when it starts.
            assert_eq!(found.program_time, program_time(&exe));
            assert!(found.program_time.is_some());
            assert!(!super::super::writes_on_start(&State::Here, &found, &exe));
            assert_eq!(read(hive.root, r"Classes\.dspr\OpenWithProgids", Some(PROG_ID)).as_deref(), Some(""));
            assert_eq!(read(hive.root, r"Classes\DicingSplicing.Project\DefaultIcon", None), Some(format!("\"{}\",0", exe.display())));
            // A path of other letters comes back as it was.
            write(hive.root, r"Classes\x", None, "C:\\Пользователи\\видео.exe").unwrap();
            assert_eq!(read(hive.root, r"Classes\x", None).as_deref(), Some("C:\\Пользователи\\видео.exe"));
            assert_eq!(read(hive.root, r"Classes\no such key", None), None);
        }

        #[test]
        fn the_users_choice_in_open_with_comes_first() {
            let hive = Hive::new("chosen");
            let exe = std::env::current_exe().unwrap();
            associate_in(hive.root, "Classes", &exe).unwrap();
            let choice = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.dspr\UserChoice";
            write(hive.root, choice, Some("ProgId"), r"Applications\notepad.exe").unwrap();
            write(hive.root, r"Classes\Applications\notepad.exe\shell\open\command", None, r"C:\Windows\notepad.exe %1").unwrap();
            assert_eq!(state(&find_in(hive.root, "Classes", hive.root), &exe), State::Chosen("notepad.exe".into()));
            // This very editor, chosen there: it opens them.
            write(hive.root, choice, Some("ProgId"), r"Applications\me.exe").unwrap();
            write(hive.root, r"Classes\Applications\me.exe\shell\open\command", None, &command_for(&exe)).unwrap();
            assert_eq!(state(&find_in(hive.root, "Classes", hive.root), &exe), State::Here);
            // Its own type, chosen: what the type says.
            write(hive.root, choice, Some("ProgId"), PROG_ID).unwrap();
            assert_eq!(state(&find_in(hive.root, "Classes", hive.root), &exe), State::Here);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_names_its_program() {
        let exe = Path::new(r"C:\Program Files\DicingSplicing\dicing_splicing.exe");
        assert_eq!(command_for(exe), r#""C:\Program Files\DicingSplicing\dicing_splicing.exe" "%1""#);
        assert_eq!(program_in(&command_for(exe)).as_deref(), Some(exe));
        assert_eq!(program_in(r"C:\Windows\notepad.exe %1").as_deref(), Some(Path::new(r"C:\Windows\notepad.exe")));
        assert_eq!(program_in("  "), None);
        assert_eq!(program_in("\"\" %1"), None);
    }

    #[test]
    fn how_the_files_open_and_what_is_done_about_it() {
        let dir = std::env::temp_dir().join(format!("dicing_splicing_association_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (this, other) = (dir.join("this.exe"), dir.join("other.exe"));
        std::fs::write(&this, "").unwrap();
        std::fs::write(&other, "").unwrap();
        let ours = |program: &Path| Found { kind: Some(PROG_ID.into()), command: Some(command_for(program)), ..Found::default() };

        let cases = [
            (Found::default(), State::Missing, true),
            (Found { kind: Some(PROG_ID.into()), ..Found::default() }, State::Missing, true),
            (ours(&this), State::Here, false),
            (ours(&dir.join("moved.exe")), State::Gone(dir.join("moved.exe")), true),
            (ours(&other), State::OtherCopy(other.clone()), false),
            (Found { kind: Some("Some.File".into()), kind_name: Some("Some program".into()), ..Found::default() }, State::OtherProgram("Some program".into()), false),
            (Found { chosen: Some("Some.File".into()), chosen_name: Some("Some program".into()), ..ours(&this) }, State::Chosen("Some program".into()), false),
            (Found { chosen: Some(PROG_ID.into()), ..ours(&this) }, State::Here, false),
        ];
        for (mut found, expected, written) in cases {
            // Told about this copy as it is now.
            found.program_time = program_time(&this);
            let got = state(&found, &this);
            assert_eq!(got, expected, "{found:?}");
            assert_eq!(writes_on_start(&got, &found, &this), written, "{got:?}");
        }
        // This copy has changed since the file manager was told, or it was never told: told again.
        let stale = Found { program_time: Some("1".into()), ..ours(&this) };
        assert!(writes_on_start(&State::Here, &stale, &this));
        assert!(writes_on_start(&State::Here, &ours(&this), &this));

        // Settings: the button only where it can help.
        assert_eq!(describe(&State::Here), (".dspr files open in DicingSplicing.".to_owned(), false));
        assert_eq!(describe(&State::Missing), (".dspr files are not associated with DicingSplicing.".to_owned(), true));
        assert!(describe(&State::Gone(dir.join("moved.exe"))).0.contains("moved.exe, which is not there any more."));
        assert!(describe(&State::OtherCopy(other.clone())).1);
        assert!(describe(&State::OtherProgram("Some program".into())).1);
        let (chosen, button) = describe(&State::Chosen("notepad.exe".into()));
        assert!(chosen.starts_with("Windows opens .dspr files with notepad.exe, chosen in Open with.") && !button);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
