//! X11: monitors, moving windows, the pointer and hotkeys. All geometry is in
//! absolute pixels on the root window.
use crate::hotkeys;
use crate::layouts::Rect;
use std::cell::RefCell;
use std::collections::HashMap;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const CTRL: u16 = 1 << 2;
const SHIFT: u16 = 1;
const ALT: u16 = 1 << 3; // Mod1
const SUPER: u16 = 1 << 6; // Mod4
const HOTKEY_MODS: u16 = SHIFT | CTRL | ALT | SUPER;
/// CapsLock and NumLock, which must not matter.
const LOCKS: [u16; 4] = [0, 1 << 1, 1 << 4, 1 << 1 | 1 << 4];
const BUTTON1: u16 = 1 << 8;

/// Mask for a modifier or a combination such as "ctrl+alt".
pub fn mod_mask(name: &str) -> Option<u16> {
    name.to_lowercase().split('+').try_fold(0, |mask, part| {
        Some(mask | match part {
            "shift" => SHIFT,
            "ctrl" | "control" => CTRL,
            "alt" => ALT,
            "super" | "win" | "meta" => SUPER,
            "" | "none" => 0,
            _ => return None,
        })
    })
}

fn mods_text(state: u16) -> String {
    let on = |m: u16| state & m != 0;
    let list = [("super", on(SUPER)), ("ctrl", on(CTRL)), ("alt", on(ALT)), ("shift", on(SHIFT))];
    list.iter().filter(|m| m.1).map(|m| m.0).collect::<Vec<_>>().join("+")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub name: String,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub primary: bool,
}

impl Monitor {
    pub fn rect(&self) -> Rect {
        (self.x, self.y, self.width, self.height)
    }
}

#[derive(Clone, Copy)]
pub struct Pointer {
    pub x: i64,
    pub y: i64,
    pub mask: u16, // buttons and modifiers
}

impl Pointer {
    pub fn button1(&self) -> bool {
        self.mask & BUTTON1 != 0
    }
}

/// Keyboard mapping: which symbols each key gives.
struct Keyboard {
    first: u8,
    per: usize,
    syms: Vec<u32>,
}

pub type Extents = (i64, i64, i64, i64);

pub struct X11 {
    pub conn: RustConnection,
    pub root: Window,
    pub screen: usize,
    atoms: RefCell<HashMap<String, Atom>>,
    keyboard: RefCell<Keyboard>,
}

fn read_keyboard(conn: &RustConnection) -> Option<Keyboard> {
    let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let r = conn.get_keyboard_mapping(first, last - first + 1).ok()?.reply().ok()?;
    Some(Keyboard { first, per: r.keysyms_per_keycode as usize, syms: r.keysyms })
}

impl X11 {
    pub fn new() -> Result<Self, String> {
        let bad = |e: &dyn std::fmt::Display| format!("GridLock needs a graphical desktop ({e}).");
        let (conn, screen) = x11rb::connect(None).map_err(|e| bad(&e))?;
        let root = conn.setup().roots[screen].root;
        let keyboard = RefCell::new(read_keyboard(&conn).ok_or_else(|| bad(&"no keyboard"))?);
        Ok(X11 { conn, root, screen, atoms: Default::default(), keyboard })
    }

    pub fn atom(&self, name: &str) -> Atom {
        if let Some(a) = self.atoms.borrow().get(name) {
            return *a;
        }
        let a = self.conn.intern_atom(false, name.as_bytes()).ok().and_then(|c| c.reply().ok()).map_or(0, |r| r.atom);
        self.atoms.borrow_mut().insert(name.into(), a);
        a
    }

    fn prop(&self, win: Window, name: &str) -> Option<GetPropertyReply> {
        let p = self.conn.get_property(false, win, self.atom(name), AtomEnum::ANY, 0, 1 << 20).ok()?.reply().ok()?;
        (p.type_ != 0).then_some(p)
    }

    fn numbers(&self, win: Window, name: &str) -> Vec<u32> {
        self.prop(win, name).and_then(|p| Some(p.value32()?.collect())).unwrap_or_default()
    }

    // ---------------------------------------------------------------- monitors
    pub fn monitors(&self) -> Vec<Monitor> {
        let list = self.conn.randr_get_monitors(self.root, true).ok().and_then(|c| c.reply().ok());
        let mut out: Vec<Monitor> = list.iter().flat_map(|l| &l.monitors).enumerate().map(|(i, m)| {
            let name = self.conn.get_atom_name(m.name).ok().and_then(|c| c.reply().ok());
            Monitor {
                name: name.map_or(format!("mon{i}"), |n| String::from_utf8_lossy(&n.name).into()),
                x: m.x.into(), y: m.y.into(), width: m.width.into(), height: m.height.into(), primary: m.primary,
            }
        }).collect();
        if out.is_empty() {
            let (_, _, width, height) = self.whole();
            out.push(Monitor { name: "screen".into(), x: 0, y: 0, width, height, primary: true });
        }
        out
    }

    fn whole(&self) -> Rect {
        let g = self.conn.get_geometry(self.root).ok().and_then(|c| c.reply().ok());
        g.map_or((0, 0, 1920, 1080), |g| (0, 0, g.width.into(), g.height.into()))
    }

    /// The monitor without panels.
    pub fn work_area(&self, m: &Monitor) -> Rect {
        let wa: Vec<i64> = self.numbers(self.root, "_NET_WORKAREA").into_iter().map(i64::from).collect();
        let (wx, wy, ww, wh) = if wa.len() >= 4 { (wa[0], wa[1], wa[2], wa[3]) } else { self.whole() };
        let (x0, y0) = (m.x.max(wx), m.y.max(wy));
        let (x1, y1) = ((m.x + m.width).min(wx + ww), (m.y + m.height).min(wy + wh));
        if x1 <= x0 || y1 <= y0 { m.rect() } else { (x0, y0, x1 - x0, y1 - y0) }
    }

    pub fn monitor_at(&self, px: i64, py: i64) -> Monitor {
        let mut all = self.monitors();
        let i = all.iter().position(|m| m.x <= px && px < m.x + m.width && m.y <= py && py < m.y + m.height);
        all.swap_remove(i.unwrap_or(0))
    }

    // ---------------------------------------------------------------- windows
    pub fn active_window(&self) -> Option<Window> {
        self.numbers(self.root, "_NET_ACTIVE_WINDOW").first().copied().filter(|w| *w != 0)
    }

    /// The managed window belonging to this process.
    pub fn own_window(&self) -> Option<Window> {
        let list = self.numbers(self.root, "_NET_CLIENT_LIST");
        list.into_iter().rev().find(|w| self.numbers(*w, "_NET_WM_PID").first() == Some(&std::process::id()))
    }

    /// (left, right, top, bottom) from the client to the visible edge. Negative
    /// for apps that draw their own title bar: their window includes an
    /// invisible shadow that lies outside the visible edge.
    pub fn frame_extents(&self, win: Window) -> Extents {
        let four = |name| {
            let v = self.numbers(win, name);
            (v.len() >= 4).then(|| (v[0] as i32 as i64, v[1] as i32 as i64, v[2] as i32 as i64, v[3] as i32 as i64))
        };
        if let Some((l, r, t, b)) = four("_GTK_FRAME_EXTENTS").filter(|e| *e != (0, 0, 0, 0)) {
            return (-l, -r, -t, -b);
        }
        four("_NET_FRAME_EXTENTS").unwrap_or_else(|| {
            self.message(win, "_NET_REQUEST_FRAME_EXTENTS", [0; 5]);
            let _ = self.conn.flush();
            four("_NET_FRAME_EXTENTS").unwrap_or_default()
        })
    }

    /// Absolute geometry of the window with its decorations.
    pub fn frame_geometry(&self, win: Window) -> Rect {
        let read = || {
            let g = self.conn.get_geometry(win).ok()?.reply().ok()?;
            let at = self.conn.translate_coordinates(win, self.root, 0, 0).ok()?.reply().ok()?;
            let (l, r, t, b) = self.frame_extents(win);
            Some((at.dst_x as i64 - l, at.dst_y as i64 - t, g.width as i64 + l + r, g.height as i64 + t + b))
        };
        read().unwrap_or_default()
    }

    fn message(&self, win: Window, kind: &str, data: [i64; 5]) {
        // negative coordinates travel as two's complement
        let ev = ClientMessageEvent::new(32, win, self.atom(kind), data.map(|v| v as u32));
        let _ = self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev);
    }

    pub fn activate(&self, win: Window) {
        self.message(win, "_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0]);
        let _ = self.conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        let _ = self.conn.flush();
    }

    /// Place the window so that its visible frame fills the rectangle. Returns
    /// the extents used: an app may change them just after being unmaximized, in
    /// which case it should be placed again.
    pub fn move_resize_frame(&self, win: Window, (x, y, w, h): Rect) -> Extents {
        let state = |n: &str| self.atom(&format!("_NET_WM_STATE_{n}")) as i64;
        self.message(win, "_NET_WM_STATE", [0, state("MAXIMIZED_HORZ"), state("MAXIMIZED_VERT"), 2, 0]);
        self.message(win, "_NET_WM_STATE", [0, state("FULLSCREEN"), 0, 2, 0]);
        let _ = self.conn.flush();
        let e = self.frame_extents(win);
        // static gravity; x, y, width and height are given; from a "pager"
        let flags = 10 | 0xf << 8 | 2 << 12;
        self.message(win, "_NET_MOVERESIZE_WINDOW", [flags, x + e.0, y + e.2, (w - e.0 - e.1).max(1), (h - e.2 - e.3).max(1)]);
        let _ = self.conn.flush();
        e
    }

    /// Cover this monitor, panels included.
    pub fn cover(&self, win: Window, m: &Monitor) {
        self.message(win, "_NET_MOVERESIZE_WINDOW", [10 | 0xf << 8 | 2 << 12, m.x, m.y, m.width, m.height]);
        self.message(win, "_NET_WM_STATE", [1, self.atom("_NET_WM_STATE_FULLSCREEN") as i64, 0, 2, 0]);
        let _ = self.conn.flush();
    }

    // ---------------------------------------------------------------- pointer
    /// None when the connection to the desktop is gone.
    pub fn pointer(&self) -> Option<Pointer> {
        let q = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some(Pointer { x: q.root_x.into(), y: q.root_y.into(), mask: q.mask.into() })
    }

    pub fn wm_name(&self) -> String {
        let Some(&w) = self.numbers(self.root, "_NET_SUPPORTING_WM_CHECK").first() else { return String::new() };
        self.prop(w, "_NET_WM_NAME").map(|p| String::from_utf8_lossy(&p.value).into()).unwrap_or_default()
    }

    // ---------------------------------------------------------------- hotkeys
    /// Resolve "auto". GNOME (and Cinnamon, built on the same code) keeps Super
    /// for its overview, and Plasma for its task bar and tiling.
    pub fn hotkey_modifier(&self, setting: &str) -> String {
        if setting != "auto" {
            return setting.into();
        }
        let wm = self.wm_name().to_lowercase();
        let taken = ["gnome", "mutter", "muffin", "kwin"].iter().any(|n| wm.contains(n));
        if taken { "ctrl+alt" } else { "super" }.into()
    }

    /// The key that gives this symbol with the fewest modifiers.
    pub fn keycode(&self, sym: u32) -> Option<u8> {
        let k = self.keyboard.borrow();
        let hits = k.syms.iter().enumerate().filter(|(_, s)| sym != 0 && **s == sym).map(|(i, _)| (i % k.per, i / k.per));
        hits.min().map(|(_, key)| k.first + key as u8)
    }

    /// The combination a key press stands for; "" for a bare modifier.
    pub fn pressed(&self, code: u8, state: u16) -> String {
        let k = self.keyboard.borrow();
        // The key itself, whatever Shift would turn it into.
        let sym = (code.checked_sub(k.first)).and_then(|i| k.syms.get(i as usize * k.per)).copied().unwrap_or(0);
        if (0xffe1..=0xffee).contains(&sym) || [0xfe03, 0xff7f].contains(&sym) {
            return String::new();
        }
        hotkeys::join(&mods_text(state), hotkeys::key_name(sym))
    }

    /// Read the keyboard layout again. True if it has changed.
    pub fn refresh_keyboard(&self) -> bool {
        let Some(new) = read_keyboard(&self.conn) else { return false };
        let changed = new.syms != self.keyboard.borrow().syms;
        *self.keyboard.borrow_mut() = new;
        changed
    }

    /// False if another program already has this combination.
    pub fn grab_key(&self, code: u8, mask: u16) -> bool {
        let mut ok = true;
        for lock in LOCKS {
            let r = self.conn.grab_key(true, self.root, ModMask::from(mask | lock), code, GrabMode::ASYNC, GrabMode::ASYNC);
            ok &= r.is_ok_and(|c| c.check().is_ok()) || lock != 0;
        }
        ok
    }

    pub fn combo_is_free(&self, combo: &str) -> bool {
        let (mods, key) = hotkeys::split(combo);
        let (Some(code), Some(mask)) = (self.keycode(hotkeys::keysym(key)), mod_mask(mods)) else { return false };
        let free = self.grab_key(code, mask);
        for lock in LOCKS {
            let _ = self.conn.ungrab_key(code, self.root, ModMask::from(mask | lock));
        }
        let _ = self.conn.sync();
        free
    }

    pub fn ungrab_all_keys(&self) {
        let _ = self.conn.ungrab_key(0u8, self.root, ModMask::ANY);
        let _ = self.conn.flush();
    }

    /// Key presses since the last call, as (key, modifiers), and whether the
    /// keyboard layout may have changed.
    pub fn key_events(&self) -> (Vec<(u8, u16)>, bool) {
        let (mut keys, mut remapped) = (vec![], false);
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::KeyPress(e) => keys.push((e.detail, u16::from(e.state) & HOTKEY_MODS)),
                Event::MappingNotify(e) => remapped |= e.request != Mapping::POINTER,
                _ => {}
            }
        }
        (keys, remapped)
    }

    /// Take the whole keyboard, so a new hotkey can be pressed without anything
    /// else reacting to it.
    pub fn grab_keyboard(&self, on: bool) -> bool {
        let ok = if on {
            let r = self.conn.grab_keyboard(false, self.root, 0u32, GrabMode::ASYNC, GrabMode::ASYNC);
            r.ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.status == GrabStatus::SUCCESS)
        } else {
            self.conn.ungrab_keyboard(0u32).is_ok()
        };
        let _ = self.conn.flush();
        ok
    }
}
