//! What differs from one system to the other: folders, the window that asks for a file, local
//! time, the console. Everything else in the program is the same on Linux and Windows.

use std::path::{Path, PathBuf};

#[cfg(windows)]
pub use os::{complain, other_graphics};
pub use os::{config_dir, console, local_tm, pick_file};

/// The user's own folder.
pub fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

#[cfg(not(windows))]
mod os {
    use super::*;
    use std::process::Command;

    /// Where programs keep their settings.
    pub fn config_dir() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
    }

    /// Here a program started from a terminal writes to it without further ado.
    pub fn console() {}

    /// Seconds since 1970 as a date in the time zone of the computer.
    pub fn local_tm(s: libc::time_t) -> Option<libc::tm> {
        // SAFETY: a tm is plain numbers; localtime_r fills it or returns null.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            (!libc::localtime_r(&s, &mut tm).is_null()).then_some(tm)
        }
    }

    /// Asks for a file with one of these endings; waits until the user has chosen.
    pub fn pick_file(dir: &Path, endings: &[&str]) -> Option<PathBuf> {
        let pats: Vec<String> = endings
            .iter()
            .map(|e| format!("*.{e} *.{}", e.to_uppercase()))
            .collect();
        let pats = pats.join(" ");
        let kde = Command::new("kdialog")
            .arg("--getopenfilename")
            .arg(dir)
            .arg(format!("{pats}|3D models"))
            .output();
        let out = match kde {
            Ok(o) => Some(o),
            Err(_) => Command::new("zenity")
                .args(["--file-selection", "--title=Open a 3D model"])
                .arg(format!("--filename={}/", dir.display()))
                .arg(format!("--file-filter=3D models | {pats}"))
                .output()
                .ok(),
        };
        out.filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
        OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, MB_ICONERROR, MessageBoxW,
    };

    /// Which ways to draw wgpu may use; read by wgpu itself.
    const GRAPHICS: &str = "WGPU_BACKEND";

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain([0]).collect()
    }

    /// Where programs keep their settings.
    pub fn config_dir() -> Option<PathBuf> {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    /// A program with a window has no console of its own: writes to the one it was started
    /// from, unless its output already goes to a file or to another program.
    pub fn console() {
        // SAFETY: calls without pointers.
        unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE);
            if out.is_null() || out == INVALID_HANDLE_VALUE {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    /// Where DirectX 12 does not work, Vulkan or OpenGL may. A program can open its window only
    /// once, so it starts itself again. False if that was tried already or failed too.
    pub fn other_graphics() -> bool {
        if std::env::var_os(GRAPHICS).is_some() {
            return false;
        }
        std::env::current_exe().is_ok_and(|exe| {
            std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env(GRAPHICS, "vulkan,gl")
                .status()
                .is_ok()
        })
    }

    /// Says why there is no window: without a console nobody would see it.
    pub fn complain(e: &dyn std::fmt::Display) {
        if std::env::args().any(|a| a == "--screenshot") {
            return;
        }
        let text = wide(format!(
            "dm3DView could not start drawing. A newer driver for the graphics card may help.\n\n{e}"
        ));
        let title = wide("dm3DView");
        // SAFETY: both texts end in a zero and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_ICONERROR,
            );
        }
    }

    /// Seconds since 1970 as a date in the time zone of the computer.
    pub fn local_tm(s: libc::time_t) -> Option<libc::tm> {
        // SAFETY: a tm is plain numbers; localtime_s fills it or returns an error.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            (libc::localtime_s(&mut tm, &s) == 0).then_some(tm)
        }
    }

    /// Asks for a file with one of these endings; waits until the user has chosen.
    pub fn pick_file(dir: &Path, endings: &[&str]) -> Option<PathBuf> {
        let pats: Vec<String> = endings.iter().map(|e| format!("*.{e}")).collect();
        // Pairs of a name and its patterns, each ended by a zero, the list by one more.
        let filter = format!("3D models\0{}\0All files\0*.*\0", pats.join(";"));
        let filter = wide(filter);
        let (dir, title) = (wide(dir), wide("Open a 3D model"));
        let mut name = vec![0u16; 32768];
        let mut ask = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: name.as_mut_ptr(),
            nMaxFile: name.len() as u32,
            lpstrInitialDir: dir.as_ptr(),
            lpstrTitle: title.as_ptr(),
            Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        // SAFETY: every text ends in a zero and outlives the call; `name` is as long as said.
        // The window in front is ours: the user has just clicked in it.
        let chosen = unsafe {
            ask.hwndOwner = GetForegroundWindow();
            GetOpenFileNameW(&mut ask) != 0
        };
        let n = name.iter().position(|c| *c == 0)?;
        (chosen && n > 0).then(|| PathBuf::from(OsString::from_wide(&name[..n])))
    }
}
