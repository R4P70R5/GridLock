//! KDE Plasma 6. A small script inside KWin reports window drags to us and moves
//! the windows: Wayland does not let an app do either, and on X11 KWin's own
//! Shift tiles would take the window. We choose the zones and draw them with the
//! same X11 windows as elsewhere.
use crate::hotkeys::{self, Key};
use crate::layouts::{self, Rect, Zone};
use crate::overlay::Overlay;
use crate::x11::{Monitor, X11, mod_mask};
use crate::{config, daemon, shell};
use serde_json::{Value as J, json};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use zbus::blocking::{Connection, Proxy, connection::Builder};
use zbus::zvariant::DynamicType;

/// Super+<key> belongs to Plasma's task bar and tiling.
pub const KEYS: &str = "ctrl+alt";
const SCRIPT: &str = "gridlock";
const PLACE: &str = "function place(w, [x, y, width, height]) {
    if (w.fullScreen) w.fullScreen = false;
    w.setMaximize(false, false);
    w.tile = null;
    w.frameGeometry = {x, y, width, height};
}\n";
const LOOK: &str = "const box = r => [r.x, r.y, r.width, r.height], w = workspace.activeWindow, at = workspace.cursorPos;
give({screens: workspace.screens.map(s => ({name: s.name, all: box(s.geometry),
          work: box(workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop))})),
      window: w && (w.normalWindow || w.dialog) ? {id: String(w.internalId), at: box(w.frameGeometry)} : null,
      pointer: [at.x, at.y]});";

fn set(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

fn plasma6() -> bool {
    set("XDG_CURRENT_DESKTOP").split(':').any(|d| d == "KDE") && set("KDE_SESSION_VERSION").parse().unwrap_or(0) >= 6
}

pub fn wayland() -> bool {
    let kind = set("XDG_SESSION_TYPE");
    (kind == "wayland" || (kind != "x11" && !set("WAYLAND_DISPLAY").is_empty())) && plasma6()
}

/// On X11 Plasma can also run with another window manager.
pub fn here() -> bool {
    wayland() || (plasma6() && X11::new().is_ok_and(|x| x.wm_name().to_lowercase().contains("kwin")))
}

// ------------------------------------------------------------------ talking to KWin
fn call<A: serde::Serialize + DynamicType>(bus: &Connection, to: &str, path: &str, iface: &str, method: &str, args: &A) -> Option<zbus::Message> {
    bus.call_method(Some(to), path, Some(iface), method, args).ok()
}

fn scripting<A: serde::Serialize + DynamicType>(bus: &Connection, method: &str, args: &A) -> Option<zbus::Message> {
    call(bus, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", method, args)
}

/// Which KWin this is; another one after it restarted.
fn owner(bus: &Connection) -> Option<String> {
    call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetNameOwner", &("org.kde.KWin",))?.body().deserialize().ok()
}

/// Run a script inside KWin under this name. The file must stay until it ran.
fn load(bus: &Connection, name: &str, code: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(config::dir);
    let file = dir.join(format!("{name}.js"));
    std::fs::write(&file, code).ok()?;
    let id: i32 = scripting(bus, "loadScript", &(file.to_str()?, name))?.body().deserialize().ok()?;
    if id < 0 {
        let _ = std::fs::remove_file(file);
        return None;
    }
    scripting(bus, "start", &())?;
    Some(file)
}

struct Reply(Mutex<Sender<String>>);

#[zbus::interface(name = "org.gridlock.Reply")]
impl Reply {
    fn give(&self, text: String) {
        let _ = self.0.lock().unwrap().send(text);
    }
}

/// Run this in KWin and return what it passes to give().
fn eval(code: &str) -> Option<J> {
    static LINE: OnceLock<Option<(Connection, Mutex<Receiver<String>>)>> = OnceLock::new();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let (bus, answers) = LINE.get_or_init(|| {
        let (tx, rx) = channel();
        let bus = Builder::session().ok()?.serve_at("/org/gridlock/Reply", Reply(Mutex::new(tx))).ok()?
            .method_timeout(Duration::from_secs(3)).build().ok()?;
        Some((bus, Mutex::new(rx)))
    }).as_ref()?;
    let answers = answers.lock().unwrap();
    while answers.try_recv().is_ok() {} // a late one
    let name = format!("gridlock-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let give = format!("const give = v => callDBus('{}', '/org/gridlock/Reply', 'org.gridlock.Reply', 'Give', JSON.stringify(v));\n", bus.unique_name()?);
    let file = load(bus, &name, &(give + PLACE + code))?;
    let answer = answers.recv_timeout(Duration::from_secs(2)).ok();
    scripting(bus, "unloadScript", &(name,));
    let _ = std::fs::remove_file(file);
    serde_json::from_str(&answer?).ok()
}

// ------------------------------------------------------------------ screens and windows
/// A monitor in KWin's own coordinates. X11's differ when the screen is scaled.
#[derive(Clone)]
struct Screen {
    name: String,
    all: [f64; 4],
    work: Rect,
}

fn four(v: &J) -> Option<[f64; 4]> {
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?, v[3].as_f64()?])
}

/// Whole pixels, without leaving the area.
fn inner([x, y, w, h]: [f64; 4]) -> Rect {
    let (x0, y0) = (x.ceil() as i64, y.ceil() as i64);
    (x0, y0, (x + w).floor() as i64 - x0, (y + h).floor() as i64 - y0)
}

fn screens(look: &J) -> Vec<Screen> {
    let one = |s: &J| Some(Screen { name: s["name"].as_str()?.into(), all: four(&s["all"])?, work: inner(four(&s["work"])?) });
    look["screens"].as_array().into_iter().flatten().filter_map(one).collect()
}

fn screen_at(all: &[Screen], x: f64, y: f64) -> Option<&Screen> {
    let away = |s: &Screen| {
        let [sx, sy, w, h] = s.all;
        (sx - x).max(x - sx - w).max(0.) + (sy - y).max(y - sy - h).max(0.)
    };
    all.iter().min_by(|a, b| away(a).total_cmp(&away(b)))
}

/// From KWin's coordinates to X11's on the same monitor.
fn to_x11(s: &Screen, m: &Monitor, (x, y, w, h): Rect) -> Rect {
    let (sx, sy) = (m.width as f64 / s.all[2], m.height as f64 / s.all[3]);
    let px = |v: i64| (m.x as f64 + (v as f64 - s.all[0]) * sx).round() as i64;
    let py = |v: i64| (m.y as f64 + (v as f64 - s.all[1]) * sy).round() as i64;
    (px(x), py(y), px(x + w) - px(x), py(y + h) - py(y))
}

/// The monitor without panels, for our own windows.
pub fn work_area(m: &Monitor) -> Option<Rect> {
    static LAST: Mutex<Option<(Instant, Vec<Screen>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.as_ref().is_none_or(|(when, _)| when.elapsed() > Duration::from_secs(2)) {
        *last = Some((Instant::now(), screens(&eval(LOOK)?)));
    }
    let s = last.as_ref()?.1.iter().find(|s| s.name == m.name)?;
    Some(to_x11(s, m, s.work))
}

fn zones_on(cfg: &J, s: &Screen) -> Vec<Zone> {
    let settings = &cfg["settings"];
    layouts::resolve(&layouts::spec_for_monitor(cfg, &s.name), s.work, settings, cfg).unwrap_or_else(|e| {
        println!("bad layout for {} ({e}); using a 2x3 grid", s.name);
        layouts::resolve(&json!({"type": "grid", "rows": 2, "cols": 3}), s.work, settings, cfg).unwrap()
    })
}

/// Snap the active window to the zone chosen from its monitor's zones.
fn snap_active(cfg: &J, pick: impl Fn(&[Zone], f64, f64) -> Option<&Zone>) -> Result<(), String> {
    let look = eval(LOOK).ok_or("KWin did not answer")?;
    let [x, y, w, h] = four(&look["window"]["at"]).ok_or("no active window")?;
    let (cx, cy) = (x + w / 2., y + h / 2.);
    let all = screens(&look);
    let zones = zones_on(cfg, screen_at(&all, cx, cy).ok_or("no monitor")?);
    let z = pick(&zones, cx, cy).ok_or_else(|| format!("no such zone (layout has {})", zones.len()))?;
    let code = format!("const w = workspace.windowList().find(w => String(w.internalId) === {});\nif (w) place(w, {});\ngive(!!w);",
                       look["window"]["id"], json!([z.x, z.y, z.w, z.h]));
    if eval(&code) == Some(J::Bool(true)) { Ok(()) } else { Err("the window is gone".into()) }
}

pub fn snap(n: i64) -> Result<(), String> {
    snap_active(&config::load(), |zones, _, _| zones.iter().find(|z| z.index == n))
}

// ------------------------------------------------------------------ hotkeys
/// The number Qt has for a combination such as "ctrl+alt+Left".
fn qt_key(combo: &str) -> Option<i32> {
    let (mods, key) = hotkeys::split(combo);
    let bits = |m| match m { "shift" => 0x0200_0000, "ctrl" => 0x0400_0000, "alt" => 0x0800_0000, "super" => 0x1000_0000, _ => 0 };
    let special = ["Escape", "Tab", "", "BackSpace", "Return", "KP_Enter", "Insert", "Delete", "Pause", "Print", "Sys_Req", "Clear", "", "", "", "",
                   "Home", "End", "Left", "Up", "Right", "Down", "Prior", "Next"];
    let code = match hotkeys::keysym(key) {
        0 => return None,
        sym @ (0x20..=0x7e | 0xa0..=0xff) => char::from(sym as u8).to_uppercase().next()? as i32,
        sym @ 0xffbe..=0xffe0 => 0x0100_0030 + (sym - 0xffbe) as i32, // F1 to F35
        sym @ 0xffb0..=0xffb9 => 0x2000_0030 + (sym - 0xffb0) as i32, // the number pad
        _ if key == "Menu" => 0x0100_0055,
        _ => 0x0100_0000 + special.iter().position(|k| *k == key)? as i32,
    };
    Some(mods.split('+').map(bits).sum::<i32>() + code)
}

fn accel<A: serde::Serialize + DynamicType>(bus: &Connection, method: &str, args: &A) -> Option<zbus::Message> {
    call(bus, "org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel", method, args)
}

fn is_free(bus: &Connection, key: i32) -> bool {
    accel(bus, "isGlobalShortcutAvailable", &(key, SCRIPT)).and_then(|m| m.body().deserialize().ok()).unwrap_or(false)
}

fn own_bus() -> Option<&'static Connection> {
    static BUS: OnceLock<Option<Connection>> = OnceLock::new();
    BUS.get_or_init(|| Builder::session().ok()?.method_timeout(Duration::from_secs(3)).build().ok()).as_ref()
}

/// Hold back all of Plasma's hotkeys, ours included, while a new one is chosen.
pub fn pause_hotkeys(on: bool) {
    if let Some(bus) = own_bus() {
        accel(bus, "blockGlobalShortcuts", &(on,));
    }
}

pub fn combo_is_free(combo: &str) -> bool {
    match (own_bus(), qt_key(combo)) {
        (Some(bus), Some(key)) => is_free(bus, key),
        (_, key) => key.is_some(),
    }
}

// ------------------------------------------------------------------ Shift and Ctrl
/// The modifier keys, which KWin tells any Wayland program that asks. This is
/// the few messages needed for that, so no Wayland library is built in.
struct Modifiers {
    line: UnixStream,
    data: Vec<u8>,
    held: u16,
}

impl Modifiers {
    fn new() -> Option<Self> {
        let name = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
        let line = UnixStream::connect(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(name)).ok()?;
        line.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
        let mut m = Modifiers { line, data: vec![], held: 0 };
        m.send(1, 1, &[2])?; // display.get_registry as object 2
        m.send(1, 0, &[3])?; // display.sync as object 3: answered after the list
        let mut found = None;
        loop {
            let (object, kind, body) = match m.next() {
                Some(message) => message,
                None => {
                    m.fill()?;
                    continue;
                }
            };
            let word = |i: usize| body.get(i..i + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()));
            if object == 3 {
                break;
            }
            if (object, kind) == (2, 0) && body.get(8..30) == Some(b"org_kde_kwin_keystate\0") {
                found = Some((word(0)?, word(body.len() - 4)?));
            }
        }
        let (id, version) = found.filter(|f| f.1 >= 5)?; // before that, no Shift
        let mut text = [0u8; 24];
        text[..21].copy_from_slice(b"org_kde_kwin_keystate");
        let mut bind = vec![id, 22];
        bind.extend(text.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())));
        bind.extend([version.min(5), 4]);
        m.send(2, 0, &bind)?;
        m.send(4, 0, &[])?; // fetchStates
        m.line.set_nonblocking(true).ok()?;
        Some(m)
    }

    fn send(&mut self, object: u32, kind: u32, words: &[u32]) -> Option<()> {
        let size = 8 + 4 * words.len() as u32;
        let bytes: Vec<u8> = [object, size << 16 | kind].iter().chain(words).flat_map(|w| w.to_ne_bytes()).collect();
        self.line.write_all(&bytes).ok()
    }

    fn fill(&mut self) -> Option<()> {
        let mut b = [0; 4096];
        let n = self.line.read(&mut b).ok().filter(|n| *n > 0)?;
        self.data.extend(&b[..n]);
        Some(())
    }

    fn next(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        let word = |i: usize| self.data.get(i..i + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()));
        let (object, info) = (word(0)?, word(4)?);
        let size = (info >> 16) as usize;
        if size < 8 || self.data.len() < size {
            return None;
        }
        let whole: Vec<u8> = self.data.drain(..size).collect();
        Some((object, info & 0xffff, whole[8..].to_vec()))
    }

    /// What is held now, as X11 numbers it.
    fn held(&mut self) -> u16 {
        while self.fill().is_some() {}
        while let Some((object, kind, body)) = self.next() {
            if (object, kind, body.len()) == (4, 0, 8) {
                let mask = match body[if cfg!(target_endian = "little") { 0 } else { 3 }] {
                    3 => "alt",
                    4 => "ctrl",
                    5 => "shift",
                    6 => "super",
                    _ => continue,
                };
                let bit = mod_mask(mask).unwrap_or(0);
                let down = body[4..] != [0; 4];
                self.held = if down { self.held | bit } else { self.held & !bit };
            }
        }
        self.held
    }
}

/// Why windows do not snap, for shell::message().
pub fn problem() -> &'static str {
    static FINE: AtomicBool = AtomicBool::new(false);
    if !wayland() || FINE.load(Ordering::Relaxed) {
        return "";
    }
    let fine = Modifiers::new().is_some();
    FINE.store(fine, Ordering::Relaxed);
    if fine { "" } else { "plasma" }
}

// ------------------------------------------------------------------ the service
enum Message {
    Drag(J, Sender<J>),
    Hotkey(String),
}

struct Service(Mutex<Sender<Message>>);

#[zbus::interface(name = "org.gridlock.Plasma")]
impl Service {
    fn event(&self, what: String) -> String {
        let (tx, rx) = channel();
        let data = serde_json::from_str(&what).unwrap_or(J::Null);
        let _ = self.0.lock().unwrap().send(Message::Drag(data, tx));
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or(J::Null).to_string()
    }
}

struct Daemon {
    bus: Connection,
    x: X11,
    cfg: J,
    stamp: Option<(std::time::SystemTime, u64)>,
    modifiers: Option<Modifiers>, // on Wayland; X11 tells them itself
    activation: u16,
    multi: u16,
    hotkeys: hotkeys::Keys,
    screens: Vec<Screen>,
    zones: Vec<Vec<Zone>>, // of each screen
    overlays: Vec<Overlay>,
    pointer: Option<(f64, f64)>, // while a window is dragged
    active: bool,                // zones showing
    target: Option<Rect>,        // where the window would go
    let_go: Option<(Instant, Option<Rect>)>, // of the modifier, and the target then
    selected_on: String,
    selected: Vec<i64>,
}

impl Daemon {
    fn use_config(&mut self, cfg: J) {
        let s = &cfg["settings"];
        self.activation = mod_mask(config::text(s, "activation_modifier", "shift")).unwrap_or(1);
        self.multi = mod_mask(config::text(s, "multizone_modifier", "ctrl")).unwrap_or(4);
        let base = match config::text(s, "hotkey_modifier", "auto") {
            "auto" => KEYS,
            other => other,
        };
        let mut keys = hotkeys::current(&cfg, base);
        keys.retain(|(id, _)| hotkeys::is_global(id));
        self.cfg = cfg;
        if keys != self.hotkeys {
            self.release_hotkeys();
            self.hotkeys = keys;
            self.claim_hotkeys();
        }
    }

    fn reload(&mut self) {
        let stamp = config::stamp();
        if stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        match config::try_load() {
            Ok(cfg) => self.use_config(cfg),
            Err(e) => println!("{e}"), // half-edited: keep the old settings
        }
    }

    fn claim_hotkeys(&self) {
        let names: Vec<Key> = [hotkeys::snap(), hotkeys::moves(), hotkeys::layout()].into_iter().flatten().collect();
        let mut conflicts = vec![];
        for (id, combo) in self.hotkeys.iter().filter(|(_, c)| !c.is_empty()) {
            let Some(key) = qt_key(combo).filter(|k| is_free(&self.bus, *k)) else {
                conflicts.push(combo.clone());
                continue;
            };
            let name = names.iter().find(|k| k.id == *id).map_or("", |k| &k.name);
            let action = [SCRIPT, id, "GridLock", name];
            accel(&self.bus, "doRegister", &(&action[..],));
            // 2: in use now; 4: this key, not one Plasma remembers
            accel(&self.bus, "setShortcutKeys", &(&action[..], vec![([key, 0, 0, 0].to_vec(),)], 2u32 | 4));
        }
        config::write_hotkey_conflicts(&conflicts);
    }

    /// Leaves nothing behind in Plasma's list of shortcuts.
    fn release_hotkeys(&self) {
        for (id, _) in self.hotkeys.iter().filter(|(_, c)| !c.is_empty()) {
            accel(&self.bus, "unregister", &(SCRIPT, id));
        }
    }

    fn hotkey(&mut self, id: &str) {
        let done = match id.split_once('_') {
            Some(("snap", n)) => snap_active(&self.cfg, |zones, _, _| zones.iter().find(|z| z.index.to_string() == n)),
            Some(("move", dir)) => snap_active(&self.cfg, |zones, x, y| layouts::neighbor(zones, x, y, dir)),
            Some(("layout", n)) => self.apply_quick(n),
            _ => Ok(()),
        };
        if let Err(e) = done {
            println!("{id}: {e}");
        }
    }

    /// Apply layout number `key` to the monitor under the pointer.
    fn apply_quick(&mut self, key: &str) -> Result<(), String> {
        let spec = self.cfg["quick_keys"][key].clone();
        if spec.is_object() {
            let look = eval(LOOK).ok_or("KWin did not answer")?;
            let at = &look["pointer"];
            let all = screens(&look);
            let s = screen_at(&all, at[0].as_f64().unwrap_or(0.), at[1].as_f64().unwrap_or(0.)).ok_or("no monitor")?;
            self.cfg["applied"][&s.name] = spec;
            config::save(&self.cfg);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- dragging
    fn start_drag(&mut self) {
        // The panels or the monitors may have changed since the last one.
        self.screens = eval(LOOK).map(|l| screens(&l)).unwrap_or_default();
        self.zones = self.screens.iter().map(|s| zones_on(&self.cfg, s)).collect();
        let monitors = self.x.monitors();
        if self.overlays.iter().map(|o| &o.monitor).ne(&monitors) {
            std::mem::take(&mut self.overlays).into_iter().for_each(|o| o.destroy(&self.x));
            self.overlays = monitors.into_iter().filter_map(|m| Overlay::new(&self.x, m)).collect();
        }
    }

    /// Show the zones for what is held and pointed at now. Returns the target.
    fn update(&mut self) -> Option<Rect> {
        let (x, y) = self.pointer?;
        let held = match &mut self.modifiers {
            Some(m) => m.held(),
            None => self.x.pointer()?.mask,
        };
        if held & self.activation != self.activation {
            if self.active {
                self.let_go = Some((Instant::now(), self.target));
            }
            self.hide();
            return None;
        }
        let on = screen_at(&self.screens, x, y)?.name.clone();
        let i = self.screens.iter().position(|s| s.name == on)?;
        self.active = true;
        if on != self.selected_on {
            self.selected_on = on; // zone numbers are per monitor
            self.selected.clear();
        }
        // Over a panel counts as the nearest edge of the zones.
        let (wx, wy, ww, wh) = self.screens[i].work;
        let at = ((x as i64).min(wx + ww - 1).max(wx), (y as i64).min(wy + wh - 1).max(wy));
        let s = &self.cfg["settings"];
        let (lit, target) = layouts::select(&self.zones[i], s, at, held & self.multi != 0, &mut self.selected);
        for o in &mut self.overlays {
            let Some(k) = self.screens.iter().position(|s| s.name == o.monitor.name) else { continue };
            let there = |r| to_x11(&self.screens[k], &o.monitor, r);
            let zones: Vec<Zone> = self.zones[k].iter().map(|z| {
                let (x, y, w, h) = there(z.rect());
                Zone { index: z.index, x, y, w, h }
            }).collect();
            if k == i {
                o.show(&self.x, s, &zones, &lit, target.map(there));
            } else if config::flag(s, "show_on_all_monitors") {
                o.show(&self.x, s, &zones, &[], None);
            } else {
                o.hide(&self.x);
            }
        }
        self.target = target;
        target
    }

    fn hide(&mut self) {
        self.active = false;
        self.selected.clear();
        self.overlays.iter_mut().for_each(|o| o.hide(&self.x));
    }

    /// The answer for the script in KWin.
    fn drag(&mut self, what: &J) -> J {
        let at = what["x"].as_f64().zip(what["y"].as_f64());
        match what["kind"].as_str().unwrap_or("") {
            "start" => {
                self.pointer = at;
                self.let_go = None;
                self.start_drag();
                // With Shift both would show, ours a moment later.
                (self.activation == mod_mask("shift").unwrap_or(1)).into()
            }
            "move" => {
                self.pointer = self.pointer.and(at);
                self.update();
                self.active.into()
            }
            kind => {
                self.pointer = self.pointer.and(at);
                let mut target = self.update();
                let shown = self.active;
                // KWin can tell us a moment late, when Shift is up again too.
                if let (false, Some((when, last))) = (shown, self.let_go.take()) {
                    if when.elapsed() < Duration::from_millis(150) {
                        target = last;
                    }
                }
                self.hide();
                self.pointer = None;
                self.selected_on.clear();
                match target {
                    _ if kind == "cancel" => shown.into(),
                    Some((x, y, w, h)) => json!([x, y, w, h]),
                    None => J::Null,
                }
            }
        }
    }
}

/// Pass on Plasma's "this shortcut was pressed".
fn listen(bus: Connection, tx: Sender<Message>) {
    std::thread::spawn(move || {
        let path = format!("/component/{SCRIPT}");
        let Ok(proxy) = Proxy::new(&bus, "org.kde.kglobalaccel", path, "org.kde.kglobalaccel.Component") else { return };
        let Ok(pressed) = proxy.receive_signal("globalShortcutPressed") else { return };
        for m in pressed {
            if let Ok((_, id, _)) = m.body().deserialize::<(String, String, i64)>() {
                if tx.send(Message::Hotkey(id)).is_err() {
                    return;
                }
            }
        }
    });
}

pub fn run() -> Result<(), String> {
    let bad = |e: zbus::Error| format!("KWin could not be reached ({e}).");
    let (tx, rx) = channel();
    let bus = Builder::session().and_then(|b| b.serve_at("/org/gridlock/Plasma", Service(Mutex::new(tx.clone()))))
        .and_then(|b| b.name("org.gridlock.Plasma")).and_then(|b| b.method_timeout(Duration::from_secs(3)).build()).map_err(bad)?;
    // At login KWin may still be getting ready.
    let end = Instant::now() + Duration::from_secs(20);
    while eval(LOOK).is_none() {
        if Instant::now() > end || daemon::stopping() {
            return Err("KWin did not answer, so windows will not snap.".into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    // Just after installing, Plasma may not have read our menu entry yet.
    let end = Instant::now() + Duration::from_secs(20);
    let modifiers = loop {
        match Modifiers::new() {
            _ if !wayland() => break None,
            Some(m) => break Some(m),
            None if Instant::now() > end || daemon::stopping() => return Err(shell::message("plasma").into()),
            None => std::thread::sleep(Duration::from_millis(500)),
        }
    };
    accel(&bus, "blockGlobalShortcuts", &(false,)); // left by a crash
    listen(bus.clone(), tx);
    let mut d = Daemon {
        bus: bus.clone(), x: X11::new()?, cfg: J::Null, stamp: config::stamp(), modifiers, activation: 0, multi: 0, hotkeys: vec![],
        screens: vec![], zones: vec![], overlays: vec![], pointer: None, active: false, target: None, let_go: None, selected_on: String::new(), selected: vec![],
    };
    d.use_config(config::load());
    let code = PLACE.to_string() + include_str!("plasma.js");
    let mut kwin = owner(&bus);
    scripting(&bus, "unloadScript", &(SCRIPT,)); // left by a crash
    let file = load(&bus, SCRIPT, &code).ok_or("KWin did not accept GridLock's script.")?;
    let mut looked = Instant::now();
    println!("GridLock is snapping windows on Plasma.");
    while !daemon::stopping() {
        // The modifier can be pressed or let go while the mouse rests.
        let wait = if d.pointer.is_some() { 30 } else { 250 };
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Message::Drag(what, answer)) => {
                let _ = answer.send(d.drag(&what));
            }
            Ok(Message::Hotkey(id)) => d.hotkey(&id),
            Err(RecvTimeoutError::Timeout) => {
                d.update();
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        d.reload();
        // On X11 KWin can restart by itself, and forgets our script.
        if looked.elapsed() > Duration::from_secs(2) {
            looked = Instant::now();
            let now = owner(&bus);
            if now.is_some() && now != kwin && eval(LOOK).is_some() && load(&bus, SCRIPT, &code).is_some() {
                d.drag(&json!({"kind": "cancel"}));
                kwin = now;
            }
        }
        if d.pointer.is_none() && d.x.pointer().is_none() {
            break; // the desktop is gone
        }
    }
    d.hide();
    d.release_hotkeys();
    scripting(&bus, "unloadScript", &(SCRIPT,));
    let _ = std::fs::remove_file(file);
    Ok(())
}
