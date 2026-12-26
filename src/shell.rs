//! GNOME on Wayland: talk to the extension inside GNOME Shell, which does the
//! snapping there because Wayland does not let an app see or move other windows.
use crate::{config, plasma};
use serde_json::Value as J;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;
use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{DynamicType, OwnedValue};

const UUID: &str = "gridlock@gridlock";
const OLDEST: u32 = 45; // first GNOME with the extension format we use
/// Super+<key> and Ctrl+Alt+arrows belong to GNOME.
pub const GNOME_KEYS: &str = "ctrl+alt|super+ctrl";

pub fn message(problem: &str) -> &'static str {
    match problem {
        "" => "",
        "login" => "One step left: log out and back in to turn on snapping. GNOME only loads new extensions when you log in.",
        "update" => "Log out and back in to finish updating GridLock.",
        "disabled" => "GNOME extensions are turned off, so windows will not snap. Turn them on in the Extensions app.",
        "old" => "Snapping on Wayland needs GNOME 45 or newer. Log out, choose “GNOME on Xorg” or “Ubuntu on Xorg” with the gear icon, then log in.",
        "new" => "This version of GridLock does not support your version of GNOME yet, so windows will not snap.",
        "plasma" => "Plasma has not allowed GridLock to see when Shift is held, so windows will not snap. Install GridLock from its .deb package, then log in again.",
        "missing" => "The GNOME extension is not installed, so windows will not snap. Install GridLock from its .deb package.",
        _ => "On Wayland, snapping needs GNOME 45 or newer, or KDE Plasma 6. Log in with an Xorg (X11) session instead.",
    }
}

/// Plasma has its own way: see plasma.rs.
pub fn wayland() -> bool {
    if plasma::wayland() {
        return false;
    }
    let set = |k| std::env::var(k).unwrap_or_default();
    let kind = set("XDG_SESSION_TYPE");
    kind == "wayland" || (kind != "x11" && !set("WAYLAND_DISPLAY").is_empty())
}

fn bus() -> Option<&'static Connection> {
    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    BUS.get_or_init(|| Builder::session().ok()?.method_timeout(Duration::from_secs(3)).build().ok()).as_ref()
}

fn call_on<A: serde::Serialize + DynamicType>(dest: &str, path: &str, iface: &str, method: &str, args: &A) -> Option<zbus::Message> {
    bus()?.call_method(Some(dest), path, Some(iface), method, args).ok()
}

fn call<A: serde::Serialize + DynamicType>(method: &str, args: &A) -> Option<zbus::Message> {
    call_on("org.gridlock.Shell", "/org/gridlock/Shell", "org.gridlock.Shell", method, args)
}

pub fn snap(index: i32) -> bool {
    call("Snap", &(index,)).and_then(|m| m.body().deserialize().ok()).unwrap_or(false)
}

/// Whether no one uses this combination yet.
pub fn combo_is_free(combo: &str) -> bool {
    call("Free", &(combo,)).and_then(|m| m.body().deserialize().ok()).unwrap_or(true)
}

/// Our hotkeys must not fire while the user presses a new one.
pub fn pause_hotkeys(on: bool) {
    call("Pause", &(on,));
}

pub fn present() {
    call("Present", &());
}

/// What the extension reports, or null when it is not running.
pub fn state() -> J {
    let text: Option<String> = call("State", &()).and_then(|m| m.body().deserialize().ok());
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(J::Null)
}

fn installed_version() -> i64 {
    let mine = std::env::var_os("XDG_DATA_HOME").map(Into::into).unwrap_or_else(|| config::home().join(".local/share"));
    [mine, "/usr/share".into()]
        .iter()
        .filter_map(|b| std::fs::read_to_string(b.join("gnome-shell/extensions").join(UUID).join("metadata.json")).ok())
        .find_map(|t| serde_json::from_str::<J>(&t).ok()?["version"].as_i64())
        .unwrap_or(0)
}

/// "" when all is well, otherwise a key for `message`.
pub fn problem() -> &'static str {
    let st = state();
    if st.is_object() {
        return if installed_version() > st["version"].as_i64().unwrap_or(0) { "update" } else { "" };
    }
    let version = call_on("org.gnome.Shell", "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Get", &("org.gnome.Shell", "ShellVersion"))
        .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
        .and_then(|v| String::try_from(v).ok());
    let Some(version) = version else { return "other" };
    if version.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0u32) < OLDEST {
        return "old";
    }
    if installed_version() == 0 {
        return "missing";
    }
    let info: std::collections::HashMap<String, OwnedValue> =
        call_on("org.gnome.Shell.Extensions", "/org/gnome/Shell/Extensions", "org.gnome.Shell.Extensions", "GetExtensionInfo", &(UUID,))
            .and_then(|m| m.body().deserialize().ok())
            .unwrap_or_default();
    match info.get("state").and_then(|v| f64::try_from(v).ok()) {
        None => "login",         // installed since this login
        Some(4.0) => "new",      // OUT_OF_DATE
        Some(_) => "disabled",
    }
}

// ------------------------------------------------------------------ GNOME settings
fn gsettings(args: &[&str]) -> String {
    let out = Command::new("gsettings").args(args).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn set_enabled(on: bool) {
    for (key, wanted) in [("disabled-extensions", false), ("enabled-extensions", on)] {
        let text = gsettings(&["get", "org.gnome.shell", key]);
        if !text.ends_with(']') {
            continue; // not GNOME
        }
        // ['a', 'b']: every other piece between quotes is an item
        let mut now: Vec<&str> = text.split('\'').skip(1).step_by(2).collect();
        if now.contains(&UUID) == wanted {
            continue;
        }
        if wanted { now.push(UUID) } else { now.retain(|u| *u != UUID) }
        let list = now.iter().map(|u| format!("'{u}'")).collect::<Vec<_>>().join(", ");
        gsettings(&["set", "org.gnome.shell", key, &format!("[{list}]")]);
    }
}

/// Turn the extension on and tell it GridLock was opened.
pub fn start() {
    config::load(); // the extension needs the file to be there
    if installed_version() != 0 {
        set_enabled(true);
    }
    call("Start", &());
}

pub fn start_and_report() -> String {
    start();
    match problem() {
        "" => format!("On Wayland, snapping runs inside GNOME. It is {}", if state()["on"] == true { "on." } else { "switched off." }),
        why => message(why).into(),
    }
}

pub fn remove() {
    set_enabled(false);
}

/// Whether the desktop can show a file dialog for us.
pub fn has_file_dialog() -> bool {
    let names = |method: &str| -> Vec<String> {
        call_on("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", method, &())
            .and_then(|m| m.body().deserialize().ok())
            .unwrap_or_default()
    };
    let portal = "org.freedesktop.portal.Desktop".to_string();
    names("ListActivatableNames").contains(&portal)
        || names("ListNames").contains(&portal)
        || std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|p| p.join("zenity").exists())
}
