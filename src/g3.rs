//! The G3-family protocol (G3 V2, G3 V2 Pro, G3 A, A7e, ...), recovered from
//! the vendor's gmouse web driver (M HUB loads it for these models).
//!
//! Unlike the L7 family these mice declare no feature reports on the vendor
//! interface; instead every exchange is one 64-byte output report answered by
//! one 64-byte input report on the interrupt pipes:
//!
//! ```text
//! host   -> 55 <cmd> <args...>          (zero padded to 64 bytes)
//! device <- AA <cmd> <payload...>
//! ```
//!
//! The mouse also pushes unsolicited frames (AA FA .. on DPI-button changes,
//! AA 30 .. battery, AA ED .. link), so replies are matched on the command
//! echo and anything else is skipped while waiting.
//!
//! The command layouts below mirror the driver's frames byte for byte,
//! including the fixed 10-byte request headers, because the firmware was only
//! ever tested against those.

use crate::buttons::{
    self, ButtonBinding, ButtonSlot, DpiAction, Macro, MacroMode, MacroStep, MediaAction,
    MouseAction, SystemAction, BUTTON_COUNT,
};
use crate::device::{self, Mouse};
use crate::hidraw::HidRaw;
use crate::logln;
use crate::preset::Preset;
use crate::proto::hex;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SYNC: u8 = 0x55;
const ACK: u8 = 0xAA;

const CMD_VERSION: u8 = 0x03;
const CMD_CONFIG_READ: u8 = 0x0E;
const CMD_CONFIG_WRITE: u8 = 0x0F;
const CMD_BATTERY: u8 = 0x30;
const CMD_ONLINE: u8 = 0xED;

pub const FRAME: usize = 64;

/// Whether this vendor/product pair is a directly cabled mouse rather than a
/// 2.4 GHz dongle. The G3 V2 wires as 3837:418c; the G3 A wires as a8a5:2255.
pub fn is_wired(vid: u16, pid: u16) -> bool {
    pid == 0x418c || vid == 0xa8a5
}

/// Poll rates the G3 V2 firmware accepts (index 0..=3). From the vendor's
/// model config: the G3 V2 is a 1 kHz-only part.
pub const RATES: [u32; 4] = [125, 250, 500, 1000];

/// DPI bounds from the vendor's G3 V2 model config.
pub const DPI_MIN: u16 = 200;
pub const DPI_MAX: u16 = 12000;

pub const DPI_STAGES: usize = 6;

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "no reply from the mouse")
}

/// One round trip: send `[55 cmd args..]`, return the first input report that
/// echoes the command. The interface has no report IDs, so on write the
/// kernel takes a leading 0 and strips it; reads come back unprefixed.
pub fn request(dev: &HidRaw, cmd: u8, args: &[u8]) -> io::Result<Vec<u8>> {
    assert!(args.len() <= FRAME - 2);
    let mut out = [0u8; FRAME + 1];
    out[1] = SYNC;
    out[2] = cmd;
    out[3..3 + args.len()].copy_from_slice(args);
    for attempt in 1..=3 {
        // Drop stale pushes so an old frame cannot be mistaken for the reply.
        while dev.read_report(Duration::ZERO).is_ok() {}
        logln!("g3 -> {}", hex(&out[1..1 + 2 + args.len()]));
        dev.write_report(&out)?;
        let deadline = Instant::now() + Duration::from_millis(500);
        while let Some(remain) = deadline.checked_duration_since(Instant::now()) {
            let frame = match dev.read_report(remain) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
                Err(e) => return Err(e),
            };
            logln!("g3 <- {}", hex(&frame));
            if frame.len() >= 2 && frame[0] == ACK && frame[1] == cmd {
                return Ok(frame);
            }
            logln!("g3 .. skipped a push frame");
        }
        logln!("g3 .. attempt {attempt} timed out");
    }
    Err(timeout())
}

/// Fixed request headers, lifted from the driver verbatim.
const ARGS_CONFIG: [u8; 8] = [0xA5, 0x0B, 0x30, 0x01, 0x01, 0x01, 0x00, 0x00];
const ARGS_BATTERY: [u8; 8] = [0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01, 0x00, 0x00];

/// Firmware version, e.g. "2.3.5". The wired firmware carries the digits at
/// 23..26 of the version reply; the dongle firmware moves them around
/// (observed at 20..22), so fall back to the first 3-digit ASCII run.
pub fn version(dev: &HidRaw) -> io::Result<String> {
    let r = request(dev, CMD_VERSION, &[])?;
    let digits = |w: &[u8]| w.iter().all(|b| b.is_ascii_digit());
    if r.len() > 25 && digits(&r[23..26]) {
        let v = &r[23..26];
        return Ok(format!("{}.{}.{}", v[0] as char, v[1] as char, v[2] as char));
    }
    let end = r.len().min(28);
    for i in 8..end.saturating_sub(2) {
        if digits(&r[i..i + 3]) && (i + 3 >= end || !r[i + 3].is_ascii_digit()) {
            return Ok(format!(
                "{}.{}.{}",
                r[i] as char, r[i + 1] as char, r[i + 2] as char
            ));
        }
    }
    Ok("unknown".into())
}

/// Battery percent and the charging flag, from the cmd 0x30 reply.
pub fn battery(dev: &HidRaw) -> io::Result<(u8, bool)> {
    let r = request(dev, CMD_BATTERY, &ARGS_BATTERY)?;
    if r.len() < 10 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short battery reply"));
    }
    Ok((r[8], r[9] != 0))
}

/// Wireless link status through a dongle, cmd 0xED: 1 when the mouse is
/// online. The wired interface reports 0.
pub fn online(dev: &HidRaw) -> io::Result<u8> {
    let r = request(dev, CMD_ONLINE, &[])?;
    if r.len() < 9 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short online reply"));
    }
    Ok(r[8])
}

/// The raw cmd 0x0E reply, for backups.
pub fn read_raw(dev: &HidRaw) -> io::Result<Vec<u8>> {
    request(dev, CMD_CONFIG_READ, &ARGS_CONFIG)
}

/// Everything the cmd 0x0E reply carries, parsed at the driver's own offsets.
/// Unknown and padding bytes are not kept: the driver rebuilds writes from a
/// zeroed template, and so do we.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Config {
    /// Index into RATES.
    pub rate: u8,
    pub dpi_count: u8,
    pub dpi_index: u8,
    pub dpi: [u16; DPI_STAGES],
    pub scroll_reverse: bool,
    /// Lift-off distance as stored: 1 or 2 mm.
    pub lod: u8,
    /// Sensor flags; bit 0 is line correction (angle snapping).
    pub sensor: u8,
    pub debounce_ms: u8,
    pub sleep_min: u8,
    pub highspeed: bool,
    /// Sensor rotation in degrees, signed.
    pub angle: i8,
    /// True when the reply carried no config (all-0x00/0xFF DPI bytes, which
    /// is how a dongle answers when it cannot reach the mouse) and these are
    /// the driver's factory defaults, not live values. Writes based on a
    /// stub would silently go nowhere, so callers must refuse them.
    pub stub: bool,
}

impl Config {
    /// The driver's fallback when the reply carries no config at all (first
    /// DPI word reads all 0x00 or all 0xFF; a dongle that cannot reach the
    /// mouse answers like that).
    fn defaults() -> Self {
        Self {
            rate: 3,
            dpi_count: 6,
            dpi_index: 2,
            dpi: [800, 1600, 2400, 3200, 5000, 12000],
            scroll_reverse: false,
            lod: 1,
            sensor: 0,
            debounce_ms: 8,
            sleep_min: 3,
            highspeed: false,
            angle: 0,
            stub: true,
        }
    }

    /// Parse a cmd 0x0E reply. Fields the firmware leaves at 0xFF (the wired
    /// G3 V2 does this for lod and highspeed) are clamped to a valid value,
    /// the same values the driver's own defaults use.
    pub fn parse(r: &[u8]) -> io::Result<Self> {
        if r.len() < FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short config reply"));
        }
        let first = u16::from_le_bytes([r[13], r[14]]);
        if (first == 0 && r[15] == 0) || (first == 0xFFFF && r[15] == 0xFF) {
            return Ok(Self::defaults());
        }
        let mut dpi = [0u16; DPI_STAGES];
        for (i, v) in dpi.iter_mut().enumerate() {
            *v = u16::from_le_bytes([r[13 + i * 2], r[14 + i * 2]]);
        }
        let rate = r[10].saturating_sub(1).min(RATES.len() as u8 - 1);
        let dpi_count = r[11].clamp(1, DPI_STAGES as u8);
        let dpi_index = r[12].saturating_sub(1).min(dpi_count - 1);
        let lod = match r[49] {
            1 | 2 => r[49],
            _ => 1,
        };
        let highspeed = r[53] == 1;
        let scroll_reverse = r[48] == 1;
        Ok(Self {
            rate,
            dpi_count,
            dpi_index,
            dpi,
            scroll_reverse,
            lod,
            sensor: r[50],
            debounce_ms: r[51],
            sleep_min: r[52],
            highspeed,
            angle: r[55] as i8,
            stub: false,
        })
    }

    pub fn read(dev: &HidRaw) -> io::Result<Self> {
        let r = request(dev, CMD_CONFIG_READ, &ARGS_CONFIG)?;
        Self::parse(&r)
    }

    /// The cmd 0x0F frame. Field offsets are exactly the read reply's (the
    /// driver's own array has one extra leading report-ID byte, which is why
    /// its indices look one higher). Verified on a wired G3 V2: write with
    /// these offsets, read back, every field lands.
    pub fn frame(&self) -> [u8; FRAME] {
        let mut f = [0u8; FRAME];
        f[0..10].copy_from_slice(&[SYNC, CMD_CONFIG_WRITE, 0xAE, 0x0A, 0x30, 0x01, 0x01, 0x01, 0x00, 0x00]);
        f[10] = self.rate + 1;
        f[11] = self.dpi_count;
        f[12] = self.dpi_index + 1;
        for (i, v) in self.dpi.iter().enumerate() {
            f[13 + i * 2..15 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        f[48] = self.scroll_reverse as u8;
        f[49] = self.lod;
        f[50] = self.sensor;
        f[51] = self.debounce_ms;
        f[52] = self.sleep_min;
        f[53] = self.highspeed as u8;
        f[55] = self.angle as u8;
        f
    }

    pub fn write(&self, dev: &HidRaw) -> io::Result<()> {
        let f = self.frame();
        request(dev, CMD_CONFIG_WRITE, &f[2..FRAME])?;
        Ok(())
    }

    /// True when this config matches every field of the preset the G3 family
    /// has. Game mode, motion sync and ripple are L7-only.
    pub fn matches_preset(&self, p: &Preset) -> bool {
        if self.stub {
            return false;
        }
        let i = self.dpi_index as usize;
        self.dpi[i] == p.dpi
            && self.dpi_index == p.stage
            && RATES[self.rate as usize] == p.rate_hz
            && self.lod == if p.lod == 0 { 1 } else { 2 }
            && self.debounce_ms == p.debounce_ms
            && self.sleep_min == p.sleep_min
            && (self.sensor & 1 != 0) == p.angle_snap
    }

    /// Apply the fields of a preset this family has, clamped to its ranges.
    pub fn apply_preset(&mut self, p: &Preset) {
        let stage = (p.stage as usize).min(DPI_STAGES - 1);
        self.dpi[stage] = p.dpi.clamp(DPI_MIN, DPI_MAX);
        self.dpi_index = stage as u8;
        if let Some(index) = RATES.iter().position(|r| *r == p.rate_hz) {
            self.rate = index as u8;
        }
        self.lod = if p.lod == 0 { 1 } else { 2 };
        self.debounce_ms = p.debounce_ms;
        self.sleep_min = p.sleep_min;
        self.sensor = if p.angle_snap { self.sensor | 1 } else { self.sensor & !1 };
    }
}

/// Save the raw config block the first time anything writes, so there is
/// always a way back. Returns the path when it was created.
pub fn backup_once(dev: &HidRaw) -> io::Result<Option<PathBuf>> {
    let path = crate::log::path().with_file_name("config-g3.original.bin");
    if path.exists() {
        return Ok(None);
    }
    let raw = read_raw(dev)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, raw)?;
    Ok(Some(path))
}

/// Read, change, write and confirm a config, refusing nodes that cannot
/// carry the write: a stub config (no live config is served), or a dongle
/// while the wired sibling is present — observed on the G3 V2, where the
/// dongle keeps a private config cache and does not proxy (verified by
/// unbinding the wired USB device: writes landed in the cache only).
pub fn edit<F: Fn(&mut Config)>(m: &Mouse, change: F) -> io::Result<Config> {
    let mut c = Config::read(&m.dev)?;
    if c.stub {
        return Err(io::Error::other(
            "this node is not serving the mouse's live config (a dongle while the mouse is on the cable, or the wireless link is down). Use the wired node",
        ));
    }
    if m.pid != 0x418c {
        if let Ok(nodes) = device::candidates() {
            if nodes.iter().any(|n| n.pid == 0x418c) {
                return Err(io::Error::other(
                    "the mouse is also on the cable; the dongle does not proxy writes in this state. Write via the wired node",
                ));
            }
        }
    }
    change(&mut c);
    c.write(&m.dev)?;
    std::thread::sleep(Duration::from_millis(60));
    let got = Config::read(&m.dev)?;
    if got != c {
        return Err(io::Error::other("the mouse did not take the setting (read-back differs)"));
    }
    Ok(got)
}

const CMD_KEYS_READ: u8 = 0x08;
const CMD_KEYS_WRITE: u8 = 0x09;
const CMD_MACRO_WRITE: u8 = 0x0D;
const CMD_MACRO_FINISH: u8 = 0x10;

const ARGS_KEYS_READ: [u8; 8] = [0xA5, 0x0B, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00];
const ARGS_KEYS_WRITE: [u8; 6] = [0xA5, 0x22, 0x20, 0x00, 0x00, 0x00];
const KEYS_WRITE_EXTRAS: [u8; 12] = [
    0x21, 0x55, 0x00, 0x00, 0x21, 0x38, 0x01, 0x00, 0x21, 0x38, 0xFF, 0x00,
];
const KEY_RECORD_OFFSET: usize = 8;
const KEY_SLOTS: usize = 5;
const MACRO_SLOTS_MAX: usize = 32;
const MACRO_CHUNK: usize = 56;

/// The G3 family's five remappable slots, in the order the firmware stores
/// them: Left, Right, Middle, Back, Forward. `ButtonSlot` uses a different
/// enum discriminant order, so never index this table with `slot as usize`.
fn g3_slot_index(slot: ButtonSlot) -> usize {
    match slot {
        ButtonSlot::Left => 0,
        ButtonSlot::Right => 1,
        ButtonSlot::Middle => 2,
        ButtonSlot::Back => 3,
        ButtonSlot::Forward => 4,
    }
}

fn factory_records() -> [[u8; 4]; KEY_SLOTS] {
    [
        [0x20, 0x01, 0x00, 0x00],
        [0x20, 0x02, 0x00, 0x00],
        [0x20, 0x04, 0x00, 0x00],
        [0x20, 0x08, 0x00, 0x00],
        [0x20, 0x10, 0x00, 0x00],
    ]
}

fn default_record_for_slot(slot: ButtonSlot) -> [u8; 4] {
    factory_records()[g3_slot_index(slot)]
}

fn recognized_record_type(ty: u8) -> bool {
    matches!(ty, 0x10 | 0x20 | 0x21 | 0x30 | 0x70 | 0xF0)
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyTable {
    pub records: [[u8; 4]; KEY_SLOTS],
}

impl KeyTable {
    pub fn factory() -> Self {
        Self {
            records: factory_records(),
        }
    }

    fn records_at(r: &[u8], off: usize) -> Option<[[u8; 4]; KEY_SLOTS]> {
        if r.len() < off + KEY_SLOTS * 4 {
            return None;
        }
        let mut recs = [[0u8; 4]; KEY_SLOTS];
        for (i, rec) in recs.iter_mut().enumerate() {
            rec.copy_from_slice(&r[off + i * 4..off + i * 4 + 4]);
            if !recognized_record_type(rec[0]) {
                return None;
            }
        }
        Some(recs)
    }

    pub fn parse_reply(r: &[u8]) -> io::Result<Self> {
        if r.len() < FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short keys reply"));
        }
        if r[0] != ACK || r[1] != CMD_KEYS_READ {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected keys reply"));
        }
        // The vendor driver (and the live mouse) puts the five records at
        // offset 8. Do not probe later offsets: a misaligned frame can look
        // like a valid table at offset 10 while the real one is corrupted.
        if let Some(records) = Self::records_at(r, KEY_RECORD_OFFSET) {
            return Ok(Self { records });
        }
        // Fresh/uninitialised flash answers all-FF and the driver treats that
        // as the factory layout.
        let tail = &r[8..KEY_SLOTS * 4 + 8];
        if tail.iter().all(|b| *b == 0xFF) || tail.iter().all(|b| *b == 0x00) {
            return Ok(Self::factory());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "could not decode the mouse's key table",
        ))
    }

    pub fn read(dev: &HidRaw) -> io::Result<Self> {
        let r = request(dev, CMD_KEYS_READ, &ARGS_KEYS_READ)?;
        Self::parse_reply(&r)
    }

    fn write_args(&self) -> Vec<u8> {
        let mut args = Vec::with_capacity(8 + KEY_SLOTS * 4 + 12);
        args.extend_from_slice(&ARGS_KEYS_WRITE);
        for rec in &self.records {
            args.extend_from_slice(rec);
        }
        args.extend_from_slice(&KEYS_WRITE_EXTRAS);
        args
    }

    pub fn write(&self, dev: &HidRaw) -> io::Result<()> {
        let args = self.write_args();
        request(dev, CMD_KEYS_WRITE, &args)?;
        Ok(())
    }
}

/// Save the raw key-table reply before the first button write. A separate
/// file from the scalar config backup so both can be restored independently.
pub fn backup_keys_once(dev: &HidRaw) -> io::Result<Option<PathBuf>> {
    let path = crate::log::path().with_file_name("config-g3.keys.original.bin");
    if path.exists() {
        return Ok(None);
    }
    let raw = request(dev, CMD_KEYS_READ, &ARGS_KEYS_READ)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, raw)?;
    Ok(Some(path))
}

fn ensure_not_dongle_conflict(m: &Mouse) -> io::Result<()> {
    if m.pid != 0x418c {
        if let Ok(nodes) = device::candidates() {
            if nodes.iter().any(|n| n.pid == 0x418c) {
                return Err(io::Error::other(
                    "the mouse is also on the cable; the dongle does not proxy writes in this state. Write via the wired node",
                ));
            }
        }
    }
    Ok(())
}

fn macro_mode_code(mode: MacroMode) -> Option<u8> {
    match mode {
        MacroMode::Once => Some(0),
        MacroMode::Hold => Some(2),
        MacroMode::Toggle => Some(4),
        MacroMode::Repeat(_) => None,
    }
}

fn decode_key_record(rec: [u8; 4], macros: &[Macro]) -> ButtonBinding {
    let [ty, c1, c2, c3] = rec;
    match ty {
        0x20 if c2 == 0 && c3 == 0 => {
            let action = match c1 {
                0 => return ButtonBinding::Disabled,
                1 => MouseAction::Left,
                2 => MouseAction::Right,
                4 => MouseAction::Middle,
                8 => MouseAction::Back,
                16 => MouseAction::Forward,
                _ => return ButtonBinding::Raw { ty, val: [c1, c2, c3] },
            };
            ButtonBinding::Mouse(action)
        }
        0x21 if c3 == 0 && c1 == 0x38 && c2 == 0x01 => ButtonBinding::Mouse(MouseAction::WheelUp),
        0x21 if c3 == 0 && c1 == 0x38 && c2 == 0xFF => {
            ButtonBinding::Mouse(MouseAction::WheelDown)
        }
        0x10 if c3 == 0 => match (c1, c2) {
            (0x01, 0x06) => ButtonBinding::System(SystemAction::Copy),
            (0x01, 0x1B) => ButtonBinding::System(SystemAction::Cut),
            (0x01, 0x19) => ButtonBinding::System(SystemAction::Paste),
            _ => ButtonBinding::Keyboard { mods: c1, key: c2 },
        },
        0x30 if c2 == 0 && c3 == 0 => match c1 {
            0x6F => ButtonBinding::System(SystemAction::BrightnessUp),
            0x70 => ButtonBinding::System(SystemAction::BrightnessDown),
            usage => MediaAction::ALL
                .into_iter()
                .find(|a| a.wire() == [usage, 0, 0])
                .map(ButtonBinding::Media)
                .unwrap_or(ButtonBinding::Raw { ty, val: [c1, c2, c3] }),
        },
        0xF0 if c1 == 1 && c3 == 0 => match c2 {
            1 => ButtonBinding::Dpi(DpiAction::Up),
            2 => ButtonBinding::Dpi(DpiAction::Down),
            3 => ButtonBinding::Dpi(DpiAction::Switch),
            _ => ButtonBinding::Raw { ty, val: [c1, c2, c3] },
        },
        0x70 => macros
            .get(c1 as usize)
            .map(|m| ButtonBinding::Macro(m.name.clone()))
            .unwrap_or(ButtonBinding::Raw { ty, val: [c1, c2, c3] }),
        _ => ButtonBinding::Raw { ty, val: [c1, c2, c3] },
    }
}

fn encode_key_record(
    slot: ButtonSlot,
    binding: &ButtonBinding,
    macros: &[Macro],
) -> Result<[u8; 4], String> {
    Ok(match binding {
        ButtonBinding::Default => default_record_for_slot(slot),
        ButtonBinding::Mouse(MouseAction::WheelUp) => [0x21, 0x38, 0x01, 0x00],
        ButtonBinding::Mouse(MouseAction::WheelDown) => [0x21, 0x38, 0xFF, 0x00],
        ButtonBinding::Mouse(a) => {
            let mask = a
                .macro_mask()
                .ok_or_else(|| format!("{} cannot be assigned on G3", a.label()))?;
            [0x20, mask, 0x00, 0x00]
        }
        ButtonBinding::Keyboard { mods, key } => [0x10, *mods, *key, 0x00],
        ButtonBinding::Media(a) => [0x30, a.wire()[0], 0x00, 0x00],
        ButtonBinding::Dpi(a) => {
            let code = match a {
                DpiAction::Up => 1,
                DpiAction::Down => 2,
                DpiAction::Switch => 3,
            };
            [0xF0, 0x01, code, 0x00]
        }
        ButtonBinding::System(a) => match a {
            SystemAction::Copy => [0x10, 0x01, 0x06, 0x00],
            SystemAction::Cut => [0x10, 0x01, 0x1B, 0x00],
            SystemAction::Paste => [0x10, 0x01, 0x19, 0x00],
            SystemAction::BrightnessUp => [0x30, 0x6F, 0x00, 0x00],
            SystemAction::BrightnessDown => [0x30, 0x70, 0x00, 0x00],
        },
        ButtonBinding::Macro(name) => {
            let (index, mac) = macros
                .iter()
                .enumerate()
                .find(|(_, m)| m.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("macro {name:?} is not in the local library"))?;
            if index >= MACRO_SLOTS_MAX {
                return Err(format!("G3 supports at most {MACRO_SLOTS_MAX} macros"));
            }
            let mode = macro_mode_code(mac.mode)
                .ok_or_else(|| "G3 macros support once, hold and toggle only".to_string())?;
            [0x70, index as u8, 0x00, mode]
        }
        ButtonBinding::Disabled => [0x20, 0x00, 0x00, 0x00],
        ButtonBinding::ProfileSwitch(_) => {
            return Err("G3 does not support profile-switch button actions".into())
        }
        ButtonBinding::Raw { ty, val } => [*ty, val[0], val[1], val[2]],
    })
}

/// Buttons in `ButtonSlot::index()` order for the shared GUI snapshot.
pub fn bindings_for_gui(table: &KeyTable, macros: &[Macro]) -> [ButtonBinding; BUTTON_COUNT] {
    let mut out: [ButtonBinding; BUTTON_COUNT] =
        std::array::from_fn(|_| ButtonBinding::Default);
    for slot in ButtonSlot::ALL {
        out[slot.index()] = decode_key_record(table.records[g3_slot_index(slot)], macros);
    }
    out
}

pub fn read_bindings(m: &Mouse, macros: &[Macro]) -> io::Result<[ButtonBinding; BUTTON_COUNT]> {
    Ok(bindings_for_gui(&KeyTable::read(&m.dev)?, macros))
}

fn write_and_confirm(m: &Mouse, table: &KeyTable) -> io::Result<KeyTable> {
    table.write(&m.dev)?;
    std::thread::sleep(Duration::from_millis(80));
    let got = KeyTable::read(&m.dev)?;
    if got.records != table.records {
        return Err(io::Error::other(
            "the mouse did not take the button change (read-back differs)",
        ));
    }
    Ok(got)
}

/// Read-change-write-confirm one button. The left button is intentionally
/// locked to Left Click (the vendor UI does the same).
pub fn set_button(
    m: &Mouse,
    slot: ButtonSlot,
    binding: &ButtonBinding,
    macros: &[Macro],
) -> io::Result<KeyTable> {
    if slot == ButtonSlot::Left
        && !matches!(
            binding,
            ButtonBinding::Default | ButtonBinding::Mouse(MouseAction::Left)
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "left click cannot be remapped on the G3 A",
        ));
    }
    ensure_not_dongle_conflict(m)?;
    backup_keys_once(&m.dev)?;
    let mut table = KeyTable::read(&m.dev)?;
    table.records[g3_slot_index(slot)] = encode_key_record(slot, binding, macros)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    write_and_confirm(m, &table)
}

pub fn reset_all_buttons(m: &Mouse) -> io::Result<KeyTable> {
    ensure_not_dongle_conflict(m)?;
    backup_keys_once(&m.dev)?;
    write_and_confirm(m, &KeyTable::factory())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum G3ActionKind {
    Key,
    Mouse,
    Wheel,
}

#[derive(Clone, Copy)]
struct G3Action {
    code: u8,
    kind: G3ActionKind,
    down: bool,
    delay: u16,
    wheel_dir: u8,
}

/// Build the 64-byte macro directory + marker + 4-byte-per-action stream the
/// G3 firmware expects. The layout mirrors the vendor driver's setMacro().
pub fn build_macro_buffer(macros: &[Macro]) -> Result<Vec<u8>, String> {
    if macros.len() > MACRO_SLOTS_MAX {
        return Err(format!("G3 supports at most {MACRO_SLOTS_MAX} macros"));
    }
    let mut header = [0u8; 64];
    let mut stream = Vec::new();
    for (t, mac) in macros.iter().enumerate() {
        let mut actions: Vec<G3Action> = Vec::new();
        for step in &mac.steps {
            match step {
                MacroStep::KeyDown(name) | MacroStep::KeyUp(name) => {
                    let code = buttons::hid_usage_for_name(name)
                        .ok_or_else(|| format!("unsupported key in macro: {name:?}"))?;
                    actions.push(G3Action {
                        code,
                        kind: G3ActionKind::Key,
                        down: matches!(step, MacroStep::KeyDown(_)),
                        delay: 0,
                        wheel_dir: 0,
                    });
                }
                MacroStep::MouseDown(a) | MacroStep::MouseUp(a) => {
                    let mask = a
                        .macro_mask()
                        .ok_or_else(|| format!("{a:?} is not a mouse button"))?;
                    actions.push(G3Action {
                        code: mask,
                        kind: G3ActionKind::Mouse,
                        down: matches!(step, MacroStep::MouseDown(_)),
                        delay: 0,
                        wheel_dir: 0,
                    });
                }
                MacroStep::ScrollUp | MacroStep::ScrollDown => {
                    actions.push(G3Action {
                        code: 0x38,
                        kind: G3ActionKind::Wheel,
                        down: true,
                        delay: 0,
                        wheel_dir: if matches!(step, MacroStep::ScrollUp) {
                            1
                        } else {
                            0xFF
                        },
                    });
                }
                MacroStep::DelayMs(ms) => {
                    if let Some(last) = actions.last_mut() {
                        last.delay = last.delay.saturating_add(if *ms == 0 { 10 } else { *ms });
                    }
                }
            }
        }
        if actions.is_empty() {
            header[t * 2] = 64;
            header[t * 2 + 1] = 0;
            continue;
        }
        let offset = stream.len() + 68;
        let offset = u16::try_from(offset).map_err(|_| "macro data is too large".to_string())?;
        header[t * 2..t * 2 + 2].copy_from_slice(&offset.to_le_bytes());
        let last_index = actions.len() - 1;
        for (i, a) in actions.iter().enumerate() {
            let delay = if a.delay == 0 { 2 } else { a.delay };
            let base = if a.code >= 224 {
                1
            } else {
                match a.kind {
                    G3ActionKind::Key => 2,
                    G3ActionKind::Mouse => 3,
                    G3ActionKind::Wheel => 4,
                }
            };
            let mut descriptor = base;
            if a.down {
                descriptor |= 0x40;
            }
            if i == last_index {
                descriptor |= 0x80;
            }
            let value = match a.kind {
                G3ActionKind::Wheel => a.wheel_dir,
                _ if a.code >= 224 => 1u8 << (a.code & 15),
                _ => a.code,
            };
            stream.extend_from_slice(&delay.to_le_bytes());
            stream.push(descriptor);
            stream.push(value);
        }
    }
    let mut buf = Vec::with_capacity(68 + stream.len());
    buf.extend_from_slice(&header);
    buf.extend_from_slice(&[0x00, 0x00, 0x80, 0x00]);
    buf.extend_from_slice(&stream);
    Ok(buf)
}

pub fn upload_macros(dev: &HidRaw, macros: &[Macro]) -> io::Result<()> {
    if macros.is_empty() {
        return Ok(());
    }
    let buf = build_macro_buffer(macros)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    for (chunk_index, chunk) in buf.chunks(MACRO_CHUNK).enumerate() {
        let addr = (u16::try_from(chunk_index * MACRO_CHUNK)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "macro address overflow"))?)
        .to_le_bytes();
        let len = chunk.len() as u8;
        let mut args = Vec::with_capacity(6 + chunk.len());
        args.extend_from_slice(&[0x00, 0x00, len, addr[0], addr[1], 0x00]);
        args.extend_from_slice(chunk);
        let checksum = args[2..]
            .iter()
            .fold(0u8, |sum, b| sum.wrapping_add(*b));
        args[1] = checksum;
        request(dev, CMD_MACRO_WRITE, &args)?;
    }
    request(dev, CMD_MACRO_FINISH, &[0xA5, 0x22, 0x00, 0x00, 0x00, 0x05])?;
    std::thread::sleep(Duration::from_millis(80));
    Ok(())
}

/// Upload the sorted local macro library (indices must stay stable) and bind
/// `name` to `slot` with its mode recorded in the binding.
pub fn bind_macro(m: &Mouse, slot: ButtonSlot, name: &str) -> io::Result<()> {
    if slot == ButtonSlot::Left {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "left click cannot be remapped on the G3 A",
        ));
    }
    ensure_not_dongle_conflict(m)?;
    let macros = buttons::list_macros();
    let (index, mac) = macros
        .iter()
        .enumerate()
        .find(|(_, mac)| mac.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no macro named {name:?}"))
        })?;
    if index >= MACRO_SLOTS_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("G3 supports at most {MACRO_SLOTS_MAX} macros"),
        ));
    }
    if macro_mode_code(mac.mode).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "G3 macros support once, hold and toggle only",
        ));
    }
    backup_keys_once(&m.dev)?;
    upload_macros(&m.dev, &macros)?;
    let binding = ButtonBinding::Macro(mac.name.clone());
    set_button(m, slot, &binding, &macros)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply captured from a wired G3 V2 (firmware 2.3.5).
    const WIRED_CONFIG: [u8; 64] = [
        0xaa, 0x0e, 0xa5, 0xf5, 0x2e, 0x01, 0x01, 0x01, 0x00, 0x00, 0x02, 0x06, 0x03, 0x90, 0x01,
        0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0x00, 0x19, 0xe0, 0x2e, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xff, 0x01, 0x0a, 0x03, 0xff, 0x64, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn parse_wired_reply() {
        let c = Config::parse(&WIRED_CONFIG).unwrap();
        assert_eq!(c.rate, 1);
        assert_eq!(c.dpi_count, 6);
        assert_eq!(c.dpi_index, 2);
        assert_eq!(c.dpi, [400, 800, 1600, 3200, 6400, 12000]);
        assert!(!c.scroll_reverse);
        assert_eq!(c.lod, 1); // 0xff on the wire, clamped
        assert_eq!(c.sensor, 1);
        assert_eq!(c.debounce_ms, 10);
        assert_eq!(c.sleep_min, 3);
        assert!(!c.highspeed); // 0xff on the wire, clamped
        assert_eq!(c.angle, 0);
    }

    #[test]
    fn parse_empty_reply_gives_defaults() {
        let mut r = [0xffu8; 64];
        r[0] = ACK;
        r[1] = CMD_CONFIG_READ;
        let c = Config::parse(&r).unwrap();
        assert_eq!(c, Config::defaults());
        assert!(c.stub);
    }

    #[test]
    fn frame_layout_matches_driver() {
        let c = Config {
            rate: 3,
            dpi_count: 6,
            dpi_index: 2,
            dpi: [400, 800, 1600, 3200, 6400, 12000],
            scroll_reverse: false,
            lod: 2,
            sensor: 1,
            debounce_ms: 8,
            sleep_min: 3,
            highspeed: true,
            angle: -5,
            stub: false,
        };
        let f = c.frame();
        assert_eq!(&f[0..10], &[0x55, 0x0f, 0xae, 0x0a, 0x30, 1, 1, 1, 0, 0]);
        assert_eq!(f[10], 4);
        assert_eq!(f[11], 6);
        assert_eq!(f[12], 3);
        assert_eq!(&f[13..15], &400u16.to_le_bytes());
        assert_eq!(&f[23..25], &12000u16.to_le_bytes());
        assert_eq!(f[49], 2);
        assert_eq!(f[50], 1);
        assert_eq!(f[51], 8);
        assert_eq!(f[52], 3);
        assert_eq!(f[53], 1);
        assert_eq!(f[55], (-5i8) as u8);
    }

    #[test]
    fn write_read_roundtrip_offsets() {
        // Write offsets are the read offsets: a reply built from frame()
        // must parse back to the same config.
        let c = Config::parse(&WIRED_CONFIG).unwrap();
        let f = c.frame();
        let mut r = f;
        r[0] = ACK;
        r[1] = CMD_CONFIG_READ;
        let back = Config::parse(&r).unwrap();
        assert_eq!(back, c);
    }

    const CAPTURED_KEYS: [u8; 64] = [
        0xaa, 0x08, 0xa5, 0x08, 0x20, 0x00, 0x00, 0x00,
        0x20, 0x01, 0x00, 0x00, 0x20, 0x02, 0x00, 0x00,
        0x20, 0x04, 0x00, 0x00, 0x20, 0x08, 0x00, 0x00,
        0x20, 0x10, 0x00, 0x00, 0x21, 0x55, 0x00, 0x00,
        0x21, 0x38, 0x01, 0x00, 0x21, 0x38, 0xff, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn wired_nodes_are_recognised() {
        assert!(is_wired(0x3837, 0x418c));
        assert!(is_wired(0xa8a5, 0x2255));
        assert!(!is_wired(0x3837, 0x4245));
    }

    #[test]
    fn parse_captured_keys_offset8() {
        let t = KeyTable::parse_reply(&CAPTURED_KEYS).unwrap();
        assert_eq!(t.records, factory_records());
        let mut blank = [0xFFu8; 64];
        blank[0] = ACK;
        blank[1] = CMD_KEYS_READ;
        assert_eq!(KeyTable::parse_reply(&blank).unwrap().records, factory_records());
    }

    #[test]
    fn key_write_frame_layout() {
        let t = KeyTable::factory();
        let args = t.write_args();
        assert_eq!(args.len(), 38);
        assert_eq!(&args[..6], &ARGS_KEYS_WRITE);
        assert_eq!(&args[6..26], &t.records.concat()[..]);
        assert_eq!(&args[26..38], &KEYS_WRITE_EXTRAS);
    }

    #[test]
    fn g3_slot_mapping_is_not_enum_discriminant() {
        assert_eq!(g3_slot_index(ButtonSlot::Left), 0);
        assert_eq!(g3_slot_index(ButtonSlot::Right), 1);
        assert_eq!(g3_slot_index(ButtonSlot::Middle), 2);
        assert_eq!(g3_slot_index(ButtonSlot::Back), 3);
        assert_eq!(g3_slot_index(ButtonSlot::Forward), 4);
        let macros = Vec::new();
        // ButtonSlot::ALL order is Left, Right, Middle, Forward, Back.
        let expected = [
            MouseAction::Left,
            MouseAction::Right,
            MouseAction::Middle,
            MouseAction::Forward,
            MouseAction::Back,
        ];
        let expected_records = factory_records();
        for (slot, action) in ButtonSlot::ALL.into_iter().zip(expected) {
            let rec = encode_key_record(slot, &ButtonBinding::Default, &macros).unwrap();
            assert_eq!(rec, default_record_for_slot(slot));
            assert_eq!(rec, expected_records[g3_slot_index(slot)]);
            assert_eq!(decode_key_record(rec, &macros), ButtonBinding::Mouse(action));
        }
    }

    #[test]
    fn binding_roundtrip_g3_records() {
        let macros = vec![Macro {
            name: "m".into(),
            mode: MacroMode::Toggle,
            steps: vec![MacroStep::KeyDown("A".into())],
        }];
        let cases = [
            (ButtonBinding::Mouse(MouseAction::Back), [0x20, 0x08, 0, 0]),
            (ButtonBinding::Mouse(MouseAction::WheelUp), [0x21, 0x38, 1, 0]),
            (ButtonBinding::Keyboard { mods: 0x03, key: 0x29 }, [0x10, 3, 0x29, 0]),
            (ButtonBinding::Media(MediaAction::PlayPause), [0x30, 0xCD, 0, 0]),
            (ButtonBinding::Dpi(DpiAction::Switch), [0xF0, 1, 3, 0]),
            (ButtonBinding::System(SystemAction::Copy), [0x10, 1, 6, 0]),
            (ButtonBinding::Disabled, [0x20, 0, 0, 0]),
            (ButtonBinding::Macro("m".into()), [0x70, 0, 0, 4]),
        ];
        for (binding, rec) in cases {
            let encoded = encode_key_record(ButtonSlot::Back, &binding, &macros).unwrap();
            assert_eq!(encoded, rec, "{binding:?}");
            assert_eq!(decode_key_record(encoded, &macros), binding);
        }
    }

    #[test]
    fn macro_buffer_layout_small() {
        let m = Macro {
            name: "test".into(),
            mode: MacroMode::Once,
            steps: vec![
                MacroStep::KeyDown("A".into()),
                MacroStep::DelayMs(50),
                MacroStep::KeyUp("A".into()),
            ],
        };
        let buf = build_macro_buffer(std::slice::from_ref(&m)).unwrap();
        assert_eq!(buf.len(), 68 + 8);
        assert_eq!(&buf[..2], &68u16.to_le_bytes());
        assert_eq!(&buf[64..68], &[0x00, 0x00, 0x80, 0x00]);
        assert_eq!(&buf[68..72], &[50, 0, 0x42, 0x04]);
        assert_eq!(&buf[72..76], &[2, 0, 0x82, 0x04]);
        let m2 = Macro {
            name: "wheel".into(),
            mode: MacroMode::Hold,
            steps: vec![MacroStep::ScrollDown],
        };
        let buf = build_macro_buffer(&[m, m2]).unwrap();
        assert_eq!(&buf[..4], &[68, 0, 76, 0]);
        assert_eq!(&buf[76..80], &[2, 0, 0xC4, 0xFF]);
    }
}
