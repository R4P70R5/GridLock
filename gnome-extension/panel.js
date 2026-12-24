// GridLock's icon and menu in GNOME's top bar.
import Gio from 'gi://Gio';
import GObject from 'gi://GObject';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import * as Z from './zones.js';

const APP = 'org.gridlock.GridLock.desktop';

export const TopBarIcon = GObject.registerClass(
class GridLockTopBarIcon extends PanelMenu.Button {
    _init(ext) {
        super._init(0.5, 'GridLock');
        this._ext = ext;
        this.add_child(new St.Icon({
            gicon: Gio.icon_new_for_string(
                ext.dir.get_child('gridlock-symbolic.svg').get_path()),
            style_class: 'system-status-icon'}));

        this._snap = new PopupMenu.PopupSwitchMenuItem('Snapping', false);
        this._snap.connect('toggled', (_i, on) => this._change('snapping', on));
        this._auto = new PopupMenu.PopupSwitchMenuItem('AutoStart', false);
        this._auto.connect('toggled', (_i, on) => this._change('autostart', on));
        this._layouts = new PopupMenu.PopupMenuSection();
        const open = new PopupMenu.PopupMenuItem('Open GridLock');
        open.connect('activate', () => {
            Main.overview.hide();
            Shell.AppSystem.get_default().lookup_app(APP)?.activate();
        });
        this.menu.addMenuItem(this._snap);
        this.menu.addMenuItem(this._layouts);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this.menu.addMenuItem(this._auto);
        this.menu.addMenuItem(open);
        this.menu.connect('open-state-changed', (_m, isOpen) => {
            if (isOpen)
                this._fill();
        });
    }

    _change(key, on) {
        if (!this._updating)
            this._ext.changeSetting(key, on);
    }

    refresh() {
        const s = this._ext._cfg.settings;
        this._updating = true;      // the switches report these as clicks too
        this._snap.setToggleState(this._ext._on);
        this._auto.setToggleState(s.autostart !== false);
        this._updating = false;
        this.opacity = this._ext._on ? 255 : 140;
        if (this.menu.isOpen)
            this._mark();
    }

    /** One submenu of layouts per monitor. */
    _fill() {
        this._layouts.removeAll();
        const cfg = this._ext._cfg, mons = Main.layoutManager.monitors;
        const all = [...Z.TEMPLATES, ...(cfg.custom_layouts ?? [])
            .map(l => [l.name, {type: 'custom', uuid: l.uuid}])];
        mons.forEach((_m, i) => {
            const name = this._ext._name(i);
            const sub = new PopupMenu.PopupSubMenuMenuItem(
                mons.length > 1 ? `Layout on ${name}` : 'Layout');
            sub.choices = all.map(([label, spec]) => {
                const item = new PopupMenu.PopupMenuItem(label);
                item.connect('activate', () => this._ext.applySpec(spec, name));
                sub.menu.addMenuItem(item);
                return [item, spec];
            });
            sub.monitor = name;
            this._layouts.addMenuItem(sub);
        });
        this._mark();
    }

    _mark() {
        const applied = this._ext._cfg.applied ?? {};
        for (const sub of this._layouts._getMenuItems()) {
            for (const [item, spec] of sub.choices) {
                item.setOrnament(Z.sameSpec(spec,
                    applied[sub.monitor] || applied.default)
                    ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
            }
        }
    }
});
