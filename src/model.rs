//! What the editor edits. Everything is in fractions (0 to 1) of the work area.
//!   Grid:   splits within splits; every line can be dragged, every leaf is a zone.
//!   Canvas: free rectangles.
use serde_json::{Value as J, json};

pub const MIN: f64 = 0.04; // smallest zone
pub type R = [f64; 4]; // x, y, width, height

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Leaf,
    /// `v`: a vertical line, so the two parts are side by side.
    Split { v: bool, pos: f64, a: Box<Node>, b: Box<Node> },
}
use Node::Leaf;

/// Which way to go at each split to reach a node: false = first part.
pub type Path = Vec<bool>;

pub struct Line {
    pub path: Path,
    pub rect: R,
    pub v: bool,
    pub pos: f64,
}

fn split(v: bool, pos: f64, a: Node, b: Node) -> Node {
    Node::Split { v, pos, a: a.into(), b: b.into() }
}

fn even(v: bool, n: i64, each: &Node) -> Node {
    if n <= 1 { each.clone() } else { split(v, 1.0 / n as f64, each.clone(), even(v, n - 1, each)) }
}

/// Split a rectangle at a line.
fn cut(r: R, v: bool, pos: f64) -> (R, R) {
    let i = if v { 0 } else { 1 };
    let (mut a, mut b) = (r, r);
    a[i + 2] = r[i + 2] * pos;
    b[i] = r[i] + a[i + 2];
    b[i + 2] = r[i + 2] - a[i + 2];
    (a, b)
}

pub struct Grid(pub Node);

impl Grid {
    pub fn from_spec(spec: &J) -> Self {
        let n = |k: &str, d| crate::config::int(spec, k, d).clamp(1, 30);
        let (rows, cols) = match spec["type"].as_str().unwrap_or("") {
            "grid" => (n("rows", 2), n("cols", 2)),
            "columns" => (1, n("count", 3)),
            "rows" => (n("count", 3), 1),
            _ => (1, 3),
        };
        Grid(even(false, rows, &even(true, cols, &Leaf)))
    }

    /// Open a saved grid: from our own tree if it has one, otherwise by finding
    /// the splits in the FancyZones cell map.
    pub fn from_layout(lay: &J) -> Result<Self, String> {
        if let Some(tree) = lay["editor"]["tree"].as_object() {
            fn read(d: &J) -> Option<Node> {
                if d["leaf"] == true {
                    return Some(Leaf);
                }
                Some(split(d["o"] == "v", d["p"].as_f64()?.clamp(0.0, 1.0), read(&d["a"])?, read(&d["b"])?))
            }
            if let Some(root) = read(&J::Object(tree.clone())) {
                return Ok(Grid(root));
            }
        }
        let info = &lay["info"];
        let list = |v: &J| -> Vec<f64> { v.as_array().into_iter().flatten().filter_map(J::as_f64).collect() };
        let cells: Vec<Vec<f64>> = info["cell-child-map"].as_array().into_iter().flatten().map(list).collect();
        let (rows, cols) = (cells.len(), cells.first().map_or(0, Vec::len));
        let shares = |key: &str, n: usize| {
            let p = list(&info[key]);
            if p.len() == n && p.iter().sum::<f64>() > 0.0 { p } else { vec![1.0; n] }
        };
        let (rp, cp) = (shares("rows-percentage", rows), shares("columns-percentage", cols));
        if cols == 0 || cells.iter().any(|r| r.len() != cols) {
            return Err("This layout is damaged.".into());
        }
        type Span = (usize, usize);
        fn build(cells: &[Vec<f64>], rp: &[f64], cp: &[f64], (r0, r1): Span, (c0, c1): Span) -> Option<Node> {
            if (r0..r1).all(|r| (c0..c1).all(|c| cells[r][c] == cells[r0][c0])) {
                return Some(Leaf);
            }
            let share = |p: &[f64], from: usize, at: usize, to: usize| p[from..at].iter().sum::<f64>() / p[from..to].iter().sum::<f64>();
            // a cut is possible where no zone spans it
            if let Some(c) = (c0 + 1..c1).find(|&c| (r0..r1).all(|r| cells[r][c - 1] != cells[r][c])) {
                let part = |s| build(cells, rp, cp, (r0, r1), s);
                return Some(split(true, share(cp, c0, c, c1), part((c0, c))?, part((c, c1))?));
            }
            let r = (r0 + 1..r1).find(|&r| (c0..c1).all(|c| cells[r - 1][c] != cells[r][c]))?;
            let part = |s| build(cells, rp, cp, s, (c0, c1));
            Some(split(false, share(rp, r0, r, r1), part((r0, r))?, part((r, r1))?))
        }
        build(&cells, &rp, &cp, (0, rows), (0, cols)).map(Grid).ok_or("Its zones interlock, so they can't be edited as splits.".into())
    }

    /// The zones in reading order, and the lines, deepest first.
    pub fn layout(&self) -> (Vec<(Path, R)>, Vec<Line>) {
        fn walk(n: &Node, path: Path, rect: R, leaves: &mut Vec<(Path, R)>, lines: &mut Vec<Line>) {
            let Node::Split { v, pos, a, b } = n else { return leaves.push((path, rect)) };
            let (ra, rb) = cut(rect, *v, *pos);
            let next = |side| [path.clone(), vec![side]].concat();
            walk(a, next(false), ra, leaves, lines);
            walk(b, next(true), rb, leaves, lines);
            lines.push(Line { path, rect, v: *v, pos: *pos });
        }
        let (mut leaves, mut lines) = (vec![], vec![]);
        walk(&self.0, vec![], [0., 0., 1., 1.], &mut leaves, &mut lines);
        (leaves, lines)
    }

    fn at(&mut self, path: &[bool]) -> &mut Node {
        path.iter().fold(&mut self.0, |n, second| match n {
            Node::Split { a, b, .. } => if *second { b } else { a },
            Leaf => n,
        })
    }

    pub fn split_zone(&mut self, path: &[bool], v: bool) {
        *self.at(path) = split(v, 0.5, Leaf, Leaf);
    }

    /// Turn everything on both sides of a line into one zone.
    pub fn merge(&mut self, path: &[bool]) {
        *self.at(path) = Leaf;
    }

    /// Move a line to this place on the screen.
    pub fn drag(&mut self, line: &Line, to: f64) {
        let i = if line.v { 0 } else { 1 };
        let at = if line.rect[i + 2] > 0.0 { (to - line.rect[i]) / line.rect[i + 2] } else { 0.5 };
        if let Node::Split { pos, .. } = self.at(&line.path) {
            *pos = at.clamp(MIN, 1.0 - MIN);
        }
    }

    /// Give every zone the same area: at each split, the parts get space in
    /// proportion to how many zones they hold.
    pub fn equalize(&mut self) {
        fn count(n: &mut Node) -> f64 {
            let Node::Split { pos, a, b, .. } = n else { return 1.0 };
            let (na, nb) = (count(a), count(b));
            *pos = na / (na + nb);
            na + nb
        }
        count(&mut self.0);
    }

    pub fn tree(&self) -> J {
        fn write(n: &Node) -> J {
            match n {
                Leaf => json!({"leaf": true}),
                Node::Split { v, pos, a, b } => json!({"o": if *v { "v" } else { "h" }, "p": pos, "a": write(a), "b": write(b)}),
            }
        }
        write(&self.0)
    }

    /// As a FancyZones grid: rows, columns and which zone each cell belongs to.
    pub fn info(&self, spacing: i64) -> J {
        let leaves = self.layout().0;
        let edges = |i: usize| {
            let mut e: Vec<i64> = leaves.iter().flat_map(|(_, r)| [r[i], r[i] + r[i + 2]]).map(|v| (v * 1e6).round() as i64).collect();
            e.sort();
            e.dedup();
            e
        };
        let (xs, ys) = (edges(0), edges(1));
        let shares = |e: &[i64]| {
            let total = (e[e.len() - 1] - e[0]) as f64;
            let mut p: Vec<i64> = e.windows(2).map(|w| ((w[1] - w[0]) as f64 / total * 10000.).round_ties_even() as i64).collect();
            *p.last_mut().unwrap() += 10000 - p.iter().sum::<i64>(); // rounding ends up in the last one
            p
        };
        let mut order: Vec<usize> = vec![];
        let map: Vec<Vec<usize>> = ys.windows(2).map(|y| {
            xs.windows(2).map(|x| {
                let (cx, cy) = ((x[0] + x[1]) as f64 / 2e6, (y[0] + y[1]) as f64 / 2e6);
                let inside = |r: &R| r[0] <= cx && cx < r[0] + r[2] && r[1] <= cy && cy < r[1] + r[3];
                let leaf = leaves.iter().position(|(_, r)| inside(r)).unwrap_or(0);
                order.iter().position(|l| *l == leaf).unwrap_or_else(|| {
                    order.push(leaf);
                    order.len() - 1
                })
            }).collect()
        }).collect();
        json!({"rows": ys.len() - 1, "columns": xs.len() - 1, "rows-percentage": shares(&ys), "columns-percentage": shares(&xs),
               "cell-child-map": map, "show-spacing": true, "spacing": spacing, "sensitivity-radius": 20})
    }
}

pub struct Canvas(pub Vec<R>);

impl Canvas {
    pub fn from_layout(lay: Option<&J>) -> Self {
        let read = |lay: &J| -> Option<Vec<R>> {
            let info = &lay["info"];
            let size = |k: &str| info[k].as_f64().filter(|v| *v > 0.0).unwrap_or(1.0);
            let (w, h) = (size("ref-width"), size("ref-height"));
            let zones = info["zones"].as_array()?.iter();
            zones.map(|z| Some([z["X"].as_f64()? / w, z["Y"].as_f64()? / h, z["width"].as_f64()? / w, z["height"].as_f64()? / h])).collect()
        };
        Canvas(lay.filter(|l| l["type"] == "canvas").and_then(read)
            .unwrap_or_else(|| vec![[0., 0., 0.5, 1.], [0.5, 0., 0.5, 0.5], [0.5, 0.5, 0.5, 0.5]]))
    }

    pub fn add(&mut self, r: R) -> usize {
        self.0.push(r);
        self.0.len() - 1
    }

    /// Tile all zones evenly over the screen.
    pub fn equalize(&mut self) {
        let n = self.0.len();
        let cols = (n as f64).sqrt().ceil().max(1.0) as usize;
        let (w, h) = (1.0 / cols as f64, 1.0 / n.div_ceil(cols).max(1) as f64);
        for (i, z) in self.0.iter_mut().enumerate() {
            *z = [(i % cols) as f64 * w, (i / cols) as f64 * h, w, h];
        }
    }

    pub fn info(&self, w: i64, h: i64) -> J {
        // round edges, not sizes, so touching zones stay touching
        let px = |v: f64, size: i64| (v * size as f64).round_ties_even() as i64;
        let zones: Vec<J> = self.0.iter().map(|z| {
            let (x, y) = (px(z[0], w), px(z[1], h));
            json!({"X": x, "Y": y, "width": px(z[0] + z[2], w) - x, "height": px(z[1] + z[3], h) - y})
        }).collect();
        json!({"ref-width": w, "ref-height": h, "zones": zones, "sensitivity-radius": 20})
    }
}

/// Drag one of the eight handles of a zone, clockwise from the top left.
pub fn resize(z: &mut R, handle: usize, x: f64, y: f64) {
    let (mut l, mut t, mut r, mut b) = (z[0], z[1], z[0] + z[2], z[1] + z[3]);
    match handle {
        0 | 6 | 7 => l = x.min(r - MIN),
        2..=4 => r = x.max(l + MIN),
        _ => {}
    }
    match handle {
        0..=2 => t = y.min(b - MIN),
        4..=6 => b = y.max(t + MIN),
        _ => {}
    }
    *z = [l, t, r - l, b - t];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_edits() {
        let mut g = Grid::from_spec(&json!({"type": "grid", "rows": 2, "cols": 3}));
        assert_eq!(g.layout().0.len(), 6);
        g.split_zone(&g.layout().0[5].0.clone(), true);
        g.equalize();
        let area: Vec<f64> = g.layout().0.iter().map(|(_, r)| r[2] * r[3]).collect();
        assert!(area.iter().all(|a| (a - 1. / 7.).abs() < 1e-9), "{area:?}");
        let line = g.layout().1.pop().unwrap(); // the outermost: between the rows
        g.drag(&line, 2.0);
        assert!((g.layout().1.pop().unwrap().pos - (1. - MIN)).abs() < 1e-9);
        g.merge(&line.path);
        assert_eq!(g.0, Leaf);
    }

    #[test]
    fn grid_round_trip() {
        let info = json!({"rows": 2, "columns": 3, "rows-percentage": [5000, 5000], "columns-percentage": [2500, 5000, 2500],
                          "cell-child-map": [[0, 1, 2], [3, 1, 4]]});
        let g = Grid::from_layout(&json!({"info": info})).unwrap();
        let out = g.info(0);
        for k in info.as_object().unwrap().keys() {
            assert_eq!(out[k], info[k], "{k}");
        }
        let again = Grid::from_layout(&json!({"editor": {"tree": g.tree()}, "info": {}})).unwrap();
        assert_eq!(again.0, g.0);
        let pinwheel = json!({"info": {"cell-child-map": [[0, 0, 1], [2, 3, 1], [2, 4, 4]]}});
        assert!(Grid::from_layout(&pinwheel).is_err());
    }

    #[test]
    fn canvas() {
        let mut c = Canvas::from_layout(None);
        assert_eq!(c.info(1000, 600)["zones"][2], json!({"X": 500, "Y": 300, "width": 500, "height": 300}));
        resize(&mut c.0[0], 4, 0.0, 0.0);
        assert!((c.0[0][2] - MIN).abs() < 1e-9);
        c.equalize();
        assert_eq!(c.0[2], [0., 0.5, 0.5, 0.5]);
        c.0.clear();
        c.equalize();
    }
}
