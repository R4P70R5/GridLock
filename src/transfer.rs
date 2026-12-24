//! Import and export layouts as FancyZones JSON files.
use crate::{config, layouts, profiles};
use serde_json::{Value as J, json};
use std::path::Path;

pub fn export(path: &Path, uuids: &[String]) -> Result<usize, String> {
    let mut chosen: Vec<J> = config::customs(&config::load()).iter()
        .filter(|l| uuids.iter().any(|u| l["uuid"] == **u)).cloned().collect();
    for lay in &mut chosen {
        // Our own extra; the grid itself is enough to edit it again.
        lay.as_object_mut().map(|l| l.shift_remove("editor"));
    }
    let text = serde_json::to_string_pretty(&json!({"custom-layouts": chosen})).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(chosen.len())
}

fn usable(entry: &J) -> bool {
    let zones = layouts::resolve(&profiles::custom_spec(entry), (0, 0, 1000, 1000), &json!({}), &json!({"custom_layouts": [entry]}));
    zones.is_ok_and(|z| !z.is_empty())
}

/// Add the layouts in a file. Returns the names added and the number skipped.
pub fn import(path: &Path) -> Result<(Vec<String>, usize), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("That file could not be read.\n\n{e}"))?;
    let mut data: J = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("That file could not be read.\n\n{e}"))?;
    // {"custom-layouts": [...]}, a bare list, or one layout
    if data["custom-layouts"].is_array() {
        data = data["custom-layouts"].take();
    } else if data["info"].is_object() {
        data = json!([data]);
    }
    let items = data.as_array().ok_or("That file has no layouts in it.")?;
    let (mut cfg, mut added) = (config::load(), vec![]);
    for item in items.iter().filter(|i| i["type"] == "grid" || i["type"] == "canvas") {
        let name = item["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Imported layout");
        let name = config::unique_name(&cfg, name);
        let entry = json!({"uuid": config::new_uuid(), "name": name, "type": item["type"], "info": item["info"]});
        if usable(&entry) {
            cfg["custom_layouts"].as_array_mut().unwrap().push(entry);
            added.push(name);
        }
    }
    if !added.is_empty() {
        config::save(&cfg);
    }
    Ok((added.clone(), items.len() - added.len()))
}
