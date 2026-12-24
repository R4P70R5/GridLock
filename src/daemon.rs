//! The snapping service on X11. It polls the pointer; once the active window is
//! really being moved with the button down and the modifier is held, it shows
//! the zones and snaps on release. Clicks, text selection and resizing never
//! count as a drag, and the window manager keeps handling the drag itself.
use crate::layouts::{self, Rect, Zone};
use crate::overlay::Overlay;
use crate::x11::{Extents, Monitor, Pointer, X11, mod_mask};
use crate::{config, hotkeys, shell};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use x11rb::protocol::xproto::Window;

struct Placed {
    win: Window,
    rect: Rect,
    extents: Extents,
    until: Instant,
}

struct Daemon {
    x: X11,
    cfg: J,
    stamp: Option<(std::time::SystemTime, u64)>,
    activation: u16,
    multi: u16,
    hotkeys: hotkeys::Keys,
    keymap: HashMap<(u8, u16), String>,
    conflicts: Vec<String>,
    active: bool,                          // zones showing
    suspect: Option<(Window, Rect)>,       // window that may be being dragged
    moving: bool,                          // it really is
    placed: Option<Placed>,
    selected_on: String,                   // monitor `selected` refers to
    selected: Vec<i64>,
    zones: HashMap<String, Vec<Zone>>,
    overlays: Vec<Overlay>,
}

impl Daemon {
    fn new(x: X11, cfg: J) -> Self {
        let mut d = Daemon {
            x, cfg: J::Null, stamp: config::stamp(), activation: 0, multi: 0, hotkeys: vec![], keymap: HashMap::new(),
            conflicts: vec![], active: false, suspect: None, moving: false, placed: None, selected_on: String::new(),
            selected: vec![], zones: HashMap::new(), overlays: vec![],
        };
        d.use_config(cfg);
        d.grab_hotkeys();
        d.sync_overlays();
        d
    }

    /// True if the hotkeys changed.
    fn use_config(&mut self, cfg: J) -> bool {
        let s = &cfg["settings"];
        self.activation = mod_mask(config::text(s, "activation_modifier", "shift")).unwrap_or(1);
        self.multi = mod_mask(config::text(s, "multizone_modifier", "ctrl")).unwrap_or(4);
        let mut keys = hotkeys::current(&cfg, &self.x.hotkey_modifier(config::text(s, "hotkey_modifier", "auto")));
        keys.retain(|(id, _)| hotkeys::is_global(id));
        self.cfg = cfg;
        let changed = keys != self.hotkeys;
        self.hotkeys = keys;
        changed
    }

    /// Re-read the settings if they changed, so edits take effect at once.
    fn reload(&mut self) {
        let stamp = config::stamp();
        if stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        match config::try_load() {
            Ok(cfg) => {
                self.zones.clear();
                if self.use_config(cfg) {
                    self.x.ungrab_all_keys();
                    self.grab_hotkeys();
                }
            }
            Err(e) => println!("{e}"), // half-edited: keep the old settings
        }
    }

    fn sync_overlays(&mut self) {
        let mons = self.x.monitors();
        let (keep, gone) = std::mem::take(&mut self.overlays).into_iter().partition(|o| mons.contains(&o.monitor));
        self.overlays = keep;
        gone.into_iter().for_each(|o: Overlay| o.destroy(&self.x));
        for m in mons {
            if !self.overlays.iter().any(|o| o.monitor == m) {
                self.overlays.extend(Overlay::new(&self.x, m));
            }
        }
    }

    // ---------------------------------------------------------------- keys
    fn grab_hotkeys(&mut self) {
        self.keymap.clear();
        self.conflicts.clear();
        for (id, combo) in self.hotkeys.iter().filter(|(_, c)| !c.is_empty()) {
            let (mods, key) = hotkeys::split(combo);
            match (self.x.keycode(hotkeys::keysym(key)), mod_mask(mods)) {
                (Some(code), Some(mask)) if self.x.grab_key(code, mask) => {
                    self.keymap.insert((code, mask), id.clone());
                }
                _ => self.conflicts.push(combo.clone()),
            }
        }
        config::write_hotkey_conflicts(&self.conflicts);
    }

    fn handle_keys(&mut self) {
        let (pressed, remapped) = self.x.key_events();
        for key in pressed {
            let id = self.keymap.get(&key).cloned().unwrap_or_default();
            match id.split_once('_') {
                Some(("snap", n)) => self.snap_active(|zones, _| zones.iter().find(|z| z.index.to_string() == n)),
                Some(("move", dir)) => self.snap_active(|zones, (x, y)| layouts::neighbor(zones, x, y, dir)),
                Some((_, n)) => self.apply_quick(n),
                None => {}
            }
        }
        if remapped && self.x.refresh_keyboard() {
            self.x.ungrab_all_keys();
            self.grab_hotkeys();
        }
    }

    /// Apply layout number `key` to the monitor under the pointer.
    fn apply_quick(&mut self, key: &str) {
        let (spec, Some(ptr)) = (self.cfg["quick_keys"][key].clone(), self.x.pointer()) else { return };
        if spec.is_object() {
            let mon = self.x.monitor_at(ptr.x, ptr.y);
            self.cfg["applied"][&mon.name] = spec;
            config::save(&self.cfg);
            self.zones.clear();
        }
    }

    fn snap_active(&mut self, pick: impl Fn(&[Zone], (f64, f64)) -> Option<&Zone>) {
        let Some(win) = self.x.active_window() else { return };
        self.zones.clear(); // the work area may have changed
        let (x, y, w, h) = self.x.frame_geometry(win);
        let mon = self.x.monitor_at(x + w / 2, y + h / 2);
        let zones = self.zones_for(&mon);
        if let Some(z) = pick(&zones, (x as f64 + w as f64 / 2., y as f64 + h as f64 / 2.)) {
            self.place(win, z.rect());
            self.x.activate(win);
        }
    }

    // ---------------------------------------------------------------- helpers
    fn zones_for(&mut self, mon: &Monitor) -> Vec<Zone> {
        if let Some(z) = self.zones.get(&mon.name) {
            return z.clone();
        }
        let (area, s) = (self.x.work_area(mon), &self.cfg["settings"]);
        let spec = layouts::spec_for_monitor(&self.cfg, &mon.name);
        let zones = layouts::resolve(&spec, area, s, &self.cfg).unwrap_or_else(|e| {
            println!("bad layout for {} ({e}); using a 2x3 grid", mon.name);
            layouts::resolve(&json!({"type": "grid", "rows": 2, "cols": 3}), area, s, &self.cfg).unwrap()
        });
        self.zones.insert(mon.name.clone(), zones.clone());
        zones
    }

    fn place(&mut self, win: Window, rect: Rect) {
        let extents = self.x.move_resize_frame(win, rect);
        self.placed = Some(Placed { win, rect, extents, until: Instant::now() + Duration::from_secs(1) });
    }

    /// Re-place a window whose shadow or border changed after snapping, as
    /// happens when an app is unmaximized by the snap.
    fn settle(&mut self, ptr: Pointer) {
        let Some(p) = &mut self.placed else { return };
        if ptr.button1() || Instant::now() > p.until {
            self.placed = None;
        } else if self.x.frame_extents(p.win) != p.extents {
            p.extents = self.x.move_resize_frame(p.win, p.rect);
        }
    }

    // ---------------------------------------------------------------- dragging
    /// False when the desktop is gone.
    fn tick(&mut self) -> bool {
        self.reload();
        self.handle_keys();
        let Some(ptr) = self.x.pointer() else { return false };
        self.settle(ptr);
        if !ptr.button1() {
            if self.active {
                self.drop_window(ptr);
            }
            self.reset_drag();
            return true;
        }
        if !self.moving {
            self.moving = self.window_moved();
            if !self.moving {
                return true;
            }
            self.zones.clear();
            self.sync_overlays();
        }
        // Checked every time: the modifier can be pressed or let go mid-drag.
        if ptr.mask & self.activation == self.activation {
            self.active = true;
            self.update_drag(ptr);
        } else if self.active {
            self.hide_zones();
        }
        true
    }

    /// True once the active window changes position but not size while the
    /// button is held. A click moves nothing; a resize changes the size.
    fn window_moved(&mut self) -> bool {
        let Some(win) = self.x.active_window() else { return false };
        let now = self.x.frame_geometry(win);
        match self.suspect.replace((win, now)) {
            Some((w, old)) if w == win => (old.2, old.3) == (now.2, now.3) && (old.0, old.1) != (now.0, now.1),
            _ => false,
        }
    }

    fn update_drag(&mut self, ptr: Pointer) {
        let mon = self.x.monitor_at(ptr.x, ptr.y);
        let zones = self.zones_for(&mon);
        // Over a panel or dock counts as the nearest edge of the zones.
        let (wx, wy, ww, wh) = self.x.work_area(&mon);
        let (px, py) = (ptr.x.min(wx + ww - 1).max(wx), ptr.y.min(wy + wh - 1).max(wy));
        if mon.name != self.selected_on {
            self.selected_on = mon.name.clone(); // zone numbers are per monitor
            self.selected.clear();
        }
        let s = self.cfg["settings"].clone();
        if ptr.mask & self.multi == 0 {
            self.selected = layouts::zones_near(&zones, &s, px, py);
        } else if let Some(z) = layouts::zone_at(&zones, &s, px, py) {
            if !self.selected.contains(&z.index) {
                self.selected.push(z.index);
            }
        }
        let target = layouts::bounding_rect(&zones, &self.selected);
        let mut lit = self.selected.clone();
        if let (Some(t), true) = (target, lit.len() > 1) {
            lit.extend(layouts::covered(&zones, t));
        }
        let mut overlays = std::mem::take(&mut self.overlays);
        for o in &mut overlays {
            if o.monitor.name == mon.name {
                o.show(&self.x, &s, &zones, &lit, target);
            } else if config::flag(&s, "show_on_all_monitors") {
                let theirs = self.zones_for(&o.monitor);
                o.show(&self.x, &s, &theirs, &[], None);
            } else {
                o.hide(&self.x);
            }
        }
        self.overlays = overlays;
    }

    fn drop_window(&mut self, ptr: Pointer) {
        self.update_drag(ptr); // where it was dropped, not where it was before
        let mon = self.x.monitor_at(ptr.x, ptr.y);
        let rect = layouts::bounding_rect(&self.zones_for(&mon), &self.selected);
        if let (Some(rect), Some((win, _))) = (rect, self.suspect) {
            self.place(win, rect);
            self.x.activate(win);
        }
    }

    fn hide_zones(&mut self) {
        self.active = false;
        self.selected.clear();
        self.overlays.iter_mut().for_each(|o| o.hide(&self.x));
    }

    fn reset_drag(&mut self) {
        self.hide_zones();
        self.moving = false;
        self.suspect = None;
        self.selected_on.clear();
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// At login, let the window manager claim its own hotkeys first; which one it is
/// also decides our defaults.
fn wait_for_wm(x: &X11) {
    let end = Instant::now() + Duration::from_secs(20);
    let mut waited = false;
    while x.wm_name().is_empty() && Instant::now() < end && !STOP.load(Ordering::Relaxed) {
        waited = true;
        std::thread::sleep(Duration::from_millis(200));
    }
    if waited {
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn run() -> Result<(), String> {
    if shell::wayland() {
        println!("{}", shell::start_and_report());
        return Ok(());
    }
    if !config::acquire_daemon_lock() {
        println!("daemon already running (pid {}) — exiting", config::daemon_pid().unwrap_or(0));
        return Ok(());
    }
    for sig in [libc::SIGTERM, libc::SIGINT] {
        unsafe { libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    let x = X11::new()?;
    wait_for_wm(&x);
    let mut d = Daemon::new(x, config::load());
    let s = &d.cfg["settings"];
    let every = Duration::from_millis(config::int(s, "snap_poll_ms", 60).clamp(5, 1000) as u64);
    println!("GridLock daemon running.");
    println!("  Drag a window while holding '{}' to snap it to a zone.", config::text(s, "activation_modifier", "shift"));
    println!("  Hold '{}' too to span multiple zones.", config::text(s, "multizone_modifier", "ctrl"));
    println!("  {} snaps the active window to zone 1, {} to zone 2, and so on.",
             hotkeys::label(hotkeys::get(&d.hotkeys, "snap_1")), hotkeys::label(hotkeys::get(&d.hotkeys, "snap_2")));
    if !d.conflicts.is_empty() {
        let taken: Vec<String> = d.conflicts.iter().map(|c| hotkeys::label(c)).collect();
        println!("  NOTE: these hotkeys are already taken by the desktop:\n        {}", taken.join(", "));
        println!("        Choose others in Settings > Hotkeys.");
    }
    println!("  Ctrl-C to quit.");
    while !STOP.load(Ordering::Relaxed) && d.tick() {
        std::thread::sleep(every);
    }
    d.reset_drag();
    d.x.ungrab_all_keys();
    Ok(())
}
