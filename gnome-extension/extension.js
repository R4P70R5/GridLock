// GridLock for GNOME on Wayland. Wayland does not let an app see or move other
// windows, so here the part that snaps runs inside GNOME Shell. It reads the
// same config.json as the app, which stays the place to edit everything.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {TopBarIcon} from './panel.js';
import * as Z from './zones.js';

const BUS_NAME = 'org.gridlock.Shell';
const BUS_PATH = '/org/gridlock/Shell';
const IFACE = `<node><interface name="${BUS_NAME}">
<method name="State"><arg type="s" direction="out"/></method>
<method name="Start"/>
<method name="Snap"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
<method name="Free"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
<method name="Pause"><arg type="b" direction="in"/></method>
<method name="Present"/>
</interface></node>`;
const UNCONSTRAINED = 1024;     // META_GRAB_OP_WINDOW_FLAG_UNCONSTRAINED

// The app has been opened since login. Kept outside the class because GNOME
// turns extensions off and on again around the lock screen.
let started = false;

function maskOf(name) {
    const M = Clutter.ModifierType, masks = {
        shift: M.SHIFT_MASK, ctrl: M.CONTROL_MASK, control: M.CONTROL_MASK,
        alt: M.MOD1_MASK, super: M.MOD4_MASK, win: M.MOD4_MASK,
        meta: M.MOD4_MASK,
    };
    return (name ?? '').toLowerCase().split('+')
        .reduce((mask, part) => mask | (masks[part] ?? 0), 0);
}

function rgba(hex, alpha) {
    const n = parseInt(/^#[0-9a-f]{6}$/i.test(hex) ? hex.slice(1) : '0078D7', 16);
    return `rgba(${n >> 16},${n >> 8 & 255},${n & 255},${alpha.toFixed(3)})`;
}

export default class GridLock extends Extension {
    enable() {
        // On Xorg the app does the snapping itself.
        if (!(Meta.is_wayland_compositor?.() ?? true))
            return;
        this._enabled = true;
        this._cfg = null;
        this._timers = new Set();
        this._actions = new Map();
        this._conflicts = [];
        this._names = new Map();
        this._drag = null;
        this._overlay = [];

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, BUS_PATH);
        this._busId = Gio.bus_own_name_on_connection(Gio.DBus.session,
            BUS_NAME, Gio.BusNameOwnerFlags.NONE, null, null);

        global.display.connectObject(
            'grab-op-begin', (_d, win, op) => this._grabBegin(win, op),
            'grab-op-end', (_d, win) => this._grabEnd(win),
            'accelerator-activated', (_d, action) => this._hotkey(action),
            this);
        Main.layoutManager.connectObject('monitors-changed',
            () => this._readNames(), this);
        this._readNames();

        // The package was removed: stop now, not at the next login.
        this._own = this.dir.get_child('metadata.json')
            .monitor_file(Gio.FileMonitorFlags.NONE, null);
        this._own.connect('changed', () => this._later(3000, () => {
            if (!this.dir.get_child('metadata.json').query_exists(null))
                this.disable();
        }));
        this._watchConfig();
        this._loadConfig();
    }

    /** On Wayland the app has no tray icon of its own. */
    _updateIcon() {
        const s = this._cfg?.settings;
        const show = s && (started || s.autostart !== false);
        if (show && !this._icon) {
            this._icon = new TopBarIcon(this);
            Main.panel.addToStatusArea(this.uuid, this._icon);
        } else if (!show) {
            this._icon?.destroy();
            this._icon = null;
        }
        this._icon?.refresh();
    }

    disable() {
        if (!this._enabled)
            return;
        this._enabled = false;
        global.display.disconnectObject(this);
        Main.layoutManager.disconnectObject(this);
        this._icon?.destroy();
        this._icon = null;
        this._endDrag();
        this._releaseKeys();
        for (const id of this._timers)
            GLib.source_remove(id);
        this._timers.clear();
        this._own?.cancel();
        this._watch?.cancel();
        this._own = this._watch = null;
        Gio.bus_unown_name(this._busId);
        this._dbus.unexport();
        this._dbus = this._cfg = null;
    }

    /** Run once after `ms`; dropped if the extension is turned off. */
    _later(ms, action) {
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            this._timers.delete(id);
            action();
            return GLib.SOURCE_REMOVE;
        });
        this._timers.add(id);
        return id;
    }

    _cancel(id) {
        if (id && this._timers.delete(id))
            GLib.source_remove(id);
    }

    // ------------------------------------------------------------- config
    get _dir() {
        return GLib.build_filenamev([GLib.get_user_config_dir(), 'gridlock']);
    }

    get _file() {
        return GLib.build_filenamev([this._dir, 'config.json']);
    }

    _watchConfig() {
        if (this._watch || !GLib.file_test(this._dir, GLib.FileTest.IS_DIR))
            return;
        this._watch = Gio.File.new_for_path(this._dir).monitor_directory(
            Gio.FileMonitorFlags.WATCH_MOVES, null);
        this._watch.connect('changed', (_m, file, other) => {
            if (![file, other].some(f => f?.get_basename() === 'config.json'))
                return;
            this._cancel(this._reload);
            this._reload = this._later(50, () => this._loadConfig());
        });
    }

    _loadConfig() {
        let cfg = null;
        try {
            const [, bytes] = GLib.file_get_contents(this._file);
            cfg = JSON.parse(new TextDecoder().decode(bytes));
        } catch (e) {
            if (!e.matches?.(GLib.FileError, GLib.FileError.NOENT))
                return;             // half-edited: keep what we have
        }
        if (cfg)
            cfg.settings = {...Z.SETTINGS, ...cfg.settings};
        this._cfg = cfg;
        this._active = maskOf(cfg?.settings.activation_modifier);
        this._multi = maskOf(cfg?.settings.multizone_modifier);
        this._grabKeys();
        this._updateIcon();
    }

    /** With AutoStart off, wait until the app is opened. */
    get _on() {
        const s = this._cfg?.settings;
        return !!s && s.snapping !== false && (started || s.autostart !== false);
    }

    // ----------------------------------------------------------- monitors
    /** Connector names ("HDMI-1"), which layouts are saved under. */
    _readNames() {
        const mm = global.backend.get_monitor_manager();
        const use = connectors => {
            this._names.clear();
            for (const c of connectors) {
                const i = mm.get_monitor_for_connector(c);
                if (i >= 0 && !this._names.has(i))
                    this._names.set(i, c);
            }
        };
        if (mm.get_monitors) {
            use(mm.get_monitors().map(m => m.get_connector()));
            return;
        }
        // Before GNOME 48 only the display settings interface lists them.
        Gio.DBus.session.call('org.gnome.Mutter.DisplayConfig',
            '/org/gnome/Mutter/DisplayConfig', 'org.gnome.Mutter.DisplayConfig',
            'GetCurrentState', null, null, Gio.DBusCallFlags.NONE, 5000, null,
            (conn, res) => {
                try {
                    const [, mons] = conn.call_finish(res).recursiveUnpack();
                    if (this._enabled)
                        use(mons.map(m => m[0][0]));
                } catch (e) {
                    logError(e, 'GridLock: could not read monitor names');
                }
            });
    }

    _name(i) {
        return this._names.get(i) ?? `mon${i}`;
    }

    _work(i) {
        const r = global.workspace_manager.get_active_workspace()
            .get_work_area_for_monitor(i);
        return [r.x, r.y, r.width, r.height];
    }

    _zones(i) {
        return Z.zonesFor(this._cfg, this._name(i), this._work(i));
    }

    _monitorAt(x, y) {
        const i = Main.layoutManager.monitors.findIndex(m => x >= m.x &&
            x < m.x + m.width && y >= m.y && y < m.y + m.height);
        return i < 0 ? Main.layoutManager.primaryIndex : i;
    }

    // ----------------------------------------------------------- dragging
    _grabBegin(win, op) {
        if (win)        // it is the user's again
            this._cancel(win._gridlockRetry);
        if (!win || (op & ~UNCONSTRAINED) !== Meta.GrabOp.MOVING || !this._on)
            return;
        this._endDrag();
        const [x, y] = global.get_pointer();
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 16, () => {
            this._dragTick();
            return GLib.SOURCE_CONTINUE;
        });
        this._timers.add(id);
        this._drag = {win, id, start: [x, y], moved: false, showing: false,
            monitor: -1, selected: [], shown: ''};
    }

    // Modifiers can be pressed or let go at any time during the drag.
    _dragTick() {
        const d = this._drag, [x, y, mods] = global.get_pointer();
        d.moved ||= Math.hypot(x - d.start[0], y - d.start[1]) >= 8;
        if (!d.moved)
            return;
        if ((mods & this._active) === this._active) {
            d.showing = true;
            this._hover(x, y, mods);
            this._quietTiling();
        } else if (d.showing) {
            d.showing = false;
            d.selected = [];
            this._clearOverlay();
        }
    }

    _hover(x, y, mods) {
        const d = this._drag, s = this._cfg.settings;
        const mon = this._monitorAt(x, y), zones = this._zones(mon);
        // Over the top bar or dock counts as the nearest edge of the zones.
        const [ax, ay, aw, ah] = this._work(mon);
        x = Math.min(Math.max(x, ax), ax + aw - 1);
        y = Math.min(Math.max(y, ay), ay + ah - 1);
        if (mon !== d.monitor) {        // zone numbers are per monitor
            d.monitor = mon;
            d.selected = [];
        }
        if (this._multi && (mods & this._multi) === this._multi) {
            const z = Z.zoneAt(zones, x, y, s);
            if (z && !d.selected.includes(z.index))
                d.selected.push(z.index);
        } else {
            d.selected = Z.zonesNear(zones, x, y, s);
        }
        d.target = Z.bounding(zones, d.selected);
        const lit = Z.covered(zones, d.selected, d.target);
        const now = JSON.stringify([mon, lit, d.target]);
        if (now === d.shown)
            return;
        d.shown = now;
        this._clearOverlay();
        Main.layoutManager.monitors.forEach((m, i) => {
            if (i === mon)
                this._draw(m, zones, lit, d.target);
            else if (s.show_on_all_monitors)
                this._draw(m, this._zones(i), [], null);
        });
        d.shown = now;
    }

    _grabEnd(win) {
        const d = this._drag;
        if (!d || (win && win !== d.win))
            return;
        const [x, y, mods] = global.get_pointer();
        // Still held: canceled with Esc, or restarted by another extension.
        const dropped = !(mods & Clutter.ModifierType.BUTTON1_MASK);
        let target = null;
        if (d.showing && dropped) {
            this._hover(x, y, mods);
            target = d.target;
            this._quietTiling();
        }
        this._endDrag();
        // After every other handler of this drop has had its turn.
        if (target)
            this._later(0, () => this._place(d.win, target));
    }

    _endDrag() {
        if (this._drag)
            this._cancel(this._drag.id);
        this._drag = null;
        this._clearOverlay();
    }

    /** Ubuntu's Tiling Assistant reacts to the same drag near screen edges.
     * While our zones are showing, make it forget where it would tile. */
    _quietTiling() {
        for (const id of ['tiling-assistant@ubuntu.com',
            'tiling-assistant@leleat-on-github']) {
            const h = Main.extensionManager.lookup(id)?.stateObj?._moveHandler;
            try {
                if (h?._tileRect) {
                    h._tileRect = null;
                    h._splitRects?.clear();
                    h._tilePreview?.close();
                }
            } catch {}
        }
        Main.wm._hideTilePreview?.();       // GNOME's own edge tiling
    }

    // ------------------------------------------------------------ overlay
    _draw(m, zones, lit, target) {
        const s = this._cfg.settings;
        const alpha = Math.trunc(255 * s.opacity / 100) / 255;
        const rest = Math.max(60 / 255, alpha - 15 / 255);
        const font = Math.max(28, Math.floor(m.height / 22));
        // CSS lengths are multiplied by this; positions are not.
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const add = (x, y, w, h, style, text = '') => {
            const box = new St.Bin({x, y, width: w, height: h, style,
                reactive: false});
            if (text)
                box.set_child(new St.Label({text}));
            Main.layoutManager.uiGroup.add_child(box);
            this._overlay.push(box);
        };
        for (const z of zones) {
            const on = lit.includes(z.index);
            const fill = rgba(on ? s.zone_highlight_color : s.zone_inactive_color,
                on ? alpha : rest);
            const edge = on ? rgba(s.zone_highlight_color, alpha)
                : rgba(s.zone_border_color, 0.9);
            add(z.x, z.y, z.w, z.h,
                `background-color:${fill};border:${2 / scale}px solid ${edge};` +
                `color:${rgba(s.zone_number_color, 0.9)};font-weight:bold;` +
                `font-size:${font / scale}px;`,
                s.show_zone_numbers ? `${z.index}` : '');
        }
        if (target) {
            add(...target, `border:${6 / scale}px solid ` +
                `${rgba(s.zone_highlight_color, 1)};`);
        }
    }

    _clearOverlay() {
        this._overlay.forEach(a => a.destroy());
        this._overlay = [];
        if (this._drag)
            this._drag.shown = '';
    }

    // ------------------------------------------------------------ placing
    _place(win, target, tries = 0) {
        if (!win.get_compositor_private())      // closed meanwhile
            return;
        if (win.is_fullscreen())
            win.unmake_fullscreen();
        if (win.maximized_horizontally || win.maximized_vertically) {
            if (win.unmaximize.length > 0)      // before GNOME 49
                win.unmaximize(Meta.MaximizeFlags.BOTH);
            else
                win.unmaximize();
        }
        if (win.tiledRect) {                    // no longer Tiling Assistant's
            win.isTiled = false;
            win.tiledRect = null;
        }
        // Move first: GNOME ignores the position of a move-and-resize when the
        // window cannot be made that small.
        win.move_frame(true, target[0], target[1]);
        win.move_resize_frame(true, ...target);
        // An app may settle on another size first, e.g. after unmaximizing, and
        // GNOME holds back changes for up to a second while an X11 app redraws.
        this._watchSnap(win, target, tries);
    }

    _watchSnap(win, target, tries) {
        this._cancel(win._gridlockRetry);
        win._gridlockRetry = this._later(tries ? 300 : 150,
            () => this._settle(win, target, tries + 1));
    }

    _settle(win, target, tries) {
        if (!win.get_compositor_private() || win.maximized_horizontally ||
            win.maximized_vertically || win.is_fullscreen() || win.tiledRect)
            return;
        const r = win.get_frame_rect();
        const moved = r.x !== target[0] || r.y !== target[1];
        const sized = r.width !== target[2] || r.height !== target[3];
        // A window may be unable to get that small, so only the position is
        // worth insisting on. Keep looking for a while even when all is well:
        // some X11 apps go back to where they were a second later.
        if (moved ? tries < 14 : sized && tries < 3)
            this._place(win, target, tries);
        else if (tries < 6)
            this._watchSnap(win, target, tries);
    }

    _activeWindow() {
        const win = global.display.focus_window;
        return win && win.allows_move() &&
            ![Meta.WindowType.DESKTOP, Meta.WindowType.DOCK]
                .includes(win.get_window_type()) ? win : null;
    }

    _snapTo(n) {
        const win = this._activeWindow();
        if (!win || !this._cfg)
            return false;
        const z = this._zones(win.get_monitor()).find(q => q.index === n);
        if (z)
            this._place(win, [z.x, z.y, z.w, z.h]);
        return !!z;
    }

    _move(dir) {
        const win = this._activeWindow();
        if (!win)
            return;
        const r = win.get_frame_rect();
        const z = Z.neighbor(this._zones(win.get_monitor()),
            r.x + r.width / 2, r.y + r.height / 2, dir);
        if (z)
            this._place(win, [z.x, z.y, z.w, z.h]);
    }

    /** Apply quick layout `n` to the monitor under the pointer. */
    _applyLayout(n) {
        const spec = this._cfg.quick_keys?.[n];
        if (!spec)
            return;
        const [x, y] = global.get_pointer();
        this.applySpec(spec, this._name(this._monitorAt(x, y)));
    }

    applySpec(spec, monitor) {
        this._edit(cfg => ((cfg.applied ??= {})[monitor] = spec));
    }

    changeSetting(key, value) {
        started = true;         // using the icon counts as opening the app
        this._edit(cfg => ((cfg.settings ??= {})[key] = value));
    }

    /** Change only this in the file; `_cfg` has defaults filled in. */
    _edit(change) {
        try {
            const [, bytes] = GLib.file_get_contents(this._file);
            const raw = JSON.parse(new TextDecoder().decode(bytes));
            change(raw);
            GLib.file_set_contents(this._file, JSON.stringify(raw, null, 2));
        } catch (e) {
            logError(e, 'GridLock: could not save');
        }
        this._loadConfig();
    }

    // ------------------------------------------------------------ hotkeys
    _grabKeys() {
        this._releaseKeys();
        this._conflicts = [];
        if (!this._on || this._pause)
            return;
        for (const [id, combo] of Object.entries(Z.hotkeys(this._cfg))) {
            if (!combo)
                continue;
            const action = this._grab(combo);
            if (action)
                this._actions.set(action, id);
            else
                this._conflicts.push(combo);
        }
    }

    _grab(combo) {
        const action = global.display.grab_accelerator(Z.accelerator(combo),
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT);
        if (action === Meta.KeyBindingAction.NONE)
            return 0;
        Main.wm.allowKeybinding(Meta.external_binding_name_for_action(action),
            Shell.ActionMode.NORMAL);
        return action;
    }

    _ungrab(action) {
        global.display.ungrab_accelerator(action);
        Main.wm.allowKeybinding(Meta.external_binding_name_for_action(action),
            Shell.ActionMode.NONE);
    }

    _releaseKeys() {
        for (const action of this._actions.keys())
            this._ungrab(action);
        this._actions.clear();
    }

    _hotkey(action) {
        const id = this._actions.get(action);
        if (!id)
            return;
        const [kind, arg] = id.split('_');
        if (kind === 'snap')
            this._snapTo(Number(arg));
        else if (kind === 'move')
            this._move(arg);
        else
            this._applyLayout(arg);
    }

    // ---------------------------------------------- calls from the app
    State() {
        return JSON.stringify({
            version: this.metadata.version, on: this._on,
            conflicts: this._conflicts,
            monitors: Main.layoutManager.monitors.map((m, i) => ({
                name: this._name(i), x: m.x, y: m.y, width: m.width,
                height: m.height, work: this._work(i),
                primary: i === Main.layoutManager.primaryIndex})),
        });
    }

    Start() {
        started = true;
        this._watchConfig();
        this._loadConfig();
    }

    Snap(n) {
        return this._snapTo(n);
    }

    /** Whether nothing else uses this combination. */
    Free(combo) {
        if ([...this._actions.values()].some(id =>
            Z.hotkeys(this._cfg)[id] === combo))
            return true;
        const action = this._grab(combo);
        if (action)
            this._ungrab(action);
        return !!action;
    }

    /** Let hotkeys through while Settings waits for a new one. */
    Pause(on) {
        this._cancel(this._pause);
        // Ends by itself, in case the app never says so.
        this._pause = on ? this._later(20000, () => this.Pause(false)) : 0;
        this._grabKeys();
    }

    /** Bring the GridLock window to the front. */
    Present() {
        const [win] = global.display.list_all_windows().filter(w =>
            ['gridlock', 'org.gridlock.gridlock'].includes(
                w.get_wm_class()?.toLowerCase()) &&
            w.get_window_type() === Meta.WindowType.NORMAL)
            .sort((a, b) => b.get_user_time() - a.get_user_time());
        if (win)
            Main.activateWindow(win);
    }
}
