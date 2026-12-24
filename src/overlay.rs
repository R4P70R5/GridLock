//! The see-through zones shown while dragging: one click-through window per
//! monitor, drawn straight with X11.
use crate::config::{flag, int, text};
use crate::layouts::{Rect, Zone};
use crate::x11::{Monitor, X11};
use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use serde_json::Value as J;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

type Rgba = (u8, u8, u8, u8);

/// "#0078D7" as red, green, blue.
pub fn hex(color: &str) -> (u8, u8, u8) {
    let v = u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or(0xffffff);
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn color(settings: &J, key: &str, default: &str, alpha: i64) -> Rgba {
    let (r, g, b) = hex(text(settings, key, default));
    (r, g, b, alpha.clamp(0, 255) as u8)
}

/// What is painted, bottom to top, relative to the monitor.
type Layers = Vec<(Rect, Rgba)>;

fn outline((x, y, w, h): Rect, t: i64, c: Rgba, out: &mut Layers) {
    out.extend([((x, y, w, t), c), ((x, y + h - t, w, t), c), ((x, y + t, t, h - 2 * t), c), ((x + w - t, y + t, t, h - 2 * t), c)]);
}

/// One color over a premultiplied ARGB pixel.
fn over(under: u32, (r, g, b, a): Rgba) -> u32 {
    let a = a as u32;
    let mix = |shift: u32, c: u32| ((c * a + (under >> shift & 255) * (255 - a) + 127) / 255) << shift;
    mix(24, 255) | mix(16, r as u32) | mix(8, g as u32) | mix(0, b as u32)
}

fn pixel(layers: &Layers, x: i64, y: i64) -> u32 {
    let inside = |r: &Rect| r.0 <= x && x < r.0 + r.2 && r.1 <= y && y < r.1 + r.3;
    layers.iter().filter(|(r, _)| inside(r)).fold(0, |p, (_, c)| over(p, *c))
}

pub struct Overlay {
    pub monitor: Monitor,
    win: Window,
    map: Colormap,
    gc: Gcontext,
    shown: Option<Layers>,
}

impl Overlay {
    pub fn new(x: &X11, monitor: Monitor) -> Option<Self> {
        let c = &x.conn;
        let screen = &c.setup().roots[x.screen];
        let depth = screen.allowed_depths.iter().find(|d| d.depth == 32)?;
        let visual = depth.visuals.iter().find(|v| v.class == VisualClass::TRUE_COLOR)?.visual_id;
        let (win, map, gc) = (c.generate_id().ok()?, c.generate_id().ok()?, c.generate_id().ok()?);
        c.create_colormap(ColormapAlloc::NONE, map, x.root, visual).ok()?;
        let look = CreateWindowAux::new().background_pixel(0).border_pixel(0).colormap(map).override_redirect(1);
        c.create_window(32, win, x.root, monitor.x as i16, monitor.y as i16, monitor.width as u16, monitor.height as u16, 0,
                        WindowClass::INPUT_OUTPUT, visual, &look).ok()?;
        c.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0)).ok()?;
        // Clicks and the drag itself pass through.
        c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[]).ok()?;
        c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"GridLock zones").ok()?;
        let kind = x.atom("_NET_WM_WINDOW_TYPE_NOTIFICATION");
        c.change_property32(PropMode::REPLACE, win, x.atom("_NET_WM_WINDOW_TYPE"), AtomEnum::ATOM, &[kind]).ok()?;
        Some(Overlay { monitor, win, map, gc, shown: None })
    }

    pub fn show(&mut self, x: &X11, s: &J, zones: &[Zone], lit: &[i64], target: Option<Rect>) {
        let opacity = 255 * int(s, "opacity", 45) / 100;
        let hi = color(s, "zone_highlight_color", "#0078D7", opacity);
        let idle = color(s, "zone_inactive_color", "#4C4C4C", (opacity - 15).max(60));
        let border = color(s, "zone_border_color", "#FFFFFF", 230);
        let (ox, oy) = (self.monitor.x, self.monitor.y);
        let mut layers = vec![];
        for z in zones {
            let (on, r) = (lit.contains(&z.index), (z.x - ox, z.y - oy, z.w, z.h));
            layers.push((r, if on { hi } else { idle }));
            outline(r, if on { 3 } else { 2 }, if on { hi } else { border }, &mut layers);
        }
        if let Some((tx, ty, w, h)) = target {
            outline((tx - ox, ty - oy, w, h), 6, color(s, "zone_highlight_color", "#0078D7", 255), &mut layers);
        }
        if self.shown.as_ref() == Some(&layers) {
            return;
        }
        let numbers = flag(s, "show_zone_numbers").then(|| color(s, "zone_number_color", "#FFFFFF", 230));
        let _ = self.paint(x, &layers, zones, numbers);
        self.shown = Some(layers);
    }

    fn paint(&self, x: &X11, layers: &Layers, zones: &[Zone], numbers: Option<Rgba>) -> Result<(), Box<dyn std::error::Error>> {
        let (c, m) = (&x.conn, &self.monitor);
        let buf = c.generate_id()?;
        c.create_pixmap(32, buf, self.win, m.width as u16, m.height as u16)?;
        // The edges of everything cut the screen into cells of one color each.
        let cuts = |size: i64, ends: &dyn Fn(&Rect) -> [i64; 2]| {
            let mut v: Vec<i64> = layers.iter().flat_map(|(r, _)| ends(r)).chain([0, size]).map(|p| p.clamp(0, size)).collect();
            v.sort();
            v.dedup();
            v
        };
        let xs = cuts(m.width, &|r| [r.0, r.0 + r.2]);
        let ys = cuts(m.height, &|r| [r.1, r.1 + r.3]);
        let mut by_color: std::collections::HashMap<u32, Vec<Rectangle>> = Default::default();
        for y in ys.windows(2) {
            for x in xs.windows(2) {
                by_color.entry(pixel(layers, x[0], y[0])).or_default().push(Rectangle {
                    x: x[0] as i16, y: y[0] as i16, width: (x[1] - x[0]) as u16, height: (y[1] - y[0]) as u16,
                });
            }
        }
        for (color, cells) in by_color {
            c.change_gc(self.gc, &ChangeGCAux::new().foreground(color))?;
            c.poly_fill_rectangle(buf, self.gc, &cells)?;
        }
        if let Some(color) = numbers {
            for z in zones {
                self.number(x, buf, layers, z, color)?;
            }
        }
        // As the window's background, the X server repaints it by itself.
        c.change_window_attributes(self.win, &ChangeWindowAttributesAux::new().background_pixmap(buf))?;
        c.clear_area(false, self.win, 0, 0, 0, 0)?;
        c.free_pixmap(buf)?;
        if self.shown.is_none() {
            c.configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
            c.map_window(self.win)?;
        }
        c.flush()?;
        Ok(())
    }

    fn number(&self, x: &X11, buf: Pixmap, layers: &Layers, z: &Zone, color: Rgba) -> Result<(), Box<dyn std::error::Error>> {
        let font = FontRef::try_from_slice(include_bytes!("../assets/digits.ttf"))?;
        let scale = PxScale::from((self.monitor.height / 22).max(28) as f32 * 1.2);
        let font = font.as_scaled(scale);
        let label = z.index.to_string();
        let width: f32 = label.chars().map(|d| font.h_advance(font.glyph_id(d))).sum();
        let (w, h) = (width.ceil() as i64 + 2, font.height().ceil() as i64);
        let (left, top) = (z.x - self.monitor.x + (z.w - w) / 2, z.y - self.monitor.y + (z.h - h) / 2);
        let mut px: Vec<u32> = (0..w * h).map(|i| pixel(layers, left + i % w, top + i / w)).collect();
        let mut at = 1.0;
        for d in label.chars() {
            let mut g = font.scaled_glyph(d);
            g.position = ab_glyph::point(at, font.ascent());
            at += font.h_advance(g.id);
            if let Some(o) = font.outline_glyph(g) {
                let b = o.px_bounds();
                o.draw(|gx, gy, cover| {
                    let (gx, gy) = (gx as i64 + b.min.x as i64, gy as i64 + b.min.y as i64);
                    if (0..w).contains(&gx) && (0..h).contains(&gy) {
                        let p = &mut px[(gy * w + gx) as usize];
                        *p = over(*p, (color.0, color.1, color.2, (color.3 as f32 * cover.min(1.0)) as u8));
                    }
                });
            }
        }
        let little = x.conn.setup().image_byte_order == ImageOrder::LSB_FIRST;
        let bytes: Vec<u8> = px.iter().flat_map(|p| if little { p.to_le_bytes() } else { p.to_be_bytes() }).collect();
        x.conn.put_image(ImageFormat::Z_PIXMAP, buf, self.gc, w as u16, h as u16, left as i16, top as i16, 0, 32, &bytes)?;
        Ok(())
    }

    pub fn hide(&mut self, x: &X11) {
        if self.shown.take().is_some() {
            let _ = x.conn.unmap_window(self.win);
            let _ = x.conn.flush();
        }
    }

    pub fn destroy(self, x: &X11) {
        let _ = x.conn.destroy_window(self.win);
        let _ = x.conn.free_colormap(self.map);
        let _ = x.conn.free_gc(self.gc);
        let _ = x.conn.flush();
    }
}
