<p align="center"><img src="assets/gridlock-128.png" width="96" alt=""></p>
<h1 align="center">GridLock</h1>
<p align="center">Snap windows into your own screen layouts on Linux.</p>
<p align="center"><b>An alternative to FancyZones from Microsoft PowerToys.</b></p>

![The GridLock window with templates and custom layouts](docs/window.png)

## What it works on

| Desktop | Wayland | X11 (Xorg) |
|---|---|---|
| KDE Plasma 6 | Yes | Yes |
| GNOME | Yes, versions 45 to 51 | Yes |
| XFCE, Cinnamon and others | No | Yes |

## Install

1. Download the `.deb` from [Releases](https://github.com/R4P70R5/GridLock/releases).
2. In the folder it is in, run:

       sudo apt install ./GridLock_*.deb

3. **On GNOME with Wayland,** log out and back in once.

GridLock opens by itself after installing, and is in your applications menu. It also adds
an icon to the system tray, or to the top bar on GNOME with Wayland.

## Uninstall

Open **GridLock → Settings → Uninstall GridLock**, or run:

    sudo apt remove gridlock

## Snapping a window

Drag a window onto a zone to fit it there, or across several zones to make it bigger.

![On two rows of seven zones, two windows are dragged with Shift and Ctrl held to fill several zones at once](docs/snap.gif)

| Action | KDE, GNOME and Cinnamon | Other desktops |
|---|---|---|
| Show zones while dragging | Shift | Shift |
| Fill several zones while dragging | Shift+Ctrl | Shift+Ctrl |
| Snap the active window to zone 1 to 9 | Ctrl+Alt+1…9 | Super+1…9 |
| Move the active window to the next zone | Ctrl+Alt+arrow (GNOME on Wayland: Super+Ctrl+arrow) | Super+arrow |
| Switch to layout 1 to 9 (choose them in Settings) | Super+Ctrl+Alt+1…9 | Super+Ctrl+Alt+1…9 |

## Layouts

There are eight templates: columns, rows, grids and overlapping "focus" zones.
You can also make your own in a full-screen editor, as a grid or on a canvas, and edit,
duplicate, rename or delete them later. Each monitor can have a different layout.

### Grid editor

Split the screen into rows and columns, then resize or merge them to fit your windows.

![Zones are split, resized, merged, equalized and saved in the grid editor](docs/grid-editor.gif)

| Action | Key or mouse |
|---|---|
| Split into columns / rows | Shift+V / Shift+H |
| Resize zones | Drag the line between them |
| Merge at the line under the pointer | Shift+D |
| Equalize: give every zone the same area | Shift+E |
| Shrink or open the menu | M |
| Save / close without saving | Ctrl+S / Esc |

### Canvas editor

Zones can be anywhere and any size. They may overlap and leave space free.

![Zones are drawn, overlapped, deleted, moved, resized and saved in the canvas editor](docs/canvas-editor.gif)

| Action | Key or mouse |
|---|---|
| Draw a new zone | Drag empty space |
| Move / resize a zone | Drag it / drag its edges |
| Delete the selected zone | Delete |

## Settings

| General | Hotkeys |
|---|---|
| ![The general settings, with the version number](docs/settings.png) | ![The hotkey settings](docs/hotkeys.png) |

- **Zones:** gaps, highlight color, opacity and zone numbers.
- **Hotkeys:** change any of them or turn them off, including the editor's. GridLock
  marks the ones your desktop already uses.
- **Import and export:** back up your layouts, or use them on another computer.

Everything is saved in `~/.config/gridlock/config.json`.

## Command line

    gridlock                      open the window
    gridlock layouts              list the layouts you can use
    gridlock set-layout grid:2x7  use a layout, here two rows of seven zones
    gridlock snap 2               snap the active window to zone 2
    gridlock --help               all commands

## Problems and ideas

Please open an [issue](https://github.com/R4P70R5/GridLock/issues). For a problem, include:

- what you did, and what happened
- your GridLock version (`gridlock version`)
- your Linux version and desktop, for example "Ubuntu 26.10, GNOME on Wayland"

## Versions

| Version | Changes |
|---|---|
| **2.1.1** | Fixes snapping on KDE Plasma 6 with X11 |
| **2.1.0** | Works on KDE Plasma 6 with Wayland |
| **2.0.3** | First public version |

## Disclaimer

Use GridLock at your own risk. It is provided as it is, without any warranty, and the
author is not responsible for any damage or loss from using it.

## License

[MIT](LICENSE). The package also contains the licenses of the libraries and fonts it
uses, in `/usr/share/doc/gridlock/THIRD-PARTY-LICENSES.txt.gz`.

GridLock is an independent project. It is not made by, connected to or endorsed by
Microsoft. PowerToys and FancyZones are Microsoft's names for its own software.
