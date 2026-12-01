//! The user's own folders, wherever Windows keeps them: Videos and Documents may have been moved,
//! to another drive or into OneDrive.

use std::path::PathBuf;

/// The user's Videos folder.
pub fn videos() -> PathBuf {
    #[cfg(windows)]
    if let Some(folder) = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Videos) {
        return folder;
    }
    home().join("Videos")
}

/// The user's Documents folder.
pub fn documents() -> PathBuf {
    #[cfg(windows)]
    if let Some(folder) = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents) {
        return folder;
    }
    home().join("Documents")
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// Where Windows has the folder `id`, if it has one.
#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: the system writes a pointer to a text of its own into `text`, which is read up to its
    // end and then given back to it, as SHGetKnownFolderPath asks, whether it succeeded or not.
    unsafe {
        let result = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut text);
        let folder = (result >= 0 && !text.is_null()).then(|| {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(text, length)))
        });
        CoTaskMemFree(text as *const core::ffi::c_void);
        folder
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_folders_are_somewhere() {
        for folder in [videos(), documents()] {
            assert!(folder.is_absolute(), "{}", folder.display());
        }
    }
}
