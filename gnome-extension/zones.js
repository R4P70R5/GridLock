// Zone positions, hovering and hotkeys: the same rules as src/layouts.rs and
// src/hotkeys.rs.

export const SETTINGS = {
    snapping: true, autostart: true,
    activation_modifier: 'shift', multizone_modifier: 'ctrl',
    merge_distance: 40, show_zone_numbers: true, show_on_all_monitors: true,
    zone_highlight_color: '#0078D7', zone_inactive_color: '#4C4C4C',
    zone_border_color: '#FFFFFF', zone_number_color: '#FFFFFF',
    opacity: 45, zone_gap: 0, outer_gap: 0, hotkey_modifier: 'auto',
};
export const FALLBACK = {type: 'grid', rows: 2, cols: 3};

// As in src/profiles.rs.
export const TEMPLATES = [
    ['Two columns', {type: 'columns', count: 2}],
    ['Three columns', {type: 'columns', count: 3}],
    ['Two rows', {type: 'rows', count: 2}],
    ['Three rows', {type: 'rows', count: 3}],
    ['2×2 grid', {type: 'grid', rows: 2, cols: 2}],
    ['2×3 grid', {type: 'grid', rows: 2, cols: 3}],
    ['Two focus', {type: 'focus', count: 2}],
    ['Three focus', {type: 'focus', count: 3}],
];

export function sameSpec(a, b) {
    const flat = o => JSON.stringify(Object.entries(o ?? {}).sort());
    return a?.type === 'custom' && b?.type === 'custom'
        ? a.uuid === b.uuid : flat(a) === flat(b);
}

// Round; halves go to the even number.
function round(v) {
    const f = Math.floor(v), d = v - f;
    if (d !== 0.5)
        return d < 0.5 ? f : f + 1;
    return f % 2 === 0 ? f : f + 1;
}
const sum = a => a.reduce((x, y) => x + y, 0);

function zone(index, x0, y0, x1, y1) {
    [x0, y0, x1, y1] = [x0, y0, x1, y1].map(round);
    return {index, x: x0, y: y0, w: x1 - x0, h: y1 - y0};
}

function grid([ax, ay, aw, ah], rows, cols, gap) {
    const cw = (aw - gap * (cols - 1)) / cols;
    const ch = (ah - gap * (rows - 1)) / rows;
    const out = [];
    for (let r = 0; r < rows; r++) {
        for (let c = 0; c < cols; c++) {
            const x = ax + c * (cw + gap), y = ay + r * (ch + gap);
            out.push(zone(out.length + 1, x, y, x + cw, y + ch));
        }
    }
    return out;
}

function focus([ax, ay, aw, ah], n) {
    const zw = Math.trunc(aw * 0.7), zh = Math.trunc(ah * 0.7);
    const step = Math.min(50,
        Math.trunc(Math.min(aw - zw, ah - zh) / Math.max(1, n - 1)));
    const total = step * (n - 1);
    const x0 = ax + Math.floor((aw - zw - total) / 2);
    const y0 = ay + Math.floor((ah - zh - total) / 2);
    return Array.from({length: n}, (_, i) =>
        ({index: i + 1, x: x0 + i * step, y: y0 + i * step, w: zw, h: zh}));
}

function split([ax, ay, aw, ah], parts, gap, across) {
    const avail = (across ? aw : ah) - gap * (parts.length - 1);
    let at = across ? ax : ay;
    return parts.map((p, i) => {
        const size = avail * p / sum(parts);
        const z = across ? zone(i + 1, at, ay, at + size, ay + ah)
            : zone(i + 1, ax, at, ax + aw, at + size);
        at += size + gap;
        return z;
    });
}
const rect = z => [z.x, z.y, z.w, z.h];

function priority(area, n, gap) {
    if (n <= 1)
        return [{index: 1, x: area[0], y: area[1], w: area[2], h: area[3]}];
    if (n === 2)
        return split(area, [60, 40], gap, true);
    if (n === 3)
        return split(area, [25, 50, 25], gap, true);
    const [left, center, right] = split(area, [22, 56, 22], gap, true);
    const r = split(rect(right), [50, 50], gap, false);
    const all = n === 4 ? [left, center, ...r]
        : [...split(rect(left), [50, 50], gap, false), center, ...r];
    return all.map((z, i) => ({...z, index: i + 1}));
}

function customGrid([ax, ay, aw, ah], info, gap) {
    const {rows, columns: cols} = info;
    const even = n => Array(n).fill(Math.floor(10000 / n));
    const given = a => a?.length ? a : null;
    const lines = (start, size, parts, n) => {
        const avail = size - gap * (n - 1), out = [];
        for (let i = 0, at = start; i < n; i++) {
            const s = avail * parts[i] / sum(parts);
            out.push([at, s]);
            at += s + gap;
        }
        return out;
    };
    const colX = lines(ax, aw, given(info['columns-percentage']) ?? even(cols), cols);
    const rowY = lines(ay, ah, given(info['rows-percentage']) ?? even(rows), rows);
    const bounds = new Map();
    for (let r = 0; r < rows; r++) {
        for (let c = 0; c < cols; c++) {
            const id = info['cell-child-map'][r][c];
            const b = bounds.get(id) ?? [c, r, c, r];
            bounds.set(id, [Math.min(b[0], c), Math.min(b[1], r),
                Math.max(b[2], c), Math.max(b[3], r)]);
        }
    }
    return [...bounds.keys()].sort((a, b) => a - b).map((id, i) => {
        const [c0, r0, c1, r1] = bounds.get(id);
        return zone(i + 1, colX[c0][0], rowY[r0][0],
            colX[c1][0] + colX[c1][1], rowY[r1][0] + rowY[r1][1]);
    });
}

function customCanvas([ax, ay, aw, ah], info) {
    const sx = aw / (info['ref-width'] || aw);
    const sy = ah / (info['ref-height'] || ah);
    return info.zones.map((z, i) => zone(i + 1, ax + z.X * sx, ay + z.Y * sy,
        ax + (z.X + z.width) * sx, ay + (z.Y + z.height) * sy));
}

function findCustom(cfg, key) {
    const bare = s => (s ?? '').toLowerCase().replace(/^[{}]+|[{}]+$/g, '');
    return (cfg.custom_layouts ?? []).find(l => bare(l.uuid) === bare(key) ||
        (l.name ?? '').toLowerCase() === key.toLowerCase());
}

export function resolve(spec, work, settings, cfg) {
    const outer = settings.outer_gap ?? 0, gap = settings.zone_gap ?? 0;
    const area = [work[0] + outer, work[1] + outer,
        work[2] - 2 * outer, work[3] - 2 * outer];
    const n = Math.trunc(spec.count ?? 3);
    switch (spec.type ?? 'grid') {
    case 'columns': return grid(area, 1, n, gap);
    case 'rows': return grid(area, n, 1, gap);
    case 'grid': return grid(area, Math.trunc(spec.rows ?? 2),
        Math.trunc(spec.cols ?? 2), gap);
    case 'focus': return focus(area, n);
    case 'priority': return priority(area, n, gap);
    case 'custom': {
        const lay = findCustom(cfg, spec.uuid || spec.name || '');
        if (!lay)
            throw new Error('custom layout not found');
        return lay.type === 'grid' ? customGrid(area, lay.info, gap)
            : customCanvas(area, lay.info);
    }
    }
    throw new Error(`unknown layout type ${spec.type}`);
}

/** The zones of one monitor; a broken layout falls back to a 2x3 grid. */
export function zonesFor(cfg, name, work) {
    const spec = cfg.applied?.[name] || cfg.applied?.default ||
        {type: 'grid', rows: 2, cols: 2};
    try {
        const zones = resolve(spec, work, cfg.settings, cfg);
        if (zones.every(z => [z.x, z.y, z.w, z.h].every(Number.isFinite)))
            return zones;
    } catch {}
    return resolve(FALLBACK, work, cfg.settings, cfg);
}

// ---------------------------------------------------------------- hovering
function distance(z, px, py) {
    return Math.max(z.x - px, px - (z.x + z.w - 1),
        z.y - py, py - (z.y + z.h - 1), 0);
}

export function zoneAt(zones, px, py, s) {
    const reach = Math.max(20, s.outer_gap ?? 0, s.zone_gap ?? 0);
    let best = null;
    for (const z of zones) {
        if (!best || distance(z, px, py) < distance(best, px, py))
            best = z;
    }
    return best && distance(best, px, py) <= reach ? best : null;
}

/** The zone at the point plus the ones it touches there. */
export function zonesNear(zones, px, py, s) {
    const base = zoneAt(zones, px, py, s);
    if (!base)
        return [];
    const reach = Math.min(s.merge_distance ?? 40,
        Math.floor(base.w / 4), Math.floor(base.h / 4));
    const beside = z => z.x >= base.x + base.w || base.x >= z.x + z.w ||
        z.y >= base.y + base.h || base.y >= z.y + z.h;
    return [base.index, ...zones.filter(z => z !== base && beside(z) &&
        distance(z, px, py) <= reach).map(z => z.index)];
}

export function bounding(zones, indices) {
    const c = zones.filter(z => indices.includes(z.index));
    if (!c.length)
        return null;
    const x = Math.min(...c.map(z => z.x)), y = Math.min(...c.map(z => z.y));
    return [x, y, Math.max(...c.map(z => z.x + z.w)) - x,
        Math.max(...c.map(z => z.y + z.h)) - y];
}

/** Everything a window filling `target` will cover. */
export function covered(zones, indices, target) {
    if (indices.length < 2)
        return indices;
    const [x, y, w, h] = target;
    return zones.filter(z => indices.includes(z.index) ||
        z.x >= x && z.y >= y && z.x + z.w <= x + w && z.y + z.h <= y + h)
        .map(z => z.index);
}

/** Where the zone key for `dir` takes a window centered on (px, py). */
export function neighbor(zones, px, py, dir) {
    const cx = z => z.x + z.w / 2, cy = z => z.y + z.h / 2;
    // the first of the smallest
    const min = (list, key) => list.reduce((a, b) => {
        const ka = key(a), kb = key(b);
        return (kb[0] - ka[0] || (kb[1] ?? 0) - (ka[1] ?? 0)) < 0 ? b : a;
    });
    if (!zones.length)
        return null;
    const cur = min(zones, z => [(cx(z) - px) ** 2 + (cy(z) - py) ** 2]);
    const ok = {
        left: z => cx(z) < cx(cur) - 1, right: z => cx(z) > cx(cur) + 1,
        up: z => cy(z) < cy(cur) - 1, down: z => cy(z) > cy(cur) + 1,
    }[dir];
    const dx = z => Math.abs(cx(z) - cx(cur)), dy = z => Math.abs(cy(z) - cy(cur));
    const found = zones.filter(ok);
    if (!found.length)
        return cur;
    return min(found, dir === 'left' || dir === 'right'
        ? z => [dx(z), dy(z)] : z => [dy(z), dx(z)]);
}

// ----------------------------------------------------------------- hotkeys
/** GNOME uses Super+<key> and Ctrl+Alt+arrows itself, hence these. */
export function hotkeys(cfg) {
    let mod = cfg.settings.hotkey_modifier ?? 'auto', move = mod;
    if (mod === 'auto')
        [mod, move] = ['ctrl+alt', 'super+ctrl'];
    const keys = {};
    for (let n = 1; n < 10; n++) {
        keys[`snap_${n}`] = `${mod}+${n}`;
        keys[`layout_${n}`] = `super+ctrl+alt+${n}`;
    }
    for (const k of ['Left', 'Right', 'Up', 'Down'])
        keys[`move_${k.toLowerCase()}`] = `${move}+${k}`;
    for (const [id, combo] of Object.entries(cfg.hotkeys ?? {})) {
        if (id in keys && typeof combo === 'string')
            keys[id] = combo;
    }
    return keys;
}

/** "ctrl+alt+1" -> "<Control><Alt>1" */
export function accelerator(combo) {
    const parts = combo.split('+'), key = parts.pop();
    const names = {super: '<Super>', win: '<Super>', meta: '<Super>',
        ctrl: '<Control>', control: '<Control>', alt: '<Alt>', shift: '<Shift>'};
    return parts.filter(p => p).map(p => names[p] ?? '').join('') +
        key.replace(/^XF86_/, 'XF86');
}
