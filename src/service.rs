//! Our own processes: starting and stopping the snapping service, starting at
//! login, and uninstalling.
use crate::{config, shell};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const PACKAGE: &str = "gridlock";
const INSTALLED: &str = "/usr/bin/gridlock";

/// This program, also after an update replaced the file.
pub fn program() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| INSTALLED.into());
    exe.to_string_lossy().trim_end_matches(" (deleted)").into()
}

pub fn is_packaged() -> bool {
    program() == PathBuf::from(INSTALLED)
}

/// Run ourselves in the background, not tied to this process.
pub fn spawn(args: &[&str]) {
    let mut cmd = Command::new(program());
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe { cmd.pre_exec(|| { libc::setsid(); Ok(()) }) };
    match cmd.spawn() {
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => eprintln!("could not start {}: {e}", program().display()),
    }
}

fn wait_until(want: bool) -> bool {
    let end = Instant::now() + Duration::from_secs(3);
    while config::daemon_running() != want {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

/// Make snapping match the saved setting.
pub fn sync() {
    let on = config::load()["settings"]["snapping"] != false;
    if shell::wayland() {
        shell::start(); // also makes the extension read the settings now
    } else if on && !config::daemon_running() {
        spawn(&["run"]);
        wait_until(true);
    } else if !on {
        stop();
    }
}

pub fn stop() -> bool {
    if let Some(pid) = config::daemon_pid() {
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    wait_until(false)
}

// ------------------------------------------------------------------ at login
fn autostart_file() -> PathBuf {
    config::config_home().join("autostart/gridlock.desktop")
}

pub fn autostart_enabled() -> bool {
    // Desktop startup settings switch an entry off with Hidden=true.
    fs::read_to_string(autostart_file()).is_ok_and(|t| !t.contains("Hidden=true"))
}

pub fn set_autostart(on: bool) {
    let file = autostart_file();
    if !on {
        let _ = fs::remove_file(file);
        return;
    }
    let _ = fs::create_dir_all(file.parent().unwrap());
    let exe = program().display().to_string();
    let quoted = if exe.contains(' ') { format!("\"{exe}\"") } else { exe.clone() };
    let text = format!("[Desktop Entry]\nType=Application\nName=GridLock\nComment=Window snapping and tray icon\n\
                        Exec={quoted} tray --login\nTerminal=false\nTryExec={exe}\nX-GNOME-Autostart-enabled=true\n");
    if let Err(e) = fs::write(&file, text) {
        eprintln!("could not write {}: {e}", file.display());
    }
}

/// On by default: add the entry unless the user turned it off here or in the
/// desktop's own startup settings. Also update one whose program is gone, such
/// as an older version's.
pub fn refresh_autostart() {
    let wanted = config::load()["settings"]["autostart"] != false;
    if autostart_file().exists() != wanted {
        set_autostart(wanted);
    }
    if !autostart_enabled() {
        return;
    }
    let text = fs::read_to_string(autostart_file()).unwrap_or_default();
    let line = text.lines().find_map(|l| l.strip_prefix("Exec=")).unwrap_or("");
    let program = if let Some(q) = line.strip_prefix('"') { q.split('"').next() } else { line.split(' ').next() }.unwrap_or("");
    let script = line.split(' ').nth(1).filter(|s| s.ends_with(".py"));
    if !PathBuf::from(program).exists() || script.is_some_and(|s| !PathBuf::from(s).exists()) {
        set_autostart(true);
    }
}

// ------------------------------------------------------------------ uninstall
/// Only ever deletes files GridLock itself created.
pub fn clean_user_files(delete_settings: bool) {
    let mut files = vec![autostart_file(), config::dir().join("daemon.pid"), config::dir().join("conflicts.json"),
                         config::dir().join("tray.lock")];
    if delete_settings {
        files.extend([config::path(), config::path().with_extension("json.tmp")]);
    }
    for f in files {
        let _ = fs::remove_file(f);
    }
    if delete_settings {
        let _ = fs::remove_dir(config::dir()); // stays if anything else is in it
    }
}

/// Remove the package; the desktop asks for the password. Err says why not.
pub fn remove_package() -> Result<(), String> {
    let out = Command::new("pkexec").args(["/usr/bin/dpkg", "--remove", PACKAGE]).stdin(Stdio::null()).output();
    let out = out.map_err(|_| format!("Could not ask for your password. Run this in a terminal:\n\nsudo apt remove {PACKAGE}"))?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(126 | 127) => Err("Permission was not given, so nothing was changed.".into()),
        _ => {
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            Err(if text.trim().is_empty() { "The package manager reported an error.".into() } else { text.trim().into() })
        }
    }
}
