//! Turn a layout and a monitor's work area into zones, and find the zones under
//! the pointer. gnome-extension/zones.js has the same math.
use crate::config::{find_custom, int};
use serde_json::{Value as J, json};
use std::collections::BTreeMap;

pub type Rect = (i64, i64, i64, i64);

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub index: i64, // from 1, as the overlay shows
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Zone {
    pub fn rect(&self) -> Rect {
        (self.x, self.y, self.w, self.h)
    }
    pub fn cx(&self) -> f64 {
        self.x as f64 + self.w as f64 / 2.0
    }
    pub fn cy(&self) -> f64 {
        self.y as f64 + self.h as f64 / 2.0
    }
    /// How far the point is outside the zone (0 when inside).
    pub fn distance(&self, px: i64, py: i64) -> i64 {
        [self.x - px, px - (self.x + self.w - 1), self.y - py, py - (self.y + self.h - 1), 0].into_iter().max().unwrap()
    }
}

/// Round the edges, not the sizes, so neighbors share an exact boundary.
fn zone(index: i64, x0: f64, y0: f64, x1: f64, y1: f64) -> Zone {
    let r = |v: f64| v.round_ties_even() as i64;
    Zone { index, x: r(x0), y: r(y0), w: r(x1) - r(x0), h: r(y1) - r(y0) }
}

type Area = (f64, f64, f64, f64);

fn grid(area: Area, rows: i64, cols: i64, gap: f64) -> Vec<Zone> {
    let (ax, ay, aw, ah) = area;
    let cw = (aw - gap * (cols - 1) as f64) / cols as f64;
    let ch = (ah - gap * (rows - 1) as f64) / rows as f64;
    (0..rows * cols)
        .map(|i| {
            let x = ax + (i % cols) as f64 * (cw + gap);
            let y = ay + (i / cols) as f64 * (ch + gap);
            zone(i + 1, x, y, x + cw, y + ch)
        })
        .collect()
}

/// N equally sized centered zones, cascaded.
fn focus(area: Area, n: i64) -> Vec<Zone> {
    let (ax, ay, aw, ah) = area;
    let (zw, zh) = ((aw * 0.7).trunc(), (ah * 0.7).trunc());
    // a 50 px cascade, tightened when it would not fit in the area
    let step = 50f64.min((((aw - zw).min(ah - zh)) / (n - 1).max(1) as f64).trunc());
    let total = step * (n - 1) as f64;
    let x0 = ax + ((aw - zw - total) / 2.0).floor();
    let y0 = ay + ((ah - zh - total) / 2.0).floor();
    (0..n)
        .map(|i| {
            let d = i as f64 * step;
            Zone { index: i + 1, x: (x0 + d) as i64, y: (y0 + d) as i64, w: zw as i64, h: zh as i64 }
        })
        .collect()
}

/// Split into columns, or rows, by percentage.
fn split(area: Area, pcts: &[f64], gap: f64, columns: bool) -> Vec<Zone> {
    let (ax, ay, aw, ah) = area;
    let avail = if columns { aw } else { ah } - gap * (pcts.len() - 1) as f64;
    let (sum, mut at) = (pcts.iter().sum::<f64>(), if columns { ax } else { ay });
    let mut out = vec![];
    for (i, p) in pcts.iter().enumerate() {
        let size = avail * p / sum;
        let i = i as i64 + 1;
        out.push(if columns { zone(i, at, ay, at + size, ay + ah) } else { zone(i, ax, at, ax + aw, at + size) });
        at += size + gap;
    }
    out
}

/// A dominant center zone with others beside it.
fn priority(area: Area, n: i64, gap: f64) -> Vec<Zone> {
    let halves = |z: &Zone| split((z.x as f64, z.y as f64, z.w as f64, z.h as f64), &[50., 50.], gap, false);
    let mut out = match n {
        ..=1 => vec![zone(1, area.0, area.1, area.0 + area.2, area.1 + area.3)],
        2 => split(area, &[60., 40.], gap, true),
        3 => split(area, &[25., 50., 25.], gap, true),
        _ => {
            let c = split(area, &[22., 56., 22.], gap, true);
            let mut v = if n == 4 { vec![c[0].clone()] } else { halves(&c[0]) };
            v.push(c[1].clone());
            v.extend(halves(&c[2]));
            v
        }
    };
    for (i, z) in out.iter_mut().enumerate() {
        z.index = i as i64 + 1;
    }
    out
}

/// Cells that share an id in the map form one zone.
fn custom_grid(area: Area, info: &J, gap: f64) -> Option<Vec<Zone>> {
    let (rows, cols) = (info["rows"].as_u64()? as usize, info["columns"].as_u64()? as usize);
    if rows == 0 || cols == 0 {
        return None;
    }
    let edges = |key: &str, n: usize, start: f64, size: f64| -> Option<Vec<(f64, f64)>> {
        let mut p: Vec<f64> = info[key].as_array().map(|a| a.iter().filter_map(J::as_f64).collect()).unwrap_or_default();
        if p.is_empty() {
            p = vec![(10000 / n) as f64; n];
        }
        let sum: f64 = p.iter().sum();
        if p.len() < n || sum == 0.0 {
            return None;
        }
        let (avail, mut at, mut out) = (size - gap * (n - 1) as f64, start, vec![]);
        for v in &p[..n] {
            let s = avail * v / sum;
            out.push((at, s));
            at += s + gap;
        }
        Some(out)
    };
    let xs = edges("columns-percentage", cols, area.0, area.2)?;
    let ys = edges("rows-percentage", rows, area.1, area.3)?;
    let mut bounds: BTreeMap<i64, [usize; 4]> = BTreeMap::new();
    for r in 0..rows {
        for c in 0..cols {
            let b = bounds.entry(info["cell-child-map"].get(r)?.get(c)?.as_i64()?).or_insert([c, r, c, r]);
            *b = [b[0].min(c), b[1].min(r), b[2].max(c), b[3].max(r)];
        }
    }
    Some(
        bounds
            .values()
            .enumerate()
            .map(|(i, &[c0, r0, c1, r1])| zone(i as i64 + 1, xs[c0].0, ys[r0].0, xs[c1].0 + xs[c1].1, ys[r1].0 + ys[r1].1))
            .collect(),
    )
}

/// Scale zones drawn for one screen size to this one.
fn custom_canvas(area: Area, info: &J) -> Option<Vec<Zone>> {
    let (ax, ay, aw, ah) = area;
    let size = |key: &str, or: f64| info[key].as_f64().filter(|v| *v != 0.0).unwrap_or(or);
    let (sx, sy) = (aw / size("ref-width", aw), ah / size("ref-height", ah));
    info["zones"]
        .as_array()?
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let (x, y, w, h) = (z["X"].as_f64()?, z["Y"].as_f64()?, z["width"].as_f64()?, z["height"].as_f64()?);
            Some(zone(i as i64 + 1, ax + x * sx, ay + y * sy, ax + (x + w) * sx, ay + (y + h) * sy))
        })
        .collect()
}

/// The zones of `spec`, such as {"type": "grid", "rows": 2, "cols": 3} or
/// {"type": "custom", "uuid": "{...}"}, in this work area.
pub fn resolve(spec: &J, area: Rect, settings: &J, cfg: &J) -> Result<Vec<Zone>, String> {
    let (outer, gap) = (int(settings, "outer_gap", 0) as f64, int(settings, "zone_gap", 0) as f64);
    let area = (area.0 as f64 + outer, area.1 as f64 + outer, area.2 as f64 - 2. * outer, area.3 as f64 - 2. * outer);
    // Limits only keep a damaged file from asking for millions of zones.
    let n = |key: &str, default| int(spec, key, default).clamp(1, 100);
    Ok(match spec["type"].as_str().unwrap_or("grid") {
        "columns" => grid(area, 1, n("count", 3), gap),
        "rows" => grid(area, n("count", 3), 1, gap),
        "grid" => grid(area, n("rows", 2), n("cols", 2), gap),
        "focus" => focus(area, n("count", 3)),
        "priority" => priority(area, n("count", 3), gap),
        "custom" => {
            let key = spec["uuid"].as_str().or(spec["name"].as_str()).unwrap_or("");
            let lay = find_custom(cfg, key).ok_or_else(|| format!("custom layout not found: {spec}"))?;
            let zones = if lay["type"] == "grid" { custom_grid(area, &lay["info"], gap) } else { custom_canvas(area, &lay["info"]) };
            zones.ok_or("this layout is damaged")?
        }
        other => return Err(format!("unknown layout type: {other:?}")),
    })
}

pub fn spec_for_monitor(cfg: &J, monitor: &str) -> J {
    let a = &cfg["applied"];
    [&a[monitor], &a["default"]].into_iter().find(|s| s.is_object()).cloned().unwrap_or_else(|| json!({"type": "grid", "rows": 2, "cols": 2}))
}

// ------------------------------------------------------------------ hovering
/// Zone under the point, or the nearest one if the point is in a gap or against
/// the screen edge.
pub fn zone_at<'a>(zones: &'a [Zone], settings: &J, px: i64, py: i64) -> Option<&'a Zone> {
    let reach = 20.max(int(settings, "outer_gap", 0)).max(int(settings, "zone_gap", 0));
    zones.iter().min_by_key(|z| z.distance(px, py)).filter(|z| z.distance(px, py) <= reach)
}

/// The zone at the point plus the ones it touches there: two along a shared
/// edge, up to four around a corner.
pub fn zones_near(zones: &[Zone], settings: &J, px: i64, py: i64) -> Vec<i64> {
    let Some(base) = zone_at(zones, settings, px, py) else { return vec![] };
    // Small zones keep a middle where only they are selected.
    let reach = int(settings, "merge_distance", 40).min(base.w.div_euclid(4)).min(base.h.div_euclid(4));
    // Overlapping (canvas/focus) zones are not merged.
    let beside = |z: &Zone| z.x >= base.x + base.w || base.x >= z.x + z.w || z.y >= base.y + base.h || base.y >= z.y + z.h;
    let near = zones.iter().filter(|z| z.index != base.index && beside(z) && z.distance(px, py) <= reach);
    std::iter::once(base.index).chain(near.map(|z| z.index)).collect()
}

pub fn bounding_rect(zones: &[Zone], chosen: &[i64]) -> Option<Rect> {
    let c: Vec<&Zone> = zones.iter().filter(|z| chosen.contains(&z.index)).collect();
    let (x0, y0) = (c.iter().map(|z| z.x).min()?, c.iter().map(|z| z.y).min()?);
    let (x1, y1) = (c.iter().map(|z| z.x + z.w).max()?, c.iter().map(|z| z.y + z.h).max()?);
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// Every zone the window will cover.
pub fn covered(zones: &[Zone], (x, y, w, h): Rect) -> Vec<i64> {
    zones.iter().filter(|z| z.x >= x && z.y >= y && z.x + z.w <= x + w && z.y + z.h <= y + h).map(|z| z.index).collect()
}

/// Update the chosen zones for the pointer; `add` keeps the earlier ones. Returns
/// the zones to light up and where the window would go.
pub fn select(zones: &[Zone], settings: &J, (px, py): (i64, i64), add: bool, chosen: &mut Vec<i64>) -> (Vec<i64>, Option<Rect>) {
    if !add {
        *chosen = zones_near(zones, settings, px, py);
    } else if let Some(z) = zone_at(zones, settings, px, py) {
        if !chosen.contains(&z.index) {
            chosen.push(z.index);
        }
    }
    let target = bounding_rect(zones, chosen);
    let mut lit = chosen.clone();
    if let (Some(t), true) = (target, lit.len() > 1) {
        lit.extend(covered(zones, t));
    }
    (lit, target)
}

/// The next zone in that direction from the one nearest (wx, wy).
pub fn neighbor<'a>(zones: &'a [Zone], wx: f64, wy: f64, direction: &str) -> Option<&'a Zone> {
    let least = |a: f64, b: f64| a.total_cmp(&b);
    let cur = zones.iter().min_by(|a, b| least((a.cx() - wx).powi(2) + (a.cy() - wy).powi(2), (b.cx() - wx).powi(2) + (b.cy() - wy).powi(2)))?;
    let sideways = matches!(direction, "left" | "right");
    let ahead = |z: &&Zone| match direction {
        "left" => z.cx() < cur.cx() - 1.,
        "right" => z.cx() > cur.cx() + 1.,
        "up" => z.cy() < cur.cy() - 1.,
        _ => z.cy() > cur.cy() + 1.,
    };
    let far = |z: &Zone| {
        let (dx, dy) = ((z.cx() - cur.cx()).abs(), (z.cy() - cur.cy()).abs());
        if sideways { (dx, dy) } else { (dy, dx) }
    };
    zones.iter().filter(ahead).min_by(|a, b| least(far(a).0, far(b).0).then(least(far(a).1, far(b).1))).or(Some(cur))
}
