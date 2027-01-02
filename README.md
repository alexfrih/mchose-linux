<div align="center">

<img src="docs/icon.png" width="120" alt="mchose-linux icon: a gaming mouse with a violet light ring">

# mchose-linux

**Configure MCHOSE gaming mice on Linux.** DPI, polling rate, lift-off distance,
debounce and sleep, from a CLI or a small window. No vendor driver, no browser.

*Unofficial. Not made by, affiliated with, or endorsed by MCHOSE. This is an
independent Linux port of settings the vendor only ships for Windows and a web
page.*

<img src="docs/window.png" width="360" alt="The mchose-linux window showing a connected MCHOSE K7 Ultra: onboard profile strip, Buttons, DPI, Lighting, Performance and Other tabs, presets, performance mode, report rate, sensor settings, debounce and sleep">
<img src="docs/cli.png" width="360" alt="mchose info, mchose show and mchose preset in a terminal, reporting a real MCHOSE L7 Pro">

</div>

## Why this exists

MCHOSE ships a Windows-only driver and a WebHID page called **M HUB**. There is
no Linux application, and `libratbag` / **Piper** has no device file for these
mice, so on Linux you cannot change the DPI, the polling rate or the lift-off
distance at all. The settings live in the mouse, and the mouse speaks a
protocol nobody had written down.

So it got written down. `PROTOCOL.md` documents the whole thing, recovered from
the M HUB bundle and then verified byte by byte against a real mouse.

## Supported mice

Anything MCHOSE that exposes the vendor HID collection, matched on the vendor ID
plus the collection rather than a hard-coded model list. That covers, at least:

**L7** · **L7 Pro** · **L7 Ultra** · **L7 Pro+** · **L7 Ultra+** ·
**M7** · **M7 Pro** · **M7 Ultra** · **A7** · **A7 Pro** · **A7 Ultra** ·
**A7 V2** · **K7 Ultra** · **AX5** · **A5**

Developed and verified on an **MCHOSE L7 Pro** (`5253:1020`, 8 kHz dongle,
26000 DPI, firmware 5.12.2.1) and an **MCHOSE K7 Ultra** (`5253:1020` 8 kHz
dongle / internal `3837:4150`, 42000 DPI, 0.7/1/2 mm LOD, firmware 5.28.5.0 /
receiver 5.7.6.0) with **MCHOSE MagDock** (`3837:1012`, firmware 0004). Other
models use the same frame and should work; if yours does not, open an issue
with the output of `mchose devices` and `mchose log`.

**The G3 family** (G3 V2 `3837:418c` / `3837:4245` dongle, G3 V2 Pro, G3 A
`a8a5:2255` wired, A7e) speaks a second protocol: 64-byte frames on the
interrupt pipes instead of feature reports. G3-family support covers info,
show, dpi, stage, rate (125/250/500/1000), debounce, sleep, lod, angle-snap
(the vendor UI's "line correction"), backup/restore, presets and raw, plus
button remapping (mouse, keyboard/hotkeys, media, brightness, DPI actions,
disable, macros) and macro upload/binding on the G3 A through the CLI and the
GUI's **Buttons** tab. Profiles, game mode, motion sync and ripple are refused
with a clear error in the CLI and hidden in the GUI.

G3-family support was developed and verified on a **MCHOSE G3 V2** (wired
firmware 2.3.5, dongle 2.7.3) and a **MCHOSE G3 A** (wired `a8a5:2255`,
firmware 2.2.8). On the G3 A, button remapping was verified by live write and
key-table read-back, and macro upload/binding by live binding read-back;
physical macro playback was not separately measured. When the mouse and its
dongle are both plugged in, the wired node is the one to trust: the dongle
keeps a private config cache and writes to it do not reach the mouse, so the
tool refuses them and points at the wired node.

**The V3 family** (**A7 V3**, **A7 V3 Pro**, **A7 V3 Pro+**, **A7 V3 Ultra+**,
**K7 V2 Pro+**, **K7 V2 Ultra+**, **A5 V3 Pro**, **A5 V3 Ultra+**, **K5 Pro**,
**K5 Ultra**, **R7 Ultra**, **V7**, **G3 V3**; shared dongles `3837:1014`,
`3837:1016`, `3837:1018`) speaks a third protocol: 64-byte interrupt frames on
report ID `0x4D` with an XOR checksum. Support was recovered from M HUB and
unit-tested (not yet verified on physical V3 hardware). `mchose devices` labels
each node `[L7]`, `[G3]`, or `[V3]`, and both the CLI and GUI handle all three.

## Install

```sh
git clone https://github.com/alexfrih/mchose-linux.git
cd mchose-linux
./install.sh
```

Builds both binaries, symlinks them into `~/.local/bin`, adds the desktop entry
and installs a udev rule (one `sudo`). The rule is what makes the mouse's hidraw
node readable by your user. Without it nothing works, and the M HUB web page
fails silently too, which is worth knowing on its own.

Rust and `cargo` are the only build requirements. At runtime the CLI has no C
dependencies beyond `libc`: no `hidapi`, no `libusb`, no daemon, no root.

## Use

```sh
mchose info                    # model, firmware, battery, link, dock
mchose show                    # DPI stages, rate, sensor, buttons, sleep
mchose dpi 1600                # set the active stage (up to model max)
mchose dpi 1600 --y 1200       # independent X/Y DPI
mchose dpi --count 4           # enabled DPI stage count (1-6)
mchose dpi --list 400,800,1600,3200,6400,26000
mchose dpi reset               # restore factory DPI ladder
mchose stage 2                 # switch the active stage
mchose rate 8000               # 125 500 1000 2000 4000 8000
mchose lod 0.7                 # lift-off distance (0.7/1/2 mm on 42K models)
mchose motion-sync on
mchose ripple off
mchose angle-snap off
mchose game-mode 2             # 1 performance, 2 esports, 3 extreme
mchose rotate -5               # sensor rotation (-30..30 deg)
mchose debounce 3
mchose sleep 0                 # 0 disables sleep
mchose button                  # show button mappings
mchose button set back key:Ctrl+C
mchose button reset all
mchose macro create reload --mode once tap:R delay:50 tap:Q
mchose macro bind forward reload
mchose light                   # MagDock / wired dock RGB status
mchose light mode static
mchose light color '#783ECD'
mchose light battery           # map mouse battery 0-100% (red -> green, breath red <10%)
mchose light battery --watch 60 # keep MagDock LED synced (e.g. from a user systemd unit)
mchose profile                 # list onboard slots & local JSON profiles
mchose profile save mine
mchose profile load mine --slot 1
mchose backup                  # save the config block
mchose restore <file>
mchose factory-reset --yes
mchose log                     # every frame sent and received
```

Every write is read back and compared, so a command that prints a result changed
the mouse. A command that could not is an error, never a silent no-op. The first
write of any kind saves the mouse's original configuration to
`~/.local/state/mchose/config.original.bin`, once, so there is always a way back.

`mchose light battery` works across all three mouse families (L7, G3, V3) and
updates the MagDock LED only when the color or mode actually changes; add
`--low <pct>` (default `10`), `--brightness <1-5>`, `--off-when-offline`, or
`--watch [secs]` (foreground loop suitable for a `systemd --user` service or
timer).

### Automatic MagDock battery LED (systemd user timer)

To keep the MagDock LED synced without running a resident daemon or leaving
`mchose-gui` open, create a oneshot `systemd --user` service and timer. The
timer wakes briefly every 2 minutes and skips USB writes whenever the LED color
and mode have not changed.

`~/.config/systemd/user/mchose-battery-led.service`:

```ini
[Unit]
Description=Sync MCHOSE MagDock LED with mouse battery level

[Service]
Type=oneshot
ExecStart=%h/.local/bin/mchose light battery
```

`~/.config/systemd/user/mchose-battery-led.timer`:

```ini
[Unit]
Description=Periodically sync MCHOSE MagDock LED with mouse battery level

[Timer]
OnBootSec=30s
OnUnitActiveSec=2min
Unit=mchose-battery-led.service

[Install]
WantedBy=timers.target
```

Enable and start the timer:

```sh
systemctl --user daemon-reload
systemctl --user enable --now mchose-battery-led.timer
```

`mchose-gui`, or **Mouse** in your application launcher, is the same thing in one
window with an onboard profile switcher and five tabs (**Buttons**, **DPI**,
**Lighting**, **Performance**, and **Other**; tabs without hardware support
are hidden automatically on V3 devices, the G3 **Buttons** tab exposes the
five button slots (the left click stays fixed) and the local macro editor,
and lighting is hidden when no RGB dock is connected).
Everything applies as you touch it and the mouse is read back afterwards, so
what is on screen is what the mouse holds, never what was asked for.

## Presets

```sh
mchose preset                  # list them, mark the one in effect
mchose preset cs
mchose preset desk
mchose preset save mine        # keep your current settings under a name
```

**`cs`** is what competitive Counter-Strike players run, on the mouse side: 800
DPI, 1000 Hz, and everything that smooths or delays turned off. Motion sync
costs about a millisecond by pinning sensor reads to the polling clock, ripple
control is smoothing, and angle snapping invents straight lines you did not
draw. Lift-off at 1 mm so the crosshair holds still while you re-centre, a 3 ms
debounce, and sleep after five minutes of inactivity. Playing does not count
as inactivity; leaving a mouse on overnight should not keep it awake.

**`desk`** takes the opposite trade: 1600 DPI, 500 Hz, smoothing on, lift-off at
2 mm, a 10 ms debounce so a tired switch never double-fires in a file manager,
and a real sleep timer, because this one runs all day on a battery.

Presets ride your existing DPI ladder rather than rewriting all six stages, so
the button on the mouse keeps working. Saved presets live in
`~/.config/mchose/presets.conf`, plain text, and a name there shadows a built-in.

## How it works

The mouse's third USB interface carries two vendor HID collections, `0xFF01` and
`0xFF0B`. Every setting is a **feature report** on report ID `0x11` (20 bytes) or
`0x12` (64 bytes), with the whole payload inverted `^ 0xFF`, padding included.
There is no checksum.

The G3 family declares no feature reports at all, only a 64-byte input and
output report, and exchanges `55 <cmd> <args>` / `AA <cmd> <payload>` frames on
the interrupt pipes. The V3 family uses 64-byte interrupt frames on report ID
`0x4D` with 16-bit command IDs and an XOR checksum. The tool picks the family
from the report descriptor and vendor/product IDs.

`PROTOCOL.md` has all three protocols: the frame formats, the command tables,
the config blocks field by field, and the things the vendor's own code does not
say and the hardware does.

`protocol/` holds the two scripts that recover it: `fetch.sh` downloads the M HUB
bundle, `extract.sh` deobfuscates it. **MCHOSE's bundle is not redistributed
here** — the scripts fetch it from the vendor at run time. `tools/deobf2.mjs`
resolves obfuscator.io string arrays scope-aware through Babel, evaluating each
array/decoder/rotation group in a VM and rewriting the AST; `webcrack` alone does
not get through this one.

## FAQ

**Does MCHOSE work on Linux?** The mouse works as a mouse out of the box. Its
*settings* do not: there is no vendor Linux app, and libratbag/Piper does not
recognise it. This project is the missing piece.

**Is there an M HUB alternative for Linux?** This is it, for the mice above.
The official M HUB web driver does work in a Chromium browser once the udev rule
here is installed, but it cannot script anything and needs a browser open.

**How do I change MCHOSE DPI on Linux?** `mchose dpi 1600`.

**How do I set the polling rate to 8000 Hz on Linux?** `mchose rate 8000`.

**Does it need root, or a background daemon?** Neither. The udev rule is
installed once; after that everything runs as your user, and nothing stays
resident.

**Will it work with Wayland / KDE / GNOME?** Yes. It talks to the mouse over
hidraw and never touches the display server. The window is
[egui](https://github.com/emilk/egui) and runs on both Wayland and X11.

**Can it brick my mouse?** Nothing here writes firmware. The first write saves
your original configuration and `mchose restore` puts it back.

## Contributing

Adding a model is usually nothing more than confirming it answers. Run
`mchose devices`, then `mchose info` and `mchose show`, and open an issue with
the output plus `mchose log`. If the config block comes back with plausible DPI
stages, it already works.

## Related

- [libratbag](https://github.com/libratbag/libratbag) and
  [Piper](https://github.com/libratbag/piper) — the general Linux gaming-mouse
  stack, which does not cover MCHOSE
- [Solaar](https://github.com/pwr-Solaar/Solaar) — the same idea for Logitech

## Licence

MIT. See `LICENSE`.

MCHOSE, M HUB and the model names are trademarks of their respective owner and
are used here only to say which hardware this software talks to.

## How we fix

**Root-cause fix, never a band-aid or a hack.** Before proposing a fix, and again before calling it done: name the
cause in one sentence, check that the fix holds for every user, machine and vendor (no special-casing, nothing
hardcoded for one case), and add the test that fails without it. A stopgap is allowed only when production is down:
say it is one, and replace it in the same piece of work.
