//! RGB lighting control for the MCHOSE MagDock (`3837:1012`, usage page
//! `0xFF00`) and shared constants for native mouse/dock lighting (`0x11 0x1B` /
//! `0x11 0x2B`). Audio-reactive music modes are intentionally omitted.

use crate::device;
use crate::hidraw::HidRaw;
use std::fmt;
use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const MAGDOCK_DATA_START: u8 = 0xAA;
pub const CMD_GET_STATE: u8 = 7;
pub const CMD_SET_STATE: u8 = 39;
pub const CMD_RESET: u8 = 42;

/// M HUB's 7-swatch palette for MagDock and K7 dock lighting.
pub const DOCK_PALETTE: [[u8; 3]; 7] = [
    [255, 0, 0],
    [255, 160, 0],
    [255, 255, 0],
    [0, 255, 0],
    [0, 255, 255],
    [0, 0, 255],
    [255, 0, 255],
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockMode {
    Static = 0,
    Breath = 1,
    Twinkle = 2,
    Cycle = 3,
    Flow = 4,
}

impl DockMode {
    pub const ALL: [DockMode; 5] = [
        DockMode::Static,
        DockMode::Breath,
        DockMode::Cycle,
        DockMode::Twinkle,
        DockMode::Flow,
    ];

    pub fn from_wire(v: u8) -> Self {
        match v {
            0 => DockMode::Static,
            1 => DockMode::Breath,
            2 => DockMode::Twinkle,
            3 => DockMode::Cycle,
            4 => DockMode::Flow,
            _ => DockMode::Static,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DockMode::Static => "Static",
            DockMode::Breath => "Breath",
            DockMode::Twinkle => "Twinkle",
            DockMode::Cycle => "Cycle",
            DockMode::Flow => "Flow",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            DockMode::Static => "static",
            DockMode::Breath => "breath",
            DockMode::Twinkle => "twinkle",
            DockMode::Cycle => "cycle",
            DockMode::Flow => "flow",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "static" | "steady" | "solid" | "0" => Ok(DockMode::Static),
            "breath" | "breathing" | "1" => Ok(DockMode::Breath),
            "twinkle" | "stars" | "sparkle" | "2" => Ok(DockMode::Twinkle),
            "cycle" | "rainbow" | "loop" | "3" => Ok(DockMode::Cycle),
            "flow" | "wave" | "4" => Ok(DockMode::Flow),
            other => Err(format!(
                "unknown dock mode {other:?} (expected static, breath, twinkle, cycle, or flow)"
            )),
        }
    }

    pub fn uses_speed(self) -> bool {
        matches!(self, DockMode::Twinkle)
    }

    pub fn uses_direction(self) -> bool {
        matches!(self, DockMode::Flow)
    }

    pub fn uses_color(self) -> bool {
        !matches!(self, DockMode::Cycle | DockMode::Flow)
    }
}

impl fmt::Display for DockMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cli_name())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockDirection {
    CounterClockwise = 0,
    Clockwise = 1,
}

impl DockDirection {
    pub fn cli_name(self) -> &'static str {
        match self {
            DockDirection::CounterClockwise => "ccw",
            DockDirection::Clockwise => "cw",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "cw" | "clockwise" | "right" | "1" => Ok(DockDirection::Clockwise),
            "ccw" | "anticlockwise" | "counterclockwise" | "left" | "0" => {
                Ok(DockDirection::CounterClockwise)
            }
            other => Err(format!("unknown direction {other:?} (expected cw or ccw)")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockState {
    pub enabled: bool,
    pub mode: DockMode,
    pub mode_num: u8,
    /// UI speed `1..=5` (mapped to wire `5 - speed`, or `1` when mode is `Flow`).
    pub speed: u8,
    /// UI brightness `1..=5` (mapped to wire `brightness - 1`).
    pub brightness: u8,
    pub color: [u8; 3],
    pub direction: DockDirection,
    pub firmware: String,
}

impl Default for DockState {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: DockMode::Flow,
            mode_num: 5,
            speed: 3,
            brightness: 5,
            color: [255, 0, 0],
            direction: DockDirection::CounterClockwise,
            firmware: String::new(),
        }
    }
}

/// Build a 65-byte hidraw report for MagDock (leading `0x00` report ID + 64B frame).
pub fn build_frame(cmd: u8, params: &[u8]) -> [u8; 65] {
    let mut buf = [0u8; 65];
    buf[0] = 0x00; // unnumbered report ID for Linux hidraw write
    buf[1] = MAGDOCK_DATA_START;
    buf[2] = cmd;
    buf[3] = 0x00; // CmdType.Request
    buf[4] = 0x00; // frameSeq
    buf[5] = 0x00; // totalFrame
    buf[6] = params.len() as u8;
    let end = (7 + params.len()).min(buf.len());
    buf[7..end].copy_from_slice(&params[..end - 7]);
    buf
}

pub fn build_state_frame(s: &DockState) -> [u8; 65] {
    let wire_speed = if s.mode == DockMode::Flow {
        1
    } else {
        5u8.saturating_sub(s.speed.clamp(1, 5))
    };
    let wire_brightness = s.brightness.clamp(1, 5) - 1;
    let params = [
        s.enabled as u8,
        s.mode as u8,
        5, // modeNum
        wire_speed,
        wire_brightness,
        0, // lightSyncStatus = 0 (no music/sync streaming)
        s.color[0],
        s.color[1],
        s.color[2],
        s.direction as u8,
    ];
    build_frame(CMD_SET_STATE, &params)
}

pub fn parse_state_reply(resp: &[u8]) -> io::Result<DockState> {
    if resp.len() < 36 || resp[0] != MAGDOCK_DATA_START || resp[1] != CMD_GET_STATE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid MagDock state reply",
        ));
    }
    let p = &resp[6..];
    let enabled = p[0] == 1;
    let mode = DockMode::from_wire(p[1]);
    let mode_num = p[2];
    let speed = 5u8.saturating_sub(p[3]).clamp(1, 5);
    let brightness = p[4].saturating_add(1).clamp(1, 5);
    let color = [p[6], p[7], p[8]];
    let direction = if p[29] == 1 {
        DockDirection::Clockwise
    } else {
        DockDirection::CounterClockwise
    };
    let ver_check = format!("{:03}{:03}{:03}{:03}", p[14], p[13], p[12], p[11]);
    let firmware = if ver_check == "001000017030" {
        "0000".to_string()
    } else {
        let s = format!("{:03}{:03}", p[13], p[12]);
        s[s.len().saturating_sub(4)..].to_string()
    };
    Ok(DockState {
        enabled,
        mode,
        mode_num,
        speed,
        brightness,
        color,
        direction,
        firmware,
    })
}

pub fn parse_hex_color(s: &str) -> Result<[u8; 3], String> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 {
        return Err(format!("invalid color {s:?} (expected #RRGGBB)"));
    }
    let r = u8::from_str_radix(&h[0..2], 16).map_err(|_| format!("invalid color {s:?}"))?;
    let g = u8::from_str_radix(&h[2..4], 16).map_err(|_| format!("invalid color {s:?}"))?;
    let b = u8::from_str_radix(&h[4..6], 16).map_err(|_| format!("invalid color {s:?}"))?;
    Ok([r, g, b])
}

pub fn format_hex_color(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Smooth perceptual red (0%) -> yellow/amber (50%) -> green (100%) gradient.
pub fn battery_color(percent: u8) -> [u8; 3] {
    let p = percent.min(100);
    if p <= 50 {
        [255, ((p as u16 * 220) / 50) as u8, 0]
    } else {
        [
            (((100 - p) as u16 * 255) / 50) as u8,
            (220 + ((p - 50) as u16 * 35) / 50) as u8,
            0,
        ]
    }
}

/// Compute the target MagDock LED state for a given mouse battery level.
/// Below `low_threshold`, switches to hardware pulsing red (`DockMode::Breath`).
pub fn battery_dock_state(
    current: &DockState,
    percent: u8,
    low_threshold: u8,
    brightness: Option<u8>,
) -> DockState {
    let mut next = current.clone();
    next.enabled = true;
    if let Some(b) = brightness {
        next.brightness = b.clamp(1, 5);
    }
    if percent < low_threshold {
        next.mode = DockMode::Breath;
        next.color = [255, 0, 0];
    } else {
        next.mode = DockMode::Static;
        next.color = battery_color(percent);
    }
    next
}

/// Compare only the visually observable LED fields so watch/one-shot modes
/// skip redundant USB writes when nothing changed.
pub fn same_visual(a: &DockState, b: &DockState) -> bool {
    a.enabled == b.enabled
        && a.mode == b.mode
        && a.brightness == b.brightness
        && a.color == b.color
        && a.direction == b.direction
}

pub struct MagDock {
    dev: HidRaw,
}

impl MagDock {
    pub fn open() -> io::Result<Self> {
        let nodes = device::dock_candidates()?;
        let node = nodes.into_iter().next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "no MCHOSE MagDock found")
        })?;
        Ok(Self {
            dev: HidRaw::open(&node.dev)?,
        })
    }

    pub fn read_state(&self) -> io::Result<DockState> {
        let frame = build_frame(CMD_GET_STATE, &[]);
        self.dev.write_report(&frame)?;
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let resp = self.dev.read_report(rem)?;
            if resp.len() >= 2 && resp[0] == MAGDOCK_DATA_START && resp[1] == CMD_GET_STATE {
                return parse_state_reply(&resp);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "MagDock did not reply to state query",
        ))
    }

    pub fn write_state(&self, s: &DockState) -> io::Result<DockState> {
        let frame = build_state_frame(s);
        self.dev.write_report(&frame)?;
        sleep(Duration::from_millis(100));
        self.read_state()
    }

    pub fn reset(&self) -> io::Result<DockState> {
        let frame = build_frame(CMD_RESET, &[]);
        self.dev.write_report(&frame)?;
        sleep(Duration::from_millis(150));
        self.read_state()
    }
}

/// Native K7 wired dock / mouse RGB lighting mode labels (NO music mode `0`).
pub const MOUSE_LIGHT_MODES: &[(u8, &str)] = &[
    (6, "steady"),
    (2, "breath"),
    (1, "battery"),
    (3, "trigger"),
    (4, "cycle"),
    (5, "twinkle"),
    (7, "flow"),
];

pub fn parse_mouse_light_mode(s: &str) -> Result<u8, String> {
    match s.trim().to_lowercase().as_str() {
        "steady" | "static" | "6" => Ok(6),
        "breath" | "breathing" | "2" => Ok(2),
        "battery" | "1" => Ok(1),
        "trigger" | "simmer" | "3" => Ok(3),
        "cycle" | "rainbow" | "loop" | "4" => Ok(4),
        "twinkle" | "stars" | "5" => Ok(5),
        "flow" | "wave" | "7" => Ok(7),
        other => Err(format!(
            "unknown mouse light mode {other:?} (expected steady, breath, battery, trigger, cycle, twinkle, or flow)"
        )),
    }
}

pub fn mouse_light_mode_name(id: u8) -> &'static str {
    MOUSE_LIGHT_MODES
        .iter()
        .find(|(m, _)| *m == id)
        .map(|(_, n)| *n)
        .unwrap_or("steady")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_magdock_reply() {
        // Real reply captured from /dev/hidraw16 (MCHOSE MagDock 3837:1012).
        let hex_reply = "aa 07 02 00 00 1e 01 04 06 01 04 00 ff 00 00 00 00 1e 04 00 \
                         00 4d 43 48 4f 53 45 20 4d 61 67 44 6f 63 6b 00 00 00 00 00";
        let bytes: Vec<u8> = hex_reply
            .split_whitespace()
            .map(|h| u8::from_str_radix(h, 16).unwrap())
            .collect();
        let s = parse_state_reply(&bytes).unwrap();
        assert!(s.enabled);
        assert_eq!(s.mode, DockMode::Flow);
        assert_eq!(s.mode_num, 6);
        assert_eq!(s.speed, 4);
        assert_eq!(s.brightness, 5);
        assert_eq!(s.color, [255, 0, 0]);
        assert_eq!(s.direction, DockDirection::CounterClockwise);
        assert_eq!(s.firmware, "0004");
    }

    #[test]
    fn builds_magdock_state_frame() {
        let s = DockState {
            enabled: true,
            mode: DockMode::Static,
            mode_num: 5,
            speed: 3,
            brightness: 4,
            color: [0x78, 0x3E, 0xCD],
            direction: DockDirection::Clockwise,
            firmware: "0004".into(),
        };
        let f = build_state_frame(&s);
        assert_eq!(f.len(), 65);
        assert_eq!(&f[0..7], &[0x00, 0xAA, 39, 0, 0, 0, 10]);
        assert_eq!(
            &f[7..17],
            &[1, 0, 5, 2, 3, 0, 0x78, 0x3E, 0xCD, 1]
        );
    }

    #[test]
    fn hex_color_roundtrip() {
        assert_eq!(parse_hex_color("#783ecd").unwrap(), [0x78, 0x3E, 0xCD]);
        assert_eq!(format_hex_color([0x78, 0x3E, 0xCD]), "#783ECD");
        assert!(parse_hex_color("#123").is_err());
    }

    #[test]
    fn battery_color_gradient_monotonic() {
        assert_eq!(battery_color(0), [255, 0, 0]);
        assert_eq!(battery_color(50), [255, 220, 0]);
        assert_eq!(battery_color(100), [0, 255, 0]);
        assert_eq!(battery_color(150), [0, 255, 0]);
        // Green monotonically increases across 0..=100; red monotonically decreases.
        for p in 0..100u8 {
            let a = battery_color(p);
            let b = battery_color(p + 1);
            assert!(b[1] >= a[1], "green dropped from {p}% to {}%", p + 1);
            assert!(b[0] <= a[0], "red increased from {p}% to {}%", p + 1);
            assert_eq!(a[2], 0);
        }
    }

    #[test]
    fn battery_dock_state_low_vs_normal() {
        let base = DockState::default();
        let low = battery_dock_state(&base, 8, 10, Some(4));
        assert!(low.enabled);
        assert_eq!(low.mode, DockMode::Breath);
        assert_eq!(low.color, [255, 0, 0]);
        assert_eq!(low.brightness, 4);

        let mid = battery_dock_state(&base, 50, 10, None);
        assert!(mid.enabled);
        assert_eq!(mid.mode, DockMode::Static);
        assert_eq!(mid.color, [255, 220, 0]);
        assert_eq!(mid.brightness, base.brightness);
    }

    #[test]
    fn same_visual_ignores_metadata() {
        let a = DockState {
            enabled: true,
            mode: DockMode::Static,
            mode_num: 5,
            speed: 2,
            brightness: 4,
            color: [0, 255, 0],
            direction: DockDirection::CounterClockwise,
            firmware: "0004".into(),
        };
        let mut b = a.clone();
        b.mode_num = 6;
        b.speed = 4;
        b.firmware = "0005".into();
        assert!(same_visual(&a, &b));

        b.color = [10, 255, 0];
        assert!(!same_visual(&a, &b));
    }
}
