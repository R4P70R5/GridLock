//! Run by the package as root: (re)start GridLock on the desktop after
//! installing, as the desktop's own user, and stop it before removal. Without a
//! desktop (servers, containers) this does nothing.
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROGRAM: &str = "/usr/bin/gridlock";
const DESKTOPS: [&str; 15] = ["xfce4-session", "gnome-session-b", "gnome-shell", "cinnamon-sessio", "mate-session", "ksmserver", "plasmashell",
                              "lxqt-session", "lxsession", "xfwm4", "marco", "muffin", "kwin_x11", "openbox", "i3"];

struct Process {
    pid: i32,
    uid: u32,
    name: String,
    exe: String,
    args: Vec<String>,
}

/// Everything on this system, leaving out containers: they have their own.
fn processes() -> Vec<Process> {
    let ours = fs::read_link("/proc/self/ns/mnt").ok();
    let read = |pid: i32| -> Option<Process> {
        let at = |f: &str| format!("/proc/{pid}/{f}");
        if fs::read_link(at("ns/mnt")).ok() != ours {
            return None;
        }
        let args = fs::read(at("cmdline")).ok()?;
        Some(Process {
            pid,
            uid: fs::metadata(at("")).ok()?.uid(),
            name: fs::read_to_string(at("comm")).ok()?.trim().into(),
            exe: fs::read_link(at("exe")).map(|p| p.to_string_lossy().into()).unwrap_or_default(),
            args: args.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into()).collect(),
        })
    };
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|e| e.file_name().to_str()?.parse().ok()).filter_map(read).collect()
}

/// One of ours running this command, or a leftover of an older version.
fn is_ours(p: &Process, commands: &[&str]) -> bool {
    let command = if p.exe.starts_with(PROGRAM) {
        p.args.get(1).filter(|a| !a.is_empty()).map_or("app", |a| a)
    } else if p.args.get(1).is_some_and(|a| a == "/usr/share/gridlock/run.py") {
        p.args.get(2).map_or("", |a| a)
    } else {
        return false;
    };
    commands.contains(&command)
}

/// Stop running copies; returns the users they belonged to.
fn stop(commands: &[&str]) -> HashSet<u32> {
    let me = std::process::id() as i32;
    let find = || processes().into_iter().filter(|p| p.pid != me && is_ours(p, commands)).collect::<Vec<_>>();
    let old = find();
    for (signal, seconds) in [(libc::SIGTERM, 3), (libc::SIGKILL, 1)] {
        for p in find() {
            unsafe { libc::kill(p.pid, signal) };
        }
        let end = Instant::now() + Duration::from_secs(seconds);
        while !find().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    old.iter().map(|p| p.uid).collect()
}

pub fn removing() {
    stop(&["run", "tray"]); // an open window may be the one uninstalling
}

type Env = HashMap<OsString, OsString>;

/// The environment of this user's desktop, taken from a program running in it.
fn session_env(all: &[Process], uid: u32) -> Option<Env> {
    let read = |p: &Process| -> Option<((bool, usize, i32), Env)> {
        let env: Env = fs::read(format!("/proc/{}/environ", p.pid)).ok()?.split(|b| *b == 0).filter_map(|v| {
            let i = v.iter().position(|b| *b == b'=')?;
            Some((OsString::from_vec(v[..i].to_vec()), OsString::from_vec(v[i + 1..].to_vec())))
        }).collect();
        let has = |k: &str| env.get(&OsString::from(k)).is_some_and(|v| !v.is_empty());
        if !has("DISPLAY") {
            return None;
        }
        let wayland = env.get(&OsString::from("XDG_SESSION_TYPE")).is_some_and(|v| v == "wayland");
        let rank = DESKTOPS.iter().position(|d| *d == p.name).unwrap_or(DESKTOPS.len());
        Some(((wayland && !has("WAYLAND_DISPLAY"), rank, p.pid), env))
    };
    all.iter().filter(|p| p.uid == uid).filter_map(read).min_by_key(|(order, _)| *order).map(|(_, env)| env)
}

fn start(all: &[Process], uid: u32, args: &[&str]) {
    let Some(mut env) = session_env(all, uid) else { return };
    let user = unsafe { libc::getpwuid(uid).as_ref() };
    let Some(user) = user else { return };
    let (name, home, gid) = unsafe { (CString::from(std::ffi::CStr::from_ptr(user.pw_name)), std::ffi::CStr::from_ptr(user.pw_dir), user.pw_gid) };
    let home = OsString::from_vec(home.to_bytes().to_vec());
    env.entry("HOME".into()).or_insert_with(|| home.clone());
    let mut cmd = Command::new(PROGRAM);
    cmd.args(args).env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.current_dir(if fs::metadata(&home).is_ok_and(|m| m.is_dir()) { home } else { "/".into() });
    let switch = unsafe { libc::getuid() } != uid;
    // Detached from the installer, and no longer root before anything runs.
    unsafe {
        cmd.pre_exec(move || {
            libc::setsid();
            for fd in 3..256 {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            if switch && (libc::initgroups(name.as_ptr(), gid) != 0 || libc::setgid(gid) != 0 || libc::setuid(uid) != 0) {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    if let Err(e) = cmd.spawn() {
        eprintln!("GridLock could not be started: {e}");
    }
}

pub fn installed(upgrade: bool) {
    let mut users = stop(&["run", "tray", "app", "editor"]);
    let all = processes();
    let who = ["SUDO_UID", "PKEXEC_UID"].iter().find_map(|k| std::env::var(k).ok()?.parse().ok());
    if let Some(uid) = who {
        users.insert(uid);
    } else if users.is_empty() {
        // for example a graphical package installer
        users = all.iter().filter(|p| p.uid >= 1000 && DESKTOPS.contains(&p.name.as_str())).map(|p| p.uid).collect();
    }
    // Show the window the first time; after an update return quietly.
    let args: &[&str] = if upgrade { &["tray", "--login"] } else { &["app"] };
    users.into_iter().for_each(|uid| start(&all, uid, args));
}
