//! Every shortcut: its name, default and the user's choice. A combination is
//! text such as "super+ctrl+1": modifiers, then an X key name. Only changed ones
//! are stored; "" there means switched off.
use crate::keysyms::{BY_NAME, BY_SYM};
use serde_json::Value as J;

pub const MODIFIERS: [&str; 4] = ["super", "ctrl", "alt", "shift"]; // the order shown

pub struct Key {
    pub id: String,
    pub name: String,
}

fn keys(list: &[(&str, &str)]) -> Vec<Key> {
    list.iter().map(|(i, n)| Key { id: i.to_string(), name: n.to_string() }).collect()
}

pub fn snap() -> Vec<Key> {
    (1..10).map(|n| Key { id: format!("snap_{n}"), name: format!("Snap to zone {n}") }).collect()
}
pub fn moves() -> Vec<Key> {
    keys(&[
        ("move_left", "Move to the zone on the left"),
        ("move_right", "Move to the zone on the right"),
        ("move_up", "Move to the zone above"),
        ("move_down", "Move to the zone below"),
    ])
}
pub fn layout() -> Vec<Key> {
    (1..10).map(|n| Key { id: format!("layout_{n}"), name: format!("Apply layout {n}") }).collect()
}
pub fn editor() -> Vec<Key> {
    keys(&[
        ("editor_columns", "Split into columns"),
        ("editor_rows", "Split into rows"),
        ("editor_merge", "Merge at the divider"),
        ("editor_equalize", "Equalize zones"),
        ("editor_delete", "Delete the selected zone (canvas)"),
        ("editor_menu", "Shrink or open the menu"),
        ("editor_save", "Save layout"),
        ("editor_cancel", "Close without saving"),
    ])
}

pub fn is_global(id: &str) -> bool {
    !id.starts_with("editor_")
}

/// Every combination of modifiers, fewest first.
pub fn mod_choices() -> Vec<String> {
    let mut all: Vec<Vec<&str>> =
        (0..16).map(|n| MODIFIERS.iter().enumerate().filter(|(i, _)| n >> i & 1 == 1).map(|(_, m)| *m).collect()).collect();
    all.sort_by_key(Vec::len);
    all.iter().map(|c| c.join("+")).collect()
}

/// `base` is the modifier for zone keys. "a|b" uses `b` for moving.
fn default_for(id: &str, base: &str) -> String {
    let (base, mv) = base.split_once('|').unwrap_or((base, base));
    let (kind, arg) = id.split_once('_').unwrap();
    match (kind, arg) {
        ("snap", n) => join(base, n),
        ("move", d) => join(mv, &format!("{}{}", d[..1].to_uppercase(), &d[1..])),
        ("layout", n) => format!("super+ctrl+alt+{n}"),
        (_, "columns") => "shift+v".into(),
        (_, "rows") => "shift+h".into(),
        (_, "merge") => "shift+d".into(),
        (_, "equalize") => "shift+e".into(),
        (_, "delete") => "Delete".into(),
        (_, "menu") => "m".into(),
        (_, "save") => "ctrl+s".into(),
        _ => "Escape".into(),
    }
}

/// (id, combination) of every shortcut, in order.
pub type Keys = Vec<(String, String)>;

pub fn defaults(base: &str) -> Keys {
    [snap(), moves(), layout(), editor()].into_iter().flatten().map(|k| (k.id.clone(), default_for(&k.id, base))).collect()
}

pub fn current(cfg: &J, base: &str) -> Keys {
    let mine = &cfg["hotkeys"];
    defaults(base).into_iter().map(|(id, d)| (mine[&id].as_str().map(String::from).unwrap_or(d), id)).map(|(c, id)| (id, c)).collect()
}

pub fn get<'a>(keys: &'a Keys, id: &str) -> &'a str {
    keys.iter().find(|(i, _)| i == id).map_or("", |(_, c)| c)
}

/// "super+ctrl+1" -> ("super+ctrl", "1")
pub fn split(combo: &str) -> (&str, &str) {
    combo.rsplit_once('+').unwrap_or(("", combo))
}

pub fn join(mods: &str, key: &str) -> String {
    if key.is_empty() || mods.is_empty() { key.into() } else { format!("{mods}+{key}") }
}

/// Only known modifiers, in the usual order.
pub fn clean_mods(text: &str) -> String {
    let t = text.to_lowercase();
    MODIFIERS.into_iter().filter(|m| t.split('+').any(|p| p == *m)).collect::<Vec<_>>().join("+")
}

pub fn keysym(name: &str) -> u32 {
    BY_NAME.binary_search_by_key(&name, |k| k.0).map_or(0, |i| BY_NAME[i].1)
}

pub fn key_name(sym: u32) -> &'static str {
    BY_SYM.binary_search_by_key(&sym, |k| k.0).map_or("", |i| BY_SYM[i].1)
}

/// For people: "Super+Ctrl+1".
pub fn label(combo: &str) -> String {
    if combo.is_empty() {
        return "off".into();
    }
    let (mods, key) = split(combo);
    let shown = match (key, keysym(key)) {
        ("Prior", _) => "Page Up".into(),
        ("Next", _) => "Page Down".into(),
        ("BackSpace", _) => "Backspace".into(),
        ("Return", _) => "Enter".into(),
        ("space", _) => "Space".into(),
        ("Escape", _) => "Esc".into(),
        (k, _) if k.starts_with("XF86_") => k[5..].into(),
        (_, s @ 0x21..=0xff) => char::from(s as u8).to_uppercase().to_string(),
        (k, _) => k.to_string(),
    };
    let mut parts: Vec<String> = mods.split('+').filter(|m| !m.is_empty()).map(|m| m[..1].to_uppercase() + &m[1..]).collect();
    parts.push(shown);
    parts.join("+")
}

/// What would stop these combinations from working, in plain words.
pub fn problems(keys: &Keys) -> Vec<String> {
    let names: Vec<Key> = [snap(), moves(), layout(), editor()].into_iter().flatten().collect();
    let name = |id: &str| names.iter().find(|k| k.id == id).map_or("", |k| &k.name);
    let mut out = vec![];
    for global in [true, false] {
        let mut seen: Vec<(&str, &str)> = vec![];
        for (id, combo) in keys.iter().filter(|(i, c)| is_global(i) == global && !c.is_empty()) {
            match seen.iter().find(|(c, _)| c == combo) {
                Some((_, first)) => out.push(format!("{} is used for both “{}” and “{}”.", label(combo), name(first), name(id))),
                None => seen.push((combo, id)),
            }
            let (mods, key) = split(combo);
            let typing = (0x20..0x100).contains(&keysym(key))
                || ["Return", "Tab", "BackSpace", "Delete", "Escape", "Left", "Right", "Up", "Down", "Home", "End", "Prior", "Next"].contains(&key);
            if global && typing && ["", "shift"].contains(&mods) {
                out.push(format!(
                    "“{}” needs Super, Ctrl or Alt. {} alone would stop that key working in your other apps.",
                    name(id),
                    label(combo)
                ));
            }
        }
    }
    out
}
