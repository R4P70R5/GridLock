//! The desktop as our own windows see it: plain X11, or GNOME on Wayland, where
//! the extension answers instead. Our windows use X11 there too (Xwayland), at
//! a scale that may differ from GNOME's, so its sizes are converted.
use crate::layouts::Rect;
use crate::{plasma, shell};
use crate::x11::{Monitor, X11};
use serde_json::Value as J;

pub struct Desk {
    pub x: X11,
    wayland: bool, // GNOME
    plasma: bool,
}

impl Desk {
    pub fn new() -> Result<Self, String> {
        Ok(Desk { x: X11::new()?, wayland: shell::wayland(), plasma: plasma::here() })
    }

    fn pairs(&self) -> Vec<(Monitor, Option<J>)> {
        let mut mine = self.x.monitors();
        mine.sort_by_key(|m| (m.x, m.y));
        let mut theirs = shell::state()["monitors"].as_array().cloned().unwrap_or_default();
        theirs.sort_by_key(|m| (m["x"].as_i64(), m["y"].as_i64()));
        let same = mine.len() == theirs.len();
        let mut theirs = theirs.into_iter();
        mine.into_iter().map(|m| (m, if same { theirs.next() } else { None })).collect()
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        if !self.wayland {
            return self.x.monitors();
        }
        let mut out: Vec<Monitor> = self.pairs().into_iter().map(|(mut m, t)| {
            if let Some(t) = t {
                m.name = t["name"].as_str().unwrap_or("").into();
                m.primary = t["primary"] == true;
            }
            m
        }).collect();
        out.sort_by_key(|m| !m.primary);
        out
    }

    pub fn work_area(&self, mon: &Monitor) -> Rect {
        let scaled = |m: &Monitor, t: &J| {
            let n = |v: &J| v.as_f64();
            let (sx, sy) = (m.width as f64 / n(&t["width"])?, m.height as f64 / n(&t["height"])?);
            let w = &t["work"];
            let r = |v: f64| v.round_ties_even() as i64;
            Some((r(m.x as f64 + (n(&w[0])? - n(&t["x"])?) * sx), r(m.y as f64 + (n(&w[1])? - n(&t["y"])?) * sy),
                  r(n(&w[2])? * sx), r(n(&w[3])? * sy)))
        };
        if self.wayland {
            for (m, t) in self.pairs() {
                if let Some(t) = t.filter(|t| t["name"] == *mon.name) {
                    if let Some(r) = scaled(&m, &t) {
                        return r;
                    }
                }
            }
        }
        if self.plasma {
            if let Some(r) = plasma::work_area(mon) {
                return r;
            }
        }
        self.x.work_area(mon)
    }

    pub fn hotkey_modifier(&self, setting: &str) -> String {
        match setting {
            "auto" if self.wayland => shell::GNOME_KEYS.into(),
            "auto" if self.plasma => plasma::KEYS.into(),
            _ => self.x.hotkey_modifier(setting),
        }
    }

    pub fn combo_is_free(&self, combo: &str) -> bool {
        if self.wayland {
            shell::combo_is_free(combo)
        } else if self.plasma {
            plasma::combo_is_free(combo)
        } else {
            self.x.combo_is_free(combo)
        }
    }

    /// Start or stop catching every key press, for choosing a new hotkey.
    pub fn listen(&self, on: bool) {
        if self.wayland {
            shell::pause_hotkeys(on);
        }
        if self.plasma {
            plasma::pause_hotkeys(on);
        }
        if on {
            self.x.key_events(); // drop anything old
        }
        self.x.grab_keyboard(on);
    }

    /// Bring our own window to the front. False while it is not there yet: the
    /// desktop may need a moment to notice a new window.
    pub fn present(&self) -> bool {
        let Some(w) = self.x.own_window() else { return false };
        if self.x.active_window() == Some(w) {
            return true;
        }
        if self.wayland {
            shell::present();
        } else {
            self.x.activate(w);
        }
        false
    }
}
