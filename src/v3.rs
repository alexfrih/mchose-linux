//! The MCHOSE V3 ("M-frame") protocol used by A7 V3 / A7 V3 Pro / A7 V3 Pro+ /
//! A7 V3 Ultra+, K7 V2 Pro+ / K7 V2 Ultra+, A5 V3 Pro / Ultra+, K5 Pro / Ultra,
//! R7 Ultra, V7, and G3 V3.
//!
//! Recovered from the M HUB web driver bundle (`app-chunk.js`). Unlike the L7
//! family (feature reports 0x11/0x12) and the G3 family (unnumbered 64-byte
//! interrupt reports `55 <cmd>`), these mice speak 64-byte interrupt OUT/IN
//! reports with report ID `0x4D` ('M'), little-endian 16-bit command IDs, and
//! an XOR checksum:
//!
//! ```text
//! byte 0       0x4D (report ID)
//! byte 1       0x01 (protocol version)
//! byte 2       flags (0x01 = XOR checksum appended)
//! byte 3       payload length N
//! bytes 4..6   command ID (u16 little-endian)
//! byte 6       bizCode (0x00)
//! byte 7       sequence (0x00)
//! bytes 8..8+N payload
//! byte 8+N     XOR of bytes [2..8+N] when flags == 1
//! ```
//!
//! Replies arrive on interrupt IN with the same header (Linux hidraw prepends
//! report ID `0x4D` at byte 0). Unsolicited push frames (`cmd == 0x0600` for
//! DPI button presses, battery updates, charging changes) are skipped while
//! waiting for the command echo.

use crate::device::{self, Mouse};
use crate::hidraw::{self, HidRaw};
use crate::preset::Preset;
use crate::proto::hex;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const REPORT_ID: u8 = 0x4D;
pub const FRAME: usize = 64;
pub const DPI_STAGES: usize = 6;
pub const DPI_MIN: u16 = 200;

pub const RATES_8K: [u32; 6] = [125, 500, 1000, 2000, 4000, 8000];
pub const RATES_1K: [u32; 3] = [125, 500, 1000];

const VERSION_BYTE: u8 = 0x01;
const FLAGS_XOR: u8 = 0x01;

const CMD_COMMON_READ: u16 = 0x0002;
const CMD_DPI_READ: u16 = 0x0003;
const CMD_LOD_READ: u16 = 0x0009;
const CMD_COMMON_WRITE: u16 = 0x0102;
const CMD_DPI_WRITE: u16 = 0x0103;
const CMD_DPI_SINGLE_WRITE: u16 = 0x0104;
const CMD_LOD_WRITE: u16 = 0x0109;
const CMD_INFO: u16 = 0x0900;
const CMD_VERSION: u16 = 0x0901;
const CMD_PROFILE_SWITCH: u16 = 0x0906;

/// Wireless receiver PIDs shared across V3-family mice (vendor 0x3837).
pub const DONGLE_PIDS: [u16; 3] = [0x1014, 0x1016, 0x1018];

/// All known V3-family PIDs under vendor 0x3837 (dongles + wired models).
pub const KNOWN_PIDS: [u16; 17] = [
    0x1014, // 4116: shared 8K wireless dongle
    0x1016, // 4118: shared 1K wireless dongle (V7, G3 V3)
    0x1018, // 4120: shared 8K wireless dongle (low variant)
    0x4026, // 16422: A5 V3 Ultra+
    0x4027, // 16423: K7 V2 Pro+
    0x4028, // 16424: K7 V2 Ultra+
    0x4029, // 16425: G3 V3
    0x402A, // 16426: V7
    0x4030, // 16432: A7 V3
    0x4031, // 16433: A7 V3 Pro
    0x4032, // 16434: A7 V3 Pro+
    0x4033, // 16435: A7 V3 Ultra+
    0x4034, // 16436: A5 V3 Ultra+(3955)
    0x4035, // 16437: A5 V3 Pro
    0x4036, // 16438: R7 Ultra
    0x4037, // 16439: K5 Pro
    0x4038, // 16440: K5 Ultra
];

pub fn is_dongle(pid: u16) -> bool {
    DONGLE_PIDS.contains(&pid)
}

/// True when the node speaks the V3 M-frame protocol, either because its HID
/// report descriptor declares report ID 0x4D or because its vendor/product ID
/// is in M HUB's V3 device table.
pub fn is_v3_device(vid: u16, pid: u16, descriptor: &[u8]) -> bool {
    hidraw::has_report_id(descriptor, REPORT_ID) || (vid == 0x3837 && KNOWN_PIDS.contains(&pid))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LodKind {
    /// 1 mm / 2 mm stored in `sensor` bits [6:5] as wire values 1 and 2.
    TwoStep,
    /// 0.7 mm / 1 mm / 2 mm stored in `sensor` bits [6:5] as wire values 0, 1, 2.
    ThreeStep,
    /// 0.7 / 0.9 / 1.2 / 1.4 / 1.7 mm read/written via commands 0x0009 / 0x0109.
    FiveStep,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ModelSpec {
    pub dpi_max: u16,
    pub rates: &'static [u32],
    pub lod: LodKind,
}

impl ModelSpec {
    pub fn lod_labels(&self) -> &'static [&'static str] {
        match self.lod {
            LodKind::TwoStep => &["1 mm", "2 mm"],
            LodKind::ThreeStep => &["0.7 mm", "1 mm", "2 mm"],
            LodKind::FiveStep => &["0.7 mm", "0.9 mm", "1.2 mm", "1.4 mm", "1.7 mm"],
        }
    }

    pub fn lod_label(&self, index: u8) -> &'static str {
        let labels = self.lod_labels();
        labels.get(index as usize).copied().unwrap_or(labels[0])
    }

    /// Parse a CLI lift-off distance string ("0.7", "0.9", "1", "1.2", "1.4",
    /// "1.7", "2") into the model's 0-based LOD index.
    pub fn parse_lod(&self, raw: &str) -> Result<u8, String> {
        let norm = raw.trim().trim_end_matches("mm").trim();
        let idx = match self.lod {
            LodKind::TwoStep => match norm {
                "1" | "1.0" => Some(0),
                "2" | "2.0" => Some(1),
                _ => None,
            },
            LodKind::ThreeStep => match norm {
                "0.7" => Some(0),
                "1" | "1.0" => Some(1),
                "2" | "2.0" => Some(2),
                _ => None,
            },
            LodKind::FiveStep => match norm {
                "0.7" => Some(0),
                "0.9" => Some(1),
                "1.2" => Some(2),
                "1.4" => Some(3),
                "1.7" => Some(4),
                _ => None,
            },
        };
        idx.ok_or_else(|| format!("lod takes one of: {}", self.lod_labels().join(", ")))
    }

    /// Map a preset's binary LOD (0 = low, 1 = high) onto this model's scale.
    pub fn preset_lod_index(&self, preset_lod: u8) -> u8 {
        match self.lod {
            LodKind::TwoStep => if preset_lod == 0 { 0 } else { 1 },
            LodKind::ThreeStep => if preset_lod == 0 { 1 } else { 2 },
            LodKind::FiveStep => if preset_lod == 0 { 1 } else { 4 },
        }
    }
}

/// Model capabilities from M HUB's `dR` table. Matches the HID product name
/// first (needed when several models share the 0x1014/0x1018 dongles), then
/// falls back to the wired PID.
pub fn model_spec(pid: u16, name: &str) -> ModelSpec {
    let up = name.to_ascii_uppercase();
    if up.contains("K7 V2 ULTRA+")
        || up.contains("A7 V3 ULTRA+")
        || up.contains("A5 V3 ULTRA+(3955)")
        || up.contains("K5 ULTRA")
        || up.contains("R7 ULTRA")
        || matches!(pid, 0x4028 | 0x4033 | 0x4034 | 0x4036 | 0x4038)
    {
        return ModelSpec { dpi_max: 50000, rates: &RATES_8K, lod: LodKind::FiveStep };
    }
    if up.contains("K7 V2 PRO+")
        || up.contains("A7 V3 PRO+")
        || up.contains("A7 V3 PRO")
        || up.contains("A5 V3 ULTRA+")
        || matches!(pid, 0x4026 | 0x4027 | 0x4031 | 0x4032)
    {
        return ModelSpec { dpi_max: 42000, rates: &RATES_8K, lod: LodKind::ThreeStep };
    }
    if up.contains("G3 V3") || pid == 0x4029 {
        return ModelSpec { dpi_max: 12000, rates: &RATES_1K, lod: LodKind::TwoStep };
    }
    if up.contains("V7") || matches!(pid, 0x402A | 0x1016) {
        return ModelSpec { dpi_max: 26000, rates: &RATES_1K, lod: LodKind::TwoStep };
    }
    ModelSpec { dpi_max: 26000, rates: &RATES_8K, lod: LodKind::TwoStep }
}

// ------------------------------------------------------------------ framing

/// Build a 64-byte V3 output report ready for `HidRaw::write_report`.
pub fn build_frame(cmd: u16, data: &[u8]) -> [u8; FRAME] {
    assert!(data.len() <= FRAME - 9, "V3 payload exceeds 55 bytes");
    let mut f = [0u8; FRAME];
    f[0] = REPORT_ID;
    f[1] = VERSION_BYTE;
    f[2] = FLAGS_XOR;
    f[3] = data.len() as u8;
    let [lo, hi] = cmd.to_le_bytes();
    f[4] = lo;
    f[5] = hi;
    f[6] = 0x00;
    f[7] = 0x00;
    f[8..8 + data.len()].copy_from_slice(data);
    let mut xor = 0u8;
    for &b in &f[2..8 + data.len()] {
        xor ^= b;
    }
    f[8 + data.len()] = xor;
    f
}

/// Extract the command payload from an interrupt IN report when its command ID
/// matches `expected_cmd`. Strips the leading report ID `0x4D` if present.
pub fn parse_reply(raw: &[u8], expected_cmd: u16) -> Option<&[u8]> {
    let body = if raw.first() == Some(&REPORT_ID) { &raw[1..] } else { raw };
    if body.len() < 7 {
        return None;
    }
    let cmd = u16::from_le_bytes([body[3], body[4]]);
    if cmd != expected_cmd {
        return None;
    }
    Some(&body[7..])
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "no reply from the mouse")
}

/// One round trip on report ID 0x4D. Skips unsolicited push frames (`0x0600`)
/// and retries on timeout.
pub fn request(dev: &HidRaw, cmd: u16, data: &[u8]) -> io::Result<Vec<u8>> {
    request_with(dev, cmd, data, 3, Duration::from_millis(800))
}

fn request_with(
    dev: &HidRaw,
    cmd: u16,
    data: &[u8],
    attempts: usize,
    wait: Duration,
) -> io::Result<Vec<u8>> {
    let frame = build_frame(cmd, data);
    for attempt in 1..=attempts {
        while dev.read_report(Duration::ZERO).is_ok() {}
        logln!("v3 -> {cmd:04x} {}", hex(&frame[..9 + data.len()]));
        dev.write_report(&frame)?;
        let deadline = Instant::now() + wait;
        while let Some(remain) = deadline.checked_duration_since(Instant::now()) {
            let raw = match dev.read_report(remain) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
                Err(e) => return Err(e),
            };
            logln!("v3 <- {}", hex(&raw));
            if let Some(payload) = parse_reply(&raw, cmd) {
                return Ok(payload.to_vec());
            }
            logln!("v3 .. skipped non-matching frame");
        }
        logln!("v3 .. attempt {attempt} timed out");
    }
    Err(timeout())
}

/// Read helper matching M HUB's `zT`: retry up to 5 times with 30 ms delay if
/// the first payload byte comes back `0xFF` (device busy / waking up).
fn read_checked(dev: &HidRaw, cmd: u16, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut last = Vec::new();
    for attempt in 0..5 {
        let reply = request(dev, cmd, data)?;
        if reply.first() != Some(&0xFF) || attempt == 4 {
            return Ok(reply);
        }
        last = reply;
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(last)
}

// ------------------------------------------------------------------ commands

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub vid: u16,
    pub pid: u16,
    pub max_profiles: u8,
    pub macro_save_type: u8,
    pub share_macro_data_size: u16,
    pub macro_unit_size: u16,
    pub connect_status: u8,
    pub charging: bool,
    pub battery: u8,
    pub game_mode: u8,
}

impl Info {
    pub fn parse(p: &[u8]) -> io::Result<Self> {
        if p.len() < 14 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short V3 info reply"));
        }
        Ok(Self {
            vid: u16::from_le_bytes([p[0], p[1]]),
            pid: u16::from_le_bytes([p[2], p[3]]),
            max_profiles: p[4],
            macro_save_type: p[5],
            share_macro_data_size: u16::from_le_bytes([p[6], p[7]]),
            macro_unit_size: u16::from_le_bytes([p[8], p[9]]),
            connect_status: p[10],
            charging: p[11] != 0,
            battery: p[12],
            game_mode: p[13],
        })
    }
}

pub fn info(dev: &HidRaw) -> io::Result<Info> {
    let p = read_checked(dev, CMD_INFO, &[])?;
    Info::parse(&p)
}

/// Firmware version (`0x0901`). `target = 0` queries the mouse, `1` queries
/// the wireless receiver.
pub fn version(dev: &HidRaw, target: u8) -> io::Result<String> {
    let p = request(dev, CMD_VERSION, &[target])?;
    parse_version(&p)
}

pub fn parse_version(p: &[u8]) -> io::Result<String> {
    if p.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short V3 version reply"));
    }
    let raw = format!("{:02x}{:02x}", p[0], p[1]);
    let trimmed = raw.trim_start_matches('0');
    Ok(if trimmed.is_empty() { "0".into() } else { trimmed.to_string() })
}

pub fn set_profile(dev: &HidRaw, profile: u8) -> io::Result<()> {
    request(dev, CMD_PROFILE_SWITCH, &[profile])?;
    Ok(())
}

/// General per-profile settings (`0x0002` read, `0x0102` write).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommonConfig {
    pub profile_index: u8,
    pub dpi_index: u8,
    /// Index into `RATES_8K` (0 = 125, 1 = 500, 2 = 1000, 3 = 2000, 4 = 4000, 5 = 8000).
    pub usb_rate: u8,
    pub wireless_rate: u8,
    pub sleep_min: u8,
    /// True when `sleepMode` bit 0 is set (sleep disabled regardless of `sleep_min`).
    pub sleep_disabled: bool,
    pub sensor: u8,
    pub rotate_val: i8,
    pub left_debounce_ms: u8,
    pub right_debounce_ms: u8,
}

impl CommonConfig {
    pub fn parse(p: &[u8]) -> io::Result<Self> {
        if p.len() < 9 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short V3 config reply"));
        }
        let raw_usb_rate = p[1] >> 4;
        let usb_rate = if raw_usb_rate > 1 { raw_usb_rate - 1 } else { raw_usb_rate };
        let raw_g_rate = p[2] >> 4;
        let wireless_rate = if raw_g_rate > 1 { raw_g_rate - 1 } else { raw_g_rate };
        Ok(Self {
            profile_index: p[0],
            dpi_index: p[1] & 0x0F,
            usb_rate,
            wireless_rate,
            sleep_min: p[3],
            sleep_disabled: (p[4] & 1) != 0,
            sensor: p[5],
            rotate_val: p[6] as i8,
            left_debounce_ms: p[7],
            right_debounce_ms: p[8],
        })
    }

    pub fn encode(&self) -> [u8; 19] {
        let mut d = [0u8; 19];
        let wire_usb = if self.usb_rate > 0 { self.usb_rate + 1 } else { self.usb_rate };
        let wire_g = if self.wireless_rate > 0 { self.wireless_rate + 1 } else { self.wireless_rate };
        d[0] = self.profile_index;
        d[1] = ((wire_usb & 0x0F) << 4) | (self.dpi_index & 0x0F);
        d[2] = ((wire_g & 0x0F) << 4) | (self.dpi_index & 0x0F);
        d[3] = self.sleep_min;
        d[4] = self.sleep_disabled as u8;
        d[5] = self.sensor;
        d[6] = self.rotate_val as u8;
        d[7] = self.left_debounce_ms;
        d[8] = self.right_debounce_ms;
        d
    }

    pub fn read(dev: &HidRaw) -> io::Result<Self> {
        let p = read_checked(dev, CMD_COMMON_READ, &[])?;
        Self::parse(&p)
    }

    pub fn write(&self, dev: &HidRaw) -> io::Result<()> {
        let data = self.encode();
        request(dev, CMD_COMMON_WRITE, &data)?;
        Ok(())
    }

    pub fn effective_sleep_min(&self) -> u8 {
        if self.sleep_disabled { 0 } else { self.sleep_min }
    }

    pub fn set_sleep_minutes(&mut self, minutes: u8) {
        self.sleep_min = minutes;
        self.sleep_disabled = minutes == 0;
    }

    pub fn ripple(&self) -> bool {
        self.sensor & 0x04 != 0
    }

    pub fn angle_snap(&self) -> bool {
        self.sensor & 0x08 != 0
    }

    pub fn motion_sync(&self) -> bool {
        self.sensor & 0x10 != 0
    }

    pub fn glass_mode(&self) -> bool {
        self.sensor & 0x80 != 0
    }

    pub fn set_perf_flags(&mut self, ripple: bool, angle_snap: bool, motion_sync: bool) {
        self.sensor = (self.sensor & !0x1C)
            | ((ripple as u8) << 2)
            | ((angle_snap as u8) << 3)
            | ((motion_sync as u8) << 4);
    }

    /// Game mode 1, 2 or 3 (wire bits [1:0] hold 0, 1 or 2).
    pub fn game_mode(&self) -> u8 {
        match self.sensor & 0x03 {
            0 => 1,
            1 => 2,
            _ => 3,
        }
    }

    pub fn set_game_mode(&mut self, mode: u8) {
        let bits = mode.saturating_sub(1).min(2);
        self.sensor = (self.sensor & 0xFC) | bits;
    }

    /// Decode LOD index from `sensor` bits [6:5] for 2-step and 3-step models.
    pub fn sensor_lod_index(&self, kind: LodKind) -> u8 {
        let raw = (self.sensor >> 5) & 0x03;
        match kind {
            LodKind::ThreeStep => raw.min(2),
            LodKind::TwoStep => raw.saturating_sub(1).min(1),
            LodKind::FiveStep => 0,
        }
    }

    /// Store LOD index into `sensor` bits [6:5] for 2-step and 3-step models.
    pub fn set_sensor_lod_index(&mut self, kind: LodKind, index: u8) {
        let wire = match kind {
            LodKind::ThreeStep => index.min(2),
            LodKind::TwoStep => index.min(1) + 1,
            LodKind::FiveStep => return,
        };
        self.sensor = (self.sensor & 0x9F) | ((wire & 0x03) << 5);
    }
}

/// DPI stage table (`0x0003` read, `0x0103` write, `0x0104` single-stage write).
///
/// Note that bytes 2..5 are ordered differently between read and write:
/// read:  `[profile, direction, dpiSum, usbDpiIndex, dpiHasY, dpi0..5]`
/// write: `[profile, direction, dpiHasY, dpiSum, usbDpiIndex, dpi0..5]`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DpiConfig {
    pub profile_index: u8,
    pub dpi_count: u8,
    pub dpi_index: u8,
    pub has_y: bool,
    pub dpi: [u16; DPI_STAGES],
    pub dpi_y: [u16; DPI_STAGES],
}

impl DpiConfig {
    pub fn parse_axis(p: &[u8]) -> io::Result<(u8, u8, u8, u8, bool, [u16; DPI_STAGES])> {
        if p.len() < 17 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short V3 DPI reply"));
        }
        let profile = p[0];
        let direction = p[1];
        let count = p[2].clamp(1, DPI_STAGES as u8);
        let index = p[3].min(count - 1);
        let has_y = p[4] == 1;
        let mut dpi = [0u16; DPI_STAGES];
        for (i, slot) in dpi.iter_mut().enumerate() {
            *slot = u16::from_le_bytes([p[5 + i * 2], p[6 + i * 2]]);
        }
        Ok((profile, direction, count, index, has_y, dpi))
    }

    pub fn read(dev: &HidRaw, profile: u8) -> io::Result<Self> {
        let px = read_checked(dev, CMD_DPI_READ, &[profile, 0])?;
        let (prof, _, count, index, has_y, dpi) = Self::parse_axis(&px)?;
        let dpi_y = if has_y {
            let py = read_checked(dev, CMD_DPI_READ, &[profile, 1])?;
            Self::parse_axis(&py)?.5
        } else {
            dpi
        };
        Ok(Self {
            profile_index: prof,
            dpi_count: count,
            dpi_index: index,
            has_y,
            dpi,
            dpi_y,
        })
    }

    pub fn encode_axis(&self, direction: u8) -> [u8; 17] {
        let mut d = [0u8; 17];
        d[0] = self.profile_index;
        d[1] = direction;
        d[2] = self.has_y as u8;
        d[3] = self.dpi_count;
        d[4] = self.dpi_index;
        let src = if direction == 0 { &self.dpi } else { &self.dpi_y };
        for (i, v) in src.iter().enumerate() {
            d[5 + i * 2..7 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        d
    }

    pub fn write(&self, dev: &HidRaw) -> io::Result<()> {
        request(dev, CMD_DPI_WRITE, &self.encode_axis(0))?;
        if self.has_y {
            request(dev, CMD_DPI_WRITE, &self.encode_axis(1))?;
        }
        Ok(())
    }

    pub fn write_single(dev: &HidRaw, profile: u8, stage: u8, value: u16, has_y: bool) -> io::Result<()> {
        let [lo, hi] = value.to_le_bytes();
        request(dev, CMD_DPI_SINGLE_WRITE, &[profile, stage, 0, lo, hi])?;
        if has_y {
            request(dev, CMD_DPI_SINGLE_WRITE, &[profile, stage, 1, lo, hi])?;
        }
        Ok(())
    }
}

pub fn read_lod(dev: &HidRaw, profile: u8) -> io::Result<u8> {
    let p = request(dev, CMD_LOD_READ, &[profile])?;
    if p.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short V3 LOD reply"));
    }
    Ok(p[0])
}

pub fn write_lod(dev: &HidRaw, profile: u8, index: u8) -> io::Result<()> {
    request(dev, CMD_LOD_WRITE, &[profile, index])?;
    Ok(())
}

// ------------------------------------------------------------ full snapshot

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FullConfig {
    pub common: CommonConfig,
    pub dpi: DpiConfig,
    pub lod_index: u8,
}

const BACKUP_MAGIC: [u8; 4] = *b"MV3\0";
pub const BACKUP_LEN: usize = 48;

impl FullConfig {
    pub fn read(m: &Mouse) -> io::Result<Self> {
        let spec = model_spec(m.pid, &m.name);
        let common = CommonConfig::read(&m.dev)?;
        let dpi = DpiConfig::read(&m.dev, common.profile_index)?;
        let lod_index = match spec.lod {
            LodKind::FiveStep => read_lod(&m.dev, common.profile_index)?,
            other => common.sensor_lod_index(other),
        };
        Ok(Self { common, dpi, lod_index })
    }

    pub fn to_bytes(&self) -> [u8; BACKUP_LEN] {
        let mut out = [0u8; BACKUP_LEN];
        out[0..4].copy_from_slice(&BACKUP_MAGIC);
        let c = self.common.encode();
        out[4..13].copy_from_slice(&c[0..9]);
        let dx = self.dpi.encode_axis(0);
        let dy = self.dpi.encode_axis(1);
        out[13..30].copy_from_slice(&dx);
        out[30..47].copy_from_slice(&dy);
        out[47] = self.lod_index;
        out
    }

    pub fn from_bytes(raw: &[u8]) -> io::Result<Self> {
        if raw.len() != BACKUP_LEN || raw[0..4] != BACKUP_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("not a V3 backup file (expected {BACKUP_LEN} bytes with MV3 header)"),
            ));
        }
        let common = CommonConfig::parse(&raw[4..13])?;
        let parse_written_axis = |b: &[u8]| -> (u8, bool, u8, u8, [u16; DPI_STAGES]) {
            let profile = b[0];
            let has_y = b[2] == 1;
            let count = b[3].clamp(1, DPI_STAGES as u8);
            let index = b[4].min(count - 1);
            let mut vals = [0u16; DPI_STAGES];
            for (i, slot) in vals.iter_mut().enumerate() {
                *slot = u16::from_le_bytes([b[5 + i * 2], b[6 + i * 2]]);
            }
            (profile, has_y, count, index, vals)
        };
        let (profile, has_y, dpi_count, dpi_index, dpi) = parse_written_axis(&raw[13..30]);
        let (_, _, _, _, dpi_y) = parse_written_axis(&raw[30..47]);
        Ok(Self {
            common,
            dpi: DpiConfig {
                profile_index: profile,
                dpi_count,
                dpi_index,
                has_y,
                dpi,
                dpi_y,
            },
            lod_index: raw[47],
        })
    }

    pub fn matches_preset(&self, p: &Preset, spec: ModelSpec) -> bool {
        let i = self.dpi.dpi_index as usize;
        let rate_hz = spec.rates.get(self.common.wireless_rate as usize).copied().unwrap_or(0);
        self.dpi.dpi[i] == p.dpi
            && self.dpi.dpi_index == p.stage
            && rate_hz == p.rate_hz
            && self.lod_index == spec.preset_lod_index(p.lod)
            && self.common.motion_sync() == p.motion_sync
            && self.common.ripple() == p.ripple
            && self.common.angle_snap() == p.angle_snap
            && self.common.left_debounce_ms == p.debounce_ms
            && self.common.effective_sleep_min() == p.sleep_min
            && self.common.game_mode() == p.game_mode
    }
}

/// Save the untouched V3 config once before the first write.
pub fn backup_once(m: &Mouse) -> io::Result<Option<PathBuf>> {
    let path = crate::log::path().with_file_name("config-v3.original.bin");
    if path.exists() {
        return Ok(None);
    }
    let full = FullConfig::read(m)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, full.to_bytes())?;
    Ok(Some(path))
}

fn ensure_writable(m: &Mouse) -> io::Result<()> {
    if is_dongle(m.pid) {
        if let Ok(nodes) = device::candidates() {
            if nodes.iter().any(|n| n.vid == 0x3837 && KNOWN_PIDS.contains(&n.pid) && !is_dongle(n.pid)) {
                return Err(io::Error::other(
                    "the mouse is also plugged in by cable; write via the wired node",
                ));
            }
        }
    }
    Ok(())
}

/// Read-modify-write the `0x0002` / `0x0102` common config and confirm read-back.
pub fn edit_common<F: Fn(&mut CommonConfig)>(m: &Mouse, change: F) -> io::Result<CommonConfig> {
    ensure_writable(m)?;
    let mut c = CommonConfig::read(&m.dev)?;
    change(&mut c);
    c.write(&m.dev)?;
    std::thread::sleep(Duration::from_millis(60));
    let got = CommonConfig::read(&m.dev)?;
    if got != c {
        return Err(io::Error::other("the mouse did not take the setting (read-back differs)"));
    }
    Ok(got)
}

/// Read-modify-write the `0x0003` / `0x0103` DPI table and confirm read-back.
pub fn edit_dpi<F: Fn(&mut DpiConfig)>(m: &Mouse, change: F) -> io::Result<DpiConfig> {
    ensure_writable(m)?;
    let common = CommonConfig::read(&m.dev)?;
    let mut d = DpiConfig::read(&m.dev, common.profile_index)?;
    change(&mut d);
    d.write(&m.dev)?;
    std::thread::sleep(Duration::from_millis(60));
    let got = DpiConfig::read(&m.dev, common.profile_index)?;
    if got != d {
        return Err(io::Error::other("the mouse did not take the DPI change (read-back differs)"));
    }
    Ok(got)
}

pub fn set_lod(m: &Mouse, index: u8) -> io::Result<()> {
    ensure_writable(m)?;
    let spec = model_spec(m.pid, &m.name);
    match spec.lod {
        LodKind::FiveStep => {
            let common = CommonConfig::read(&m.dev)?;
            write_lod(&m.dev, common.profile_index, index)?;
            std::thread::sleep(Duration::from_millis(60));
            let got = read_lod(&m.dev, common.profile_index)?;
            if got != index {
                return Err(io::Error::other(format!(
                    "the mouse did not take lift-off index {index} (it reports {got})"
                )));
            }
            Ok(())
        }
        kind => {
            edit_common(m, |c| c.set_sensor_lod_index(kind, index))?;
            Ok(())
        }
    }
}

pub fn apply_preset(m: &Mouse, p: &Preset) -> io::Result<()> {
    ensure_writable(m)?;
    let spec = model_spec(m.pid, &m.name);
    let stage = (p.stage as usize).min(DPI_STAGES - 1);
    let rate_idx = spec
        .rates
        .iter()
        .position(|&r| r == p.rate_hz)
        .unwrap_or(spec.rates.len() - 1) as u8;
    let lod_idx = spec.preset_lod_index(p.lod);

    edit_common(m, |c| {
        c.dpi_index = stage as u8;
        c.usb_rate = rate_idx;
        c.wireless_rate = rate_idx;
        c.set_sleep_minutes(p.sleep_min);
        c.left_debounce_ms = p.debounce_ms;
        c.right_debounce_ms = p.debounce_ms;
        c.set_perf_flags(p.ripple, p.angle_snap, p.motion_sync);
        c.set_game_mode(p.game_mode);
        if spec.lod != LodKind::FiveStep {
            c.set_sensor_lod_index(spec.lod, lod_idx);
        }
    })?;
    edit_dpi(m, |d| {
        let clamped = p.dpi.clamp(DPI_MIN, spec.dpi_max);
        d.dpi[stage] = clamped;
        d.dpi_y[stage] = clamped;
        d.dpi_index = stage as u8;
    })?;
    if spec.lod == LodKind::FiveStep {
        set_lod(m, lod_idx)?;
    }
    Ok(())
}

pub fn restore(m: &Mouse, raw: &[u8]) -> io::Result<()> {
    ensure_writable(m)?;
    let full = FullConfig::from_bytes(raw)?;
    let spec = model_spec(m.pid, &m.name);
    full.common.write(&m.dev)?;
    full.dpi.write(&m.dev)?;
    if spec.lod == LodKind::FiveStep {
        write_lod(&m.dev, full.common.profile_index, full.lod_index)?;
    }
    std::thread::sleep(Duration::from_millis(60));
    let got = FullConfig::read(m)?;
    if got != full {
        return Err(io::Error::other("the mouse did not take the restored config"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_xor_checksum_matches_mhub() {
        // 0x0900 info query: no data -> header [4D 01 01 00 00 09 00 00], xor = 01^00^00^09^00^00 = 0x08
        let f = build_frame(CMD_INFO, &[]);
        assert_eq!(&f[..9], &[0x4D, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x08]);
        assert!(f[9..].iter().all(|&b| b == 0));

        // 0x0003 DPI read with [profile=0, dir=0] -> xor = 01^02^03^00^00^00^00^00 = 0x00
        let f = build_frame(CMD_DPI_READ, &[0, 0]);
        assert_eq!(&f[..11], &[0x4D, 0x01, 0x01, 0x02, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn parse_reply_strips_report_id_and_skips_push_frames() {
        // Unsolicited push frame cmd 0x0600 (LE: 00 06)
        let mut push = [0u8; 64];
        push[0] = REPORT_ID;
        push[1] = 0x01;
        push[4] = 0x00;
        push[5] = 0x06;
        assert!(parse_reply(&push, CMD_INFO).is_none());

        // Matching reply with leading 0x4D report ID
        let mut reply = [0u8; 64];
        reply[0] = REPORT_ID;
        reply[1] = 0x01;
        reply[4] = 0x00;
        reply[5] = 0x09;
        reply[8] = 0x37;
        reply[9] = 0x38;
        let p = parse_reply(&reply, CMD_INFO).unwrap();
        assert_eq!(p[0], 0x37);
        assert_eq!(p[1], 0x38);

        // Same reply without leading report ID (e.g. WebHID DataView buffer)
        let p2 = parse_reply(&reply[1..], CMD_INFO).unwrap();
        assert_eq!(p2[0], 0x37);
        assert_eq!(p2[1], 0x38);
    }

    #[test]
    fn common_config_rate_and_sensor_roundtrip() {
        // Test every 8K UI rate index 0..=5 -> wire nibbles 0, 2, 3, 4, 5, 6
        for ui_rate in 0..=5u8 {
            let mut c = CommonConfig {
                profile_index: 1,
                dpi_index: 2,
                usb_rate: ui_rate,
                wireless_rate: ui_rate,
                sleep_min: 5,
                sleep_disabled: false,
                sensor: 0,
                rotate_val: -3,
                left_debounce_ms: 4,
                right_debounce_ms: 6,
            };
            c.set_perf_flags(true, false, true);
            c.set_game_mode(3);
            c.set_sensor_lod_index(LodKind::TwoStep, 1); // 2 mm -> wire 2

            let encoded = c.encode();
            let expected_wire_rate = if ui_rate == 0 { 0 } else { ui_rate + 1 };
            assert_eq!(encoded[1] >> 4, expected_wire_rate);
            assert_eq!(encoded[2] >> 4, expected_wire_rate);
            assert_eq!(encoded[1] & 0x0F, 2);
            assert!(encoded[9..19].iter().all(|&b| b == 0));

            let back = CommonConfig::parse(&encoded).unwrap();
            assert_eq!(back, c);
            assert!(back.ripple());
            assert!(!back.angle_snap());
            assert!(back.motion_sync());
            assert_eq!(back.game_mode(), 3);
            assert_eq!(back.sensor_lod_index(LodKind::TwoStep), 1);
            assert_eq!(back.effective_sleep_min(), 5);
        }
    }

    #[test]
    fn dpi_read_write_field_order_matches_mhub() {
        // Read payload layout: [profile, dir, dpiSum, usbDpiIndex, dpiHasY, dpi0..5]
        let mut read_payload = [0u8; 17];
        read_payload[0] = 0; // profile
        read_payload[1] = 0; // X axis
        read_payload[2] = 6; // dpiSum
        read_payload[3] = 2; // usbDpiIndex
        read_payload[4] = 1; // dpiHasY
        let stages = [400u16, 800, 1600, 3200, 6400, 26000];
        for (i, v) in stages.iter().enumerate() {
            read_payload[5 + i * 2..7 + i * 2].copy_from_slice(&v.to_le_bytes());
        }
        let (prof, dir, count, index, has_y, dpi) = DpiConfig::parse_axis(&read_payload).unwrap();
        assert_eq!((prof, dir, count, index, has_y), (0, 0, 6, 2, true));
        assert_eq!(dpi, stages);

        // Write payload layout swaps bytes 2..5 to [dpiHasY, dpiSum, usbDpiIndex]
        let cfg = DpiConfig {
            profile_index: prof,
            dpi_count: count,
            dpi_index: index,
            has_y,
            dpi,
            dpi_y: stages,
        };
        let encoded = cfg.encode_axis(0);
        assert_eq!(encoded[2], 1); // dpiHasY
        assert_eq!(encoded[3], 6); // dpiSum
        assert_eq!(encoded[4], 2); // usbDpiIndex
        assert_eq!(&encoded[5..17], &read_payload[5..17]);
    }

    #[test]
    fn backup_roundtrip() {
        let full = FullConfig {
            common: CommonConfig {
                profile_index: 0,
                dpi_index: 1,
                usb_rate: 2,
                wireless_rate: 5,
                sleep_min: 5,
                sleep_disabled: false,
                sensor: 0x16,
                rotate_val: 0,
                left_debounce_ms: 3,
                right_debounce_ms: 3,
            },
            dpi: DpiConfig {
                profile_index: 0,
                dpi_count: 6,
                dpi_index: 1,
                has_y: false,
                dpi: [400, 800, 1600, 3200, 6400, 50000],
                dpi_y: [400, 800, 1600, 3200, 6400, 50000],
            },
            lod_index: 3,
        };
        let bytes = full.to_bytes();
        assert_eq!(FullConfig::from_bytes(&bytes).unwrap(), full);
        assert!(FullConfig::from_bytes(&[0u8; 63]).is_err());
    }

    #[test]
    fn model_specs_cover_issue_models() {
        let a7v3 = model_spec(0x1018, "MCHOSE MCHOSE A7 V3");
        assert_eq!(a7v3.dpi_max, 26000);
        assert_eq!(a7v3.lod, LodKind::TwoStep);
        assert_eq!(a7v3.rates, &RATES_8K);

        let a7v3u = model_spec(0x1018, "MCHOSE MCHOSE A7 V3 Ultra+");
        assert_eq!(a7v3u.dpi_max, 50000);
        assert_eq!(a7v3u.lod, LodKind::FiveStep);

        let k7v2u = model_spec(0x4028, "MCHOSE K7 V2 Ultra+");
        assert_eq!(k7v2u.dpi_max, 50000);
        assert_eq!(k7v2u.lod, LodKind::FiveStep);

        let k7v2p = model_spec(0x1018, "MCHOSE K7 V2 Pro+");
        assert_eq!(k7v2p.dpi_max, 42000);
        assert_eq!(k7v2p.lod, LodKind::ThreeStep);
    }

    #[test]
    fn version_hex_formatting() {
        assert_eq!(parse_version(&[0x00, 0x04]).unwrap(), "4");
        assert_eq!(parse_version(&[0x01, 0x25]).unwrap(), "125");
        assert_eq!(parse_version(&[0x00, 0x00]).unwrap(), "0");
    }
}
