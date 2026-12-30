//! L7-family button remapping (`0x12 0x52`), macro upload (`0x12 0x55` /
//! `0x12 0x53`), macro read-back (`0x12 0x63` / `0x12 0x65`), and local macro
//! JSON storage.

use crate::hidraw::HidRaw;
use crate::logln;
use crate::proto::{self, Config, REPORT_LONG};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

pub const BUTTON_COUNT: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ButtonSlot {
    Left = 0,
    Middle = 1,
    Right = 2,
    Forward = 3,
    Back = 4,
}

impl ButtonSlot {
    pub const ALL: [ButtonSlot; BUTTON_COUNT] = [
        ButtonSlot::Left,
        ButtonSlot::Right,
        ButtonSlot::Middle,
        ButtonSlot::Forward,
        ButtonSlot::Back,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            ButtonSlot::Left => "Left",
            ButtonSlot::Middle => "Middle",
            ButtonSlot::Right => "Right",
            ButtonSlot::Forward => "Forward",
            ButtonSlot::Back => "Back",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            ButtonSlot::Left => "left",
            ButtonSlot::Middle => "mid",
            ButtonSlot::Right => "right",
            ButtonSlot::Forward => "forward",
            ButtonSlot::Back => "back",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_lowercase().as_str() {
            "left" | "lmb" | "0" => Ok(ButtonSlot::Left),
            "mid" | "middle" | "mmb" | "wheel" | "1" => Ok(ButtonSlot::Middle),
            "right" | "rmb" | "2" => Ok(ButtonSlot::Right),
            "forward" | "adv" | "advanced" | "mb5" | "3" => Ok(ButtonSlot::Forward),
            "back" | "retreat" | "mb4" | "4" => Ok(ButtonSlot::Back),
            other => Err(format!(
                "unknown button {other:?} (expected left, mid, right, forward, or back)"
            )),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseAction {
    Left,
    Right,
    Middle,
    Forward,
    Back,
    WheelUp,
    WheelDown,
}

impl MouseAction {
    pub const ALL: [MouseAction; 7] = [
        MouseAction::Left,
        MouseAction::Right,
        MouseAction::Middle,
        MouseAction::Forward,
        MouseAction::Back,
        MouseAction::WheelUp,
        MouseAction::WheelDown,
    ];

    pub fn wire(self) -> [u8; 3] {
        match self {
            MouseAction::Left => [0x01, 0x00, 0x00],
            MouseAction::Right => [0x02, 0x00, 0x00],
            MouseAction::Middle => [0x04, 0x00, 0x00],
            MouseAction::Back => [0x08, 0x00, 0x00],
            MouseAction::Forward => [0x10, 0x00, 0x00],
            MouseAction::WheelUp => [0x00, 0x02, 0x00],
            MouseAction::WheelDown => [0x00, 0xFE, 0x00],
        }
    }

    pub fn from_wire(v: [u8; 3]) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire() == v)
    }

    pub fn label(self) -> &'static str {
        match self {
            MouseAction::Left => "Left button",
            MouseAction::Right => "Right button",
            MouseAction::Middle => "Middle button",
            MouseAction::Forward => "Forward",
            MouseAction::Back => "Back",
            MouseAction::WheelUp => "Wheel up",
            MouseAction::WheelDown => "Wheel down",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            MouseAction::Left => "left",
            MouseAction::Right => "right",
            MouseAction::Middle => "middle",
            MouseAction::Forward => "forward",
            MouseAction::Back => "back",
            MouseAction::WheelUp => "wheel-up",
            MouseAction::WheelDown => "wheel-down",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "left" | "lmb" => Some(MouseAction::Left),
            "right" | "rmb" => Some(MouseAction::Right),
            "mid" | "middle" | "mmb" => Some(MouseAction::Middle),
            "forward" | "adv" | "advanced" => Some(MouseAction::Forward),
            "back" | "retreat" => Some(MouseAction::Back),
            "wheel-up" | "wheelup" | "scroll-up" | "scrollup" => Some(MouseAction::WheelUp),
            "wheel-down" | "wheeldown" | "scroll-down" | "scrolldown" => {
                Some(MouseAction::WheelDown)
            }
            _ => None,
        }
    }

    pub fn macro_mask(self) -> Option<u8> {
        match self {
            MouseAction::Left => Some(1),
            MouseAction::Right => Some(2),
            MouseAction::Middle => Some(4),
            MouseAction::Back => Some(8),
            MouseAction::Forward => Some(16),
            MouseAction::WheelUp | MouseAction::WheelDown => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DpiAction {
    Switch,
    Up,
    Down,
}

impl DpiAction {
    pub const ALL: [DpiAction; 3] = [DpiAction::Up, DpiAction::Down, DpiAction::Switch];

    pub fn wire(self) -> [u8; 3] {
        match self {
            DpiAction::Switch => [0x01, 0x00, 0x00],
            DpiAction::Up => [0x02, 0x00, 0x00],
            DpiAction::Down => [0x03, 0x00, 0x00],
        }
    }

    pub fn from_wire(v: [u8; 3]) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire() == v)
    }

    pub fn label(self) -> &'static str {
        match self {
            DpiAction::Switch => "DPI switch",
            DpiAction::Up => "DPI +",
            DpiAction::Down => "DPI -",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "switch" | "cycle" => Some(DpiAction::Switch),
            "up" | "+" | "plus" => Some(DpiAction::Up),
            "down" | "-" | "minus" => Some(DpiAction::Down),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaAction {
    PlayPause,
    Mute,
    Stop,
    Prev,
    Next,
    VolumeUp,
    VolumeDown,
}

impl MediaAction {
    pub const ALL: [MediaAction; 7] = [
        MediaAction::PlayPause,
        MediaAction::Mute,
        MediaAction::Stop,
        MediaAction::Prev,
        MediaAction::Next,
        MediaAction::VolumeUp,
        MediaAction::VolumeDown,
    ];

    pub fn wire(self) -> [u8; 3] {
        match self {
            MediaAction::VolumeUp => [0xE9, 0x00, 0x00],
            MediaAction::VolumeDown => [0xEA, 0x00, 0x00],
            MediaAction::Mute => [0xE2, 0x00, 0x00],
            MediaAction::PlayPause => [0xCD, 0x00, 0x00],
            MediaAction::Prev => [0xB6, 0x00, 0x00],
            MediaAction::Next => [0xB5, 0x00, 0x00],
            MediaAction::Stop => [0xB7, 0x00, 0x00],
        }
    }

    pub fn from_wire(v: [u8; 3]) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire() == v)
    }

    pub fn label(self) -> &'static str {
        match self {
            MediaAction::PlayPause => "Play/Pause",
            MediaAction::Mute => "Mute",
            MediaAction::Stop => "Stop",
            MediaAction::Prev => "Previous track",
            MediaAction::Next => "Next track",
            MediaAction::VolumeUp => "Volume +",
            MediaAction::VolumeDown => "Volume -",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "play-pause" | "playpause" | "play" | "pause" => Some(MediaAction::PlayPause),
            "mute" | "silence" => Some(MediaAction::Mute),
            "stop" => Some(MediaAction::Stop),
            "prev" | "previous" => Some(MediaAction::Prev),
            "next" => Some(MediaAction::Next),
            "vol-up" | "volup" | "volume-up" | "volumeup" | "vol+" => Some(MediaAction::VolumeUp),
            "vol-down" | "voldown" | "volume-down" | "volumedown" | "vol-" => {
                Some(MediaAction::VolumeDown)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemAction {
    Copy,
    Cut,
    Paste,
    BrightnessUp,
    BrightnessDown,
}

impl SystemAction {
    pub const ALL: [SystemAction; 5] = [
        SystemAction::Cut,
        SystemAction::Copy,
        SystemAction::Paste,
        SystemAction::BrightnessUp,
        SystemAction::BrightnessDown,
    ];

    pub fn wire(self) -> [u8; 3] {
        match self {
            SystemAction::BrightnessUp => [0x0C, 0x6F, 0x00],
            SystemAction::BrightnessDown => [0x0C, 0x70, 0x00],
            SystemAction::Copy => [0x07, 0x01, 0x06],
            SystemAction::Cut => [0x07, 0x01, 0x1B],
            SystemAction::Paste => [0x07, 0x01, 0x19],
        }
    }

    pub fn from_wire(v: [u8; 3]) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire() == v)
    }

    pub fn label(self) -> &'static str {
        match self {
            SystemAction::Copy => "Copy",
            SystemAction::Cut => "Cut",
            SystemAction::Paste => "Paste",
            SystemAction::BrightnessUp => "Brightness +",
            SystemAction::BrightnessDown => "Brightness -",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "copy" => Some(SystemAction::Copy),
            "cut" => Some(SystemAction::Cut),
            "paste" => Some(SystemAction::Paste),
            "brightness-up" | "bright-up" | "bright+" => Some(SystemAction::BrightnessUp),
            "brightness-down" | "bright-down" | "bright-" => Some(SystemAction::BrightnessDown),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileSwitchAction {
    Profile1,
    Profile2,
    Profile3,
    Cycle,
    CycleAll,
}

impl ProfileSwitchAction {
    pub const ALL: [ProfileSwitchAction; 5] = [
        ProfileSwitchAction::Profile1,
        ProfileSwitchAction::Profile2,
        ProfileSwitchAction::Profile3,
        ProfileSwitchAction::Cycle,
        ProfileSwitchAction::CycleAll,
    ];

    pub fn wire(self) -> [u8; 3] {
        match self {
            ProfileSwitchAction::Profile1 => [0x01, 0x00, 0x00],
            ProfileSwitchAction::Profile2 => [0x02, 0x00, 0x00],
            ProfileSwitchAction::Profile3 => [0x03, 0x00, 0x00],
            ProfileSwitchAction::Cycle => [0x04, 0x00, 0x00],
            ProfileSwitchAction::CycleAll => [0x04, 0x01, 0x00],
        }
    }

    pub fn from_wire(v: [u8; 3]) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire() == v)
    }

    pub fn label(self) -> &'static str {
        match self {
            ProfileSwitchAction::Profile1 => "Onboard profile 1",
            ProfileSwitchAction::Profile2 => "Onboard profile 2",
            ProfileSwitchAction::Profile3 => "Onboard profile 3",
            ProfileSwitchAction::Cycle => "Cycle profiles",
            ProfileSwitchAction::CycleAll => "Cycle profiles (all)",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "1" | "profile1" | "p1" => Some(ProfileSwitchAction::Profile1),
            "2" | "profile2" | "p2" => Some(ProfileSwitchAction::Profile2),
            "3" | "profile3" | "p3" => Some(ProfileSwitchAction::Profile3),
            "cycle" => Some(ProfileSwitchAction::Cycle),
            "cycle-all" | "cycleall" => Some(ProfileSwitchAction::CycleAll),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ButtonBinding {
    Default,
    Mouse(MouseAction),
    Keyboard { mods: u8, key: u8 },
    Media(MediaAction),
    Macro(String),
    Dpi(DpiAction),
    System(SystemAction),
    Disabled,
    ProfileSwitch(ProfileSwitchAction),
    Raw { ty: u8, val: [u8; 3] },
}

impl ButtonBinding {
    pub fn to_wire(&self) -> (u8, [u8; 3]) {
        match self {
            ButtonBinding::Default => (0, [0, 0, 0]),
            ButtonBinding::Mouse(a) => (1, a.wire()),
            ButtonBinding::Keyboard { mods, key } => (2, [*mods, *key, 0]),
            ButtonBinding::Media(a) => (3, a.wire()),
            ButtonBinding::Macro(_) => (4, [0, 0, 0]),
            ButtonBinding::Dpi(a) => (5, a.wire()),
            ButtonBinding::System(a) => (8, a.wire()),
            ButtonBinding::Disabled => (9, [0xFF, 0xFF, 0xFF]),
            ButtonBinding::ProfileSwitch(a) => (10, a.wire()),
            ButtonBinding::Raw { ty, val } => (*ty, *val),
        }
    }

    pub fn from_wire(ty: u8, val: [u8; 3], macro_name: Option<String>) -> Self {
        match ty {
            0 => ButtonBinding::Default,
            1 => MouseAction::from_wire(val)
                .map(ButtonBinding::Mouse)
                .unwrap_or(ButtonBinding::Raw { ty, val }),
            2 => ButtonBinding::Keyboard {
                mods: val[0],
                key: val[1],
            },
            3 => MediaAction::from_wire(val)
                .map(ButtonBinding::Media)
                .unwrap_or(ButtonBinding::Raw { ty, val }),
            4 => ButtonBinding::Macro(macro_name.unwrap_or_default()),
            5 => DpiAction::from_wire(val)
                .map(ButtonBinding::Dpi)
                .unwrap_or(ButtonBinding::Raw { ty, val }),
            8 => SystemAction::from_wire(val)
                .map(ButtonBinding::System)
                .unwrap_or(ButtonBinding::Raw { ty, val }),
            9 => ButtonBinding::Disabled,
            10 => ProfileSwitchAction::from_wire(val)
                .map(ButtonBinding::ProfileSwitch)
                .unwrap_or(ButtonBinding::Raw { ty, val }),
            _ => ButtonBinding::Raw { ty, val },
        }
    }

    pub fn is_effective_left_click(&self, slot: ButtonSlot) -> bool {
        matches!(self, ButtonBinding::Mouse(MouseAction::Left))
            || (slot == ButtonSlot::Left && matches!(self, ButtonBinding::Default))
    }

    pub fn label_for(&self, slot: ButtonSlot) -> String {
        match self {
            ButtonBinding::Default => match slot {
                ButtonSlot::Left => "Left button".into(),
                ButtonSlot::Middle => "Middle button".into(),
                ButtonSlot::Right => "Right button".into(),
                ButtonSlot::Forward => "Forward".into(),
                ButtonSlot::Back => "Back".into(),
            },
            ButtonBinding::Mouse(a) => a.label().into(),
            ButtonBinding::Keyboard { mods, key } => format_hotkey(*mods, *key),
            ButtonBinding::Media(a) => a.label().into(),
            ButtonBinding::Macro(name) => {
                if name.is_empty() {
                    "Macro".into()
                } else {
                    format!("Macro: {name}")
                }
            }
            ButtonBinding::Dpi(a) => a.label().into(),
            ButtonBinding::System(a) => a.label().into(),
            ButtonBinding::Disabled => "Disabled".into(),
            ButtonBinding::ProfileSwitch(a) => a.label().into(),
            ButtonBinding::Raw { ty, val } => {
                format!("raw:{ty}:{:02x}{:02x}{:02x}", val[0], val[1], val[2])
            }
        }
    }

    /// Parse a CLI action specification such as `default`, `disable`,
    /// `mouse:right`, `dpi:switch`, `key:Ctrl+C`, `media:play-pause`,
    /// `system:copy`, `profile:cycle`, `macro:myname`.
    pub fn parse_cli(s: &str) -> Result<Self, String> {
        let trimmed = s.trim();
        let lower = trimmed.to_lowercase();
        if matches!(lower.as_str(), "default" | "reset") {
            return Ok(ButtonBinding::Default);
        }
        if matches!(lower.as_str(), "disable" | "disabled" | "none" | "off") {
            return Ok(ButtonBinding::Disabled);
        }
        let Some((cat, rest)) = trimmed.split_once(':') else {
            // Allow bare shortcuts like "Ctrl+C" or "F5"
            if let Ok((mods, key)) = parse_hotkey(trimmed) {
                return Ok(ButtonBinding::Keyboard { mods, key });
            }
            return Err(format!(
                "invalid action {trimmed:?}. Examples: default, disable, mouse:right, dpi:switch, key:Ctrl+C, media:play-pause, system:copy, profile:cycle, macro:<name>"
            ));
        };
        match cat.trim().to_lowercase().as_str() {
            "mouse" => MouseAction::parse(rest)
                .map(ButtonBinding::Mouse)
                .ok_or_else(|| format!("unknown mouse action {rest:?}")),
            "dpi" => DpiAction::parse(rest)
                .map(ButtonBinding::Dpi)
                .ok_or_else(|| format!("unknown dpi action {rest:?}")),
            "media" | "multimedia" => MediaAction::parse(rest)
                .map(ButtonBinding::Media)
                .ok_or_else(|| format!("unknown media action {rest:?}")),
            "sys" | "system" => SystemAction::parse(rest)
                .map(ButtonBinding::System)
                .ok_or_else(|| format!("unknown system action {rest:?}")),
            "profile" | "onboard" => ProfileSwitchAction::parse(rest)
                .map(ButtonBinding::ProfileSwitch)
                .ok_or_else(|| format!("unknown profile action {rest:?}")),
            "key" | "keyboard" | "hotkey" => {
                let (mods, key) = parse_hotkey(rest)?;
                Ok(ButtonBinding::Keyboard { mods, key })
            }
            "macro" => {
                let name = rest.trim();
                if name.is_empty() {
                    return Err("macro:<name> requires a macro name".into());
                }
                Ok(ButtonBinding::Macro(name.to_string()))
            }
            other => Err(format!("unknown action category {other:?}")),
        }
    }
}

impl fmt::Display for ButtonBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label_for(ButtonSlot::Left))
    }
}

/// Common hotkey presets mirroring M HUB's Hotkeys panel.
pub const HOTKEY_PRESETS: &[(&str, &str)] = &[
    ("Ctrl+C", "Copy"),
    ("Ctrl+V", "Paste"),
    ("Ctrl+X", "Cut"),
    ("Ctrl+Z", "Undo"),
    ("Ctrl+Y", "Redo"),
    ("Ctrl+A", "Select All"),
    ("Ctrl+S", "Save"),
    ("Ctrl+N", "New"),
    ("Ctrl+O", "Open"),
    ("Ctrl+T", "New Tab"),
    ("Ctrl+W", "Close Tab"),
    ("Ctrl+=", "Zoom In"),
    ("Ctrl+-", "Zoom Out"),
    ("Ctrl+0", "Reset Zoom"),
    ("Alt+Left", "Back"),
    ("Alt+Right", "Forward"),
    ("Alt+Tab", "Switch App"),
    ("Alt+F4", "Close Window"),
    ("Alt+Esc", "Next Window"),
    ("Ctrl+Shift+Esc", "Task Manager"),
    ("Win+D", "Show Desktop"),
    ("Win+E", "File Explorer"),
    ("Win+L", "Lock Screen"),
    ("Win+Tab", "Overview"),
];

/// Full keyboard HID usage table (USB HID Usage Page 0x07).
pub const HID_KEYS: &[(&str, u8)] = &[
    ("A", 0x04), ("B", 0x05), ("C", 0x06), ("D", 0x07), ("E", 0x08), ("F", 0x09),
    ("G", 0x0A), ("H", 0x0B), ("I", 0x0C), ("J", 0x0D), ("K", 0x0E), ("L", 0x0F),
    ("M", 0x10), ("N", 0x11), ("O", 0x12), ("P", 0x13), ("Q", 0x14), ("R", 0x15),
    ("S", 0x16), ("T", 0x17), ("U", 0x18), ("V", 0x19), ("W", 0x1A), ("X", 0x1B),
    ("Y", 0x1C), ("Z", 0x1D),
    ("1", 0x1E), ("2", 0x1F), ("3", 0x20), ("4", 0x21), ("5", 0x22),
    ("6", 0x23), ("7", 0x24), ("8", 0x25), ("9", 0x26), ("0", 0x27),
    ("Enter", 0x28), ("Esc", 0x29), ("Backspace", 0x2A), ("Tab", 0x2B), ("Space", 0x2C),
    ("-", 0x2D), ("=", 0x2E), ("[", 0x2F), ("]", 0x30), ("\\", 0x31),
    (";", 0x33), ("'", 0x34), ("`", 0x35), (",", 0x36), (".", 0x37), ("/", 0x38),
    ("CapsLock", 0x39),
    ("F1", 0x3A), ("F2", 0x3B), ("F3", 0x3C), ("F4", 0x3D), ("F5", 0x3E), ("F6", 0x3F),
    ("F7", 0x40), ("F8", 0x41), ("F9", 0x42), ("F10", 0x43), ("F11", 0x44), ("F12", 0x45),
    ("PrintScreen", 0x46), ("ScrollLock", 0x47), ("Pause", 0x48),
    ("Insert", 0x49), ("Home", 0x4A), ("PageUp", 0x4B),
    ("Delete", 0x4C), ("End", 0x4D), ("PageDown", 0x4E),
    ("Right", 0x4F), ("Left", 0x50), ("Down", 0x51), ("Up", 0x52),
    ("NumLock", 0x53), ("Num/", 0x54), ("Num*", 0x55), ("Num-", 0x56), ("Num+", 0x57),
    ("NumEnter", 0x58), ("Num1", 0x59), ("Num2", 0x5A), ("Num3", 0x5B), ("Num4", 0x5C),
    ("Num5", 0x5D), ("Num6", 0x5E), ("Num7", 0x5F), ("Num8", 0x60), ("Num9", 0x61),
    ("Num0", 0x62), ("Num.", 0x63), ("Menu", 0x65),
    ("LeftCtrl", 0xE0), ("LeftShift", 0xE1), ("LeftAlt", 0xE2), ("LeftWin", 0xE3),
    ("RightCtrl", 0xE4), ("RightShift", 0xE5), ("RightAlt", 0xE6), ("RightWin", 0xE7),
];

pub fn hid_usage_for_name(name: &str) -> Option<u8> {
    let lower = name.trim().to_lowercase();
    let alias = match lower.as_str() {
        "escape" => "esc",
        "return" => "enter",
        "del" => "delete",
        "ins" => "insert",
        "pgup" | "pageup" => "pageup",
        "pgdn" | "pagedown" => "pagedown",
        "caps" => "capslock",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "prtsc" | "print" => "printscreen",
        "spacebar" | " " => "space",
        "control" | "ctrl" | "controlleft" => "leftctrl",
        "shift" | "shiftleft" => "leftshift",
        "alt" | "altleft" => "leftalt",
        "win" | "super" | "meta" | "winleft" | "metaleft" => "leftwin",
        "controlright" => "rightctrl",
        "shiftright" => "rightshift",
        "altright" => "rightalt",
        "winright" | "metaright" => "rightwin",
        "minus" => "-",
        "equal" | "equals" | "plus" => "=",
        "bracketleft" => "[",
        "bracketright" => "]",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "backquote" | "tilde" => "`",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        other => other,
    };
    HID_KEYS
        .iter()
        .find(|(k, _)| k.to_lowercase() == alias)
        .map(|(_, code)| *code)
}

pub fn name_for_hid_usage(code: u8) -> String {
    HID_KEYS
        .iter()
        .find(|(_, c)| *c == code)
        .map(|(k, _)| (*k).to_string())
        .unwrap_or_else(|| format!("0x{code:02x}"))
}

pub fn parse_hotkey(s: &str) -> Result<(u8, u8), String> {
    let mut mods = 0u8;
    let mut key: Option<u8> = None;
    let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err("empty key combination".into());
    }
    for (i, part) in parts.iter().enumerate() {
        let is_last = i + 1 == parts.len();
        if !is_last {
            match part.to_lowercase().as_str() {
                "ctrl" | "control" | "lctrl" => mods |= 0x01,
                "shift" | "lshift" => mods |= 0x02,
                "alt" | "lalt" => mods |= 0x04,
                "win" | "super" | "meta" | "lwin" | "gui" => mods |= 0x08,
                other => return Err(format!("unknown modifier {other:?} in {s:?}")),
            }
        } else {
            key = Some(
                hid_usage_for_name(part)
                    .ok_or_else(|| format!("unknown key {part:?} in {s:?}"))?,
            );
        }
    }
    Ok((mods, key.ok_or_else(|| format!("missing key in {s:?}"))?))
}

pub fn format_hotkey(mods: u8, key: u8) -> String {
    let mut parts = Vec::new();
    if mods & 0x01 != 0 {
        parts.push("Ctrl".to_string());
    }
    if mods & 0x02 != 0 {
        parts.push("Shift".to_string());
    }
    if mods & 0x04 != 0 {
        parts.push("Alt".to_string());
    }
    if mods & 0x08 != 0 {
        parts.push("Win".to_string());
    }
    parts.push(name_for_hid_usage(key));
    parts.join("+")
}

// ------------------------------------------------ button config read / write

/// Read all 5 button bindings from `Config.body[20..40]`. When `dev` is Some,
/// macro slot names are fetched via `0x12 0x63`.
pub fn buttons_from_config(c: &Config, dev: Option<&HidRaw>) -> [ButtonBinding; BUTTON_COUNT] {
    let mut out = [
        ButtonBinding::Default,
        ButtonBinding::Default,
        ButtonBinding::Default,
        ButtonBinding::Default,
        ButtonBinding::Default,
    ];
    for (slot_idx, slot_out) in out.iter_mut().enumerate() {
        let off = 20 + slot_idx * 4;
        let ty = c.body[off] & 0x0F;
        let val = [c.body[off + 1], c.body[off + 2], c.body[off + 3]];
        let macro_name = if ty == 4 {
            dev.and_then(|d| read_macro_name(d, slot_idx as u8).ok())
        } else {
            None
        };
        *slot_out = ButtonBinding::from_wire(ty, val, macro_name);
    }
    out
}

/// Ensure at least one mouse button remains bound to Left Click after changing
/// `slot` to `new_binding`.
pub fn ensure_left_click_remains(
    current: &[ButtonBinding; BUTTON_COUNT],
    slot: ButtonSlot,
    new_binding: &ButtonBinding,
) -> Result<(), String> {
    let mut after = current.clone();
    after[slot.index()] = new_binding.clone();
    let has_left = [
        ButtonSlot::Left,
        ButtonSlot::Middle,
        ButtonSlot::Right,
        ButtonSlot::Forward,
        ButtonSlot::Back,
    ]
    .iter()
    .any(|s| after[s.index()].is_effective_left_click(*s));
    if !has_left {
        return Err("at least one button must remain mapped to Left Click".into());
    }
    Ok(())
}

/// Build the `0x12 0x52` single-button write frame.
pub fn build_button_frame(slot: ButtonSlot, binding: &ButtonBinding) -> [u8; 7] {
    let (ty, val) = binding.to_wire();
    [0x52, slot as u8, 0x00, ty, val[0], val[1], val[2]]
}

/// Write a single button binding via `0x12 0x52` (with Left-Click guard) and
/// confirm it landed via `Config::read`.
pub fn set_button(dev: &HidRaw, slot: ButtonSlot, binding: &ButtonBinding) -> io::Result<Config> {
    let before = Config::read(dev)?;
    let current = buttons_from_config(&before, None);
    ensure_left_click_remains(&current, slot, binding)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

    let frame = build_button_frame(slot, binding);
    proto::send(dev, REPORT_LONG, &frame)?;

    let (want_ty, want_val) = binding.to_wire();
    let off = 20 + slot.index() * 4;
    for attempt in 0..6 {
        sleep(Duration::from_millis(80 * (attempt + 1)));
        let after = Config::read(dev)?;
        let got_ty = after.body[off] & 0x0F;
        let got_val = [after.body[off + 1], after.body[off + 2], after.body[off + 3]];
        if got_ty == want_ty && (want_ty == 4 || got_val == want_val) {
            return Ok(after);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the mouse did not take button change on {}", slot.label()),
    ))
}

// ------------------------------------------------------------ macro protocol

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MacroMode {
    Hold,
    Toggle,
    Once,
    Repeat(u16),
}

impl MacroMode {
    pub fn condition_code(self) -> u16 {
        match self {
            MacroMode::Hold => 8193,
            MacroMode::Toggle => 16385,
            MacroMode::Once => 1,
            MacroMode::Repeat(_) => 24577,
        }
    }

    pub fn repeat_time(self) -> u16 {
        match self {
            MacroMode::Repeat(n) => n.max(1),
            _ => 0,
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let lower = s.trim().to_lowercase();
        if lower == "hold" {
            Ok(MacroMode::Hold)
        } else if lower == "toggle" {
            Ok(MacroMode::Toggle)
        } else if lower == "once" {
            Ok(MacroMode::Once)
        } else if let Some(n) = lower.strip_prefix("repeat:") {
            let count = n
                .parse::<u16>()
                .map_err(|_| format!("invalid repeat count {n:?}"))?;
            Ok(MacroMode::Repeat(count.max(1)))
        } else {
            Err("macro mode must be once, hold, toggle, or repeat:N".into())
        }
    }
}

impl fmt::Display for MacroMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MacroMode::Hold => write!(f, "hold"),
            MacroMode::Toggle => write!(f, "toggle"),
            MacroMode::Once => write!(f, "once"),
            MacroMode::Repeat(n) => write!(f, "repeat:{n}"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum MacroStep {
    KeyDown(String),
    KeyUp(String),
    MouseDown(MouseAction),
    MouseUp(MouseAction),
    ScrollUp,
    ScrollDown,
    DelayMs(u16),
}

impl MacroStep {
    /// Parse CLI step token such as `down:A`, `up:A`, `tap:Ctrl`, `delay:50`,
    /// `mdown:left`, `mup:left`, `scroll:up`, `scroll:down`.
    pub fn parse_cli(tok: &str) -> Result<Vec<Self>, String> {
        let Some((kind, val)) = tok.split_once(':') else {
            return Err(format!(
                "invalid macro step {tok:?} (expected down:KEY, up:KEY, tap:KEY, mdown:BTN, mup:BTN, scroll:up|down, or delay:MS)"
            ));
        };
        match kind.trim().to_lowercase().as_str() {
            "down" | "kdown" => {
                if hid_usage_for_name(val).is_none() {
                    return Err(format!("unknown key {val:?}"));
                }
                Ok(vec![MacroStep::KeyDown(val.trim().to_string())])
            }
            "up" | "kup" => {
                if hid_usage_for_name(val).is_none() {
                    return Err(format!("unknown key {val:?}"));
                }
                Ok(vec![MacroStep::KeyUp(val.trim().to_string())])
            }
            "tap" => {
                if hid_usage_for_name(val).is_none() {
                    return Err(format!("unknown key {val:?}"));
                }
                let k = val.trim().to_string();
                Ok(vec![
                    MacroStep::KeyDown(k.clone()),
                    MacroStep::DelayMs(20),
                    MacroStep::KeyUp(k),
                ])
            }
            "mdown" => {
                let a = MouseAction::parse(val)
                    .filter(|a| a.macro_mask().is_some())
                    .ok_or_else(|| format!("unknown mouse button {val:?}"))?;
                Ok(vec![MacroStep::MouseDown(a)])
            }
            "mup" => {
                let a = MouseAction::parse(val)
                    .filter(|a| a.macro_mask().is_some())
                    .ok_or_else(|| format!("unknown mouse button {val:?}"))?;
                Ok(vec![MacroStep::MouseUp(a)])
            }
            "scroll" => match val.trim().to_lowercase().as_str() {
                "up" => Ok(vec![MacroStep::ScrollUp]),
                "down" => Ok(vec![MacroStep::ScrollDown]),
                other => Err(format!("unknown scroll direction {other:?}")),
            },
            "delay" | "wait" | "ms" => {
                let ms = val
                    .trim()
                    .trim_end_matches("ms")
                    .parse::<u16>()
                    .map_err(|_| format!("invalid delay {val:?}"))?;
                Ok(vec![MacroStep::DelayMs(ms)])
            }
            other => Err(format!("unknown macro step kind {other:?}")),
        }
    }

    /// Encode this step into the exact 4-byte wire tuple expected by M HUB's
    /// `0x12 0x55` macro upload (already inverted where M HUB inverts it).
    pub fn to_wire_tuple(&self) -> Result<[u8; 4], String> {
        match self {
            MacroStep::KeyDown(name) => {
                let code = hid_usage_for_name(name)
                    .ok_or_else(|| format!("unsupported key in macro: {name:?}"))?;
                Ok([0xFF, 0x81 ^ 0xFF, code ^ 0xFF, 0xFF])
            }
            MacroStep::KeyUp(name) => {
                let code = hid_usage_for_name(name)
                    .ok_or_else(|| format!("unsupported key in macro: {name:?}"))?;
                Ok([0xFF, 0x01 ^ 0xFF, code ^ 0xFF, 0xFF])
            }
            MacroStep::DelayMs(ms) => {
                let [lo, hi] = ms.to_le_bytes();
                Ok([0xFF, 0x0F ^ 0xFF, lo ^ 0xFF, hi ^ 0xFF])
            }
            MacroStep::MouseDown(a) => {
                let mask = a
                    .macro_mask()
                    .ok_or_else(|| format!("{a:?} is not a mouse button"))?;
                Ok([0xFF, 0x88 ^ 0xFF, mask ^ 0xFF, 0x00])
            }
            MacroStep::MouseUp(a) => {
                let mask = a
                    .macro_mask()
                    .ok_or_else(|| format!("{a:?} is not a mouse button"))?;
                Ok([0xFF, 0x08 ^ 0xFF, mask ^ 0xFF, 0x00])
            }
            MacroStep::ScrollUp => Ok([0xFF, 0x05 ^ 0xFF, 0x01 ^ 0xFF, 0x00]),
            MacroStep::ScrollDown => Ok([0xFF, 0x05 ^ 0xFF, 0xFF ^ 0xFF, 0x00]),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Macro {
    pub name: String,
    pub mode: MacroMode,
    pub steps: Vec<MacroStep>,
}

/// One `0x12 0x55` packet: `(header_len, body_bytes)`.
/// Bytes `[..header_len]` are un-inverted (inverted by `send_partial_invert`);
/// bytes `[header_len..]` are already in wire form.
pub fn build_macro_packets(button_index: u8, m: &Macro) -> Result<Vec<(usize, Vec<u8>)>, String> {
    if m.steps.len() > 200 {
        return Err("macro exceeds maximum of 200 steps".into());
    }
    let mut events = Vec::with_capacity(m.steps.len() * 4);
    for step in &m.steps {
        events.extend_from_slice(&step.to_wire_tuple()?);
    }

    let cond = m.mode.condition_code().to_le_bytes();
    let time = m.mode.repeat_time().to_le_bytes();
    let count = m.steps.len() as u8;

    let mut packets = Vec::new();
    if events.len() <= 52 {
        let mut pkt = Vec::with_capacity(12 + events.len());
        pkt.extend_from_slice(&[
            0x55,
            button_index,
            0x00, // moreData = 0 (single packet)
            0x00,
            0x00, // offset = 0
            58,
            0x01, // trigger = 1
            cond[0],
            cond[1],
            time[0],
            time[1],
            count,
        ]);
        pkt.extend_from_slice(&events);
        packets.push((12, pkt));
    } else {
        let mut pkt0 = Vec::with_capacity(12 + 52);
        pkt0.extend_from_slice(&[
            0x55,
            button_index,
            0x01, // moreData = 1
            0x00,
            0x00, // offset = 0
            58,
            0x01, // trigger = 1
            cond[0],
            cond[1],
            time[0],
            time[1],
            count,
        ]);
        pkt0.extend_from_slice(&events[..52]);
        packets.push((12, pkt0));

        let mut pos = 52;
        let mut pkt_idx = 1u16;
        while pos < events.len() {
            let chunk_end = (pos + 58).min(events.len());
            let chunk = &events[pos..chunk_end];
            let more = if chunk_end < events.len() { 1 } else { 0 };
            let offset = (58 * pkt_idx).to_le_bytes();
            let length = chunk.len() as u8;
            let mut pkt = Vec::with_capacity(6 + chunk.len());
            pkt.extend_from_slice(&[0x55, button_index, more, offset[0], offset[1], length]);
            pkt.extend_from_slice(chunk);
            packets.push((6, pkt));
            pos = chunk_end;
            pkt_idx += 1;
        }
    }
    Ok(packets)
}

/// Read macro name stored on button slot `0..=5` via `0x12 0x63 <slot>`.
pub fn read_macro_name(dev: &HidRaw, button_index: u8) -> io::Result<String> {
    let d = proto::request_matching(dev, REPORT_LONG, &[0x63, button_index], |p| {
        !p.is_empty() && p[0] == button_index
    })?;
    if d.len() < 2 {
        return Ok(String::new());
    }
    let len = (d[1] as usize).min(d.len() - 2);
    let raw = String::from_utf8_lossy(&d[2..2 + len]).to_string();
    Ok(proto::clean_profile_name(&raw))
}

/// Write macro name via `0x12 0x53 <slot> <nameSize> <utf8...>`.
pub fn write_macro_name(dev: &HidRaw, button_index: u8, name: &str) -> io::Result<()> {
    let max_len = proto::payload_len(REPORT_LONG) - 3;
    let mut end = name.len().min(max_len);
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    let bytes = &name.as_bytes()[..end];
    let mut frame = Vec::with_capacity(3 + bytes.len());
    frame.push(0x53);
    frame.push(button_index);
    frame.push(bytes.len() as u8);
    frame.extend_from_slice(bytes);
    proto::send(dev, REPORT_LONG, &frame)
}

/// Upload a macro and bind it to `slot` (`0x12 0x55` chunks + `0x12 0x53` name).
pub fn upload_macro(dev: &HidRaw, slot: ButtonSlot, m: &Macro) -> io::Result<()> {
    let before = Config::read(dev)?;
    let current = buttons_from_config(&before, None);
    ensure_left_click_remains(&current, slot, &ButtonBinding::Macro(m.name.clone()))
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;

    let packets = build_macro_packets(slot as u8, m)
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    for (header_len, pkt) in packets {
        proto::send_partial_invert(dev, REPORT_LONG, &pkt, header_len)?;
        sleep(Duration::from_millis(200));
    }
    write_macro_name(dev, slot as u8, &m.name)?;
    sleep(Duration::from_millis(200));
    // Poll briefly while the mouse commits the macro name to flash.
    for attempt in 0..4 {
        if let Ok(got_name) = read_macro_name(dev, slot as u8) {
            if !got_name.is_empty() {
                if got_name != m.name && !got_name.starts_with(&m.name) {
                    logln!("macro upload name mismatch: wanted {:?}, got {:?}", m.name, got_name);
                }
                break;
            }
        }
        sleep(Duration::from_millis(120 * (attempt + 1)));
    }
    Ok(())
}

// ------------------------------------------------------- local macro library

pub fn macros_dir() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    base.join("mchose/macros")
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
        "macro".into()
    } else {
        s
    }
}

pub fn macro_path(name: &str) -> PathBuf {
    macros_dir().join(format!("{}.json", sanitize_filename(name)))
}

pub fn list_macros() -> Vec<Macro> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(macros_dir()) else {
        return out;
    };
    for entry in entries.filter_map(Result::ok) {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(m) = import_macro(&p) {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn save_macro(m: &Macro) -> io::Result<PathBuf> {
    let p = macro_path(&m.name);
    export_macro(m, &p)?;
    Ok(p)
}

pub fn load_macro(name: &str) -> io::Result<Macro> {
    let direct = macro_path(name);
    if direct.exists() {
        return import_macro(&direct);
    }
    list_macros()
        .into_iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no macro named {name:?}")))
}

pub fn delete_macro(name: &str) -> io::Result<()> {
    let p = macro_path(name);
    if p.exists() {
        fs::remove_file(p)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no macro named {name:?}"),
        ))
    }
}

pub fn export_macro(m: &Macro, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(m)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(to, json)
}

/// Import either our native JSON format or M HUB's `{ name, type, info: { keyList: [...] } }`.
pub fn import_macro(from: &Path) -> io::Result<Macro> {
    let text = fs::read_to_string(from)?;
    if let Ok(m) = serde_json::from_str::<Macro>(&text) {
        return Ok(m);
    }
    let val: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    parse_mhub_macro_json(&val)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unrecognized macro JSON format"))
}

fn parse_mhub_macro_json(v: &serde_json::Value) -> Option<Macro> {
    let name = v.get("name")?.as_str()?.to_string();
    let mode = match v.get("type").and_then(|t| t.as_u64()).unwrap_or(2) {
        0 => MacroMode::Hold,
        1 => MacroMode::Toggle,
        3 => MacroMode::Repeat(1),
        _ => MacroMode::Once,
    };
    let mut steps = Vec::new();
    if let Some(list) = v
        .get("info")
        .and_then(|i| i.get("keyList"))
        .and_then(|l| l.as_array())
    {
        for item in list {
            let ty = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let val = item.get("val").and_then(|x| x.as_str()).unwrap_or("");
            let press = item.get("press").and_then(|x| x.as_str()).unwrap_or("down");
            match ty {
                "key" => {
                    if press == "down" {
                        steps.push(MacroStep::KeyDown(val.to_string()));
                    } else {
                        steps.push(MacroStep::KeyUp(val.to_string()));
                    }
                }
                "time" => {
                    let ms = item
                        .get("val")
                        .and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse().ok()))
                        .unwrap_or(10) as u16;
                    steps.push(MacroStep::DelayMs(ms));
                }
                "mouse" => {
                    let btn = match val {
                        "mouseLeft" => MouseAction::Left,
                        "mouseRight" => MouseAction::Right,
                        "mouseMid" => MouseAction::Middle,
                        "mouseForward" => MouseAction::Forward,
                        "mouseBack" => MouseAction::Back,
                        _ => continue,
                    };
                    if press == "down" {
                        steps.push(MacroStep::MouseDown(btn));
                    } else {
                        steps.push(MacroStep::MouseUp(btn));
                    }
                }
                "mousescroll" => match val {
                    "mouseScrollUp" => steps.push(MacroStep::ScrollUp),
                    "mouseScrollDown" => steps.push(MacroStep::ScrollDown),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Some(Macro { name, mode, steps })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn k7_ultra_default_buttons_decode() {
        let mut body = [0u8; 63];
        for i in 0..6 {
            body[20 + i * 4] = (i as u8) << 4;
        }
        let c = Config { body };
        let btns = buttons_from_config(&c, None);
        assert!(btns.iter().all(|b| *b == ButtonBinding::Default));
    }

    #[test]
    fn button_frame_and_cli_parsing() {
        let b = ButtonBinding::parse_cli("key:Ctrl+Shift+Esc").unwrap();
        assert_eq!(b, ButtonBinding::Keyboard { mods: 0x03, key: 0x29 });
        assert_eq!(b.to_string(), "Ctrl+Shift+Esc");
        assert_eq!(
            build_button_frame(ButtonSlot::Back, &b),
            [0x52, 4, 0, 2, 0x03, 0x29, 0x00]
        );

        assert_eq!(
            ButtonBinding::parse_cli("media:play-pause").unwrap(),
            ButtonBinding::Media(MediaAction::PlayPause)
        );
        assert_eq!(
            ButtonBinding::parse_cli("dpi:switch").unwrap(),
            ButtonBinding::Dpi(DpiAction::Switch)
        );
        assert_eq!(
            ButtonBinding::parse_cli("system:copy").unwrap(),
            ButtonBinding::System(SystemAction::Copy)
        );
        assert_eq!(
            ButtonBinding::parse_cli("profile:cycle").unwrap(),
            ButtonBinding::ProfileSwitch(ProfileSwitchAction::Cycle)
        );
        assert_eq!(
            ButtonBinding::parse_cli("disable").unwrap(),
            ButtonBinding::Disabled
        );
    }

    #[test]
    fn last_left_click_is_protected() {
        let defaults = [
            ButtonBinding::Default,
            ButtonBinding::Default,
            ButtonBinding::Default,
            ButtonBinding::Default,
            ButtonBinding::Default,
        ];
        assert!(ensure_left_click_remains(&defaults, ButtonSlot::Left, &ButtonBinding::Disabled).is_err());
        assert!(ensure_left_click_remains(&defaults, ButtonSlot::Left, &ButtonBinding::Mouse(MouseAction::Left)).is_ok());

        let mut with_second_left = defaults.clone();
        with_second_left[ButtonSlot::Back.index()] = ButtonBinding::Mouse(MouseAction::Left);
        assert!(ensure_left_click_remains(&with_second_left, ButtonSlot::Left, &ButtonBinding::Disabled).is_ok());
    }

    #[test]
    fn macro_single_and_multi_packet_chunking() {
        let small = Macro {
            name: "test".into(),
            mode: MacroMode::Once,
            steps: vec![
                MacroStep::KeyDown("A".into()),
                MacroStep::DelayMs(50),
                MacroStep::KeyUp("A".into()),
            ],
        };
        let pkts = build_macro_packets(4, &small).unwrap();
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].0, 12);
        assert_eq!(pkts[0].1.len(), 12 + 12);
        assert_eq!(pkts[0].1[0], 0x55);
        assert_eq!(pkts[0].1[1], 4);
        assert_eq!(pkts[0].1[2], 0); // single packet
        assert_eq!(pkts[0].1[11], 3); // 3 steps

        // 16 steps = 64 event bytes (> 52 -> 2 packets)
        let mut steps = Vec::new();
        for _ in 0..8 {
            steps.push(MacroStep::KeyDown("B".into()));
            steps.push(MacroStep::KeyUp("B".into()));
        }
        let big = Macro {
            name: "big".into(),
            mode: MacroMode::Toggle,
            steps,
        };
        let pkts = build_macro_packets(3, &big).unwrap();
        assert_eq!(pkts.len(), 2);
        assert_eq!(pkts[0].0, 12);
        assert_eq!(pkts[0].1.len(), 64);
        assert_eq!(pkts[0].1[2], 1); // moreData = 1
        assert_eq!(pkts[1].0, 6);
        assert_eq!(pkts[1].1.len(), 6 + 12);
        assert_eq!(pkts[1].1[2], 0); // last packet
        assert_eq!(pkts[1].1[5], 12); // chunk length

        // 14 steps = 56 event bytes (events.len() < 58 * 1 -> trailing chunk = 4 bytes)
        let steps_14: Vec<MacroStep> = (0..7)
            .flat_map(|_| [MacroStep::KeyDown("C".into()), MacroStep::KeyUp("C".into())])
            .collect();
        let m14 = Macro {
            name: "m14".into(),
            mode: MacroMode::Once,
            steps: steps_14,
        };
        let pkts14 = build_macro_packets(4, &m14).unwrap();
        assert_eq!(pkts14.len(), 2);
        assert_eq!(pkts14[1].1[2], 0);
        assert_eq!(u16::from_le_bytes([pkts14[1].1[3], pkts14[1].1[4]]), 58);
        assert_eq!(pkts14[1].1[5], 4);
        assert_eq!(pkts14[1].1.len(), 6 + 4);

        // 28 steps = 112 event bytes (events.len() < 58 * 2 -> trailing chunk = 2 bytes)
        let steps_28: Vec<MacroStep> = (0..14)
            .flat_map(|_| [MacroStep::KeyDown("D".into()), MacroStep::KeyUp("D".into())])
            .collect();
        let m28 = Macro {
            name: "m28".into(),
            mode: MacroMode::Once,
            steps: steps_28,
        };
        let pkts28 = build_macro_packets(4, &m28).unwrap();
        assert_eq!(pkts28.len(), 3);
        assert_eq!(pkts28[1].1[2], 1);
        assert_eq!(pkts28[1].1[5], 58);
        assert_eq!(pkts28[2].1[2], 0);
        assert_eq!(u16::from_le_bytes([pkts28[2].1[3], pkts28[2].1[4]]), 116);
        assert_eq!(pkts28[2].1[5], 2);
        assert_eq!(pkts28[2].1.len(), 6 + 2);
    }
}
