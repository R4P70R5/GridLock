//! Settings and layouts in ~/.config/gridlock/config.json. The same file, in the
//! same format, as older versions; anything we don't know is kept as it is.
use crate::shell;
use serde_json::{Value as J, json};
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::Duration;
use std::sync::Mutex;

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config"))
}

pub fn dir() -> PathBuf {
    config_home().join("gridlock")
}

pub fn path() -> PathBuf {
    dir().join("config.json")
}

pub fn default_settings() -> J {
    json!({
        "snapping": true, "autostart": true,
        "activation_modifier": "shift", "multizone_modifier": "ctrl",
        "merge_distance": 40,
        "show_zone_numbers": true, "show_on_all_monitors": true,
        "zone_highlight_color": "#0078D7", "zone_inactive_color": "#4C4C4C",
        "zone_border_color": "#FFFFFF", "zone_number_color": "#FFFFFF",
        "opacity": 45, "zone_gap": 0, "outer_gap": 0,
        "restore_on_unsnap": true, "hotkey_modifier": "auto", "snap_poll_ms": 60
    })
}

fn default_config() -> J {
    json!({
        "version": 1,
        "settings": default_settings(),
        "applied": {"default": {"type": "grid", "rows": 2, "cols": 3}},
        "quick_keys": {},
        "hotkeys": {},
        "custom_layouts": [
            {"uuid": "{EXAMPLE-CANVAS-0001}", "name": "Big Left + Stacked Right", "type": "canvas",
             "info": {"ref-width": 1920, "ref-height": 1080, "zones": [
                {"X": 0, "Y": 0, "width": 1280, "height": 1080},
                {"X": 1280, "Y": 0, "width": 640, "height": 540},
                {"X": 1280, "Y": 540, "width": 640, "height": 540}]}},
            {"uuid": "{EXAMPLE-GRID-0001}", "name": "Merged Grid", "type": "grid",
             "info": {"rows": 2, "columns": 3, "rows-percentage": [5000, 5000],
                "columns-percentage": [2500, 5000, 2500],
                "cell-child-map": [[0, 1, 2], [3, 1, 4]], "show-spacing": true, "spacing": 0}}
        ]
    })
}

/// The settings, or why they could not be read.
pub fn try_load() -> Result<J, String> {
    let bad = |e: String| format!("Could not read config {}: {e}", path().display());
    let text = match fs::read_to_string(path()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let cfg = default_config();
            save(&cfg);
            return Ok(cfg);
        }
        Err(e) => return Err(bad(e.to_string())),
    };
    let mut cfg: J = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
    let top = cfg.as_object_mut().ok_or_else(|| bad("it is not a settings file".into()))?;
    let mut settings = default_settings();
    if let Some(mine) = top.get("settings").and_then(J::as_object) {
        for (k, v) in mine {
            settings[k] = v.clone();
        }
    }
    top.insert("settings".into(), settings);
    for (key, empty) in [
        ("applied", json!({"default": {"type": "grid", "rows": 2, "cols": 3}})),
        ("custom_layouts", json!([])),
        ("quick_keys", json!({})),
        ("hotkeys", json!({})),
    ] {
        let ok = top.get(key).is_some_and(|v| v.is_array() == empty.is_array() && (v.is_array() || v.is_object()));
        if !ok {
            top.insert(key.into(), empty);
        }
    }
    Ok(cfg)
}

/// For programs that cannot go on without their settings.
pub fn load() -> J {
    try_load().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    })
}

pub fn save(cfg: &J) {
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(dir())?;
        let tmp = path().with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(cfg)?)?;
        fs::rename(tmp, path())
    };
    if let Err(e) = write() {
        eprintln!("Could not save {}: {e}", path().display());
    }
}

/// Load, change, save.
pub fn edit(change: impl FnOnce(&mut J)) {
    let mut cfg = load();
    change(&mut cfg);
    save(&cfg);
}

/// Changes whenever the file does.
pub fn stamp() -> Option<(std::time::SystemTime, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path()).ok()?;
    Some((m.modified().ok()?, m.ino()))
}

pub fn int(settings: &J, key: &str, default: i64) -> i64 {
    let v = &settings[key];
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).unwrap_or(default)
}

pub fn flag(settings: &J, key: &str) -> bool {
    settings[key].as_bool().unwrap_or(true)
}

pub fn text<'a>(settings: &'a J, key: &str, default: &'a str) -> &'a str {
    settings[key].as_str().unwrap_or(default)
}

// ------------------------------------------------------------------ the service
fn pid_path() -> PathBuf {
    dir().join("daemon.pid")
}

/// Take a lock file for as long as this program lives. The kernel drops it
/// however we end, so a crash cannot leave a stale one.
pub fn hold_lock(path: PathBuf) -> bool {
    static HELD: Mutex<Vec<File>> = Mutex::new(Vec::new());
    let _ = fs::create_dir_all(dir());
    let Ok(mut f) = OpenOptions::new().create(true).read(true).append(true).open(path) else { return false };
    // is_locked() elsewhere holds it for a moment.
    let take = || unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if !(0..5).any(|i| i > 0 && { std::thread::sleep(Duration::from_millis(10)); false } || take()) {
        return false;
    }
    let _ = f.set_len(0).and_then(|_| f.rewind()).and_then(|_| write!(f, "{}", std::process::id()));
    HELD.lock().unwrap().push(f);
    true
}

fn is_locked(path: PathBuf) -> bool {
    // Shared, so two simultaneous checks don't see each other.
    File::open(path).is_ok_and(|f| unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0)
}

pub fn acquire_daemon_lock() -> bool {
    hold_lock(pid_path())
}

/// Whether windows snap right now.
pub fn daemon_running() -> bool {
    if shell::wayland() { shell::state()["on"] == true } else { is_locked(pid_path()) }
}

pub fn daemon_pid() -> Option<i32> {
    if shell::wayland() || !is_locked(pid_path()) {
        return None;
    }
    fs::read_to_string(pid_path()).ok()?.trim().parse().ok()
}

pub fn write_hotkey_conflicts(combos: &[String]) {
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(dir().join("conflicts.json"), json!(combos).to_string());
}

pub fn hotkey_conflicts() -> Vec<String> {
    let v = if shell::wayland() {
        shell::state()["conflicts"].take()
    } else {
        fs::read_to_string(dir().join("conflicts.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(J::Null)
    };
    v.as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect()
}

// ------------------------------------------------------------------ layouts
pub fn customs(cfg: &J) -> &[J] {
    cfg["custom_layouts"].as_array().map_or(&[], |v| v)
}

pub fn name_of(lay: &J) -> &str {
    lay["name"].as_str().unwrap_or("")
}

/// `base`, or `base 2`, `base 3`... if that name is already taken.
pub fn unique_name(cfg: &J, base: &str) -> String {
    let taken: Vec<String> = customs(cfg).iter().map(|l| name_of(l).to_lowercase()).collect();
    let (mut name, mut n) = (base.to_string(), 2);
    while taken.contains(&name.to_lowercase()) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

fn bare(id: &str) -> String {
    id.to_lowercase().trim_matches(|c| c == '{' || c == '}').to_string()
}

/// Look up a custom layout by uuid or by (case-insensitive) name.
pub fn find_custom<'a>(cfg: &'a J, key: &str) -> Option<&'a J> {
    customs(cfg).iter().find(|l| {
        bare(l["uuid"].as_str().unwrap_or("")) == bare(key) || name_of(l).to_lowercase() == key.to_lowercase()
    })
}

pub fn new_uuid() -> String {
    let id = fs::read_to_string("/proc/sys/kernel/random/uuid").expect("the kernel makes uuids");
    format!("{{{}}}", id.trim().to_uppercase())
}
