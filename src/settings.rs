//! The Settings page: General, Hotkeys and Import/Export.
use crate::app::Ask;
use crate::desk::Desk;
use crate::hotkeys::{self, Key};
use crate::{config, overlay, profiles, ui};
use eframe::egui::{self, Color32, RichText, Ui};
use serde_json::{Value as J, json};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    General,
    Hotkeys,
    Transfer,
}

struct Row {
    key: Key,
    default: String,
    mods: String,
    symbol: String, // "" = off
    taken: bool,
}

impl Row {
    fn combo(&self) -> String {
        hotkeys::join(&self.mods, &self.symbol)
    }
    fn set(&mut self, combo: &str) {
        let (mods, key) = hotkeys::split(combo);
        self.symbol = key.into();
        if !key.is_empty() {
            self.mods = hotkeys::clean_mods(mods);
        }
    }
}

pub struct Settings {
    opened: std::time::Instant, // so a page opened again starts at the top
    tab: Tab,
    cfg: J,
    merge: i64,
    numbers: bool,
    opacity: i64,
    zone_gap: i64,
    outer_gap: i64,
    color: [u8; 3],
    show_zones: String,
    add_zones: String,
    rows: Vec<Row>,
    ours: Vec<String>,
    quick: Vec<J>, // for Apply layout 1 to 9; null = none
    ticks: Vec<(String, String, bool)>,
    listening: Option<usize>,
    checked: Vec<String>,
}

fn mods_label(mods: &str) -> String {
    if mods.is_empty() { "None".into() } else { hotkeys::label(&format!("{mods}+x")).trim_end_matches("+X").into() }
}

fn modifiers(ui: &mut Ui, name: &str, mods: &mut String) {
    let r = egui::ComboBox::from_id_salt(name).selected_text(mods_label(mods)).width(140.0).height(420.0).show_ui(ui, |ui| {
        for m in hotkeys::mod_choices() {
            let label = mods_label(&m);
            let r = ui.selectable_value(mods, m, &label);
            ui::mark(&format!("{name} {label}"), r);
        }
    });
    ui::mark(name, r.response).on_hover_text("Modifier");
}

const GITHUB: &str = env!("CARGO_PKG_REPOSITORY");

/// Open a folder or web page with the desktop's own program for it.
fn open(problem: &str, what: &std::ffi::OsStr) -> Option<Ask> {
    match std::process::Command::new("xdg-open").arg(what).spawn() {
        Ok(mut c) => {
            std::thread::spawn(move || c.wait());
            None
        }
        Err(e) => Some(Ask::Say(problem.into(), e.to_string())),
    }
}

impl Settings {
    pub fn new(desk: &Desk) -> Self {
        let cfg = config::load();
        let s = cfg["settings"].clone();
        let base = desk.hotkey_modifier(config::text(&s, "hotkey_modifier", "auto"));
        let (now, defaults) = (hotkeys::current(&cfg, &base), hotkeys::defaults(&base));
        let names = [hotkeys::snap(), hotkeys::moves(), hotkeys::layout(), hotkeys::editor()].into_iter().flatten();
        let rows = names.zip(defaults).map(|(key, (id, default))| {
            let mut r = Row { key, mods: hotkeys::clean_mods(hotkeys::split(&default).0), default, symbol: String::new(), taken: false };
            r.set(hotkeys::get(&now, &id));
            r
        }).collect();
        let n = |k, d| config::int(&s, k, d);
        let (r, g, b) = overlay::hex(config::text(&s, "zone_highlight_color", "#0078D7"));
        let mut me = Settings {
            opened: std::time::Instant::now(),
            tab: Tab::General,
            merge: n("merge_distance", 40), numbers: config::flag(&s, "show_zone_numbers"), opacity: n("opacity", 45),
            zone_gap: n("zone_gap", 0), outer_gap: n("outer_gap", 0), color: [r, g, b],
            show_zones: hotkeys::clean_mods(config::text(&s, "activation_modifier", "shift")),
            add_zones: hotkeys::clean_mods(config::text(&s, "multizone_modifier", "ctrl")),
            rows,
            ours: now.into_iter().filter(|(id, _)| hotkeys::is_global(id)).map(|(_, c)| c).collect(),
            quick: (1..10).map(|n| cfg["quick_keys"][n.to_string()].clone()).collect(),
            ticks: vec![], listening: None, checked: vec![], cfg,
        };
        me.reload_layouts();
        me
    }

    pub fn listening(&self) -> bool {
        self.listening.is_some()
    }

    /// The layouts changed, for example by importing some.
    pub fn reload_layouts(&mut self) {
        if let Ok(cfg) = config::try_load() {
            self.cfg["custom_layouts"] = cfg["custom_layouts"].clone();
        }
        let old = std::mem::take(&mut self.ticks);
        self.ticks = config::customs(&self.cfg).iter().map(|l| {
            let uuid = l["uuid"].as_str().unwrap_or("").to_string();
            let on = old.iter().find(|t| t.0 == uuid).is_none_or(|t| t.2);
            (uuid, config::name_of(l).to_string(), on)
        }).collect();
    }

    /// Mark hotkeys that something else already uses.
    fn check(&mut self, desk: &Desk) {
        let now: Vec<String> = self.rows.iter().map(Row::combo).collect();
        if now == self.checked {
            return;
        }
        let (refused, running) = (config::hotkey_conflicts(), config::daemon_running());
        for (i, r) in self.rows.iter_mut().enumerate().filter(|(_, r)| hotkeys::is_global(&r.key.id)) {
            let combo = &now[i];
            if self.checked.get(i) != Some(combo) {
                r.taken = !combo.is_empty() && if running && self.ours.contains(combo) { refused.contains(combo) } else { !desk.combo_is_free(combo) };
            }
        }
        self.checked = now;
    }

    fn listen(&mut self, desk: &Desk, row: Option<usize>) {
        if self.listening != row {
            if self.listening.is_some() != row.is_some() {
                desk.listen(row.is_some());
            }
            self.listening = row;
        }
    }

    /// While a hotkey is being chosen, take the next key press.
    fn hear(&mut self, ctx: &egui::Context, desk: &Desk) {
        let Some(i) = self.listening else { return };
        for (code, state) in desk.x.key_events().0 {
            let combo = desk.x.pressed(code, state);
            let (mods, key) = hotkeys::split(&combo);
            if !key.is_empty() {
                let r = &mut self.rows[i];
                // a key on its own keeps the modifier already chosen
                let mods = if mods.is_empty() { r.mods.clone() } else { mods.into() };
                r.set(&hotkeys::join(&mods, key));
                self.listen(desk, None);
                return;
            }
        }
        // Not egui's idea of focus: taking the keyboard counts as losing it.
        if desk.x.active_window() != desk.x.own_window() {
            return self.listen(desk, None);
        }
        ctx.request_repaint_after(Duration::from_millis(30));
    }

    pub fn show(&mut self, ui: &mut Ui, desk: &Desk, pad: egui::Frame, active: bool) -> Option<Ask> {
        self.hear(ui.ctx(), desk);
        if self.tab == Tab::Hotkeys {
            self.check(desk);
        }
        let mut ask = None;
        egui::Panel::top("tabs").frame(pad).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Settings");
                ui.add_space(12.0);
                for (tab, name) in [(Tab::General, "General"), (Tab::Hotkeys, "Hotkeys"), (Tab::Transfer, "Import/Export")] {
                    let on = self.tab == tab;
                    let b = egui::Button::new(RichText::new(name).color(Color32::WHITE)).fill(if on { ui::BLUE } else { ui::CARD });
                    if ui::mark(&format!("tab {name}"), ui.add(b)).clicked() {
                        self.tab = tab;
                        self.listen(desk, None);
                    }
                }
            });
        });
        egui::Panel::bottom("done").frame(pad).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::filled(ui, true, "save", "Save", ui::BLUE).clicked() {
                    ask = Some(self.save());
                }
                if ui::button(ui, "cancel", "Cancel").clicked() {
                    ask = Some(Ask::Close);
                }
            });
        });
        egui::CentralPanel::default().frame(pad).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt((self.tab as u8, self.opened)).auto_shrink(false).show(ui, |ui| {
                ui.set_width(ui.available_width() - 6.0);
                let asked = match self.tab {
                    Tab::General => self.general(ui),
                    Tab::Hotkeys => self.hotkeys(ui, desk),
                    Tab::Transfer => self.transfer(ui),
                };
                ask = ask.take().or(asked);
            });
        });
        let esc = active && self.listening.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape)) && !egui::Popup::is_any_open(ui.ctx());
        if esc && ask.is_none() {
            ask = Some(Ask::Close);
        }
        if ask.is_some() {
            self.listen(desk, None);
        }
        ask
    }

    fn general(&mut self, ui: &mut Ui) -> Option<Ask> {
        ui::group(ui, "Zones", "", |ui| {
            let mut slide = |name: &str, hint: &str, v: &mut i64, low: i64, high: i64, unit: &str| {
                ui::row(ui, name, hint, |ui| {
                    ui.spacing_mut().slider_width = 150.0;
                    let r = ui.add(egui::Slider::new(v, low..=high).suffix(unit));
                    ui::mark(name, r);
                });
            };
            slide("Multi-zone hover distance", "Hover this close to where zones touch to fill all of them. 0 turns it off.", &mut self.merge, 0, 200, " px");
            slide("Overlay opacity", "", &mut self.opacity, 10, 100, "%");
            slide("Zone gap", "", &mut self.zone_gap, 0, 40, " px");
            slide("Screen edge gap", "", &mut self.outer_gap, 0, 40, " px");
            ui::row(ui, "Show zone numbers", "", |ui| ui::toggle(ui, "numbers", &mut self.numbers));
            ui::row(ui, "Highlight color", "", |ui| {
                let r = ui.color_edit_button_srgb(&mut self.color);
                ui::mark("color", r);
            });
        });
        let mut ask = None;
        ui::group(ui, "About", "", |ui| {
            let version = concat!("GridLock ", env!("CARGO_PKG_VERSION"));
            ui::row(ui, version, "Free and open source, under the MIT license.", |ui| {
                if ui::button(ui, "github", "GitHub page").on_hover_text(GITHUB).clicked() {
                    ask = open("The page could not be opened", GITHUB.as_ref());
                }
            });
        });
        ui.add_space(14.0);
        if ui::filled(ui, true, "uninstall", "Uninstall GridLock", ui::RED).clicked() {
            ask = Some(Ask::Uninstall);
        }
        ask
    }

    fn hotkeys(&mut self, ui: &mut Ui, desk: &Desk) -> Option<Ask> {
        ui::group(ui, "Dragging a window", "Hold these while you drag.", |ui| {
            for (title, name, mods, default) in [("Show zones", "show zones", &mut self.show_zones, "shift"), ("Add more zones", "add zones", &mut self.add_zones, "ctrl")] {
                ui::row(ui, title, "", |ui| {
                    if ui::button(ui, &format!("{name} reset"), "Reset").clicked() {
                        *mods = default.into();
                    }
                    modifiers(ui, name, mods);
                });
            }
        });
        for (title, hint, kind) in [
            ("Snap the active window", "Click a key, then press the new one. You can also press a whole combination.", "snap_"),
            ("Move the active window", "", "move_"),
            ("Switch layout", "Choose the layout each one applies to the monitor your pointer is on.", "layout_"),
            ("Layout editor", "These only work inside the editor.", "editor_"),
        ] {
            let rows: Vec<usize> = (0..self.rows.len()).filter(|i| self.rows[*i].key.id.starts_with(kind)).collect();
            ui::group(ui, title, hint, |ui| rows.into_iter().for_each(|i| self.hotkey(ui, desk, i)));
        }
        ui.add_space(10.0);
        if ui::button(ui, "reset all", "Reset all hotkeys").clicked() {
            self.listen(desk, None);
            for r in &mut self.rows {
                let default = r.default.clone();
                r.set(&default);
            }
            self.show_zones = "shift".into();
            self.add_zones = "ctrl".into();
        }
        None
    }

    fn hotkey(&mut self, ui: &mut Ui, desk: &Desk, i: usize) {
        let id = self.rows[i].key.id.clone();
        let mut listen = self.listening;
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            ui.label(&self.rows[i].key.name);
            if let Some(n) = id.strip_prefix("layout_").and_then(|n| n.parse::<usize>().ok()) {
                self.layout_choice(ui, n);
            }
            let r = &mut self.rows[i];
            if r.taken && !r.symbol.is_empty() {
                ui::mark(&format!("{id} taken"), ui.label(RichText::new("Used by your desktop").color(ui::WARN).size(13.0)));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::button(ui, &format!("{id} reset"), "Reset").on_hover_text(format!("Back to {}", hotkeys::label(&r.default))).clicked() {
                    let default = r.default.clone();
                    r.set(&default);
                    listen = None;
                }
                if ui::button(ui, &format!("{id} off"), "Off").on_hover_text("Turn this hotkey off").clicked() {
                    r.set("");
                    listen = None;
                }
                let on = self.listening == Some(i);
                let text = if on { "Press a key".into() } else { hotkeys::label(&r.symbol) };
                let mut b = egui::Button::new(text).min_size(egui::vec2(110.0, 30.0));
                if on {
                    b = b.fill(ui::BLUE);
                }
                let key = ui::mark(&format!("{id} key"), ui.add(b)).on_hover_text("Click, then press a key or a whole combination");
                if key.clicked() {
                    listen = Some(i);
                } else if on && key.clicked_elsewhere() {
                    listen = None;
                }
                modifiers(ui, &format!("{id} mods"), &mut r.mods);
            });
        });
        self.listen(desk, listen);
    }

    fn layout_choice(&mut self, ui: &mut Ui, n: usize) {
        let chosen = &mut self.quick[n - 1];
        let mut options = vec![("No layout".to_string(), J::Null)];
        options.extend(profiles::all_layouts(&self.cfg));
        if !options.iter().any(|(_, s)| s == chosen) {
            options.push((profiles::spec_label(&self.cfg, chosen), chosen.clone())); // set in the file
        }
        let now = options.iter().find(|(_, s)| s == chosen).map_or("", |(t, _)| t).to_string();
        let r = egui::ComboBox::from_id_salt(("quick", n)).selected_text(now).width(170.0).height(420.0).truncate().show_ui(ui, |ui| {
            for (name, spec) in options {
                let r = ui.selectable_value(chosen, spec, &name);
                ui::mark(&format!("quick {n} {name}"), r);
            }
        });
        ui::mark(&format!("quick {n}"), r.response);
    }

    fn transfer(&mut self, ui: &mut Ui) -> Option<Ask> {
        let mut ask = None;
        ui::group(ui, "Import layouts", "Add layouts from a file you exported earlier. Your current layouts are kept.", |ui| {
            if ui::button(ui, "import", "Import from a file").clicked() {
                ask = Some(Ask::Import);
            }
        });
        ui::group(ui, "Export layouts", "Save the ticked layouts to one file, as a backup or to use on another computer.", |ui| {
            for (_, name, on) in &mut self.ticks {
                ui::mark(&format!("tick {name}"), ui.checkbox(on, name.as_str()));
            }
            if ui::button_if(ui, self.ticks.iter().any(|t| t.2), "export", "Export ticked").clicked() {
                ask = Some(Ask::Export(self.ticks.iter().filter(|t| t.2).map(|t| t.0.clone()).collect()));
            }
        });
        ui::group(ui, "Where your layouts are saved",
            "This file holds all your layouts, hotkeys and settings.",
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::Label::new(config::path().display().to_string()).selectable(true));
                    if ui::button(ui, "folder", "Open folder").clicked() {
                        ask = open("The folder could not be opened", config::dir().as_os_str());
                    }
                });
            });
        ask
    }

    fn save(&mut self) -> Ask {
        let keys: hotkeys::Keys = self.rows.iter().map(|r| (r.key.id.clone(), r.combo())).collect();
        let mut wrong = hotkeys::problems(&keys);
        if !self.add_zones.is_empty() && self.add_zones.split('+').all(|m| self.show_zones.split('+').any(|s| s == m)) {
            wrong.push("“Add more zones” needs a different key from “Show zones”.".into());
        }
        if !wrong.is_empty() {
            self.tab = Tab::Hotkeys;
            wrong.truncate(5);
            return Ask::Say("Check your hotkeys".into(), wrong.join("\n\n"));
        }
        let named = |m: &str| J::from(if m.is_empty() { "none" } else { m });
        // A fresh copy: a hotkey or the tray may have switched layout meanwhile.
        config::edit(|cfg| {
            let s = &mut cfg["settings"];
            s["activation_modifier"] = named(&self.show_zones);
            s["multizone_modifier"] = named(&self.add_zones);
            s["show_zone_numbers"] = self.numbers.into();
            s["opacity"] = self.opacity.into();
            s["merge_distance"] = self.merge.into();
            s["zone_gap"] = self.zone_gap.into();
            s["outer_gap"] = self.outer_gap.into();
            let [r, g, b] = self.color;
            s["zone_highlight_color"] = format!("#{r:02X}{g:02X}{b:02X}").into();
            cfg["hotkeys"] = json!({});
            for r in self.rows.iter().filter(|r| r.combo() != r.default) {
                cfg["hotkeys"][&r.key.id] = r.combo().into();
            }
            cfg["quick_keys"] = json!({});
            for (i, spec) in self.quick.iter().enumerate().filter(|(_, s)| !s.is_null()) {
                cfg["quick_keys"][(i + 1).to_string()] = spec.clone();
            }
        });
        Ask::Close
    }
}
