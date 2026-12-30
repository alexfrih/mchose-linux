//! The MCHOSE feature-report protocol (L7 family, including K7 Ultra, A7, M7,
//! AX5 V2, A5 V2 Ultra). See PROTOCOL.md for where every constant comes from.

use crate::hidraw::HidRaw;
use std::io;
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The mouse stops answering if it is talked at too fast: a preset used to fire
/// fifteen exchanges inside a second and wedge the config channel. Keep a floor
/// between them, process-wide, so no caller has to remember to.
const MIN_GAP: Duration = Duration::from_millis(25);

fn pace() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        let since = t.elapsed();
        if since < MIN_GAP {
            sleep(MIN_GAP - since);
        }
    }
    *last = Some(Instant::now());
}

pub const REPORT_SHORT: u8 = 0x11; // 20 payload bytes
pub const REPORT_LONG: u8 = 0x12; // 64 payload bytes
pub const DPI_STAGES: usize = 6;
pub const DPI_MIN: u16 = 50;
pub const DPI_MIN_UI: u16 = 200;

/// Known L7-family wireless receiver (dongle) USB product IDs.
pub const DONGLE_PIDS: [u16; 6] = [0x1020, 0x1021, 0x1009, 0x100a, 0x100b, 0x100c];

pub fn is_dongle_pid(pid: u16) -> bool {
    DONGLE_PIDS.contains(&pid)
}

pub fn payload_len(report: u8) -> usize {
    match report {
        REPORT_SHORT => 20,
        REPORT_LONG => 64,
        _ => 64,
    }
}

/// Send one command. `body[0]` is the command byte; the rest is the schema.
/// The whole payload goes out inverted, padding included.
pub fn send(dev: &HidRaw, report: u8, body: &[u8]) -> io::Result<()> {
    let len = payload_len(report);
    assert!(body.len() <= len, "command body longer than the report");
    let mut buf = vec![0xFFu8; len + 1];
    buf[0] = report;
    for (i, b) in body.iter().enumerate() {
        buf[1 + i] = b ^ 0xFF;
    }
    pace();
    let result = dev.set_feature(&buf);
    match &result {
        Ok(()) => logln!("-> {report:02x} {}", hex(body)),
        Err(e) => logln!("-> {report:02x} {} FAILED {e}", hex(body)),
    }
    result
}

/// Send one raw command where `body[..invert_len]` is inverted (`^ 0xFF`) and
/// the remaining bytes are sent verbatim (matching M HUB's macro chunk sender).
pub fn send_partial_invert(
    dev: &HidRaw,
    report: u8,
    body: &[u8],
    invert_len: usize,
) -> io::Result<()> {
    let len = payload_len(report);
    assert!(body.len() <= len, "command body longer than the report");
    let mut buf = vec![0xFFu8; len + 1];
    buf[0] = report;
    for (i, b) in body.iter().enumerate() {
        buf[1 + i] = if i < invert_len { b ^ 0xFF } else { *b };
    }
    pace();
    let result = dev.set_feature(&buf);
    match &result {
        Ok(()) => logln!("-> {report:02x} (inv {invert_len}) {}", hex(body)),
        Err(e) => logln!("-> {report:02x} (inv {invert_len}) {} FAILED {e}", hex(body)),
    }
    result
}

/// Send a command and read the reply back. Retries while the echoed command
/// byte does not match, the way the vendor driver does.
pub fn request(dev: &HidRaw, report: u8, body: &[u8]) -> io::Result<Vec<u8>> {
    request_matching(dev, report, body, |_| true)
}

/// Send a command and read the reply back, checking both the echoed command
/// byte and a caller predicate on the un-inverted payload.
pub fn request_matching(
    dev: &HidRaw,
    report: u8,
    body: &[u8],
    accept: impl Fn(&[u8]) -> bool,
) -> io::Result<Vec<u8>> {
    let len = payload_len(report);
    let command = body[0];
    let mut last = Vec::new();
    for attempt in 0..6 {
        send(dev, report, body)?;
        sleep(Duration::from_millis(20));
        let mut buf = vec![0u8; len + 1];
        buf[0] = report;
        pace();
        let n = dev.get_feature(&mut buf)?;
        buf.truncate(n.max(2));
        // An all-zero reply passes no useful field but can still carry a
        // correct echo: the mouse does that when its report channel has gone
        // quiet. No real reply in this protocol is entirely zero, so treat it
        // as a miss and ask again.
        if buf.len() >= 2 && (buf[1] ^ 0xFF) == command && buf[2..].iter().any(|b| *b != 0) {
            let payload: Vec<u8> = buf[2..].iter().map(|b| b ^ 0xFF).collect();
            if accept(&payload) {
                logln!("<- {report:02x} {command:02x} {}", hex(&payload));
                return Ok(payload);
            }
            logln!(
                "<- {report:02x} {command:02x} predicate rejected on try {}, payload {}",
                attempt + 1,
                hex(&payload[..payload.len().min(16)])
            );
        } else {
            logln!(
                "<- {report:02x} {command:02x} no match on try {}, raw {}",
                attempt + 1,
                hex(&buf)
            );
        }
        last = buf;
        sleep(Duration::from_millis(30 * (attempt + 1)));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "no reply to command 0x{command:02x} on report 0x{report:02x} (last: {})",
            hex(&last)
        ),
    ))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn put_u16le(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

// ------------------------------------------------------------- model specs

/// Report rates supported by L7-family mice.
pub const RATES: [u32; 6] = [125, 500, 1000, 2000, 4000, 8000];
pub const RATES_8K: [u32; 6] = [125, 500, 1000, 2000, 4000, 8000];
pub const RATES_4K: [u32; 5] = [125, 500, 1000, 2000, 4000];
pub const RATES_1K: [u32; 3] = [125, 500, 1000];

pub const DEFAULT_DPI_26K: [u16; DPI_STAGES] = [400, 800, 1600, 3200, 6400, 26000];
pub const DEFAULT_DPI_42K: [u16; DPI_STAGES] = [400, 800, 1600, 3200, 6400, 42000];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LodSteps {
    /// 26K sensors: `1 mm` (wire `1`), `2 mm` (wire `2`).
    Two,
    /// 42K sensors (PAW3950): `0.7 mm` (wire `0`), `1 mm` (wire `1`), `2 mm` (wire `2`).
    Three,
}

impl LodSteps {
    pub fn labels(self) -> &'static [&'static str] {
        match self {
            LodSteps::Two => &["1 mm", "2 mm"],
            LodSteps::Three => &["0.7 mm", "1 mm", "2 mm"],
        }
    }

    pub fn wire_values(self) -> &'static [u8] {
        match self {
            LodSteps::Two => &[1, 2],
            LodSteps::Three => &[0, 1, 2],
        }
    }

    pub fn index_to_wire(self, idx: u8) -> u8 {
        let w = self.wire_values();
        w.get(idx as usize).copied().unwrap_or(w[0])
    }

    pub fn wire_to_index(self, wire: u8) -> u8 {
        match self {
            LodSteps::Two => match wire {
                2 => 1,
                _ => 0,
            },
            LodSteps::Three => match wire {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 1,
            },
        }
    }

    pub fn wire_label(self, wire: u8) -> &'static str {
        match wire {
            0 => "0.7 mm",
            1 => "1 mm",
            2 => "2 mm",
            _ => "1 mm",
        }
    }

    /// Normalize any wire LOD byte to the closest wire value supported by this sensor.
    /// E.g., `0` (0.7 mm from a 42K profile) becomes `1` (1 mm) on 26K (`LodSteps::Two`).
    pub fn normalize_wire(self, wire: u8) -> u8 {
        self.index_to_wire(self.wire_to_index(wire))
    }

    pub fn parse_mm(self, s: &str) -> Result<u8, String> {
        let cleaned = s.trim().trim_end_matches("mm").trim();
        match (self, cleaned) {
            (LodSteps::Three, "0.7" | "0.70") => Ok(0),
            (LodSteps::Two, "0.7" | "0.70") => {
                Err("this model supports 1 or 2 mm lift-off distance (0.7 mm requires a 42K sensor)".into())
            }
            (_, "1" | "1.0" | "1.00") => Ok(1),
            (_, "2" | "2.0" | "2.00") => Ok(2),
            (LodSteps::Three, _) => Err("lod takes 0.7, 1 or 2 (mm)".into()),
            (LodSteps::Two, _) => Err("lod takes 1 or 2 (mm)".into()),
        }
    }
}

/// Returns true when dotted numeric version `current >= minimum`.
/// Empty or non-numeric `current` returns `false`.
pub fn version_ge(current: &str, minimum: &str) -> bool {
    let cur: Vec<u32> = current.trim().split('.').filter_map(|p| p.parse().ok()).collect();
    if cur.is_empty() {
        return false;
    }
    let min: Vec<u32> = minimum.trim().split('.').filter_map(|p| p.parse().ok()).collect();
    let n = cur.len().max(min.len());
    for i in 0..n {
        let c = cur.get(i).copied().unwrap_or(0);
        let m = min.get(i).copied().unwrap_or(0);
        if c > m {
            return true;
        }
        if c < m {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct L7ModelSpec {
    pub name: &'static str,
    pub dpi_max: u16,
    pub rates: &'static [u32],
    pub lod: LodSteps,
    /// Minimum mouse firmware version required for 3-tier game mode (mode 3 / Extreme),
    /// from M HUB's `modeSelectVersion` table. `None` means always supported.
    pub min_three_mode_fw: Option<&'static str>,
    pub default_dpi: [u16; DPI_STAGES],
}

impl L7ModelSpec {
    pub fn has_mouse_dock_rgb(pid: u16, usb_pid: u16) -> bool {
        // K7 Ultra exposes native 0x11 0x1B/0x2B lighting on its wired dock (3837:1001).
        (pid == 0x1001) || (usb_pid == 0x1001)
    }

    pub fn supports_three_game_modes(&self, fw: &str) -> bool {
        match self.min_three_mode_fw {
            None => true,
            Some(min_fw) => version_ge(fw, min_fw),
        }
    }

    pub fn max_game_mode(&self, fw: &str) -> u8 {
        if self.supports_three_game_modes(fw) {
            3
        } else {
            2
        }
    }

    pub fn clamp_game_mode(&self, fw: &str, mode: u8) -> u8 {
        mode.clamp(1, self.max_game_mode(fw))
    }
}

/// Resolve model specification from M HUB's L7-family table by wireless/wired
/// internal PID (`Identity::pid`), falling back to the USB product name.
pub fn model_spec(pid: u16, usb_name: &str) -> L7ModelSpec {
    const fn spec(
        name: &'static str,
        dpi_max: u16,
        rates: &'static [u32],
        lod: LodSteps,
        min_three_mode_fw: Option<&'static str>,
    ) -> L7ModelSpec {
        L7ModelSpec {
            name,
            dpi_max,
            rates,
            lod,
            min_three_mode_fw,
            default_dpi: if dpi_max >= 42000 {
                DEFAULT_DPI_42K
            } else {
                DEFAULT_DPI_26K
            },
        }
    }

    match pid {
        0x4150 | 0x1001 => spec("MCHOSE K7 Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x00b0 => spec("MCHOSE L7 Pro", 26000, &RATES_8K, LodSteps::Two, Some("5.12.4.4")),
        0x4015 => spec("MCHOSE L7 Pro+", 26000, &RATES_8K, LodSteps::Two, Some("5.32.4.4")),
        0x00b1 => spec("MCHOSE L7 Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x4016 => spec("MCHOSE L7 Ultra+", 42000, &RATES_8K, LodSteps::Three, None),
        0x00c0 => spec("MCHOSE L7", 26000, &RATES_8K, LodSteps::Two, Some("5.16.4.4")),
        0x0020 => spec("MCHOSE M7", 26000, &RATES_8K, LodSteps::Two, Some("5.10.6.4")),
        0x0030 => spec("MCHOSE M7 Pro", 26000, &RATES_8K, LodSteps::Two, Some("5.8.6.4")),
        0x0031 => spec("MCHOSE M7 Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x0070 => spec("MCHOSE A7", 26000, &RATES_8K, LodSteps::Two, Some("5.6.6.4")),
        0x0010 => spec("MCHOSE A7 Pro", 26000, &RATES_8K, LodSteps::Two, Some("5.4.6.4")),
        0x0011 => spec("MCHOSE A7 Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x4110 => spec("MCHOSE A7 Ultra (RE)", 42000, &RATES_8K, LodSteps::Three, None),
        0x4018 => spec("MCHOSE A7 V2 Pro", 26000, &RATES_8K, LodSteps::Two, Some("5.42.1.4")),
        0x4023 => spec("MCHOSE A7 V2 Pro+", 26000, &RATES_8K, LodSteps::Two, Some("5.48.1.4")),
        0x4019 => spec("MCHOSE A7 V2 Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x4021 => spec("MCHOSE A7 V2 Ultra+", 42000, &RATES_8K, LodSteps::Three, None),
        0x4011 => spec("MCHOSE A7X Ultra", 42000, &RATES_8K, LodSteps::Three, None),
        0x4010 | 0x00a1 => spec("MCHOSE AX5 V2", 42000, &RATES_8K, LodSteps::Three, None),
        0x1101 | 0x1102 => spec("MCHOSE A5 V2 Ultra", 26000, &RATES_8K, LodSteps::Two, None),
        _ => {
            let lower = usb_name.to_lowercase();
            let ultra_42k = (lower.contains("ultra") && !lower.contains("a5 v2 ultra") && !lower.contains("g3 ultra"))
                || lower.contains("ax5 v2");
            if lower.contains("k7 ultra") {
                spec("MCHOSE K7 Ultra", 42000, &RATES_8K, LodSteps::Three, None)
            } else if ultra_42k {
                spec("MCHOSE Mouse", 42000, &RATES_8K, LodSteps::Three, None)
            } else {
                spec("MCHOSE Mouse", 26000, &RATES_8K, LodSteps::Two, None)
            }
        }
    }
}

pub fn game_mode_name(mode: u8) -> &'static str {
    match mode {
        1 => "performance",
        2 => "esports",
        3 => "extreme",
        _ => "unknown",
    }
}

pub fn parse_game_mode(s: &str) -> Result<u8, String> {
    match s.trim().to_lowercase().as_str() {
        "1" | "perf" | "performance" | "standard" => Ok(1),
        "2" | "esport" | "esports" | "game" => Ok(2),
        "3" | "extreme" | "super" | "ultra" | "super-esports" => Ok(3),
        _ => Err("game-mode takes 1 (performance), 2 (esports) or 3 (extreme)".into()),
    }
}

// ---------------------------------------------------------------- identity

#[derive(Debug, Clone)]
pub struct Identity {
    pub vid: u16,
    pub pid: u16,
    pub firmware: u32,
    pub connect_mode: u8,
    pub connected: bool,
    pub battery: u8,
    pub charging: u8,
}

/// Read `0x11 0x06`.
///
/// The first request after the mouse has been idle comes back with the fields
/// zeroed even though the frame is otherwise well formed. A zero vendor ID is
/// the tell, so ask again rather than report a mouse that is nowhere.
pub fn identity(dev: &HidRaw) -> io::Result<Identity> {
    for _ in 0..4 {
        let d = request(dev, REPORT_SHORT, &[0x06])?;
        if d.len() < 11 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short identity reply"));
        }
        if u16le(&d, 0) == 0 {
            sleep(Duration::from_millis(120));
            continue;
        }
        let flags = d[8];
        return Ok(Identity {
            vid: u16le(&d, 0),
            pid: u16le(&d, 2),
            firmware: u32::from_le_bytes([d[4], d[5], d[6], d[7]]),
            connect_mode: flags & 0b0000_0111,
            connected: flags & 0b0000_1000 != 0,
            battery: d[9],
            charging: d[10],
        });
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "the mouse keeps answering an empty identity. Is the dongle seated?",
    ))
}

/// Read `0x11 0x04 0x00`, the mouse firmware version string.
pub fn version_string(dev: &HidRaw) -> io::Result<String> {
    let d = request(dev, REPORT_SHORT, &[0x04, 0x00])?;
    parse_version_string(&d)
}

/// Read `0x11 0x04 0xAA`, the 2.4 GHz receiver firmware version string.
pub fn receiver_version_string(dev: &HidRaw) -> io::Result<String> {
    let d = request(dev, REPORT_SHORT, &[0x04, 0xAA])?;
    parse_version_string(&d)
}

fn parse_version_string(d: &[u8]) -> io::Result<String> {
    if d.is_empty() {
        return Ok(String::new());
    }
    let n = (d[0] as usize).min(d.len() - 1);
    Ok(String::from_utf8_lossy(&d[1..1 + n])
        .trim_end_matches('\0')
        .to_string())
}

// ------------------------------------------------------------------ config

/// The 63-byte body shared by read `0x12 0x67` and write `0x12 0x57`.
/// Kept as raw bytes so a read-modify-write never drops a field this tool
/// does not model.
#[derive(Clone, Debug)]
pub struct Config {
    pub body: [u8; 63],
}

/// Byte of the config block the mouse updates on its own whenever the active
/// DPI stage changes (0x00 <-> 0x02).
const DEVICE_OWNED: [usize; 1] = [3];

impl Config {
    /// Read the live config with `0x12 0x67`.
    ///
    /// The long-report channel can wedge and answer all zeros while the short
    /// reports keep working. Re-selecting the profile with `0x11 0x58` wakes
    /// it up, so do that rather than hand back a block of zeros that would
    /// look like a wiped mouse.
    pub fn read(dev: &HidRaw) -> io::Result<Self> {
        for attempt in 0..6 {
            let d = request(dev, REPORT_LONG, &[0x67])?;
            if d.len() < 63 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "short config reply"));
            }
            if d[..63].iter().any(|b| *b != 0) {
                let mut body = [0u8; 63];
                body.copy_from_slice(&d[..63]);
                return Ok(Self { body });
            }
            if attempt > 0 {
                logln!("config channel answered zeroes, re-selecting the profile");
                set_profile(dev, 0)?;
            }
            sleep(Duration::from_millis(150 * (attempt + 1) as u64));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the mouse keeps answering an empty config block. Unplug the dongle and plug it back in.",
        ))
    }

    /// Decode `sensor` (`body[17]`) LOD wire value:
    ///   bits [1:0]: `0` = 0.7 mm (3-step models), `1` = 1 mm, `2` = 2 mm.
    ///
    /// Note: M HUB checks `bit0 + bit1` reversed:
    ///   - `"00"` (0) -> 0.7 mm
    ///   - `"10"` (1) -> 1 mm
    ///   - `"01"` (2) -> 2 mm
    pub fn lod_wire(&self) -> u8 {
        self.body[17] & 0x03
    }

    pub fn lod_index(&self, steps: LodSteps) -> u8 {
        steps.wire_to_index(self.lod_wire())
    }

    /// Decode ripple control (bit 2), angle snapping (bit 3), motion sync (bit 4).
    pub fn perf_flags(&self) -> (bool, bool, bool) {
        let s = self.body[17];
        (s & 0x04 != 0, s & 0x08 != 0, s & 0x10 != 0)
    }

    /// Decode 3-tier performance / game mode from `sensor` bits [7:6]:
    ///   `bit7 == 0` -> 1 (Performance)
    ///   `bit7 == 1 && bit6 == 0` -> 2 (Esports)
    ///   `bit7 == 1 && bit6 == 1` -> 3 (Extreme / Super-Esports)
    pub fn sensor_game_mode(&self) -> u8 {
        let s = self.body[17];
        if s & 0x80 == 0 {
            1
        } else if s & 0x40 == 0 {
            2
        } else {
            3
        }
    }

    /// Write it back with `0x12 0x57`.
    pub fn write(&self, dev: &HidRaw) -> io::Result<()> {
        let mut frame = Vec::with_capacity(64);
        frame.push(0x57);
        frame.extend_from_slice(&self.body);
        send(dev, REPORT_LONG, &frame)
    }

    /// Did the mouse take what we wrote? Everything must match except the
    /// mouse-managed byte at offset 3.
    pub fn matches(&self, other: &Config) -> bool {
        for (i, (a, b)) in self.body.iter().zip(other.body.iter()).enumerate() {
            if DEVICE_OWNED.contains(&i) {
                continue;
            }
            if a != b {
                return false;
            }
        }
        true
    }

    /// Where two blocks differ, for the log.
    pub fn diff(&self, other: &Config) -> String {
        self.body
            .iter()
            .zip(other.body.iter())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, (a, b))| format!("[{i}] {a:02x}->{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn profile(&self) -> u8 {
        self.body[0]
    }
    pub fn set_profile_index(&mut self, p: u8) {
        self.body[0] = p.min(2);
    }

    // Byte 1 packs the wired pair, byte 2 the wireless pair.
    pub fn wired_rate_index(&self) -> u8 {
        self.body[1] >> 4
    }
    pub fn wired_dpi_stage(&self) -> u8 {
        self.body[1] & 0x0F
    }
    pub fn wireless_rate_index(&self) -> u8 {
        self.body[2] >> 4
    }
    pub fn wireless_dpi_stage(&self) -> u8 {
        self.body[2] & 0x0F
    }
    pub fn set_rate_index(&mut self, v: u8) {
        self.body[1] = (v << 4) | (self.body[1] & 0x0F);
        self.body[2] = (v << 4) | (self.body[2] & 0x0F);
    }
    pub fn set_dpi_stage(&mut self, v: u8) {
        self.body[1] = (self.body[1] & 0xF0) | (v & 0x0F);
        self.body[2] = (self.body[2] & 0xF0) | (v & 0x0F);
    }

    pub fn dpi(&self, stage: usize) -> u16 {
        u16le(&self.body, 4 + stage * 2)
    }
    pub fn dpi_all(&self) -> [u16; DPI_STAGES] {
        let mut out = [0u16; DPI_STAGES];
        for (s, slot) in out.iter_mut().enumerate() {
            *slot = self.dpi(s);
        }
        out
    }
    pub fn set_dpi(&mut self, stage: usize, value: u16) {
        self.set_dpi_xy(stage, value, value);
    }
    pub fn set_dpi_xy(&mut self, stage: usize, x: u16, y: u16) {
        put_u16le(&mut self.body, 4 + stage * 2, x);
        put_u16le(&mut self.body, 51 + stage * 2, y);
    }
    pub fn dpi_y(&self, stage: usize) -> u16 {
        u16le(&self.body, 51 + stage * 2)
    }
    pub fn dpi_y_all(&self) -> [u16; DPI_STAGES] {
        let mut out = [0u16; DPI_STAGES];
        for (s, slot) in out.iter_mut().enumerate() {
            let y = self.dpi_y(s);
            *slot = if y == 0 { self.dpi(s) } else { y };
        }
        out
    }
    pub fn supports_xy_dpi(&self) -> bool {
        self.body[50] != 0
    }
    pub fn has_split_xy(&self) -> bool {
        (0..DPI_STAGES).any(|s| {
            let y = self.dpi_y(s);
            y != 0 && y != self.dpi(s)
        })
    }

    pub fn enabled_stages(&self) -> u8 {
        self.body[16]
    }
    pub fn set_enabled_stages(&mut self, n: u8) {
        self.body[16] = n.clamp(1, DPI_STAGES as u8);
    }
    pub fn sensor(&self) -> u8 {
        self.body[17]
    }
    pub fn set_sensor(&mut self, v: u8) {
        self.body[17] = v;
    }
    pub fn debounce_ms(&self) -> u8 {
        self.body[18]
    }
    pub fn set_debounce_ms(&mut self, ms: u8) {
        self.body[18] = ms;
    }
    pub fn sleep_minutes(&self) -> u8 {
        self.body[19]
    }
    pub fn set_sleep_minutes(&mut self, m: u8) {
        self.body[19] = m;
    }
    pub fn rotate(&self) -> u8 {
        self.body[49]
    }
    /// Sensor rotation in degrees (`-30..=30`, stored as signed i8 byte).
    pub fn rotate_deg(&self) -> i8 {
        self.body[49] as i8
    }
    pub fn set_rotate_deg(&mut self, deg: i8) {
        self.body[49] = deg.clamp(-30, 30) as u8;
    }
}

// ------------------------------------------------------------- performance

/// Tri-state encoding for `0x11 0x42` toggles:
///   `0` = unchanged, `1` = enable (ON), `2` = disable (OFF).
fn tri(v: Option<bool>) -> u8 {
    match v {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}

/// Build the `0x11 0x42` command payload.
pub fn build_sensor_frame(
    lod_wire: u8,
    ripple: Option<bool>,
    angle_snap: Option<bool>,
    motion_sync: Option<bool>,
    game_mode: Option<u8>,
    rotate: Option<i8>,
) -> [u8; 10] {
    [
        0x42,
        lod_wire,
        tri(ripple),
        tri(angle_snap),
        tri(motion_sync),
        0,
        0,
        game_mode.unwrap_or(0),
        if rotate.is_some() { 1 } else { 0 },
        rotate.map(|d| d.clamp(-30, 30) as u8).unwrap_or(0),
    ]
}

/// Apply sensor settings via `0x11 0x42` and poll `0x12 0x67` until every
/// requested field matches.
pub fn set_sensor_settings(
    dev: &HidRaw,
    lod_wire: u8,
    ripple: Option<bool>,
    angle_snap: Option<bool>,
    motion_sync: Option<bool>,
    game_mode: Option<u8>,
    rotate: Option<i8>,
) -> io::Result<Config> {
    let frame = build_sensor_frame(lod_wire, ripple, angle_snap, motion_sync, game_mode, rotate);
    send(dev, REPORT_SHORT, &frame)?;

    let mut last = None;
    for attempt in 0..6 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let c = Config::read(dev)?;
        let (got_r, got_a, got_m) = c.perf_flags();
        let ok_lod = c.lod_wire() == lod_wire;
        let ok_r = ripple.is_none_or(|w| got_r == w);
        let ok_a = angle_snap.is_none_or(|w| got_a == w);
        let ok_m = motion_sync.is_none_or(|w| got_m == w);
        let ok_g = game_mode.is_none_or(|w| c.sensor_game_mode() == w);
        let ok_rot = rotate.is_none_or(|w| c.rotate_deg() == w.clamp(-30, 30));
        if ok_lod && ok_r && ok_a && ok_m && ok_g && ok_rot {
            return Ok(c);
        }
        last = Some(c);
    }
    let sensor = last.as_ref().map(|c| c.sensor()).unwrap_or(0);
    let rot = last.as_ref().map(|c| c.rotate_deg()).unwrap_or(0);
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "the mouse did not take those sensor settings (sensor={sensor:#04x}, rotate={rot})"
        ),
    ))
}

/// Set all sensor flags (`lod_wire`, ripple, angle snap, motion sync).
pub fn set_flags(
    dev: &HidRaw,
    lod_wire: u8,
    ripple: bool,
    angle_snap: bool,
    motion_sync: bool,
) -> io::Result<()> {
    set_sensor_settings(
        dev,
        lod_wire,
        Some(ripple),
        Some(angle_snap),
        Some(motion_sync),
        None,
        None,
    )?;
    Ok(())
}

/// Same, reusing an already-read config (kept for callers that pass it).
pub fn set_flags_from(
    dev: &HidRaw,
    _before: &Config,
    lod_wire: u8,
    ripple: bool,
    angle_snap: bool,
    motion_sync: bool,
) -> io::Result<()> {
    set_flags(dev, lod_wire, ripple, angle_snap, motion_sync)
}

/// `0x11 0x41`, both links in one frame.
pub fn set_report_rate(dev: &HidRaw, wired_index: u8, wireless_index: u8) -> io::Result<()> {
    send(dev, REPORT_SHORT, &[0x41, wired_index, wireless_index])
}

/// Set performance / game mode (`1` = performance, `2` = esports, `3` = extreme)
/// via `0x11 0x42`, preserving the mouse's live LOD.
pub fn set_game_mode(dev: &HidRaw, mode: u8) -> io::Result<()> {
    let cur = Config::read(dev)?;
    set_sensor_settings(dev, cur.lod_wire(), None, None, None, Some(mode), None)?;
    Ok(())
}

/// Set sensor rotation (`-30..=30` degrees) via `0x11 0x42`, preserving live LOD.
pub fn set_rotation(dev: &HidRaw, deg: i8) -> io::Result<Config> {
    if !(-30..=30).contains(&deg) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rotation must be between -30 and 30 degrees",
        ));
    }
    let cur = Config::read(dev)?;
    set_sensor_settings(dev, cur.lod_wire(), None, None, None, None, Some(deg))
}

/// Set sleep timeout (`0` disables sleep, `1..=60` minutes) via `0x11 0x0A`.
pub fn set_sleep(dev: &HidRaw, minutes: u8) -> io::Result<Config> {
    let status = if minutes > 0 { 1 } else { 0 };
    send(dev, REPORT_SHORT, &[0x0A, status, minutes])?;
    let mut last = 0;
    for attempt in 0..5 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let c = Config::read(dev)?;
        if c.sleep_minutes() == minutes {
            return Ok(c);
        }
        last = c.sleep_minutes();
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the mouse did not take sleep {minutes} min (reports {last})"),
    ))
}

/// Set key debounce (`0..=30` ms) via `0x11 0x43`.
pub fn set_debounce(dev: &HidRaw, ms: u8) -> io::Result<Config> {
    send(dev, REPORT_SHORT, &[0x43, ms])?;
    let mut last = 0;
    for attempt in 0..5 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let c = Config::read(dev)?;
        if c.debounce_ms() == ms {
            return Ok(c);
        }
        last = c.debounce_ms();
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the mouse did not take debounce {ms} ms (reports {last})"),
    ))
}

/// Build the `0x12 0x40` independent X/Y DPI frame (30 bytes).
pub fn build_dpi_xy_frame(
    active_stage: u8,
    enabled_stages: u8,
    dpi_x: &[u16; DPI_STAGES],
    dpi_y: &[u16; DPI_STAGES],
) -> [u8; 30] {
    let mut frame = [0u8; 30];
    frame[0] = 0x40;
    frame[1] = active_stage;
    frame[2] = active_stage;
    frame[3] = 0x00; // reserved
    for i in 0..DPI_STAGES {
        put_u16le(&mut frame, 4 + i * 2, dpi_x[i]);
    }
    frame[16] = enabled_stages.clamp(1, DPI_STAGES as u8);
    frame[17] = 0xFF; // diff = 255 enables Y array in M HUB
    for i in 0..DPI_STAGES {
        put_u16le(&mut frame, 18 + i * 2, dpi_y[i]);
    }
    frame
}

/// Write DPI stages (X and Y axes), enabled count, and active stage via `0x12 0x40`.
pub fn set_dpi_xy(
    dev: &HidRaw,
    active_stage: u8,
    enabled_stages: u8,
    dpi_x: &[u16; DPI_STAGES],
    dpi_y: &[u16; DPI_STAGES],
) -> io::Result<Config> {
    let active = active_stage.min(enabled_stages.clamp(1, DPI_STAGES as u8) - 1);
    let count = enabled_stages.clamp(1, DPI_STAGES as u8);
    let frame = build_dpi_xy_frame(active, count, dpi_x, dpi_y);
    send(dev, REPORT_LONG, &frame)?;
    let mut last = None;
    for attempt in 0..6 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let c = Config::read(dev)?;
        let y_ok = !c.supports_xy_dpi()
            || (0..DPI_STAGES).all(|i| c.dpi_y(i) == dpi_y[i]);
        let x_ok = (0..DPI_STAGES).all(|i| c.dpi(i) == dpi_x[i]);
        if c.enabled_stages() == count && c.wireless_dpi_stage() == active && x_ok && y_ok {
            return Ok(c);
        }
        last = Some(c);
    }
    let msg = if let Some(c) = last {
        format!(
            "the mouse did not take DPI update (stage={}, count={})",
            c.wireless_dpi_stage(),
            c.enabled_stages()
        )
    } else {
        "the mouse did not take DPI update".into()
    };
    Err(io::Error::new(io::ErrorKind::InvalidData, msg))
}

/// Read `0x11 0x03`: bond, vid, pid, link, game mode.
pub fn basics(dev: &HidRaw) -> io::Result<(u16, u16, u8, u8)> {
    let d = request(dev, REPORT_SHORT, &[0x03])?;
    if d.len() < 7 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short basics reply"));
    }
    Ok((u16le(&d, 1), u16le(&d, 3), d[5], d[6]))
}

/// `0x11 0x58`: switch active onboard profile (0..=2).
pub fn set_profile(dev: &HidRaw, profile: u8) -> io::Result<()> {
    send(dev, REPORT_SHORT, &[0x58, profile.min(2)])
}

/// Strip M HUB's `$0$<id>` / `$1$<id>` / `$2$<id>` internal metadata suffix.
pub fn clean_profile_name(raw: &str) -> String {
    let parts: Vec<&str> = raw.split('$').collect();
    if parts.len() >= 3 && matches!(parts[parts.len() - 2], "0" | "1" | "2") {
        parts[..parts.len() - 2].join("$")
    } else {
        raw.to_string()
    }
}

/// Read onboard profile name via `0x12 0x68 <profile>` checking reply byte 0
/// matches `profile` so a lagging buffer cannot misassign slot names.
pub fn read_profile_name(dev: &HidRaw, profile: u8) -> io::Result<String> {
    let idx = profile.min(2);
    // Use send+poll directly because some firmwares echo `0x68` with byte 0 == idx
    // and return all zeroes for empty names.
    for attempt in 0..6 {
        send(dev, REPORT_LONG, &[0x68, idx])?;
        sleep(Duration::from_millis(30 + 20 * attempt));
        let mut buf = vec![0u8; payload_len(REPORT_LONG) + 1];
        buf[0] = REPORT_LONG;
        pace();
        let n = dev.get_feature(&mut buf)?;
        buf.truncate(n.max(2));
        if buf.len() >= 3 && (buf[1] ^ 0xFF) == 0x68 {
            let payload: Vec<u8> = buf[2..].iter().map(|b| b ^ 0xFF).collect();
            if payload[0] == idx {
                let end = payload[1..]
                    .iter()
                    .rposition(|&b| b != 0)
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let name = String::from_utf8_lossy(&payload[1..1 + end]).to_string();
                logln!("<- 12 68 slot {idx}: {name:?}");
                return Ok(clean_profile_name(&name));
            }
        }
        sleep(Duration::from_millis(30 * (attempt + 1)));
    }
    Ok(String::new())
}

/// Write onboard profile name via `0x12 0x59 <profile> <utf8...>`.
pub fn write_profile_name(dev: &HidRaw, profile: u8, name: &str) -> io::Result<()> {
    let idx = profile.min(2);
    let mut frame = Vec::with_capacity(64);
    frame.push(0x59);
    frame.push(idx);
    let bytes = name.as_bytes();
    let max_len = payload_len(REPORT_LONG) - 2;
    let take = bytes.len().min(max_len);
    // Avoid slicing inside a multi-byte UTF-8 character.
    let mut end = take;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    frame.extend_from_slice(&bytes[..end]);
    send(dev, REPORT_LONG, &frame)
}

/// Reset all mouse buttons to factory default via `0x11 0x0B 0x01 0x01`.
pub fn reset_buttons(dev: &HidRaw) -> io::Result<()> {
    send(dev, REPORT_SHORT, &[0x0B, 0x01, 0x01])
}

/// Factory reset the active onboard profile via `0x11 0x0B 0xAA 0x00`.
pub fn factory_reset(dev: &HidRaw) -> io::Result<()> {
    send(dev, REPORT_SHORT, &[0x0B, 0xAA, 0x00])
}

// ------------------------------------------------ native K7 / mouse lighting

/// Native L7-family RGB lighting (`0x11 0x1B` read, `0x11 0x2B` write), used on
/// the K7 Ultra wired dock (`3837:1001`). Audio-reactive music mode (`0`) is
/// intentionally omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseLight {
    pub enable: bool,
    /// `1` battery, `2` breath, `3` trigger, `4` cycle, `5` twinkle, `6` steady, `7` flow
    pub id: u8,
    pub use_independent: u8,
    /// `0..=100`
    pub brightness: u8,
    pub light_setting: u8,
    pub close_time: u8,
    /// `0..=2` (used by trigger & twinkle)
    pub speed: u8,
    pub open_random_color: u8,
    pub color: [u8; 3],
    pub color2: [u8; 3],
    /// `0` clockwise, `1` counter-clockwise (used by flow)
    pub direction: u8,
}

impl Default for MouseLight {
    fn default() -> Self {
        Self {
            enable: true,
            id: 6,
            use_independent: 0,
            brightness: 100,
            light_setting: 0,
            close_time: 0,
            speed: 1,
            open_random_color: 0,
            color: [255, 0, 0],
            color2: [255, 0, 0],
            direction: 0,
        }
    }
}

pub fn read_mouse_light(dev: &HidRaw) -> io::Result<MouseLight> {
    let d = request(dev, REPORT_SHORT, &[0x1B])?;
    if d.len() < 15 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short light reply"));
    }
    Ok(MouseLight {
        enable: d[0] != 0,
        id: d[1],
        use_independent: d[2],
        brightness: d[3].min(100),
        light_setting: d[4],
        close_time: d[5],
        speed: d[6].min(2),
        open_random_color: d[7],
        color: [d[8], d[9], d[10]],
        color2: [d[11], d[12], d[13]],
        direction: d[14],
    })
}

pub fn write_mouse_light(dev: &HidRaw, l: &MouseLight) -> io::Result<()> {
    let frame = [
        0x2B,
        l.enable as u8,
        l.id,
        l.use_independent,
        l.brightness.min(100),
        0, // lightSetting = 0
        l.close_time,
        l.speed.min(2),
        0, // openRandomColor = 0
        l.color[0],
        l.color[1],
        l.color[2],
        l.color2[0],
        l.color2[1],
        l.color2[2],
        l.direction.min(1),
    ];
    send(dev, REPORT_SHORT, &frame)
}

// ------------------------------------------------------------------ helpers

pub fn rate_index(hz: u32) -> Option<u8> {
    RATES.iter().position(|r| *r == hz).map(|i| i as u8)
}

pub fn rate_hz(index: u8) -> Option<u32> {
    RATES.get(index as usize).copied()
}

/// Read the config block back until it matches what was written, allowing for
/// the mouse-managed byte at offset 3.
pub fn confirm(dev: &HidRaw, wrote: &Config) -> io::Result<Config> {
    let mut last = None;
    for attempt in 0..5 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let after = Config::read(dev)?;
        if after.matches(wrote) {
            return Ok(after);
        }
        last = Some(after);
    }
    let diff = last.as_ref().map(|c| wrote.diff(c)).unwrap_or_default();
    logln!("write not confirmed, diff {diff}");
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the mouse did not take the change ({diff})"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k7_ultra_live_config_sensor_decode() {
        // Real `0x12 0x67` body captured from MCHOSE K7 Ultra (FW 5.28.5.0).
        let hex_body = "00 23 33 03 90 01 20 03 40 06 80 0c a0 0f 80 0c 06 92 03 08 \
                        00 00 00 00 10 00 00 00 20 00 00 00 30 00 00 00 40 00 00 00 \
                        50 00 00 00 00 00 00 00 00 00 80 90 01 20 03 40 06 80 0c a0 \
                        0f 80 0c";
        let bytes: Vec<u8> = hex_body
            .split_whitespace()
            .map(|h| u8::from_str_radix(h, 16).unwrap())
            .collect();
        assert_eq!(bytes.len(), 63);
        let mut body = [0u8; 63];
        body.copy_from_slice(&bytes);
        let c = Config { body };

        assert_eq!(c.profile(), 0);
        assert_eq!(c.wired_rate_index(), 2); // 1000 Hz
        assert_eq!(c.wireless_rate_index(), 3); // 2000 Hz
        assert_eq!(c.wireless_dpi_stage(), 3); // 3200 dpi
        assert_eq!(c.enabled_stages(), 6);
        assert_eq!(c.dpi_all(), [400, 800, 1600, 3200, 4000, 3200]);
        assert_eq!(c.debounce_ms(), 3);
        assert_eq!(c.sleep_minutes(), 8);
        assert_eq!(c.sensor(), 0x92);
        assert_eq!(c.lod_wire(), 2); // 2 mm
        assert_eq!(c.lod_index(LodSteps::Three), 2);
        assert_eq!(c.perf_flags(), (false, false, true)); // motion sync ON
        assert_eq!(c.sensor_game_mode(), 2); // esports
        assert_eq!(c.rotate_deg(), 0);
        assert!(c.supports_xy_dpi());
    }

    #[test]
    fn sensor_byte_three_game_modes_and_lod() {
        let mut c = Config { body: [0u8; 63] };
        // Mode 1 (perf), 0.7 mm (wire 0)
        c.set_sensor(0x00);
        assert_eq!(c.sensor_game_mode(), 1);
        assert_eq!(c.lod_wire(), 0);
        assert_eq!(c.lod_index(LodSteps::Three), 0);
        // Mode 2 (esports), 1 mm (wire 1), ripple + angle snap + motion sync
        c.set_sensor(0x80 | 0x1C | 0x01);
        assert_eq!(c.sensor_game_mode(), 2);
        assert_eq!(c.lod_wire(), 1);
        assert_eq!(c.lod_index(LodSteps::Two), 0);
        assert_eq!(c.lod_index(LodSteps::Three), 1);
        assert_eq!(c.perf_flags(), (true, true, true));
        // Mode 3 (extreme), 2 mm (wire 2)
        c.set_sensor(0xC0 | 0x02);
        assert_eq!(c.sensor_game_mode(), 3);
        assert_eq!(c.lod_wire(), 2);
        assert_eq!(c.perf_flags(), (false, false, false));
    }

    #[test]
    fn build_sensor_frame_uses_tristate_encoding() {
        let f = build_sensor_frame(0, Some(true), Some(false), None, Some(3), Some(-12));
        assert_eq!(f, [0x42, 0, 1, 2, 0, 0, 0, 3, 1, (-12i8) as u8]);
    }

    #[test]
    fn rotation_signed_roundtrip() {
        let mut c = Config { body: [0u8; 63] };
        for deg in [-30i8, -12, -1, 0, 1, 15, 30] {
            c.set_rotate_deg(deg);
            assert_eq!(c.rotate_deg(), deg);
        }
    }

    #[test]
    fn dpi_xy_frame_layout_matches_mhub() {
        let x = [400, 800, 1600, 3200, 6400, 42000];
        let y = [400, 800, 1200, 3200, 6400, 42000];
        let f = build_dpi_xy_frame(2, 5, &x, &y);
        assert_eq!(f[0], 0x40);
        assert_eq!(f[1], 2);
        assert_eq!(f[2], 2);
        assert_eq!(u16le(&f, 4 + 4), 1600);
        assert_eq!(u16le(&f, 4 + 10), 42000);
        assert_eq!(f[16], 5);
        assert_eq!(f[17], 0xFF);
        assert_eq!(u16le(&f, 18 + 4), 1200);
    }

    #[test]
    fn model_spec_covers_k7_ultra_and_l7_pro() {
        let k7 = model_spec(0x4150, "RealTek MCHOSE K7 Ultra");
        assert_eq!(k7.name, "MCHOSE K7 Ultra");
        assert_eq!(k7.dpi_max, 42000);
        assert_eq!(k7.lod, LodSteps::Three);
        assert_eq!(k7.rates, &RATES_8K);

        let l7 = model_spec(0x00b0, "RealTek MCHOSE L7 Pro");
        assert_eq!(l7.name, "MCHOSE L7 Pro");
        assert_eq!(l7.dpi_max, 26000);
        assert_eq!(l7.lod, LodSteps::Two);
    }

    #[test]
    fn clean_profile_name_strips_internal_suffix() {
        assert_eq!(clean_profile_name("FPS$1$abc123"), "FPS");
        assert_eq!(clean_profile_name("Work$0$42"), "Work");
        assert_eq!(clean_profile_name("默认板载"), "默认板载");
    }

    #[test]
    fn lod_normalize_wire_clamps_42k_to_26k() {
        assert_eq!(LodSteps::Two.normalize_wire(0), 1);
        assert_eq!(LodSteps::Two.normalize_wire(1), 1);
        assert_eq!(LodSteps::Two.normalize_wire(2), 2);
        assert_eq!(LodSteps::Two.normalize_wire(99), 1);

        assert_eq!(LodSteps::Three.normalize_wire(0), 0);
        assert_eq!(LodSteps::Three.normalize_wire(1), 1);
        assert_eq!(LodSteps::Three.normalize_wire(2), 2);
        assert_eq!(LodSteps::Three.normalize_wire(99), 1);
    }

    #[test]
    fn three_game_mode_firmware_gating() {
        let l7_pro = model_spec(0x00b0, "MCHOSE L7 Pro");
        assert!(!l7_pro.supports_three_game_modes("5.12.2.1"));
        assert_eq!(l7_pro.max_game_mode("5.12.2.1"), 2);
        assert_eq!(l7_pro.clamp_game_mode("5.12.2.1", 3), 2);
        assert_eq!(l7_pro.clamp_game_mode("5.12.2.1", 0), 1);
        assert_eq!(l7_pro.max_game_mode(""), 2);

        assert!(l7_pro.supports_three_game_modes("5.12.4.4"));
        assert!(l7_pro.supports_three_game_modes("5.12.5.0"));
        assert_eq!(l7_pro.max_game_mode("5.12.4.4"), 3);
        assert_eq!(l7_pro.clamp_game_mode("5.12.4.4", 3), 3);

        let k7_ultra = model_spec(0x4150, "MCHOSE K7 Ultra");
        assert!(k7_ultra.supports_three_game_modes("1.0.0.0"));
        assert_eq!(k7_ultra.max_game_mode(""), 3);
    }
}
