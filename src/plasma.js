// GridLock's helper inside KWin, loaded while snapping is on. It reports window
// drags to GridLock, which draws the zones and answers where the window goes.
const rect = r => [r.x, r.y, r.width, r.height];
const same = (a, b) => a.every((v, i) => Math.abs(v - b[i]) < 1);
let waiting = false, newer = false;
let zones = false;  // ours are showing
let preview = null; // KWin's own, of its Shift tiles and screen edges

// Only one of the two may be seen.
function showing(on) {
    zones = on;
    if (preview)
        preview.opacity = on ? 0 : 1;
}

function ask(kind, done) {
    const at = workspace.cursorPos;
    callDBus('org.gridlock.Plasma', '/org/gridlock/Plasma', 'org.gridlock.Plasma', 'Event',
        JSON.stringify({kind, x: at.x, y: at.y}), answer => done(JSON.parse(answer)));
}

// One question at a time, however fast the mouse reports.
function moved() {
    if (waiting) {
        newer = true;
        return;
    }
    waiting = true;
    newer = false;
    ask('move', on => {
        waiting = false;
        showing(on);
        if (newer)
            moved();
    });
}

// Keys can change while the mouse rests.
const tick = new QTimer();
tick.interval = 100;
tick.timeout.connect(moved);

function watch(w) {
    if (w.outline) {
        // It may be there because Shift was pressed while the mouse rests.
        preview = w;
        w.opacity = tick.active ? 0 : 1;
        if (tick.active)
            moved();
        return;
    }
    if (!w.normalWindow && !w.dialog)
        return;
    let before = null, back = false; // back: Esc returned it to where it was
    let last = null, ours = false;   // at the last move, and whether our zones showed then
    w.interactiveMoveResizeStarted.connect(() => {
        if (!w.move)
            return;
        before = rect(w.frameGeometry);
        back = ours = false;
        waiting = false;
        ask('start', showing);
        tick.start();
    });
    w.interactiveMoveResizeStepped.connect(() => {
        if (!before)
            return;
        back = false;
        last = rect(w.frameGeometry);
        ours = zones;
        moved();
    });
    w.frameGeometryChanged.connect(() => {
        if (before && same(before, rect(w.frameGeometry)))
            back = true;
    });
    w.interactiveMoveResizeFinished.connect(() => {
        if (!before)
            return;
        const old = before, canceled = back, stay = ours && last;
        before = null;
        newer = false;
        tick.stop();
        ask(canceled ? 'cancel' : 'drop', to => {
            if (to === true)
                place(w, old); // KWin tiles it even then
            else if (to)
                place(w, to);
            else if (stay && w.tile)
                place(w, stay); // KWin did not notice that Shift was let go
        });
    });
}

workspace.windowList().forEach(watch);
workspace.windowAdded.connect(watch);
workspace.windowRemoved.connect(w => {
    if (w === preview)
        preview = null;
});
