//! The control panel: pick, apply, make and manage layouts.
use crate::desk::Desk;
use crate::settings::Settings;
use crate::x11::Monitor;
use crate::{config, hotkeys, layouts, model, plasma, profiles, service, shell, tray, ui};
use eframe::egui::{self, Align2, Color32, Key, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value as J, json};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// What can change without us: shown at the top of the window.
#[derive(Clone, PartialEq)]
struct Status {
    stamp: Option<(std::time::SystemTime, u64)>,
    snapping: bool,
    autostart: bool,
    problem: &'static str,
    monitors: Vec<Monitor>,
}

fn read_status(desk: &Desk) -> Status {
    let wayland = shell::wayland();
    Status {
        stamp: config::stamp(),
        snapping: config::daemon_running(),
        autostart: tray::autostart_on(),
        problem: if wayland { shell::problem() } else { plasma::problem() },
        monitors: desk.monitors(),
    }
}

pub enum Dialog {
    Message { title: String, text: String, last: bool },
    Rename { uuid: String, name: String, fresh: bool },
    Delete { uuid: String, name: String },
    Uninstall { wipe: bool },
    /// Where to import from or export to, when the desktop has no file dialog.
    Path { export: Option<Vec<String>>, path: String },
}

pub enum Done {
    Import(PathBuf),
    Export(PathBuf, Vec<String>),
    Removed(Result<(), String>, bool),
}

/// What the settings page asks of the window.
pub enum Ask {
    Close,
    Uninstall,
    Import,
    Export(Vec<String>),
    Say(String, String),
}

struct App {
    desk: Desk,
    status: Status,
    watched: Arc<Mutex<Option<(Instant, Status)>>>, // and when reading it began
    refreshed: Instant,
    stop: Arc<AtomicBool>,
    raise: Arc<AtomicBool>,
    raise_until: Option<Instant>,
    quit: Arc<AtomicBool>,
    cfg: J,
    monitor: String,
    selected: Option<J>,
    settings: Option<Settings>,
    dialog: Option<Dialog>,
    toast: Option<(String, Instant)>,
    editor: Option<std::process::Child>,
    results: (mpsc::Sender<Done>, mpsc::Receiver<Done>),
    busy: bool,
    gone: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext, desk: Desk, listener: Option<UnixListener>) -> Self {
        ui::style(&cc.egui_ctx);
        let status = read_status(&desk);
        let monitor = status.monitors[0].name.clone();
        let a = App {
            desk, status, watched: Default::default(), refreshed: Instant::now(), stop: Default::default(), raise: Arc::new(true.into()), raise_until: None, quit: Default::default(),
            cfg: config::load(), monitor, selected: None, settings: None, dialog: None, toast: None, editor: None,
            results: mpsc::channel(), busy: false, gone: false,
        };
        a.watch(cc.egui_ctx.clone());
        if let Some(l) = listener {
            a.listen(l, cc.egui_ctx.clone());
        }
        a
    }

    /// Notice changes made by hotkeys, the tray, the editor or GNOME's top bar.
    fn watch(&self, ctx: egui::Context) {
        let (out, stop, mut last) = (self.watched.clone(), self.stop.clone(), self.status.clone());
        std::thread::spawn(move || {
            let Ok(desk) = Desk::new() else { return };
            while !stop.load(Ordering::Relaxed) {
                let began = Instant::now();
                let now = read_status(&desk);
                *out.lock().unwrap() = Some((began, now.clone()));
                if now != last {
                    last = now;
                    ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_millis(350));
            }
        });
    }

    /// Messages from a second `gridlock app` (show) and the tray (quit).
    fn listen(&self, l: UnixListener, ctx: egui::Context) {
        let (raise, quit) = (self.raise.clone(), self.quit.clone());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut b = [0];
                if s.read_exact(&mut b).is_ok() {
                    if b[0] == b'q' { &quit } else { &raise }.store(true, Ordering::Relaxed);
                    ctx.request_repaint();
                }
            }
        });
    }

    fn refresh(&mut self) {
        match config::try_load() {
            Ok(cfg) => self.cfg = cfg,
            Err(e) => self.say("Your settings could not be read", &e),
        }
        self.status = read_status(&self.desk);
        self.refreshed = Instant::now();
        self.check_monitor();
    }

    fn check_monitor(&mut self) {
        if !self.status.monitors.iter().any(|m| m.name == self.monitor) {
            self.monitor = self.status.monitors[0].name.clone();
        }
    }

    fn say(&mut self, title: &str, text: &str) {
        self.dialog = Some(Dialog::Message { title: title.into(), text: text.into(), last: false });
    }

    fn change(&mut self, change: impl FnOnce(&mut J)) {
        config::edit(change);
        self.refresh();
    }

    fn apply(&mut self, spec: &J) {
        tray::apply(spec, &self.monitor);
        self.refresh();
    }

    /// The selected layout if it is one of your own.
    fn own(&self) -> Option<&J> {
        let s = self.selected.as_ref().filter(|s| s["type"] == "custom")?;
        config::find_custom(&self.cfg, s["uuid"].as_str()?)
    }

    fn open_editor(&mut self, kind: &str, name: &str, edit: Option<&J>) {
        if self.editor.is_some() {
            return;
        }
        let mut cmd = std::process::Command::new(service::program());
        cmd.args(["editor", "--mode", kind, "--name", name, "--monitor", &self.monitor]);
        if let Some(lay) = edit {
            if let (true, Err(e)) = (kind == "grid", model::Grid::from_layout(lay)) {
                return self.say("Can't edit this layout", &e);
            }
            cmd.args(["--edit", lay["uuid"].as_str().unwrap_or("")]);
        }
        if let Some(mut marks) = std::env::var_os("GRIDLOCK_MARKS") {
            marks.push(".editor"); // for the tests
            cmd.env("GRIDLOCK_MARKS", marks);
        }
        match cmd.spawn() {
            Ok(c) => self.editor = Some(c),
            Err(e) => self.say("The editor could not be opened", &e.to_string()),
        }
    }

    // ---------------------------------------------------------------- the page
    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = |m: &Monitor| format!("{} ({}×{})", m.name, m.width, m.height);
            let mons = self.status.monitors.clone();
            let now = mons.iter().find(|m| m.name == self.monitor).map(label).unwrap_or_default();
            let r = egui::ComboBox::from_id_salt("monitor").selected_text(now).width(210.0).show_ui(ui, |ui| {
                for m in &mons {
                    let r = ui.selectable_value(&mut self.monitor, m.name.clone(), label(m));
                    ui::mark(&format!("monitor {}", m.name), r);
                }
            });
            ui::mark("monitor", r.response).on_hover_text("Monitor");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::button(ui, "settings", "Settings").clicked() {
                    self.settings = Some(Settings::new(&self.desk));
                }
                let (snap, auto) = (self.status.snapping, self.status.autostart);
                let text = format!("AutoStart: {}", if auto { "ON" } else { "OFF" });
                if ui::filled(ui, true, "autostart", &text, if auto { ui::GREEN } else { ui::RED })
                    .on_hover_text("Start snapping automatically when you log in").clicked() {
                    tray::set_autostart(!auto);
                    self.refresh();
                }
                let text = format!("Snapping: {}", if snap { "ON" } else { "OFF" });
                if ui::filled(ui, true, "snapping", &text, if snap { ui::GREEN } else { ui::RED })
                    .on_hover_text("Turn window snapping on or off. GridLock remembers your choice.").clicked() {
                    tray::set_snapping(!snap);
                    self.refresh();
                }
            });
        });
        let now = profiles::spec_label(&self.cfg, &profiles::applied(&self.cfg, &self.monitor));
        ui.label(format!("On {}: {now}", self.monitor));
        if !self.status.problem.is_empty() {
            egui::Frame::new().fill(Color32::from_rgb(0x4a, 0x38, 0x12)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(shell::message(self.status.problem)).wrap());
            });
        }
    }

    fn badge(&self, spec: &J) -> Option<String> {
        let (n, _) = self.cfg["quick_keys"].as_object()?.iter().find(|(_, s)| profiles::same(s, spec))?;
        let keys = hotkeys::current(&self.cfg, "super");
        Some(hotkeys::get(&keys, &format!("layout_{n}"))).filter(|c| !c.is_empty()).map(hotkeys::label)
    }

    fn cards(&mut self, ui: &mut Ui, title: &str, items: Vec<(String, J)>) {
        ui.add_space(6.0);
        ui.label(RichText::new(title).size(17.0));
        if items.is_empty() {
            return ui::dim(ui, "None yet. Make one with New Grid or New Canvas.");
        }
        let mon = self.status.monitors.iter().find(|m| m.name == self.monitor);
        let aspect = mon.map_or(1.6, |m| m.width as f32 / m.height as f32);
        let gap = 10.0;
        let across = ((ui.available_width() + gap) / 200.0).floor().clamp(2.0, 6.0);
        let width = (ui.available_width() - gap * (across - 1.0)) / across;
        let now = profiles::applied(&self.cfg, &self.monitor);
        let mut apply = None;
        for line in items.chunks(across as usize) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (name, spec) in line {
                    let r = self.card(ui, width, aspect, name, spec, profiles::same(&now, spec));
                    if r.clicked() {
                        self.selected = Some(spec.clone());
                    }
                    if r.double_clicked() {
                        apply = Some(spec.clone());
                    }
                }
            });
        }
        if let Some(spec) = apply {
            self.apply(&spec);
        }
    }

    fn card(&self, ui: &mut Ui, width: f32, aspect: f32, name: &str, spec: &J, in_use: bool) -> egui::Response {
        let (rect, r) = ui.allocate_exact_size(vec2(width, 142.0), Sense::click());
        let r = ui::mark(&format!("card {name}"), r);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let picked = self.selected.as_ref().is_some_and(|s| profiles::same(s, spec));
        let fill = if picked { Color32::from_rgb(0x1c, 0x3a, 0x5e) } else if r.hovered() { Color32::from_rgb(0x30, 0x34, 0x3b) } else { ui::CARD };
        ui.painter().rect_filled(rect, 10.0, fill);
        if picked || r.has_focus() {
            ui.painter().rect_stroke(rect, 10.0, Stroke::new(1.5, ui::BLUE), StrokeKind::Inside);
        }
        let room = egui::Rect::from_min_max(rect.min + vec2(12.0, 12.0), pos2(rect.right() - 12.0, rect.top() + 98.0));
        let size = if room.width() / room.height() > aspect { vec2(room.height() * aspect, room.height()) } else { vec2(room.width(), room.width() / aspect) };
        let pic = egui::Rect::from_center_size(room.center(), size);
        ui.painter().rect(pic, 2.0, Color32::from_rgb(0x14, 0x15, 0x18), Stroke::new(1.0, Color32::from_gray(90)), StrokeKind::Inside);
        // Ten times larger, so rounding to whole pixels does not show.
        let area = (0, 0, (pic.width() * 10.0) as i64, (pic.height() * 10.0) as i64);
        for z in layouts::resolve(spec, area, &json!({}), &self.cfg).unwrap_or_default() {
            let at = |x: i64, y: i64| pic.min + vec2(x as f32 / 10.0, y as f32 / 10.0);
            let z = egui::Rect::from_min_max(at(z.x, z.y), at(z.x + z.w, z.y + z.h));
            ui.painter().rect(z, 1.0, Color32::from_rgba_unmultiplied(0, 120, 215, 170), Stroke::new(1.0, Color32::from_gray(220)), StrokeKind::Inside);
        }
        let mid = rect.center().x;
        ui::clipped(ui, pos2(mid, rect.top() + 106.0), Align2::CENTER_TOP, width - 16.0, name, 14.5, ui::TEXT);
        let hint = [in_use.then(|| "In use".to_string()), self.badge(spec)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        ui::clipped(ui, pos2(mid, rect.top() + 123.0), Align2::CENTER_TOP, width - 16.0, &hint, 12.0, ui::LINK);
        r
    }

    fn tools(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (mark, label, kind, tip) in [("new grid", "New Grid", "grid", profiles::GRID_TIP), ("new canvas", "New Canvas", "canvas", profiles::CANVAS_TIP)] {
                if ui::button(ui, mark, label).on_hover_text(tip).clicked() {
                    self.open_editor(kind, &config::unique_name(&self.cfg, "My Layout"), None);
                }
            }
            let own = self.own().cloned();
            let (uuid, name) = own.as_ref().map(|l| (l["uuid"].as_str().unwrap_or("").to_string(), config::name_of(l).to_string())).unwrap_or_default();
            if ui::button_if(ui, own.is_some(), "edit", "Edit").clicked() {
                if let Some(l) = &own {
                    self.open_editor(l["type"].as_str().unwrap_or("grid"), &name, Some(l));
                }
            }
            if ui::button_if(ui, own.is_some(), "duplicate", "Duplicate").clicked() {
                self.change(|cfg| profiles::duplicate(cfg, &uuid));
            }
            if ui::button_if(ui, own.is_some(), "rename", "Rename").clicked() {
                self.dialog = Some(Dialog::Rename { uuid: uuid.clone(), name: name.clone(), fresh: true });
            }
            if ui::button_if(ui, own.is_some(), "delete", "Delete").clicked() {
                self.dialog = Some(Dialog::Delete { uuid, name });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::filled(ui, self.selected.is_some(), "apply", "Apply to monitor", ui::BLUE).clicked() {
                    if let Some(s) = self.selected.clone() {
                        self.apply(&s);
                    }
                }
            });
        });
    }

    // ---------------------------------------------------------------- dialogs
    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        // None: still open. Some(true): the main button.
        let mut answer = None;
        let frame = egui::Frame::new().fill(ui::CARD).stroke(Stroke::new(1.0, ui::LINE)).corner_radius(12).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("dialog")).frame(frame).show(ctx, |ui| {
            ui.set_width(430.0);
            let (title, yes, color) = match &d {
                Dialog::Message { title, .. } => (title.as_str(), "OK", ui::BLUE),
                Dialog::Rename { .. } => ("Rename layout", "Rename", ui::BLUE),
                Dialog::Delete { .. } => ("Delete layout?", "Delete", ui::RED),
                Dialog::Uninstall { .. } => ("Uninstall GridLock?", "Uninstall", ui::RED),
                Dialog::Path { export: None, .. } => ("Import from which file?", "Import", ui::BLUE),
                Dialog::Path { .. } => ("Export to which file?", "Export", ui::BLUE),
            };
            ui.heading(title);
            let alone = matches!(d, Dialog::Message { .. });
            match &mut d {
                Dialog::Message { text, .. } if text.is_empty() => {}
                Dialog::Message { text, .. } => {
                    ui.add(egui::Label::new(text.as_str()).wrap().selectable(true));
                }
                Dialog::Rename { name: text, fresh, .. } => {
                    let r = ui::mark("dialog text", ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY)));
                    if std::mem::take(fresh) {
                        r.request_focus();
                    }
                }
                Dialog::Path { path, .. } => {
                    let r = ui.add(egui::TextEdit::singleline(path).desired_width(f32::INFINITY));
                    ui::mark("dialog text", r);
                }
                Dialog::Delete { name, .. } => {
                    ui.add(egui::Label::new(format!("“{name}” will be deleted.")).wrap());
                }
                Dialog::Uninstall { wipe } => {
                    let what = if service::is_packaged() {
                        "This stops window snapping and removes the installed program. You will be asked for your password.".to_string()
                    } else {
                        format!("This stops window snapping and closes GridLock. {} was not installed from a package, so it is not deleted.", service::program().display())
                    };
                    ui.add(egui::Label::new(what).wrap());
                    ui::mark("wipe", ui.checkbox(wipe, "Also delete my layouts and settings"));
                }
            }
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 30.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::filled(ui, true, "dialog yes", yes, color).clicked() {
                    answer = Some(true);
                }
                if !alone && ui::button(ui, "dialog no", "Cancel").clicked() {
                    answer = Some(false);
                }
            });
            // Enter must not confirm deleting something.
            if color == ui::BLUE && ui.input(|i| i.key_pressed(Key::Enter)) {
                answer = Some(true);
            }
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(matches!(d, Dialog::Message { .. }));
        }
        match (answer, d) {
            (None, d) => self.dialog = Some(d),
            (Some(true), d) => self.confirmed(d, ctx),
            _ => {}
        }
    }

    fn confirmed(&mut self, d: Dialog, ctx: &egui::Context) {
        match d {
            Dialog::Message { last: true, .. } => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Dialog::Message { .. } => {}
            Dialog::Rename { uuid, name, .. } if !name.trim().is_empty() => self.change(|cfg| profiles::rename(cfg, &uuid, name.trim())),
            Dialog::Rename { .. } => {}
            Dialog::Delete { uuid, .. } => {
                self.selected = None;
                self.change(|cfg| profiles::delete(cfg, &uuid));
            }
            Dialog::Path { export, path } => {
                let path = match path.strip_prefix("~/") {
                    Some(rest) => config::home().join(rest),
                    None => path.into(),
                };
                self.finish(match export {
                    Some(uuids) => Done::Export(path, uuids),
                    None => Done::Import(path),
                });
            }
            Dialog::Uninstall { wipe } => {
                self.busy = true;
                let (tx, ctx) = (self.results.0.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let r = if service::is_packaged() { service::remove_package() } else { Ok(()) };
                    let _ = tx.send(Done::Removed(r, wipe));
                    ctx.request_repaint();
                });
            }
        }
    }

    /// Ask for a file with the desktop's own dialog, if there is one.
    fn pick_file(&mut self, export: Option<Vec<String>>, ctx: &egui::Context) {
        let one = export.as_ref().filter(|u| u.len() == 1).and_then(|u| config::find_custom(&self.cfg, &u[0]));
        let name = format!("{}.json", one.map_or("GridLock layouts", config::name_of).replace('/', "-"));
        if !shell::has_file_dialog() {
            let path = if export.is_some() { format!("~/{name}") } else { "~/".into() };
            self.dialog = Some(Dialog::Path { export, path });
            return;
        }
        self.busy = true;
        let (tx, ctx) = (self.results.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let d = rfd::FileDialog::new().add_filter("Layout files", &["json"]).set_directory(config::home());
            let done = match export {
                Some(uuids) => d.set_title("Export layouts").set_file_name(name).save_file().map(|p| Done::Export(p, uuids)),
                None => d.set_title("Import layouts").pick_file().map(Done::Import),
            };
            let _ = tx.send(done.unwrap_or(Done::Export(PathBuf::new(), vec![])));
            ctx.request_repaint();
        });
    }

    fn finish(&mut self, done: Done) {
        self.busy = false;
        match done {
            Done::Export(p, _) if p.as_os_str().is_empty() => {} // canceled
            Done::Export(path, uuids) => match crate::transfer::export(&path, &uuids) {
                Ok(n) => self.tell(format!("Exported {n} to {}", path.display())),
                Err(e) => self.say("Export failed", &e),
            },
            Done::Import(path) => match crate::transfer::import(&path) {
                Ok((added, skipped)) => {
                    let mut text = if added.is_empty() { "Nothing was imported.".into() } else { format!("Imported {}: {}", added.len(), added.join(", ")) };
                    if skipped > 0 {
                        text += &format!(" ({skipped} could not be used)");
                    }
                    self.tell(text);
                    self.refresh();
                    if let Some(s) = &mut self.settings {
                        s.reload_layouts();
                    }
                }
                Err(e) => self.say("Import failed", &e),
            },
            Done::Removed(Err(e), _) => self.say("GridLock was not uninstalled", &e),
            Done::Removed(Ok(()), wipe) => {
                self.gone = true; // nothing may write the settings again
                self.stop.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(400));
                if shell::wayland() {
                    shell::remove();
                }
                service::stop();
                tray::stop_other();
                service::clean_user_files(wipe);
                self.dialog = Some(Dialog::Message { title: "GridLock has been uninstalled".into(), text: String::new(), last: true });
            }
        }
    }

    fn tell(&mut self, text: String) {
        self.toast = Some((text, Instant::now() + Duration::from_secs(6)));
    }

    fn show_toast(&mut self, ctx: &egui::Context) {
        let Some((text, until)) = &self.toast else { return };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(left);
        egui::Area::new(egui::Id::unique("toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -70.0)).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::new().fill(Color32::from_rgb(0x3a, 0x3f, 0x48)).corner_radius(10).inner_margin(12).show(ui, |ui| {
                ui.set_max_width(560.0);
                ui.add(egui::Label::new(text.as_str()).wrap());
            });
        });
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.quit.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.raise.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            let until = *self.raise_until.get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
            if self.desk.present() || Instant::now() > until {
                self.raise.store(false, Ordering::Relaxed);
                self.raise_until = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }
        if self.gone {
            return;
        }
        if let Some(c) = &mut self.editor {
            if matches!(c.try_wait(), Ok(None)) {
                ctx.request_repaint_after(Duration::from_millis(150));
            } else {
                self.editor = None;
                self.refresh();
            }
        }
        while let Ok(done) = self.results.1.try_recv() {
            self.finish(done);
        }
        let new = self.watched.lock().unwrap().take();
        // One begun before our own change may still show the old state.
        if new.as_ref().is_some_and(|(began, _)| *began < self.refreshed) {
            ctx.request_repaint_after(Duration::from_millis(400));
        } else if let Some((_, new)) = new {
            if new.stamp != self.status.stamp {
                if let Ok(cfg) = config::try_load() {
                    self.cfg = cfg;
                }
            }
            self.status = new;
            self.check_monitor();
        }
        if self.selected.as_ref().is_some_and(|s| s["type"] == "custom") && self.own().is_none() {
            self.selected = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let pad = egui::Frame::new().fill(ui::BACK).inner_margin(egui::Margin::symmetric(16, 10));
        if self.gone {
            egui::CentralPanel::default().frame(pad).show(ui, |_| {});
        } else if let Some(mut s) = self.settings.take() {
            let ask = s.show(ui, &self.desk, pad, self.dialog.is_none());
            let open = !matches!(ask, Some(Ask::Close));
            match ask {
                Some(Ask::Close) => self.refresh(),
                Some(Ask::Uninstall) => self.dialog = Some(Dialog::Uninstall { wipe: false }),
                Some(Ask::Import) if !self.busy => self.pick_file(None, &ctx),
                Some(Ask::Export(uuids)) if !self.busy => self.pick_file(Some(uuids), &ctx),
                Some(Ask::Say(title, text)) => self.say(&title, &text),
                _ => {}
            }
            self.settings = open.then_some(s);
        } else {
            egui::Panel::top("top").frame(pad).show(ui, |ui| self.top_bar(ui));
            egui::Panel::bottom("tools").frame(pad).show(ui, |ui| self.tools(ui));
            egui::CentralPanel::default().frame(pad).show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.set_width(ui.available_width() - 6.0);
                    self.cards(ui, "Templates", profiles::templates());
                    self.cards(ui, "Custom layouts", profiles::own_layouts(&self.cfg));
                });
            });
        }
        self.show_dialog(&ctx);
        self.show_toast(&ctx);
        let toast = self.toast.as_ref().map(|t| t.0.clone());
        ui::write_marks(json!({"dialog": self.dialog.is_some(), "toast": toast, "settings": self.settings.is_some(),
                               "problem": self.status.problem, "gone": self.gone,
                               "size": [ui::size_of(ui).x, ui::size_of(ui).y]}));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop.store(true, Ordering::Relaxed);
        if self.settings.as_ref().is_some_and(Settings::listening) {
            self.desk.listen(false);
        }
        let _ = std::fs::remove_file(socket());
    }
}

/// One window per desktop.
fn socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(config::dir);
    let display = std::env::var("DISPLAY").unwrap_or_default();
    dir.join(format!("gridlock{}.sock", display.replace('/', "_")))
}

/// False if no window is open.
pub fn tell_window(message: u8) -> bool {
    UnixStream::connect(socket()).and_then(|mut s| s.write_all(&[message])).is_ok()
}

pub fn launch() -> Result<(), String> {
    let desk = Desk::new()?;
    service::refresh_autostart();
    if shell::wayland() {
        shell::start();
    } else {
        if plasma::here() {
            plasma::pause_hotkeys(false); // left by a crash
        }
        service::spawn(&["tray"]); // does nothing if it is already there
        if config::load()["settings"]["snapping"] != false {
            service::sync();
        }
    }
    if tell_window(b's') {
        return Ok(());
    }
    let _ = std::fs::remove_file(socket());
    let listener = UnixListener::bind(socket()).ok();
    let viewport = egui::ViewportBuilder::default().with_title("GridLock").with_app_id("gridlock").with_icon(ui::icon())
        .with_inner_size([940.0, 780.0]).with_min_inner_size([760.0, 480.0]);
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    eframe::run_native("GridLock", options, Box::new(|cc| Ok(Box::new(App::new(cc, desk, listener))))).map_err(|e| format!("The window could not be opened: {e}"))
}
