# MCHOSE HID configuration protocol

Recovered from the M HUB web driver bundle (`mchose.com.cn`, chunk
`purify.es-Dc-oxOSy.js`, deobfuscated in `protocol/`). Covers the MCHOSE mice
that enumerate under vendor `0x5253` (RealTek-assigned) and the newer `0x3837`,
which the driver treats identically: L7 / L7 Pro / L7 Ultra, M7, A7, K7.

Verified device here: **MCHOSE L7 Pro**, USB `5253:1020` on the dongle,
wireless device ID `00b0` (176, which is what the driver's own model table
lists for this mouse), firmware 5.12.2.1, 26000 DPI sensor, LOD 1 or 2 mm.
Everything below was exercised against that mouse on 2026-08-28: the frame,
the inversion, and every offset in the config block. The six DPI stages came
back as 400 / 800 / 1600 / 3200 / 6400 / 26000, the factory preset, which is
what pins the layout.

## Interface

Three USB interfaces. Configuration lives on the third one, the vendor
collection: usage pages `0xFF01` (65281) and `0xFF0B` (65291). On this machine
that is `/dev/hidraw14`; never hardcode the number, match the report descriptor.

Two report IDs carry the whole protocol:

| Report | Payload | Use |
|---|---|---|
| `0x11` | 20 bytes | short commands (rate, LOD, sleep, DPI, profile, RGB) |
| `0x12` | 64 bytes | long commands (full config, per-axis DPI, macros) |

Both are **feature reports**: `HIDIOCSFEATURE` to write, `HIDIOCGFEATURE` to
read back. Output reports are not used by this protocol.

## Frame

Request payload, before inversion:

```
byte 0    command
byte 1..  arguments, per schema below
rest      zero
```

Then **every payload byte is inverted (`^ 0xFF`)**, padding included, so an
all-zero tail goes on the wire as `FF FF FF ...`.

Response, from `HIDIOCGFEATURE` on the same report ID:

```
byte 0    report ID          (not inverted)
byte 1    command ^ 0xFF     (echo, use it to match the reply)
byte 2..  payload ^ 0xFF
```

There is no checksum. The driver retries a read up to 6 times when the echoed
command does not match, and up to 5 times on a busy device.

## Read commands

| Report | Cmd | Fields |
|---|---|---|
| `0x11` | `0x03` | `bond:u8`, `vid:u16`, `pid:u16`, `connect:u8`, `game:u8` |
| `0x11` | `0x04` | `[0x00]` mouse firmware or `[0xAA]` receiver firmware -> `versionLength:u8`, `version:char[versionLength]` |
| `0x11` | `0x06` | `vid:u16`, `pid:u16`, `fwVersion:u32`, `connectMode:bit3`, `connectStatus:bit1`, `_:bit4`, `batteryLevel:u8`, `chargeStatus:u8` |
| `0x11` | `0x1b` | RGB: `enable`, `id`, `useIndependent`, `brightness`, `lightSetting`, `closeTime`, `speed`, `openRandomColor`, `red`, `green`, `blue`, `red2`, `green2`, `blue2`, `changeDirect` |
| `0x12` | `0x67` | full config, see below |
| `0x12` | `0x65` / `0x77` / `0x63` | macro body / macro data / macro name (`[buttonIndex]`) |
| `0x12` | `0x68` | onboard profile name (`[profileIndex]` -> `[profileIndex, utf8...]`) |

All multi-byte integers are little-endian.

### `0x12 0x67`, the full config

```
profileIndex   u8
gDpiIndex      bit4     active DPI stage on the 2.4 GHz link
gRateIndex     bit4     report rate index on the 2.4 GHz link
usbDpiIndex    bit4     active DPI stage when wired
usbRateIndex   bit4     report rate index when wired
reserved       u8
dpi0..dpi5     u16 x6   the six DPI stages, raw DPI (e.g. 1600), not encoded
dpiSum         u8       how many stages are enabled
sensor         u8
keyDebounce    u8       ms
sleep          u8       minutes
button1..6     bit4 index + bit4 type + u24 value, per button
reserved1..5   u8 x5
rotateVal      u8
val            u8
dpiVal0..5     u16 x6   Y-axis DPI when the stages are not square
```

Nibble order on the wire is `usbRateIndex, usbDpiIndex, gRateIndex, gDpiIndex`
(the write schema is authoritative; the read parser lists them the other way
round because it reads the low nibble first).

## Write commands

| Report | Cmd | Schema |
|---|---|---|
| `0x11` | `0x02` | `game:u8`. M HUB only sends `game=0` as a reset before config reads/writes; performance/esports mode selection uses `0x11 0x42` (`gameMode`). |
| `0x11` | `0x0A` | `sleepStatus:u8`, `sleep:u8` |
| `0x11` | `0x0B` | reset: `0x01 0x01` resets all buttons, `0xAA 0x00` factory resets active onboard profile |
| `0x11` | `0x2B` | RGB, same 15 fields as read `0x1b` |
| `0x11` | `0x40` | `usbDpiIndex:u8`, `gDpiIndex:u8`, `reserved:u8`, `dpi0..5:u16`, `sum:u8` |
| `0x11` | `0x41` | `usbRate:u8`, `freeRate:u8` |
| `0x11` | `0x42` | `lod:u8`, `ripple:u8`, `line:u8`, `motionSync:u8`, `_:u8`, `_:u8`, `gameMode:u8`, `rotateOpen:u8`, `rotateVal:u8` |
| `0x11` | `0x43` | `time:u8` |
| `0x11` | `0x58` | `profileIndex:u8` |
| `0x12` | `0x40` | `0x11 0x40` plus `diff:u8` and `dpiVal0..5:u16` (per-axis DPI) |
| `0x12` | `0x52` | `buttonIndex:u8`, `_:u8`, `buttonType:u8`, `buttonValue:u24` |
| `0x12` | `0x55` | macro chunk: `buttonIndex`, `moreData`, `offset:u16`, `length` (first pkt adds `trigger`, `condition:u16`, `time:u16`, `count`) |
| `0x12` | `0x53` | macro name: `buttonIndex`, `nameSize`, `name:utf8` |
| `0x12` | `0x57` | the whole config, same layout as read `0x12 0x67` |
| `0x12` | `0x59` | onboard profile name: `profileIndex`, `name:utf8` |
| `0x12` | `0x2D` | RGB gradient |

DPI is written as the **raw value** in a `u16`, little-endian. There is no
`dpi/50 - 1` encoding here; that belongs to the other MCHOSE protocol family
(templated frames with a sum checksum, used by the devices with a screen).

## Report rate index

`usbRate` / `freeRate` index into the model's own list. For an 8K model:

```
0 -> 125 Hz   1 -> 500 Hz   2 -> 1000 Hz
3 -> 2000 Hz  4 -> 4000 Hz  5 -> 8000 Hz
```

A 1K-only link stops at index 2. The L7 Pro is 8K on the dongle and wired, 1K
on Bluetooth.

## LOD

`lod` in `0x11 0x42` uses wire values: `0 -> 0.7 mm` (42000 DPI models),
`1 -> 1 mm`, `2 -> 2 mm`.

## Model table

From the same bundle, per model: the DPI ceiling, the LOD list, and the rate
list per link. L7 Pro: `pids ["176", "4129", "4128"]`, `dpiMax 26000`,
`lod [1mm, 2mm]`, rate `[8K, 1K, 8K]`.

## What the hardware taught us

Verified on **MCHOSE L7 Pro** (`5253:1020`, wireless ID `00b0`, FW `5.12.2.1`)
and **MCHOSE K7 Ultra** (`5253:1020` 8K dongle, wireless ID `3837:4150`, mouse
FW `5.28.5.0`, receiver FW `5.7.6.0`, 42000 DPI PAW3950, 3-step LOD `0.7/1/2 mm`).

**The `sensor` byte (`body[17]`) holds LOD, flags, and 3-tier performance mode.**
Earlier notes treated bit 0 as device-owned because L7 Pro at 1 mm reports
`0x01`. Decoding M HUB's `performanceSetting` and checking against a live K7
Ultra (`sensor = 0x92`) settles the entire byte:

- bits `[1:0]`: LOD wire value (`0` = 0.7 mm on 42K models, `1` = 1 mm, `2` = 2 mm)
- bit `2` (`0x04`): ripple control
- bit `3` (`0x08`): angle snapping (line correction)
- bit `4` (`0x10`): motion sync
- bits `[7:6]`: performance mode (`00` = 1 Performance, `10` = 2 Esports, `11` = 3 Extreme)

**3-tier performance mode is firmware-gated (`modeSelectVersion`).** M HUB uses
`0x11 0x42` (`gameMode`) on all L7-family mice, never `0x11 0x02`. Ultra models
and AX5 V2 always expose all 3 modes (`1`/`2`/`3`). Non-Ultra models expose
mode `3` (Extreme, bits `[7:6] = 11`) only starting from the firmware threshold
in M HUB's `modeSelectVersion` table (e.g. L7 Pro requires `>= 5.12.4.4`); below
that version (including L7 Pro `5.12.2.1`), only modes `1` and `2` are used
(bit `7`).

**`0x11 0x42` uses tri-state encoding for toggles.** `ripple`, `line`, and
`motionSync` accept `0` = unchanged, `1` = ON, `2` = OFF (and `gameMode` takes
`0` = unchanged, `1`/`2`/`3` = mode 1/2/3). Sending `0` previously left bits
standing because the firmware treats `0` as "do not modify". `rotateOpen = 1`
and `rotateVal = angle as i8 as u8` (`-30..=30`°) writes sensor rotation directly
and reads back at `body[49]`.

**Wired is body[1], wireless is body[2].** The vendor's read parser and write
schema disagree; setting the rate over the dongle moved only body[2], which
settles it.

**Offset 3 of the config block belongs to the mouse.** It flips between `0x00`
and `0x02` on its own whenever the active DPI stage changes, so read-back
verification skips offset 3.

**`0x12 0x68` profile name replies carry the slot index in byte 0.** Always
match `payload[0] == requested_slot` because a lagging feature buffer can echo
the previous slot.

**A config write needs time to commit.** Reading the block straight back after
`0x12 0x57` returns the old contents often enough to look like a failed write.
Poll for a few hundred milliseconds instead.

**The mouse can be talked at too fast.** Applying a preset first took fifteen
exchanges inside a second and choked the config channel every time. A 25 ms
floor between transactions, process-wide, makes it reliable; without it no
amount of retrying helps.

**The long-report channel can wedge.** `0x12 0x67` starts answering 63 zero
bytes while `0x11 0x03` and `0x11 0x06` keep working normally, so it reads like
a wiped mouse when nothing was lost. Re-selecting the profile with
`0x11 0x58` brings it straight back.

# MCHOSE MagDock (`3837:1012`)

The magnetic charging dock enumerates separately under vendor `0x3837`, product
`0x1012`, usage page `0xFF00` (unnumbered 64-byte interrupt IN/OUT reports).
Frames start with `0xAA` (prefixed with report ID `0x00` on Linux `hidraw` writes):

```
host   -> 00 AA <cmd> 00 00 00 <paramLen> <params...>  zero padded to 65 bytes
device <- AA <cmd> <cmdType> <seq> <total> <len> <payload...>
```

| Cmd | Use | Payload |
|---|---|---|
| `7` | get state | `switch:u8`, `mode:u8`, `modeNum:u8`, `speed:u8`, `brightness:u8`, `lightSync:u8`, `rgb:u8[3]`, `sleepSwitch:u8`, `sleepTime:u8`, `ver[4]`, ..., `[29] direction:u8` |
| `39` | set state | `switch`, `mode` (`0` static, `1` breath, `2` twinkle, `3` cycle, `4` flow), `modeNum` (`5`), `speed` (`5 - ui_speed`, `1` for flow), `brightness` (`0..=4`), `lightSync` (`0`), `r`, `g`, `b`, `direction` (`0` ccw, `1` cw) |
| `42` | reset | none |

Verified live on `/dev/hidraw16` (FW `0004`).

# The G3 family

G3 V2, G3 V2 Pro, G3 A, A7e and siblings carry the same `0xFF01` vendor
collection, but M HUB does not drive them with the feature-report protocol
above: it loads a separate app (`mchose.com.cn/gmouse`) and speaks 64-byte
frames on the interrupt pipes. Most models (and the G3 A's dongle) enumerate
under vendor `0x3837`; the wired G3 A uses `0xA8A5:0x2255`. Recovered from that
bundle and verified byte by byte against a wired **MCHOSE G3 V2**
(`3837:418c`, firmware 2.3.5), its dongle (`3837:4245`, firmware 2.7.3), and a
wired **MCHOSE G3 A** (`a8a5:2255`, firmware 2.2.8).

## Interface

The vendor collection declares **no feature reports** — one 64-byte input and
one 64-byte output report, no report IDs. That is also the family test: walk
the report descriptor, and a vendor collection with no Feature main item is
G3-family, with one is L7-family. Every `HIDIOCGFEATURE` on this interface
stalls with EPIPE; writes go to the interrupt OUT pipe instead. The kernel
takes a leading `0x00` report-ID byte on write and strips it; reads come back
unprefixed.

## Frame

```
host   -> 55 <cmd> <args...>        zero padded to 64 bytes
device <- AA <cmd> <payload...>
```

No checksum, no inversion. The mouse also pushes frames on its own —
`AA FA ..` when the DPI button changes the stage, `AA 30 ..` battery,
`AA ED ..` link — so replies are matched on the command echo and anything
else in between is skipped. Replies arrive within milliseconds; 500 ms and
three tries is generous.

## Commands

| Cmd | Use | Request args |
|---|---|---|
| `0x03` | firmware version | — |
| `0x08` / `0x09` | button remap read / write | read: `A5 0B 20 00 00 00 00 00`; write: see below |
| `0x0E` / `0x0F` | config read / write | read: `A5 0B 30 01 01 01 00 00` |
| `0x0D` / `0x10` / `0x0C` | macro write chunk / end / read | write: see below |
| `0x30` | battery: payload `[8]` = percent, `[9]` = charging | `A5 0B 2E 01 01 01 00 00` |
| `0xED` | link: payload `[8]` = 1 when the mouse is online | — |

The version reply is a small string table (`YJX.co.mouse`, build dates). The
wired firmware parks the three version digits at bytes 23–25 (`2.3.5`); the
dongle firmware moves them (observed at 20–22), so scan for the first
three-digit ASCII run when 23–25 are not digits.

## Config block (cmd `0x0E` reply, cmd `0x0F` write)

Same offsets both ways. The driver's own write array carries one extra
leading report-ID byte, so its indices all read one higher — the wire layout
below is what the device actually stores, verified by writing and reading
back every field.

| Bytes | Field |
|---|---|
| `[10]` | report rate index + 1: 1–4 = 125 / 250 / 500 / 1000 Hz |
| `[11]` | DPI stages enabled, 1–6 |
| `[12]` | active DPI stage + 1 |
| `[13..25]` | six DPI stages, u16 little-endian |
| `[48]` | scroll direction: 0 normal, 1 reversed |
| `[49]` | lift-off distance, mm as stored: 1 or 2 |
| `[50]` | sensor flags; bit 0 = line correction (angle snapping). G3 V2 Pro adds bit 4 ripple, bit 5 motion sync |
| `[51]` | debounce, ms |
| `[52]` | sleep timeout, minutes, 0 = never |
| `[53]` | high-speed mode: 0 or 1 |
| `[55]` | sensor rotation, signed byte |

Write header is `55 0F AE 0A 30 01 01 01 00 00` (the read's is
`55 0E A5 0B 30 01 01 01 00 00`); the fields follow from `[10]` on a zeroed
frame. The device clamps the active stage to the enabled count on write.

## Button remap (cmd `0x08` read / `0x09` write)

Read request args are `A5 0B 20 00 00 00 00 00`. The 64-byte reply has the
following layout (verified on G3 A firmware 2.2.8; the vendor driver assumes
the same offsets):

| Bytes | Meaning |
|---|---|
| `[0..3]` | `AA 08 A5` |
| `[3]` | status / echo byte (varies) |
| `[4..8]` | `20 00 00 00` |
| `[8..28]` | five 4-byte key records: **Left, Right, Middle, Back, Forward** |
| `[28..40]` | extra records: `21 55 00 00 21 38 01 00 21 38 FF 00` (DPI key, wheel up, wheel down; the last code may read back as `00`) |
| `[40..64]` | zero padding |

The write request args are the 6-byte header `A5 22 20 00 00 00`, the five
4-byte records in the same order, and the same twelve extra bytes
`21 55 00 00 21 38 01 00 21 38 FF 00`, zero-padded to 64 bytes. In other
words, on the wire both directions place the five records at **offset 8**;
the write header is `55 09 A5 22 20 00 00 00`. Always write all five records
together — a frame shifted by two bytes can still look like a plausible table
on read-back while silently disabling the right button and wheel.

A 4-byte record is `[type, code1, code2, code3]`:

| Type | Meaning | Fields |
|---|---|---|
| `0x20` | mouse button | `code1`: Left `1`, Right `2`, Middle `4`, Back `8`, Forward `16`; `code1 = 0` disables the button |
| `0x21` | mouse extra | `21 38 01 00` wheel up, `21 38 FF 00` wheel down, `21 55 00 00` dedicated DPI key |
| `0x10` | keyboard / hotkey | `code1`: modifier mask (Ctrl `1`, Shift `2`, Alt `4`, Win `8`); `code2`: HID usage |
| `0x30` | media / system | `code1`: consumer usage — play/pause `CD`, mute `E2`, stop `B7`, prev `B6`, next `B5`, volume up `E9`, down `EA`, brightness `6F`/`70`; `code2`: page for browser/system keys |
| `0xF0` | DPI action | `F0 01 01 00` DPI+, `F0 01 02 00` DPI-, `F0 01 03 00` DPI switch |
| `0x70` | macro | `[70, index, 00, mode]`: mode `0` once, `2` while held, `4` until pressed again, `3` until any key |

The vendor UI refuses to remap the left button; this tool does the same.
Uninitialised flash answers all-`FF` in the record area and is treated as the
factory table.

## Macros (cmd `0x0D` chunks / `0x10` finish)

The vendor app uploads its whole macro library as one buffer: a 64-byte
directory, four marker bytes `00 00 80 00`, then a stream of 4-byte actions.
For macro index `t`, directory bytes `2*t..2*t+1` hold the little-endian offset
of its action stream plus 68 (or `[64, 0]` when empty). Each action is
`[delay_lo, delay_hi, descriptor, value]`: delay defaults to 2 ms; descriptor
base kind is `1` for modifier codes (`>= 224`), `2` for keys, `3` for mouse
buttons (`value` = button mask) and `4` for wheel (`value` = `01` up /
`FF` down); bit 6 marks a press (key/mouse down or wheel), bit 7 marks the
last action of the macro; a delay step folds into the previous action's delay
(`ms`, or 10 ms when zero).

The buffer is sent in 56-byte chunks with cmd `0x0D`:

```
55 0D 00 <checksum> <len> <addr_lo> <addr_hi> 00 <chunk...>
```

`addr` increments by 56 per chunk from the library base (`2048 * t` when a
single macro is addressed at slot `t`), and `checksum` is the low byte of
`len + addr_lo + addr_hi + 0 + chunk bytes`. After the last chunk send cmd
`0x10` with `55 10 A5 22 00 00 00 05`. The vendor app reads macros with cmd
`0x0C` on report ID 6, but the G3 A vendor collection declares no report IDs,
so this tool verifies macro bindings through the key table rather than
reading the macro body back.

## What the hardware taught us (G3)

**Invalid fields come back as `0xFF`.** The wired G3 V2 reports `lod = 0xFF`
and `highspeed = 0xFF` out of the box. Clamp on parse (the vendor UI's own
defaults: lod 1, highspeed 0) or the next read-modify-write stores garbage.

**A dongle that cannot reach the mouse serves an all-`0xFF` config.** With
the mouse on the cable, its dongle answers cmd `0x0E` with the header intact
and every data byte `0xFF`. The driver detects exactly that (first DPI word
`0x0000` or `0xFFFF`) and substitutes its factory defaults rather than
showing nothing. When both nodes are present, talk to the wired one.

**The dongle keeps a private config cache and does not proxy writes.**
Writing cmd `0x0F` to the dongle changes what the dongle later returns on
`0x0E`, but the mouse's own config — read through the wired interface before
and after, and after a simulated unplug — does not change. Verified by
unbinding the wired USB device: the dongle then serves its cache, accepts
writes, and the mouse still comes back on the cable with its original
settings. So: never write through the dongle while the mouse is cabled.

**Battery and link replies arrive both as answers and as pushes.** Waiting
for cmd `0x30` returns the first `AA 30` frame whether it was solicited or
not; the payload layout is the same.

**The dongle runs its own firmware with its own version string layout** (see
above), answers everything the mouse would, and reports the mouse's battery
and link state, but not its live config.

# The V3 family (M-frame, report ID `0x4D`)

Newer MCHOSE mice under vendor `0x3837` (A7 V3, A7 V3 Pro, A7 V3 Pro+,
A7 V3 Ultra+, K7 V2 Pro+, K7 V2 Ultra+, A5 V3 Pro, A5 V3 Ultra+, K5 Pro,
K5 Ultra, R7 Ultra, V7, G3 V3) share the `0xFF01` vendor collection and
wireless dongles (`3837:1014`, `3837:1016`, `3837:1018`) but do not accept L7
feature reports `0x11`/`0x12`. M HUB drives them with 64-byte interrupt OUT/IN
frames on report ID `0x4D` (`77`), recovered from `app-chunk.js`.

Status: recovered from M HUB and covered by unit tests, not yet verified on
physical V3 hardware.

## Frame

```
byte 0        0x4D (report ID)
byte 1        0x01 (protocol version)
byte 2        flags (0x01 = XOR checksum present)
byte 3        payload length N
bytes 4..6    command ID, u16 little-endian
byte 6        bizCode (0x00)
byte 7        sequence (0x00)
bytes 8..8+N  payload
byte 8+N      XOR of bytes [2..8+N] when flags == 1
```

On Linux `hidraw`, input reports begin with report ID `0x4D` followed by the
same header. Replies match on the 16-bit command ID; unsolicited push frames
(`0x0600` for DPI stage, battery, or charging updates) are skipped. When a read
returns `0xFF` as its first payload byte, M HUB retries up to 5 times after
30 ms.

## Commands

| Cmd | Direction | Payload |
|---|---|---|
| `0x0900` | read | info: `vid:u16`, `pid:u16`, `maxConfigNum:u8`, `macroSaveType:u8`, `shareMacroDataSize:u16`, `macroUnitSize:u16`, `connectStatus:u8`, `chargeStatus:u8`, `batteryLevel:u8`, `gameMode:u8` |
| `0x0901` | read | firmware version, request `[0]` (mouse) or `[1]` (dongle); reply is 2 bytes formatted as hex with leading zeroes stripped |
| `0x0906` | write | switch profile: `[profileIndex]` (0 to 2) |
| `0x0002` / `0x0102` | read / write | common config (9 bytes read, 19 bytes write with 10 trailing zero bytes) |
| `0x0003` / `0x0103` | read / write | DPI table: read `[profile, dir]` (dir 0 = X, 1 = Y); write swaps bytes 2..5 from `[dpiSum, dpiIndex, dpiHasY]` to `[dpiHasY, dpiSum, dpiIndex]` |
| `0x0104` | write | single DPI stage: `[profile, stage, dir, dpi:u16le]` |
| `0x0009` / `0x0109` | read / write | 5-step LOD index (0 to 4 = 0.7 / 0.9 / 1.2 / 1.4 / 1.7 mm) on 50K Ultra models (`A7 V3 Ultra+`, `K7 V2 Ultra+`, `A5 V3 Ultra+(3955)`, `K5 Ultra`, `R7 Ultra`) |

## Common config (`0x0002` / `0x0102`)

| Byte | Field |
|---|---|
| `[0]` | `profileIndex` (0 to 2) |
| `[1]` | high nibble = wired rate wire index, low nibble = active DPI stage |
| `[2]` | high nibble = wireless rate wire index, low nibble = active DPI stage |
| `[3]` | `sleep` timeout, minutes |
| `[4]` | `sleepMode` bit 0: `1` disables sleep, `0` enables it |
| `[5]` | `sensor`: bits `[1:0]` game mode (`0..2` = mode 1..3), bit 2 ripple, bit 3 angle snap, bit 4 motion sync, bits `[6:5]` LOD (non-50K models: `0/1/2` for 3-step or `1/2` for 2-step), bit 7 glass mode |
| `[6]` | `rotateVal` (signed byte, angle / 4) |
| `[7]` | `leftKeyDebounce`, ms |
| `[8]` | `rightKeyDebounce`, ms |

The wire report-rate nibble reserves index `1` for 250 Hz, which M HUB skips
in its 8K list `[125, 500, 1000, 2000, 4000, 8000]`: decode as
`raw > 1 ? raw - 1 : raw` and encode as `idx > 0 ? idx + 1 : idx`.
