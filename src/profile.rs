//! Local custom profile management (JSON in `~/.config/mchose/profiles/`) and
//! onboard profile slot helpers (slots 0..=2). No cloud features.

use crate::buttons::{self, ButtonBinding, ButtonSlot, Macro, BUTTON_COUNT};
use crate::hidraw::HidRaw;
use crate::proto::{self, Config, L7ModelSpec, DPI_STAGES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

pub const ONBOARD_SLOTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalProfile {
    pub name: String,
    pub model: String,
    pub dpi_x: [u16; DPI_STAGES],
    pub dpi_y: [u16; DPI_STAGES],
    pub enabled_stages: u8,
    pub active_stage: u8,
    pub wired_rate_hz: u32,
    pub wireless_rate_hz: u32,
    pub lod_wire: u8,
    pub game_mode: u8,
    pub ripple: bool,
    pub angle_snap: bool,
    pub motion_sync: bool,
    pub rotate_deg: i8,
    pub debounce_ms: u8,
    pub sleep_min: u8,
    pub buttons: [ButtonBinding; BUTTON_COUNT],
    #[serde(default)]
    pub macros: BTreeMap<String, Macro>,
}

impl LocalProfile {
    /// Clamp untrusted/imported JSON fields to safe hardware ranges.
    pub fn sanitize(&mut self) {
        self.enabled_stages = self.enabled_stages.clamp(1, DPI_STAGES as u8);
        self.active_stage = self.active_stage.min(self.enabled_stages - 1);
        self.rotate_deg = self.rotate_deg.clamp(-30, 30);
        self.debounce_ms = self.debounce_ms.min(30);
        self.sleep_min = self.sleep_min.min(100);
        self.game_mode = self.game_mode.clamp(1, 3);
    }
}

pub fn capture_from_mouse(
    dev: &HidRaw,
    spec: L7ModelSpec,
    name: &str,
) -> io::Result<LocalProfile> {
    let c = Config::read(dev)?;
    let (ripple, angle_snap, motion_sync) = c.perf_flags();
    let btns = buttons::buttons_from_config(&c, Some(dev));
    let mut macros = BTreeMap::new();
    for b in &btns {
        if let ButtonBinding::Macro(mname) = b {
            if let Ok(m) = buttons::load_macro(mname) {
                macros.insert(mname.clone(), m);
            }
        }
    }
    Ok(LocalProfile {
        name: name.to_string(),
        model: spec.name.to_string(),
        dpi_x: c.dpi_all(),
        dpi_y: c.dpi_y_all(),
        enabled_stages: c.enabled_stages().clamp(1, DPI_STAGES as u8),
        active_stage: c.wireless_dpi_stage().min(DPI_STAGES as u8 - 1),
        wired_rate_hz: proto::rate_hz(c.wired_rate_index()).unwrap_or(1000),
        wireless_rate_hz: proto::rate_hz(c.wireless_rate_index()).unwrap_or(1000),
        lod_wire: c.lod_wire(),
        game_mode: c.sensor_game_mode(),
        ripple,
        angle_snap,
        motion_sync,
        rotate_deg: c.rotate_deg(),
        debounce_ms: c.debounce_ms(),
        sleep_min: c.sleep_minutes(),
        buttons: btns,
        macros,
    })
}

pub fn apply_to_onboard(
    dev: &HidRaw,
    spec: L7ModelSpec,
    slot: u8,
    p: &LocalProfile,
) -> io::Result<()> {
    let slot = slot.min(2);
    proto::set_profile(dev, slot)?;
    sleep(Duration::from_millis(120));

    let mut c = Config::read(dev)?;
    c.set_profile_index(slot);
    c.set_enabled_stages(p.enabled_stages.clamp(1, DPI_STAGES as u8));
    c.set_dpi_stage(p.active_stage.min(c.enabled_stages() - 1));
    for i in 0..DPI_STAGES {
        let x = p.dpi_x[i].clamp(proto::DPI_MIN, spec.dpi_max);
        let y = p.dpi_y[i].clamp(proto::DPI_MIN, spec.dpi_max);
        c.set_dpi_xy(i, x, y);
    }
    c.set_debounce_ms(p.debounce_ms.min(30));
    c.set_sleep_minutes(p.sleep_min.min(100));
    c.set_rotate_deg(p.rotate_deg);
    c.write(dev)?;
    let _ = proto::confirm(dev, &c)?;

    let wired_idx = proto::rate_index(p.wired_rate_hz).unwrap_or(2);
    let wireless_idx = proto::rate_index(p.wireless_rate_hz).unwrap_or(2);
    proto::set_report_rate(dev, wired_idx, wireless_idx)?;
    sleep(Duration::from_millis(60));

    let fw = proto::version_string(dev).unwrap_or_default();
    let lod_wire = spec.lod.normalize_wire(p.lod_wire);
    let game_mode = spec.clamp_game_mode(&fw, p.game_mode);

    proto::set_sensor_settings(
        dev,
        lod_wire,
        Some(p.ripple),
        Some(p.angle_snap),
        Some(p.motion_sync),
        Some(game_mode),
        Some(p.rotate_deg),
    )?;

    // Ensure at least one left click exists in the profile before writing buttons.
    let mut has_left = false;
    for s in 0..BUTTON_COUNT {
        let bslot = ButtonSlot::ALL
            .into_iter()
            .find(|b| b.index() == s)
            .unwrap_or(ButtonSlot::Left);
        if p.buttons[s].is_effective_left_click(bslot) {
            has_left = true;
            break;
        }
    }
    if has_left {
        for s in 0..BUTTON_COUNT {
            let bslot = match s {
                0 => ButtonSlot::Left,
                1 => ButtonSlot::Middle,
                2 => ButtonSlot::Right,
                3 => ButtonSlot::Forward,
                _ => ButtonSlot::Back,
            };
            let binding = &p.buttons[s];
            match binding {
                ButtonBinding::Macro(mname) => {
                    if let Some(m) = p.macros.get(mname) {
                        let _ = buttons::save_macro(m);
                        buttons::upload_macro(dev, bslot, m)?;
                    } else if let Ok(m) = buttons::load_macro(mname) {
                        buttons::upload_macro(dev, bslot, &m)?;
                    }
                }
                _ => {
                    let frame = buttons::build_button_frame(bslot, binding);
                    proto::send(dev, proto::REPORT_LONG, &frame)?;
                    sleep(Duration::from_millis(40));
                }
            }
        }
    }

    proto::write_profile_name(dev, slot, &p.name)?;
    Ok(())
}

/// Read the names of all 3 onboard profile slots (`0..=2`).
pub fn onboard_names(dev: &HidRaw) -> [String; ONBOARD_SLOTS] {
    [
        proto::read_profile_name(dev, 0).unwrap_or_default(),
        proto::read_profile_name(dev, 1).unwrap_or_default(),
        proto::read_profile_name(dev, 2).unwrap_or_default(),
    ]
}

// ------------------------------------------------------ local profile storage

pub fn profiles_dir() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    base.join("mchose/profiles")
}

fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "profile".into()
    } else {
        s
    }
}

pub fn profile_path(name: &str) -> PathBuf {
    profiles_dir().join(format!("{}.json", sanitize_filename(name)))
}

pub fn list_profiles() -> Vec<LocalProfile> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(profiles_dir()) else {
        return out;
    };
    for entry in entries.filter_map(Result::ok) {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(prof) = import_file(&p) {
                out.push(prof);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn save_profile(p: &LocalProfile) -> io::Result<PathBuf> {
    let path = profile_path(&p.name);
    export_file(p, &path)?;
    Ok(path)
}

pub fn load_profile(name: &str) -> io::Result<LocalProfile> {
    let direct = profile_path(name);
    if direct.exists() {
        return import_file(&direct);
    }
    list_profiles()
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no profile named {name:?}")))
}

pub fn delete_profile(name: &str) -> io::Result<()> {
    let p = profile_path(name);
    if p.exists() {
        fs::remove_file(p)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no profile named {name:?}"),
        ))
    }
}

pub fn export_file(p: &LocalProfile, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(p)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(to, json)
}

pub fn parse_profile_json(text: &str) -> io::Result<LocalProfile> {
    let mut prof: LocalProfile =
        serde_json::from_str(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    prof.sanitize();
    Ok(prof)
}

pub fn import_file(from: &Path) -> io::Result<LocalProfile> {
    let text = fs::read_to_string(from)?;
    parse_profile_json(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buttons::{DpiAction, MacroMode, MacroStep};

    #[test]
    fn profile_json_roundtrip() {
        let mut macros = BTreeMap::new();
        macros.insert(
            "reload".into(),
            Macro {
                name: "reload".into(),
                mode: MacroMode::Once,
                steps: vec![
                    MacroStep::KeyDown("R".into()),
                    MacroStep::DelayMs(20),
                    MacroStep::KeyUp("R".into()),
                ],
            },
        );
        let p = LocalProfile {
            name: "FPS".into(),
            model: "MCHOSE K7 Ultra".into(),
            dpi_x: [400, 800, 1600, 3200, 6400, 42000],
            dpi_y: [400, 800, 1200, 3200, 6400, 42000],
            enabled_stages: 6,
            active_stage: 1,
            wired_rate_hz: 1000,
            wireless_rate_hz: 4000,
            lod_wire: 0,
            game_mode: 3,
            ripple: false,
            angle_snap: false,
            motion_sync: false,
            rotate_deg: -3,
            debounce_ms: 2,
            sleep_min: 5,
            buttons: [
                ButtonBinding::Default,
                ButtonBinding::Dpi(DpiAction::Switch),
                ButtonBinding::Default,
                ButtonBinding::Macro("reload".into()),
                ButtonBinding::Keyboard { mods: 0x01, key: 0x06 },
            ],
            macros,
        };
        let json = serde_json::to_string(&p).unwrap();
        let back: LocalProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn import_sanitizes_out_of_range_fields() {
        let base = LocalProfile {
            name: "bad".into(),
            model: "MCHOSE K7 Ultra".into(),
            dpi_x: [400, 800, 1600, 3200, 6400, 26000],
            dpi_y: [400, 800, 1600, 3200, 6400, 26000],
            enabled_stages: 0,
            active_stage: 99,
            wired_rate_hz: 1000,
            wireless_rate_hz: 1000,
            lod_wire: 0,
            game_mode: 0,
            ripple: false,
            angle_snap: false,
            motion_sync: false,
            rotate_deg: 120,
            debounce_ms: 99,
            sleep_min: 250,
            buttons: [
                ButtonBinding::Default,
                ButtonBinding::Default,
                ButtonBinding::Default,
                ButtonBinding::Default,
                ButtonBinding::Default,
            ],
            macros: BTreeMap::new(),
        };
        let raw = serde_json::to_string(&base).unwrap();
        let p = parse_profile_json(&raw).unwrap();
        assert_eq!(p.enabled_stages, 1);
        assert_eq!(p.active_stage, 0);
        assert_eq!(p.game_mode, 1);
        assert_eq!(p.rotate_deg, 30);
        assert_eq!(p.debounce_ms, 30);
        assert_eq!(p.sleep_min, 100);
    }
}
