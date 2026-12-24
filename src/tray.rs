//! The tray icon, in a small process of its own that keeps running when the
//! window is closed. On GNOME with Wayland the extension's icon takes its place.
use crate::x11::{Monitor, X11};
use crate::{app, config, profiles, service, shell};
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem, SubMenu};
use serde_json::Value as J;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static QUIT: AtomicBool = AtomicBool::new(false);

struct Tray {
    monitors: Vec<Monitor>,
}

fn item(label: &str, act: impl Fn() + Send + 'static) -> MenuItem<Tray> {
    // An underscore marks a shortcut letter in menus; two make a real one.
    StandardItem { label: label.replace('_', "__"), activate: Box::new(move |_| act()), ..Default::default() }.into()
}

fn tick(label: &str, checked: bool, act: impl Fn() + Send + 'static) -> MenuItem<Tray> {
    CheckmarkItem { label: label.into(), checked, activate: Box::new(move |_| act()), ..Default::default() }.into()
}

/// Use a layout on a monitor; that also turns snapping on.
pub fn apply(spec: &J, monitor: &str) {
    config::edit(|cfg| {
        cfg["applied"][monitor] = spec.clone();
        cfg["settings"]["snapping"] = true.into();
    });
    service::sync();
}

pub fn set_snapping(on: bool) {
    config::edit(|cfg| cfg["settings"]["snapping"] = on.into());
    service::sync();
}

/// Whether GridLock starts at login. GNOME's top bar changes only the setting.
pub fn autostart_on() -> bool {
    if shell::wayland() { config::load()["settings"]["autostart"] != false } else { service::autostart_enabled() }
}

pub fn set_autostart(on: bool) {
    service::set_autostart(on);
    config::edit(|cfg| cfg["settings"]["autostart"] = on.into());
    if on && !shell::wayland() {
        set_snapping(true); // it also starts now
    } else {
        service::sync();
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "gridlock".into()
    }
    fn title(&self) -> String {
        "GridLock".into()
    }
    fn icon_name(&self) -> String {
        if service::is_packaged() { "gridlock".into() } else { String::new() }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let png = eframe::icon_data::from_png_bytes(include_bytes!("../assets/gridlock-48.png")).expect("our own icon");
        let argb = png.rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
        vec![ksni::Icon { width: png.width as i32, height: png.height as i32, data: argb }]
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "GridLock".into(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        service::spawn(&["app"]);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let Ok(cfg) = config::try_load() else { return vec![item("Quit", || QUIT.store(true, Ordering::Relaxed))] };
        let mut menu: Vec<MenuItem<Self>> = self.monitors.iter().map(|m| {
            let label = if self.monitors.len() > 1 { format!("Apply layout on {}", m.name) } else { "Apply layout".into() };
            let submenu = profiles::all_layouts(&cfg).into_iter().map(|(name, spec)| {
                let mon = m.name.clone();
                item(&name, move || apply(&spec, &mon))
            }).collect();
            SubMenu { label, submenu, ..Default::default() }.into()
        }).collect();
        let (on, auto) = (config::daemon_running(), autostart_on());
        menu.extend([
            MenuItem::Separator,
            tick("Snapping on", on, move || set_snapping(!on)),
            tick("Start GridLock at login", auto, move || set_autostart(!auto)),
            MenuItem::Separator,
            item("Open control panel", || service::spawn(&["app"])),
            item("Quit", || QUIT.store(true, Ordering::Relaxed)),
        ]);
        menu
    }
}

/// `login`: started by AutoStart. The panel may appear a while after us; without
/// a tray, just leave snapping running.
pub fn run(login: bool) -> Result<(), String> {
    if login && config::load()["settings"]["autostart"] == false {
        service::set_autostart(false);
        return Ok(());
    }
    service::refresh_autostart();
    if shell::wayland() {
        shell::start();
        return Ok(());
    }
    if !config::hold_lock(config::dir().join("tray.lock")) {
        return Ok(()); // already there
    }
    if config::load()["settings"]["snapping"] != false {
        service::sync();
    }
    let x = X11::new()?;
    let end = Instant::now() + Duration::from_secs(if login { 60 } else { 5 });
    let tray = loop {
        match (Tray { monitors: x.monitors() }).spawn() {
            Ok(t) => break t,
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(500)),
            Err(e) => {
                eprintln!("no tray icon: {e}");
                return Ok(());
            }
        }
    };
    let state = || (config::stamp(), config::daemon_running(), service::autostart_enabled(), x.monitors());
    let mut shown = state();
    while !QUIT.load(Ordering::Relaxed) && !tray.is_closed() && x.pointer().is_some() {
        std::thread::sleep(Duration::from_millis(300));
        let now = state();
        if now != shown {
            tray.update(|t| t.monitors = now.3.clone());
            shown = now;
        }
    }
    if QUIT.load(Ordering::Relaxed) {
        app::tell_window(b'q'); // snapping stays on: it is its own process
    }
    tray.shutdown().wait();
    Ok(())
}

/// End the tray icon of another process of ours, when uninstalling.
pub fn stop_other() {
    let pid = std::fs::read_to_string(config::dir().join("tray.lock")).ok().and_then(|t| t.trim().parse::<i32>().ok());
    let Some(pid) = pid else { return };
    // Only if that process really is ours: the number may have been reused.
    let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
    if args.get(1) == Some(&b"tray".as_slice()) && String::from_utf8_lossy(args[0]).ends_with("gridlock") {
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}
