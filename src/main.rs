//! GridLock: a window zone manager.
mod app;
mod config;
mod daemon;
mod desk;
mod editor;
mod hotkeys;
mod keysyms;
mod layouts;
mod model;
mod overlay;
mod plasma;
mod profiles;
mod service;
mod session;
mod settings;
mod shell;
mod transfer;
mod tray;
mod ui;
mod x11;

use desk::Desk;
use serde_json::{Value as J, json};

const HELP: &str = "\
GridLock, a window zone manager.

usage: gridlock [command]

  app                       open the control panel (also without a command)
  tray                      run in the system tray, without the window
  run                       start snapping (dragging and hotkeys)
  monitors                  list monitors and their work areas
  layouts                   list the layouts you can use
  show                      show the zones on each monitor
  set-layout SPEC [--monitor NAME]
                            use a layout: grid:2x3, columns:4, custom:Name
  snap NUMBER               snap the active window to a zone
  editor [--mode grid|canvas] [--name NAME] [--monitor NAME]
                            make a layout, or replace the one with that name
  config                    print where the settings are saved
  version                   print the version";

type Res = Result<(), String>;

/// The value after an option such as --monitor (or --monitor=NAME).
fn option(args: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| a == name || a.starts_with(&format!("{name}="))) else { return Ok(None) };
    let arg = args.remove(i);
    if let Some((_, v)) = arg.split_once('=') {
        return Ok(Some(v.into()));
    }
    if i < args.len() { Ok(Some(args.remove(i))) } else { Err(format!("{name} needs a value")) }
}

/// The only argument that may be left.
fn only(args: Vec<String>, what: &str) -> Result<String, String> {
    match <[String; 1]>::try_from(args) {
        Ok([a]) => Ok(a),
        Err(_) => Err(format!("expected {what}; see gridlock --help")),
    }
}

fn parse_spec(text: &str) -> Result<J, String> {
    let (kind, arg) = text.split_once(':').unwrap_or((text, ""));
    let num = |t: &str, d: i64| if t.is_empty() { Ok(d) } else { t.parse().ok().filter(|n| (1..=100).contains(n)).ok_or(format!("not a number of zones: {t:?}")) };
    match kind.to_lowercase().as_str() {
        "grid" => {
            let (r, c) = arg.split_once('x').unwrap_or((arg, ""));
            Ok(json!({"type": "grid", "rows": num(r, 2)?, "cols": num(c, 2)?}))
        }
        k @ ("columns" | "rows" | "focus" | "priority") => Ok(json!({"type": k, "count": num(arg, 3)?})),
        "custom" => Ok(json!({"type": "custom", "name": arg})),
        _ => Err(format!("unknown layout: {text:?}")),
    }
}

fn monitors() -> Res {
    let d = Desk::new()?;
    for m in d.monitors() {
        let (x, y, w, h) = d.work_area(&m);
        println!("{}: {}x{}+{}+{}{}", m.name, m.width, m.height, m.x, m.y, if m.primary { " *primary" } else { "" });
        println!("    work-area: {w}x{h}+{x}+{y}");
    }
    Ok(())
}

fn list_layouts() -> Res {
    println!("Templates (use with set-layout):\n  focus:N  columns:N  rows:N  grid:RxC  priority:N\n\nCustom layouts:");
    for l in config::customs(&config::load()) {
        let info = &l["info"];
        let what = if l["type"] == "grid" { format!("{}x{} grid", info["rows"], info["columns"]) }
                   else { format!("canvas, {} zones", info["zones"].as_array().map_or(0, Vec::len)) };
        println!("  {:?}  [{what}]  uuid={}", config::name_of(l), l["uuid"].as_str().unwrap_or(""));
    }
    Ok(())
}

fn show() -> Res {
    let (cfg, d) = (config::load(), Desk::new()?);
    for m in d.monitors() {
        let spec = layouts::spec_for_monitor(&cfg, &m.name);
        println!("{}  applied={spec}", m.name);
        for z in layouts::resolve(&spec, d.work_area(&m), &cfg["settings"], &cfg)? {
            println!("    zone {}: {}x{}+{}+{}", z.index, z.w, z.h, z.x, z.y);
        }
    }
    Ok(())
}

fn set_layout(mut args: Vec<String>) -> Res {
    let monitor = option(&mut args, "--monitor")?.unwrap_or("default".into());
    let spec = parse_spec(&only(args, "one layout")?)?;
    let (mut cfg, d) = (config::load(), Desk::new()?);
    let mons = d.monitors();
    let mon = if monitor == "default" { mons.first() } else { mons.iter().find(|m| m.name == monitor) };
    let mon = mon.ok_or(format!("no such monitor: {monitor}"))?;
    layouts::resolve(&spec, d.work_area(mon), &cfg["settings"], &cfg)?;
    println!("set {monitor} -> {spec}");
    cfg["applied"][&monitor] = spec;
    config::save(&cfg);
    Ok(())
}

fn snap(args: Vec<String>) -> Res {
    let n: i32 = only(args, "one zone number")?.parse().map_err(|_| "expected a zone number")?;
    if shell::wayland() {
        let why = shell::problem();
        if !["", "update"].contains(&why) {
            return Err(shell::message(why).into());
        }
        if !shell::snap(n) {
            return Err(format!("no active window, or no zone {n}"));
        }
        println!("snapped to zone {n}");
        return Ok(());
    }
    if plasma::here() {
        plasma::snap(n.into())?;
        println!("snapped to zone {n}");
        return Ok(());
    }
    let (cfg, x) = (config::load(), x11::X11::new()?);
    let win = x.active_window().ok_or("no active window")?;
    let (gx, gy, w, h) = x.frame_geometry(win);
    let mon = x.monitor_at(gx + w / 2, gy + h / 2);
    let zones = layouts::resolve(&layouts::spec_for_monitor(&cfg, &mon.name), x.work_area(&mon), &cfg["settings"], &cfg)?;
    let z = zones.iter().find(|z| z.index == n as i64).ok_or(format!("no zone {n} (layout has {})", zones.len()))?;
    let used = x.move_resize_frame(win, z.rect());
    std::thread::sleep(std::time::Duration::from_millis(300));
    if x.frame_extents(win) != used {
        x.move_resize_frame(win, z.rect()); // changed by unmaximizing
    }
    x.activate(win);
    x.pointer(); // a round trip, so everything has been sent
    println!("snapped to zone {n}: {:?}", z.rect());
    Ok(())
}

/// Zone positions as text, for checking them.
fn resolve_all() -> Res {
    let cases: J = serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
    let out: Vec<J> = cases.as_array().into_iter().flatten().map(|c| {
        let (cfg, s, w) = (&c["cfg"], &c["cfg"]["settings"], &c["work"]);
        let n = |v: &J| v.as_i64().unwrap_or(0);
        let zones = layouts::resolve(&cfg["applied"]["default"], (n(&w[0]), n(&w[1]), n(&w[2]), n(&w[3])), s, cfg).unwrap_or_default();
        let points = c["pts"].as_array().into_iter().flatten();
        let near: Vec<Vec<i64>> = points.map(|p| layouts::zones_near(&zones, s, n(&p[0]), n(&p[1]))).collect();
        let bounds: Vec<J> = near.iter().map(|n| layouts::bounding_rect(&zones, n).map_or(json!([]), |r| json!(r))).collect();
        let list: Vec<_> = zones.iter().map(|z| [z.index, z.x, z.y, z.w, z.h]).collect();
        json!([list, near, bounds])
    }).collect();
    let keys: serde_json::Map<String, J> = hotkeys::defaults("ctrl+alt|super+ctrl").into_iter().map(|(k, v)| (k, v.into())).collect();
    println!("{}", json!({"out": out, "keys": keys, "settings": config::default_settings(), "templates": profiles::templates()}));
    Ok(())
}

fn main() {
    // Output cut short by a pipe (gridlock layouts | head) is not an error.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = if args.is_empty() { "app".into() } else { args.remove(0) };
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return;
    }
    let done = match command.as_str() {
        "app" => app::launch(),
        "tray" => tray::run(args.iter().any(|a| a == "--login")),
        "run" => daemon::run(),
        "monitors" => monitors(),
        "layouts" => list_layouts(),
        "show" => show(),
        "set-layout" => set_layout(args),
        "snap" => snap(args),
        "editor" => editor::launch(args),
        "config" => {
            config::load(); // makes sure it is there
            println!("{}", config::path().display());
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("GridLock {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "help" | "-h" | "--help" => {
            println!("{HELP}");
            Ok(())
        }
        "_resolve" => resolve_all(),
        "_installed" => {
            session::installed(args.first().is_some_and(|a| a == "upgrade"));
            Ok(())
        }
        "_removing" => {
            session::removing();
            Ok(())
        }
        other => Err(format!("unknown command: {other}; see gridlock --help")),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
