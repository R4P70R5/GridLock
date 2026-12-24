//! Layout profiles: templates, names and edits.
use crate::config::{self, customs, find_custom, name_of};
use serde_json::{Value as J, json};

pub const GRID_TIP: &str = "Split the screen into zones that always fill it edge to edge, with no gaps or overlaps. Best for most layouts.";
pub const CANVAS_TIP: &str = "Draw zones of any size, anywhere on the screen. They can overlap or leave parts of the screen empty.";

pub fn templates() -> Vec<(String, J)> {
    let n = |name: &str, kind: &str, count: i64| (name.to_string(), json!({"type": kind, "count": count}));
    let grid = |name: &str, r: i64, c: i64| (name.to_string(), json!({"type": "grid", "rows": r, "cols": c}));
    vec![
        n("Two columns", "columns", 2),
        n("Three columns", "columns", 3),
        n("Two rows", "rows", 2),
        n("Three rows", "rows", 3),
        grid("2×2 grid", 2, 2),
        grid("2×3 grid", 2, 3),
        n("Two focus", "focus", 2),
        n("Three focus", "focus", 3),
    ]
}

pub fn custom_spec(lay: &J) -> J {
    json!({"type": "custom", "uuid": lay["uuid"]})
}

pub fn own_layouts(cfg: &J) -> Vec<(String, J)> {
    customs(cfg).iter().map(|l| (name_of(l).to_string(), custom_spec(l))).collect()
}

/// (name, spec) of every template and custom layout.
pub fn all_layouts(cfg: &J) -> Vec<(String, J)> {
    templates().into_iter().chain(own_layouts(cfg)).collect()
}

pub fn applied(cfg: &J, monitor: &str) -> J {
    crate::layouts::spec_for_monitor(cfg, monitor)
}

pub fn same(a: &J, b: &J) -> bool {
    if a["type"] == "custom" { b["type"] == "custom" && a["uuid"] == b["uuid"] } else { a == b }
}

pub fn spec_label(cfg: &J, spec: &J) -> String {
    if let Some((name, _)) = templates().into_iter().find(|(_, t)| t == spec) {
        return name;
    }
    match spec["type"].as_str().unwrap_or("") {
        "grid" => format!("grid {}x{}", spec["rows"], spec["cols"]),
        "custom" => find_custom(cfg, spec["uuid"].as_str().or(spec["name"].as_str()).unwrap_or(""))
            .map_or("custom (missing)".into(), |l| name_of(l).into()),
        kind => format!("{kind} {}", spec["count"]),
    }
}

fn list(cfg: &mut J) -> &mut Vec<J> {
    cfg["custom_layouts"].as_array_mut().expect("config::load makes sure of it")
}

pub fn duplicate(cfg: &mut J, uuid: &str) {
    if let Some(mut lay) = find_custom(cfg, uuid).cloned() {
        lay["uuid"] = config::new_uuid().into();
        lay["name"] = config::unique_name(cfg, &format!("{} copy", name_of(&lay))).into();
        list(cfg).push(lay);
    }
}

pub fn rename(cfg: &mut J, uuid: &str, name: &str) {
    if let Some(lay) = list(cfg).iter_mut().find(|l| l["uuid"] == uuid) {
        lay["name"] = name.into();
    }
}

/// Remove a custom layout and everything that refers to it.
pub fn delete(cfg: &mut J, uuid: &str) {
    list(cfg).retain(|l| l["uuid"] != uuid);
    let gone = |v: &J| v["type"] == "custom" && v["uuid"] == uuid;
    if let Some(applied) = cfg["applied"].as_object_mut() {
        applied.values_mut().filter(|v| gone(v)).for_each(|v| *v = json!({"type": "grid", "rows": 2, "cols": 3}));
    }
    if let Some(quick) = cfg["quick_keys"].as_object_mut() {
        quick.retain(|_, v| !gone(v));
    }
}

/// Add a layout from the editor, or replace the one with that name.
pub fn store(cfg: &mut J, name: &str, kind: &str, info: J, tree: Option<J>, apply_to: Option<&str>) {
    let all = list(cfg);
    let at = all.iter().position(|l| name_of(l).to_lowercase() == name.to_lowercase()).unwrap_or_else(|| {
        all.push(json!({"uuid": config::new_uuid(), "name": name}));
        all.len() - 1
    });
    let lay = all[at].as_object_mut().expect("found by its name");
    lay.insert("type".into(), kind.into());
    lay.insert("info".into(), info);
    lay.shift_remove("editor");
    if let Some(tree) = tree {
        lay.insert("editor".into(), json!({"tree": tree}));
    }
    let spec = custom_spec(&all[at]);
    if let Some(monitor) = apply_to {
        cfg["applied"][monitor] = spec;
    }
}
