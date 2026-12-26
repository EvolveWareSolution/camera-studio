//! The few things that differ between Linux and Windows outside of media.
use std::path::PathBuf;
use std::process::Command;

/// A command that never flashes a console window on Windows.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var(var).unwrap_or_else(|_| ".".into()))
}

pub fn config_base() -> PathBuf {
    #[cfg(windows)]
    return std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| home());
    #[cfg(not(windows))]
    return std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| home().join(".config"));
}

/// Write a file only the current user can read (on Windows the profile folder already is).
pub fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(not(windows))]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp)?.write_all(data)?;
    std::fs::rename(tmp, path)
}

pub fn open(target: &str) {
    let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
    let target = if cfg!(windows) { target.replace('/', "\\") } else { target.to_string() };
    // Explorer must keep URLs as they are.
    let target = target.replace("https:\\\\", "https://").replace("http:\\\\", "http://");
    let _ = command(opener).arg(target).spawn();
}

/// The folder holding the executable, where the Windows installer puts everything.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default()
}

pub fn adb_program() -> PathBuf {
    let name = if cfg!(windows) { "adb.exe" } else { "adb" };
    let mut dirs = vec![exe_dir().join("platform-tools")];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Android/Sdk/platform-tools"));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.exists()).unwrap_or_else(|| name.into())
}

/// A headless-capable browser for web overlays.
pub fn browser() -> Option<PathBuf> {
    #[cfg(windows)]
    return ["PROGRAMFILES(X86)", "PROGRAMFILES"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .flat_map(|root| ["Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe"].map(|p| PathBuf::from(&root).join(p)))
        .find(|p| p.exists());
    #[cfg(not(windows))]
    return ["chromium", "chromium-browser", "google-chrome"].into_iter().find(|b| command(b).arg("--version").output().is_ok()).map(PathBuf::from);
}

pub fn set_autostart(on: bool) -> anyhow::Result<()> {
    // Inside an AppImage the executable lives in a temporary mount: start the AppImage itself.
    let exe = match std::env::var_os("APPIMAGE") {
        Some(p) => PathBuf::from(p),
        None => std::env::current_exe()?,
    };
    #[cfg(windows)]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if on {
            let quoted = format!("\"{}\"", exe.display());
            anyhow::ensure!(command("reg").args(["add", key, "/v", "CameraStudio", "/d", &quoted, "/f"]).output()?.status.success(), "registry write failed");
        } else {
            // Fails harmlessly when the value does not exist.
            command("reg").args(["delete", key, "/v", "CameraStudio", "/f"]).output()?;
        }
    }
    #[cfg(not(windows))]
    {
        let file = config_base().join("autostart/camera-studio.desktop");
        if on {
            std::fs::create_dir_all(config_base().join("autostart"))?;
            std::fs::write(file, format!("[Desktop Entry]\nType=Application\nName=Camera Studio\nExec=\"{}\"\n", exe.display()))?;
        } else {
            let _ = std::fs::remove_file(file);
        }
    }
    Ok(())
}
