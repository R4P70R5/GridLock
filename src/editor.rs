//! The full-screen layout editor.
use crate::desk::Desk;
use crate::layouts::Rect;
use crate::model::{Canvas, Grid, Line, MIN, Path, R, resize};
use crate::x11::{Monitor, X11};
use crate::{config, hotkeys, profiles, ui};
use eframe::egui::{self, Align2, Color32, CursorIcon, Pos2, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt, EventMask, Window};

const HANDLE: f32 = 10.0; // how close counts as on a line or handle
const ZONE: Color32 = Color32::from_rgb(60, 72, 92);

enum Drag {
    Line(Line),
    New(f64, f64),
    Move(f64, f64),
    Resize(usize),
}

pub struct Editor {
    desk: Desk,
    monitor: Monitor,
    work: Rect,
    keys: hotkeys::Keys,
    presses: Option<mpsc::Receiver<String>>,
    is_grid: bool,
    grid: Grid,
    canvas: Canvas,
    sel: Option<usize>,
    drag: Option<Drag>,
    mouse: Option<Pos2>,
    area: egui::Rect,
    name: String,
    typing: bool,
    apply: bool,
    warning: &'static str,
    small: bool,
    hidden_until: Option<Instant>,
    raise_until: Option<Instant>,
}

/// Key presses as X11 sees them, so every key a hotkey can have works here too.
fn hear_keys(win: Window, ctx: egui::Context) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(x) = X11::new() else { return };
        let _ = x.conn.change_window_attributes(win, &ChangeWindowAttributesAux::new().event_mask(EventMask::KEY_PRESS));
        let _ = x.conn.flush();
        while let Ok(ev) = x.conn.wait_for_event() {
            if let x11rb::protocol::Event::KeyPress(e) = ev {
                let combo = x.pressed(e.detail, e.state.into());
                if !combo.is_empty() && tx.send(combo).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        }
    });
    rx
}

fn handles(r: egui::Rect) -> [Pos2; 8] {
    [r.left_top(), r.center_top(), r.right_top(), r.right_center(), r.right_bottom(), r.center_bottom(), r.left_bottom(), r.left_center()]
}

impl Editor {
    fn new(desk: Desk, monitor: Monitor, kind: &str, name: String, edit: Option<&str>) -> Result<Self, String> {
        let cfg = config::load();
        // A new layout starts from the one in use.
        let spec = edit.map_or_else(|| profiles::applied(&cfg, &monitor.name), |u| json!({"type": "custom", "uuid": u}));
        let key = spec["uuid"].as_str().or(spec["name"].as_str()).unwrap_or("");
        let lay = if spec["type"] == "custom" { config::find_custom(&cfg, key) } else { None };
        let mut grid = Grid::from_spec(&spec);
        if let Some(l) = lay.filter(|l| l["type"] == "grid") {
            match Grid::from_layout(l) {
                Ok(g) => grid = g,
                Err(e) if edit.is_some() => return Err(e),
                Err(_) => {}
            }
        }
        Ok(Editor {
            work: desk.work_area(&monitor), desk, monitor, keys: hotkeys::current(&cfg, "super"), presses: None,
            is_grid: kind == "grid", grid, canvas: Canvas::from_layout(lay), sel: None, drag: None, mouse: None,
            area: egui::Rect::NOTHING, name, typing: false, apply: true, warning: "", small: false, hidden_until: None, raise_until: None,
        })
    }

    // ---------------------------------------------------------------- places
    fn px(&self, r: &R) -> egui::Rect {
        let at = |x: f64, y: f64| self.area.min + vec2(x as f32 * self.area.width(), y as f32 * self.area.height());
        egui::Rect::from_min_max(at(r[0], r[1]), at(r[0] + r[2], r[1] + r[3]))
    }

    fn frac(&self, p: Pos2) -> (f64, f64) {
        let v = (p - self.area.min) / self.area.size();
        ((v.x as f64).clamp(0.0, 1.0), (v.y as f64).clamp(0.0, 1.0))
    }

    /// Where a line is drawn, `half` wide to each side.
    fn line_rect(&self, l: &Line, half: f32) -> egui::Rect {
        let r = self.px(&l.rect);
        if l.v {
            egui::Rect::from_x_y_ranges(r.left() + r.width() * l.pos as f32 - half..=r.left() + r.width() * l.pos as f32 + half, r.y_range())
        } else {
            egui::Rect::from_x_y_ranges(r.x_range(), r.top() + r.height() * l.pos as f32 - half..=r.top() + r.height() * l.pos as f32 + half)
        }
    }

    fn line(&self) -> Option<Line> {
        let m = self.mouse?;
        self.grid.layout().1.into_iter().find(|l| self.line_rect(l, HANDLE).contains(m))
    }

    fn leaf(&self) -> Option<Path> {
        let m = self.mouse?;
        self.grid.layout().0.into_iter().find(|(_, r)| self.px(r).contains(m)).map(|(p, _)| p)
    }

    /// The top-most zone under the pointer, and its handle if on one.
    fn canvas_hit(&self) -> Option<(usize, Option<usize>)> {
        let m = self.mouse?;
        (0..self.canvas.0.len()).rev().find_map(|i| {
            let r = self.px(&self.canvas.0[i]);
            let on = |h: &Pos2| (h.x - m.x).abs() <= HANDLE && (h.y - m.y).abs() <= HANDLE;
            match handles(r).iter().position(on) {
                Some(h) => Some((i, Some(h))),
                None => r.contains(m).then_some((i, None)),
            }
        })
    }

    // ---------------------------------------------------------------- mouse
    fn press(&mut self) {
        let Some(m) = self.mouse else { return };
        let (x, y) = self.frac(m);
        if self.is_grid {
            self.drag = self.line().map(Drag::Line);
            return;
        }
        let hit = self.canvas_hit();
        self.sel = hit.map(|h| h.0);
        self.drag = Some(match hit {
            None => {
                self.sel = Some(self.canvas.add([x, y, 0.0, 0.0]));
                Drag::New(x, y)
            }
            Some((_, Some(h))) => Drag::Resize(h),
            Some((i, None)) => Drag::Move(x - self.canvas.0[i][0], y - self.canvas.0[i][1]),
        });
    }

    fn drag_to(&mut self, m: Pos2) {
        self.mouse = Some(m);
        let (x, y) = self.frac(m);
        match &self.drag {
            Some(Drag::Line(l)) => self.grid.drag(l, if l.v { x } else { y }),
            Some(d) => {
                let Some(z) = self.sel.and_then(|i| self.canvas.0.get_mut(i)) else { return };
                match *d {
                    Drag::New(x0, y0) => *z = [x0.min(x), y0.min(y), (x - x0).abs(), (y - y0).abs()],
                    Drag::Move(dx, dy) => {
                        z[0] = (x - dx).max(0.0).min(1.0 - z[2]);
                        z[1] = (y - dy).max(0.0).min(1.0 - z[3]);
                    }
                    Drag::Resize(h) => resize(z, h, x, y),
                    Drag::Line(_) => {}
                }
            }
            None => {}
        }
    }

    fn release(&mut self) {
        if let (Some(Drag::New(..)), Some(i)) = (self.drag.take(), self.sel) {
            if self.canvas.0[i][2] < MIN || self.canvas.0[i][3] < MIN {
                self.canvas.0.remove(i); // only a click
                self.sel = None;
            }
        }
    }

    // ---------------------------------------------------------------- commands
    fn act(&mut self, what: &str, ctx: &egui::Context) {
        match what {
            "cancel" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            "save" => self.save(ctx),
            "menu" => self.small = !self.small,
            "equalize" if self.is_grid => self.grid.equalize(),
            "equalize" => self.canvas.equalize(),
            "columns" | "rows" if self.is_grid => {
                if let Some(p) = self.leaf() {
                    self.grid.split_zone(&p, what == "columns");
                }
            }
            "merge" if self.is_grid => {
                if let Some(l) = self.line() {
                    self.grid.merge(&l.path);
                }
            }
            "delete" if !self.is_grid => {
                if let Some(i) = self.sel.take() {
                    self.canvas.0.remove(i);
                }
            }
            _ => {}
        }
    }

    fn save(&mut self, ctx: &egui::Context) {
        let name = if self.name.trim().is_empty() { "Custom Layout" } else { self.name.trim() };
        if !self.is_grid && self.canvas.0.is_empty() {
            self.warning = "Add at least one zone before saving.";
            self.small = false;
            return;
        }
        config::edit(|cfg| {
            let (kind, info, tree) = if self.is_grid {
                ("grid", self.grid.info(config::int(&cfg["settings"], "zone_gap", 0)), Some(self.grid.tree()))
            } else {
                ("canvas", self.canvas.info(self.work.2, self.work.3), None)
            };
            profiles::store(cfg, name, kind, info, tree, self.apply.then_some(self.monitor.name.as_str()));
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // ---------------------------------------------------------------- drawing
    fn zones(&mut self, ui: &mut Ui) {
        self.area = ui.max_rect();
        let r = ui.interact(self.area, ui.scope_id().with("zones"), Sense::click_and_drag());
        let (down, at) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos()));
        if self.drag.is_none() {
            self.mouse = at.filter(|_| r.hovered());
        }
        if self.drag.is_none() && r.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
            self.press();
            ui.ctx().request_repaint(); // a quick tap may already be over
            ui.memory_mut(|m| if let Some(f) = m.focused() { m.surrender_focus(f) });
        } else if let (Some(_), Some(m)) = (&self.drag, at) {
            if down && self.mouse != Some(m) {
                self.drag_to(m);
                self.hidden_until = Some(Instant::now()); // never cover what is being adjusted
            }
            if !down {
                self.release();
                // Between two quick drags the menu stays away, not flickering.
                self.hidden_until = self.hidden_until.map(|_| Instant::now() + Duration::from_millis(500));
            }
        }
        let line = if self.is_grid { self.line() } else { None };
        let p = ui.painter();
        p.rect_filled(self.area, 0.0, Color32::from_rgb(0x18, 0x1a, 0x1d));
        let draw = |r: egui::Rect, label: usize, fill: Color32| {
            p.rect(r.shrink(1.0), 0.0, fill, Stroke::new(2.0, Color32::from_gray(230)), StrokeKind::Inside);
            p.text(r.center(), Align2::CENTER_CENTER, label, ui::digits(40.0), Color32::from_white_alpha(220));
        };
        if self.is_grid {
            let over = if line.is_none() && self.drag.is_none() { self.leaf() } else { None };
            for (i, (path, r)) in self.grid.layout().0.iter().enumerate() {
                draw(self.px(r), i + 1, if over.as_ref() == Some(path) { Color32::from_rgb(0, 120, 215) } else { ZONE });
            }
            let dragged = match &self.drag {
                Some(Drag::Line(d)) => self.grid.layout().1.into_iter().find(|l| l.path == d.path),
                _ => None,
            };
            if let Some(l) = dragged.or(line) {
                p.rect_filled(self.line_rect(&l, 2.5), 0.0, Color32::from_rgb(0, 180, 255));
                ui.set_cursor_icon(if l.v { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical });
            }
            return;
        }
        for (i, z) in self.canvas.0.iter().enumerate() {
            let (r, on) = (self.px(z), self.sel == Some(i));
            draw(r, i + 1, if on { Color32::from_rgb(0, 150, 136) } else { ZONE });
            if on {
                for h in handles(r) {
                    p.rect(egui::Rect::from_center_size(h, vec2(12.0, 12.0)), 0.0, Color32::WHITE, Stroke::new(1.0, Color32::BLACK), StrokeKind::Inside);
                }
            }
        }
        use CursorIcon::{Crosshair, Move, ResizeHorizontal, ResizeNeSw, ResizeNwSe, ResizeVertical};
        let shapes = [ResizeNwSe, ResizeVertical, ResizeNeSw, ResizeHorizontal, ResizeNwSe, ResizeVertical, ResizeNeSw, ResizeHorizontal];
        ui.set_cursor_icon(match self.canvas_hit() {
            Some((_, Some(h))) => shapes[h],
            Some(_) => Move,
            None => Crosshair,
        });
    }

    fn menu(&mut self, ctx: &egui::Context) {
        if let Some(until) = self.hidden_until {
            let left = until.saturating_duration_since(Instant::now());
            if self.drag.is_some() || !left.is_zero() {
                self.typing = false;
                ctx.request_repaint_after(left.max(Duration::from_millis(30)));
                return;
            }
            self.hidden_until = None;
        }
        let frame = egui::Frame::new().fill(Color32::from_rgb(0x17, 0x18, 0x1a)).stroke(Stroke::new(1.0, Color32::from_rgb(0x50, 0x54, 0x5c)))
            .corner_radius(12).inner_margin(16);
        let mut act = "";
        // The two sizes are placed apart, so the small one is not off-center.
        let screen = ctx.content_rect();
        let pos = pos2(screen.center().x, screen.center().y);
        egui::Area::new(egui::Id::unique("menu")).pivot(Align2::CENTER_CENTER).default_pos(pos).constrain(true).movable(true).show(ctx, |ui| {
            frame.show(ui, |ui| {
                let key = |a: &str| hotkeys::label(hotkeys::get(&self.keys, &format!("editor_{a}")));
                if self.small {
                    ui.horizontal(|ui| {
                        ui::mark("title", ui.label("Menu"));
                        if ui::button(ui, "shrink", "+").on_hover_text(format!("Open this menu ({})", key("menu"))).clicked() {
                            act = "menu";
                        }
                    });
                    self.typing = false;
                    return;
                }
                ui.set_width(440.0);
                ui.horizontal(|ui| {
                    let title = ui.label(RichText::new("Edit layout").size(18.0));
                    ui::mark("title", title).on_hover_text("Drag to move this menu");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::button(ui, "shrink", "–").on_hover_text(format!("Shrink this menu ({})", key("menu"))).clicked() {
                            act = "menu";
                        }
                    });
                });
                ui.horizontal(|ui| {
                    for (grid, label, tip) in [(true, "Grid", profiles::GRID_TIP), (false, "Canvas", profiles::CANVAS_TIP)] {
                        let on = self.is_grid == grid;
                        let b = egui::Button::new(label).fill(if on { ui::BLUE } else { Color32::from_rgb(0x34, 0x38, 0x3f) });
                        if ui::mark(label, ui.add(b)).on_hover_text(tip).clicked() {
                            (self.is_grid, self.warning) = (grid, "");
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::button(ui, "equalize", "Equalize").clicked() {
                            act = "equalize";
                        }
                        if !self.is_grid && ui::button(ui, "add", "Add zone").clicked() {
                            // Stepped from the corner, so new zones aren't under the menu.
                            let at = 0.04 + 0.04 * (self.canvas.0.len() % 6) as f64;
                            self.sel = Some(self.canvas.add([at, at, 0.25, 0.3]));
                        }
                    });
                });
                let mut tips = if self.is_grid {
                    vec![(key("columns"), "Split the zone under the pointer into columns"), (key("rows"), "Split it into rows"),
                         ("Drag a line".into(), "Resize the zones beside it"), (key("merge"), "Merge at the line under the pointer")]
                } else {
                    vec![("Drag empty space".into(), "Draw a new zone"), ("Drag a zone".into(), "Move it"),
                         ("Drag its edges".into(), "Resize it"), (key("delete"), "Delete the selected zone")]
                };
                tips.extend([(key("equalize"), "Make all zones the same size"), (key("menu"), "Shrink or open this menu")]);
                egui::Grid::new("tips").spacing(vec2(16.0, 6.0)).show(ui, |ui| {
                    for (k, what) in tips {
                        ui.label(RichText::new(k).color(ui::LINK));
                        ui.label(what);
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Name");
                    let r = ui::mark("name", ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY)));
                    self.typing = r.has_focus();
                });
                if !self.warning.is_empty() {
                    ui::mark("warning", ui.label(RichText::new(self.warning).color(ui::WARN)));
                }
                ui.horizontal(|ui| {
                    ui::mark("apply here", ui.checkbox(&mut self.apply, "Apply to this monitor"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::filled(ui, true, "save", "Save", ui::BLUE).clicked() {
                            act = "save";
                        }
                        if ui::button(ui, "cancel", "Cancel").clicked() {
                            act = "cancel";
                        }
                    });
                });
            });
        });
        self.act(act, ctx);
    }
}

impl eframe::App for Editor {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.presses.is_none() {
            match self.desk.x.own_window() {
                Some(win) => {
                    self.desk.x.cover(win, &self.monitor);
                    self.raise_until = Some(Instant::now() + Duration::from_secs(2));
                    self.presses = Some(hear_keys(win, ctx.clone()));
                }
                None => ctx.request_repaint_after(Duration::from_millis(20)),
            }
        }
        if let Some(until) = self.raise_until {
            if self.desk.present() || Instant::now() > until {
                self.raise_until = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }
        let pressed: Vec<String> = self.presses.iter().flat_map(|p| p.try_iter()).collect();
        for combo in pressed {
            let id = self.keys.iter().find(|(id, c)| !hotkeys::is_global(id) && *c == combo).map(|(id, _)| id["editor_".len()..].to_string());
            if let Some(what) = id.filter(|w| !self.typing || w == "cancel" || w == "save") {
                self.act(&what, &ctx);
                ctx.request_repaint();
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.zones(ui));
        self.menu(&ctx);
        let zones: Vec<R> = if self.is_grid { self.grid.layout().0.into_iter().map(|z| z.1).collect() } else { self.canvas.0.clone() };
        ui::write_marks(json!({"zones": zones, "ready": self.presses.is_some(), "size": [ui::size_of(ui).x, ui::size_of(ui).y],
                               "menu": self.hidden_until.is_none(), "small": self.small, "typing": self.typing, "name": self.name}));
    }
}

pub fn launch(mut args: Vec<String>) -> Result<(), String> {
    let mut get = |name| crate::option(&mut args, name);
    let (monitor, kind, name, edit) = (get("--monitor")?, get("--mode")?, get("--name")?, get("--edit")?);
    if !args.is_empty() {
        return Err(format!("unknown option: {}; see gridlock --help", args[0]));
    }
    let kind = kind.unwrap_or("grid".into());
    if !["grid", "canvas"].contains(&kind.as_str()) {
        return Err("--mode is grid or canvas".into());
    }
    let desk = Desk::new()?;
    let mut mons = desk.monitors();
    let i = match &monitor {
        Some(name) => mons.iter().position(|m| m.name == *name).ok_or(format!("no such monitor: {name}"))?,
        None => 0,
    };
    let mon = mons.swap_remove(i);
    let name = name.unwrap_or_else(|| config::unique_name(&config::load(), "My Layout"));
    let viewport = egui::ViewportBuilder::default().with_title("GridLock editor").with_app_id("gridlock").with_icon(ui::icon())
        .with_decorations(false).with_position([mon.x as f32, mon.y as f32]).with_inner_size([mon.width as f32, mon.height as f32]);
    let editor = Editor::new(desk, mon, &kind, name, edit.as_deref())?;
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("GridLock editor", options, Box::new(|cc| {
        ui::style(&cc.egui_ctx);
        Ok(Box::new(editor))
    })).map_err(|e| format!("The editor could not be opened: {e}"))
}
