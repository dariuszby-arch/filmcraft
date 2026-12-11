#![cfg_attr(windows, windows_subsystem = "windows")]
use std::io;

#[cfg(windows)]
fn run() -> io::Result<i32> {
    use filmcraft_standalone::{FILES, TAG, ensure_runtime};
    static PAYLOAD: &[u8] = include_bytes!(env!("FILMCRAFT_EMBEDDED_CAB"));
    use std::os::windows::process::CommandExt;
    use std::{env, fs, path::PathBuf, process::Command};
    const HIDDEN: u32 = 0x0800_0000;
    if PAYLOAD.is_empty() {
        return Err(io::Error::other("Standalone executable was built without its runtime"));
    }
    let root = env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir).join("FilmCraftDW/runtime");
    let system = env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32");
    let dir = ensure_runtime(&root, TAG, FILES, |stage| {
        let cab = stage.join("runtime.cab");
        fs::write(&cab, PAYLOAD)?;
        let status = Command::new(system.join("expand.exe")).arg("-F:*").arg(&cab).arg(stage).creation_flags(HIDDEN).status()?;
        if !status.success() {
            return Err(io::Error::other("Windows could not extract the bundled FilmCraft runtime"));
        }
        fs::remove_file(cab)
    })?;
    let mut args = env::args_os().skip(1).peekable();
    let cli = args.peek().is_some_and(|s| s == "--cli");
    if cli {
        args.next();
    }
    let exe = dir.join(if cli { "filmcraft-cli.exe" } else { "filmcraft.exe" });
    let path = env::join_paths(std::iter::once(dir.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default()))).map_err(io::Error::other)?;
    let mut command = Command::new(exe);
    command.args(args).env("FILMCRAFT_FFMPEG", dir.join("ffmpeg.exe")).env("PATH", path).creation_flags(HIDDEN);
    // Keep an existing portable profile when the one-file EXE replaces a ZIP build
    // in the same folder. Fresh installations use the editor's normal AppData directory.
    if env::var_os("FILMCRAFT_DATA_DIR").is_none()
        && let Ok(outer) = env::current_exe()
        && let Some(parent) = outer.parent()
        && parent.join("portable.txt").is_file()
    {
        command.env("FILMCRAFT_DATA_DIR", parent.join("data"));
    }
    // Preserve the caller's working directory and all native editor arguments.
    Ok(command.status()?.code().unwrap_or(1))
}

#[cfg(not(windows))]
fn run() -> io::Result<i32> {
    Err(io::Error::other("This one-file launcher is for Windows; use the MX Linux AppImage"))
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            let message = format!("FilmCraft DW could not start.\n\n{error}\n");
            eprintln!("{message}");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let log = std::env::temp_dir().join(format!("FilmCraft-DW-startup-{}.txt", std::process::id()));
                if std::fs::write(&log, &message).is_ok() {
                    let _ = std::process::Command::new("notepad.exe").arg(log).creation_flags(0x0800_0000).spawn();
                }
            }
            std::process::exit(1);
        }
    }
}
