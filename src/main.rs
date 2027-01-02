//! mchose: configure MCHOSE mice on Linux.
//!
//! There is no vendor Linux app and libratbag does not know these mice. The
//! protocol was recovered from the M HUB web driver; PROTOCOL.md documents it.

use mchose::buttons::{self, ButtonBinding, ButtonSlot, Macro, MacroMode, MacroStep};
use mchose::device::{self, Family, Mouse};
use mchose::dock::{self, DockDirection, DockMode, MagDock};
use mchose::g3;
use mchose::hidraw::HidRaw;
use mchose::preset::{self, Preset};
use mchose::profile;
use mchose::proto::{self, Config, L7ModelSpec, DPI_STAGES, RATES};
use mchose::v3;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
mchose - configure MCHOSE mice on Linux

  mchose info                    device, firmware, battery, link, dock
  mchose show [--raw]            DPI stages, rate, sensor, buttons, sleep
  mchose devices                 hidraw nodes (mice and MagDock)

  mchose dpi <value>             set the active DPI stage (up to model max)
  mchose dpi <x> --y <y>         set independent X and Y DPI
  mchose dpi <val> --stage N     set stage N (0-5)
  mchose dpi --count <1-6>       set how many DPI stages are enabled
  mchose dpi --list a,b,c,d,e,f  set all six stages at once
  mchose dpi reset               restore factory DPI ladder
  mchose stage <0-5>             switch the active stage
  mchose rate <hz>               125 500 1000 2000 4000 8000 (G3: 125-1000)
  mchose debounce <ms>           key debounce (0-30 ms)
  mchose sleep <minutes>         0 disables sleep

  mchose lod <0.7|1|2>           lift-off distance (0.7 mm on 42K models)
  mchose motion-sync <on|off>
  mchose ripple <on|off>
  mchose angle-snap <on|off>
  mchose game-mode <1|2|3>       1 performance, 2 esports, 3 extreme
  mchose rotate <-30..30|reset>  sensor angle rotation in degrees

  mchose button                  show current button bindings
  mchose button set <slot> <act> remap left|mid|right|forward|back
  mchose button reset [slot|all] restore one or all buttons

  mchose macro list|show|create|delete|export|import|bind

  mchose light [show]            show MagDock / wired dock RGB state
  mchose light on|off            toggle dock lighting
  mchose light mode <name>       static|breath|twinkle|cycle|flow (or mouse modes)
  mchose light color <#RRGGBB>   set RGB color
  mchose light brightness <n>    1-5 (MagDock) or 0-100 (wired dock)
  mchose light speed <n>         1-5 (MagDock) or 0-2 (wired dock)
  mchose light direction <cw|ccw>
  mchose light battery [--low N] [--brightness 1-5] [--watch [S]] [--off-when-offline]
  mchose light reset             reset dock lighting

  mchose profile                 list the 3 onboard slots and local profiles
  mchose profile <0-2>           switch the active onboard slot
  mchose profile rename <0-2> <name>
  mchose profile save <name>     save current mouse config locally (JSON)
  mchose profile load <name> [--slot 0-2]
  mchose profile delete <name>
  mchose profile export <name> <file>
  mchose profile import <file>

  mchose backup [file]           save the config block
  mchose restore <file>          write a saved config block back
  mchose factory-reset --yes [--dock]

  mchose preset                  list the presets, mark the one in effect
  mchose preset cs               competitive Counter-Strike
  mchose preset desk             a day at the desk
  mchose preset save <name>      keep the current settings under a name

  mchose log [lines]             the last frames sent and received
  mchose raw <11|12> <hex...>    send one frame, print the reply

Options: --device /dev/hidrawN   skip autodetection
         --dock / --mouse        pick lighting target when both exist
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mchose: {e}");
            ExitCode::FAILURE
        }
    }
}

type R = Result<(), String>;

fn run(args: &[String]) -> R {
    let mut args: Vec<String> = args.to_vec();
    let explicit = take_option(&mut args, "--device");
    let raw_flag = take_flag(&mut args, "--raw");
    let yes_flag = take_flag(&mut args, "--yes");
    let dock_flag = take_flag(&mut args, "--dock");
    let mouse_flag = take_flag(&mut args, "--mouse");
    let stage_opt = take_option(&mut args, "--stage");
    let slot_opt = take_option(&mut args, "--slot");
    let y_opt = take_option(&mut args, "--y");
    let count_opt = take_option(&mut args, "--count");
    let list_opt = take_option(&mut args, "--list");
    let mode_opt = take_option(&mut args, "--mode");
    let low_opt = take_option(&mut args, "--low");
    let brightness_opt = take_option(&mut args, "--brightness");
    let interval_opt = take_option(&mut args, "--interval");
    let off_when_offline = take_flag(&mut args, "--off-when-offline");
    let watch_secs = take_watch_opt(&mut args, interval_opt.as_deref())?;

    let command = args.first().map(String::as_str).unwrap_or("info");
    if matches!(command, "-h" | "--help" | "help") {
        print!("{USAGE}");
        return Ok(());
    }
    if command == "devices" {
        return devices();
    }
    if command == "log" {
        let text = fs::read_to_string(mchose::log::path()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let n = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(60usize);
        for line in lines.iter().rev().take(n).rev() {
            println!("{line}");
        }
        return Ok(());
    }
    // `mchose light battery` reads mouse battery (L7, G3, or V3) and syncs dock LED.
    if command == "light" && args.get(1).map(String::as_str) == Some("battery") {
        let low = match low_opt {
            Some(s) => s.parse::<u8>().map_err(|_| "--low takes 0-100")?.min(100),
            None => 10,
        };
        let brightness = match brightness_opt {
            Some(s) => {
                let b = s.parse::<u8>().map_err(|_| "--brightness takes 1-5")?;
                if !(1..=5).contains(&b) {
                    return Err("--brightness takes 1-5".into());
                }
                Some(b)
            }
            None => None,
        };
        return run_light_battery(
            explicit.as_deref(),
            mouse_flag,
            dock_flag,
            low,
            brightness,
            watch_secs,
            off_when_offline,
        );
    }
    // Commands that can run against MagDock alone when no mouse flag is set.
    if command == "light" && !mouse_flag {
        if let Ok(dock) = MagDock::open() {
            return run_magdock_light(&dock, &args[1..]);
        }
        if dock_flag {
            return Err("no MCHOSE MagDock found".into());
        }
    }
    if command == "macro" {
        if matches!(
            args.get(1).map(String::as_str),
            Some("list" | "show" | "create" | "delete" | "export" | "import")
        ) {
            return run_macro_offline(&args[1..], mode_opt.as_deref());
        }
    }

    let mouse = open_device(explicit.as_deref())?;
    match mouse.family {
        Family::G3 => return run_g3(&mouse, command, &args, raw_flag, stage_opt, list_opt),
        Family::V3 => return run_v3(&mouse, command, &args, raw_flag, stage_opt, list_opt),
        Family::L7 => {}
    }
    let dev = &mouse.dev;
    let id = proto::identity(dev).map_err(io)?;
    let spec = proto::model_spec(id.pid, &mouse.name);

    match command {
        "info" => info(&mouse, &id, spec),
        "show" => show(dev, spec, raw_flag),
        "dpi" => {
            if args.get(1).map(String::as_str) == Some("reset") {
                dpi_reset(dev, spec)
            } else if let Some(list) = list_opt {
                dpi_list(dev, spec, &list)
            } else if let Some(count_str) = count_opt {
                let count: u8 = count_str
                    .parse()
                    .map_err(|_| "--count takes 1-6")?;
                dpi_count(dev, count)
            } else {
                let value: u16 = num(args.get(1), "dpi <value>")?;
                let y_val = match y_opt {
                    Some(s) => Some(s.parse::<u16>().map_err(|_| "--y takes a DPI value")?),
                    None => None,
                };
                let stage = match stage_opt {
                    Some(s) => Some(s.parse::<u8>().map_err(|_| "--stage takes 0-5")?),
                    None => None,
                };
                dpi(dev, spec, value, y_val, stage)
            }
        }
        "stage" => stage(dev, num(args.get(1), "stage <0-5>")?),
        "rate" => rate(dev, spec, num(args.get(1), "rate <hz>")?),
        "debounce" => debounce(dev, num(args.get(1), "debounce <ms>")?),
        "sleep" => sleep_minutes(dev, num(args.get(1), "sleep <minutes>")?),
        "profile" => run_profile(dev, spec, &args[1..], slot_opt.as_deref()),
        "lod" => {
            let raw = args.get(1).ok_or("usage: mchose lod <0.7|1|2>")?;
            let wire = spec.lod.parse_mm(raw)?;
            backup_once(dev)?;
            proto::set_sensor_settings(dev, wire, None, None, None, None, None).map_err(io)?;
            println!("lift-off distance {}", spec.lod.wire_label(wire));
            Ok(())
        }
        "motion-sync" => {
            let on = onoff(args.get(1))? == 1;
            backup_once(dev)?;
            let c = Config::read(dev).map_err(io)?;
            proto::set_sensor_settings(dev, c.lod_wire(), None, None, Some(on), None, None)
                .map_err(io)?;
            println!("motion sync {}", onoff_str(on));
            Ok(())
        }
        "ripple" => {
            let on = onoff(args.get(1))? == 1;
            backup_once(dev)?;
            let c = Config::read(dev).map_err(io)?;
            proto::set_sensor_settings(dev, c.lod_wire(), Some(on), None, None, None, None)
                .map_err(io)?;
            println!("ripple control {}", onoff_str(on));
            Ok(())
        }
        "angle-snap" => {
            let on = onoff(args.get(1))? == 1;
            backup_once(dev)?;
            let c = Config::read(dev).map_err(io)?;
            proto::set_sensor_settings(dev, c.lod_wire(), None, Some(on), None, None, None)
                .map_err(io)?;
            println!("angle snapping {}", onoff_str(on));
            Ok(())
        }
        "game-mode" => {
            let raw = args.get(1).ok_or("usage: mchose game-mode <1|2|3|performance|esports|extreme>")?;
            let mode = proto::parse_game_mode(raw)?;
            let fw = proto::version_string(dev).unwrap_or_default();
            let max_gm = spec.max_game_mode(&fw);
            if mode > max_gm {
                let min_fw = spec.min_three_mode_fw.unwrap_or("newer");
                return Err(format!(
                    "{} firmware {} supports game modes 1 (performance) and 2 (esports); mode 3 (extreme) requires firmware >= {}",
                    spec.name,
                    if fw.is_empty() { "unknown" } else { fw.as_str() },
                    min_fw
                ));
            }
            backup_once(dev)?;
            proto::set_game_mode(dev, mode).map_err(io)?;
            println!("game mode {} ({})", mode, proto::game_mode_name(mode));
            Ok(())
        }
        "rotate" => {
            let raw = args.get(1).ok_or("usage: mchose rotate <-30..30|reset>")?;
            let deg: i8 = if raw == "reset" {
                0
            } else {
                raw.parse::<i8>().map_err(|_| "rotate takes -30 to 30 (degrees)")?
            };
            if !(-30..=30).contains(&deg) {
                return Err("rotate takes -30 to 30 (degrees)".into());
            }
            backup_once(dev)?;
            proto::set_rotation(dev, deg).map_err(io)?;
            println!("sensor rotation {deg}°");
            Ok(())
        }
        "button" => run_button(dev, &args[1..]),
        "macro" => run_macro_online(dev, &args[1..], mode_opt.as_deref()),
        "light" => run_mouse_light(dev, &args[1..]),
        "factory-reset" => {
            if !yes_flag {
                return Err("factory-reset wipes the active onboard profile. Re-run with --yes to confirm.".into());
            }
            backup_once(dev)?;
            if dock_flag {
                if let Ok(dock) = MagDock::open() {
                    dock.reset().map_err(io)?;
                    println!("MagDock lighting reset");
                }
            }
            proto::factory_reset(dev).map_err(io)?;
            println!("active onboard profile reset to factory defaults");
            Ok(())
        }
        "backup" => backup(dev, args.get(1).map(PathBuf::from)),
        "restore" => restore(dev, args.get(1).ok_or("usage: mchose restore <file>")?),
        "preset" => match args.get(1).map(String::as_str) {
            None => list_presets(dev, spec),
            Some("save") => {
                let name = args.get(2).ok_or("usage: mchose preset save <name>")?;
                let now = preset::current(dev).map_err(io)?;
                preset::save(name, &now).map_err(io)?;
                println!("saved preset {name:?} to {}", preset::path().display());
                Ok(())
            }
            Some(name) => {
                let p = preset::get(name)
                    .ok_or_else(|| format!("no preset {name:?}. Try: mchose preset"))?;
                let fw = proto::version_string(dev).unwrap_or_default();
                let max_gm = spec.max_game_mode(&fw);
                backup_once(dev)?;
                preset::apply_with_max_game_mode(dev, &p, max_gm).map_err(io)?;
                println!("{name}");
                describe(&p, "  ");
                Ok(())
            }
        },
        "raw" => raw(dev, &args[1..]),
        other => Err(format!("unknown command {other:?}, try --help")),
    }
}

// ------------------------------------------------------------------ device

fn devices() -> R {
    let found = mchose::device::candidates().map_err(io)?;
    let docks = mchose::device::dock_candidates().unwrap_or_default();
    if found.is_empty() && docks.is_empty() {
        println!("no MCHOSE configuration interface found");
        return Ok(());
    }
    for n in found {
        let family = device::family_of(&n).label();
        println!(
            "{}  {:04x}:{:04x}  {}  [{family}]",
            n.dev.display(),
            n.vid,
            n.pid,
            n.name
        );
    }
    for n in docks {
        println!(
            "{}  {:04x}:{:04x}  {}  [Dock]",
            n.dev.display(),
            n.vid,
            n.pid,
            n.name
        );
    }
    Ok(())
}

fn open_device(explicit: Option<&str>) -> Result<Mouse, String> {
    if let Some(path) = explicit {
        return mchose::device::open_path(std::path::Path::new(path)).map_err(|e| open_hint(path, e));
    }
    mchose::device::open().map_err(io)
}

fn open_hint(path: &str, e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "cannot open {path}: permission denied.\n\
             Install the udev rule once, then replug:\n  \
             sudo cp 70-mchose.rules /etc/udev/rules.d/ && sudo udevadm control --reload && sudo udevadm trigger"
        )
    } else {
        format!("cannot open {path}: {e}")
    }
}

// ----------------------------------------------------------------- reading

fn info(mouse: &Mouse, id: &proto::Identity, spec: L7ModelSpec) -> R {
    let dev = &mouse.dev;
    let version = proto::version_string(dev).unwrap_or_default();
    let rx_version = if id.connect_mode == 1 {
        proto::receiver_version_string(dev).unwrap_or_default()
    } else {
        String::new()
    };
    println!("model       {}", spec.name);
    println!("device      {:04x}:{:04x} (usb {:04x}:{:04x})", id.vid, id.pid, mouse.vid, mouse.pid);
    if version.is_empty() {
        println!("firmware    {:#010x}", id.firmware);
    } else if !rx_version.is_empty() {
        println!("firmware    {version} (receiver {rx_version})");
    } else {
        println!("firmware    {version}");
    }
    println!(
        "link        {} ({})",
        link_name(id.connect_mode),
        if id.connected { "online" } else { "offline" }
    );
    println!(
        "battery     {} %{}",
        id.battery,
        if id.charging != 0 { ", charging" } else { "" }
    );
    println!("sensor max  {} dpi, LOD {}", spec.dpi_max, spec.lod.labels().join(" / "));
    if let Ok(dock) = MagDock::open() {
        if let Ok(s) = dock.read_state() {
            println!(
                "dock        MCHOSE MagDock (FW {}, light {} / {})",
                s.firmware,
                if s.enabled { "on" } else { "off" },
                s.mode
            );
        }
    }
    Ok(())
}

fn link_name(mode: u8) -> &'static str {
    match mode {
        0 => "wired",
        1 => "2.4 GHz",
        2 => "bluetooth",
        _ => "unknown",
    }
}

fn show(dev: &HidRaw, spec: L7ModelSpec, raw_flag: bool) -> R {
    let c = Config::read(dev).map_err(io)?;
    let pname = proto::read_profile_name(dev, c.profile()).unwrap_or_default();
    let active = c.wireless_dpi_stage() as usize;
    if pname.is_empty() {
        println!("profile     {}", c.profile());
    } else {
        println!("profile     {} ({pname})", c.profile());
    }
    println!("stages      {} enabled", c.enabled_stages());
    for s in 0..DPI_STAGES {
        let mark = if s == active { "*" } else { " " };
        let y = c.dpi_y(s);
        let axis = if y != 0 && y != c.dpi(s) { format!("  (Y {y})") } else { String::new() };
        println!("  {mark} {s}       {} dpi{axis}", c.dpi(s));
    }
    println!(
        "rate        {} (wired), {} (wireless)",
        rate_name(c.wired_rate_index()),
        rate_name(c.wireless_rate_index())
    );
    println!("debounce    {} ms", c.debounce_ms());
    println!(
        "sleep       {}",
        if c.sleep_minutes() == 0 { "off".to_string() } else { format!("{} min", c.sleep_minutes()) }
    );
    let (ripple, angle_snap, motion_sync) = c.perf_flags();
    println!("ripple      {}", onoff_str(ripple));
    println!("angle snap  {}", onoff_str(angle_snap));
    println!("motion sync {}", onoff_str(motion_sync));
    let gm = c.sensor_game_mode();
    println!("game mode   {} ({})", gm, proto::game_mode_name(gm));
    println!("lod         {}", spec.lod.wire_label(c.lod_wire()));
    println!("rotate      {}°", c.rotate_deg());
    println!("sensor      {:#04x}", c.sensor());
    let btns = buttons::buttons_from_config(&c, Some(dev));
    println!("buttons");
    for slot in ButtonSlot::ALL {
        println!(
            "  {:<8}  {}",
            slot.cli_name(),
            btns[slot.index()].label_for(slot)
        );
    }
    if raw_flag {
        println!("\nraw config  {}", proto::hex(&c.body));
    }
    Ok(())
}

fn rate_name(index: u8) -> String {
    RATES
        .get(index as usize)
        .map(|hz| format!("{hz} Hz"))
        .unwrap_or_else(|| format!("index {index}"))
}

// ----------------------------------------------------------------- writing

/// Read, change, write back, then read again and confirm it landed.
fn edit<F: Fn(&mut Config)>(dev: &HidRaw, change: F) -> Result<Config, String> {
    backup_once(dev)?;
    let mut c = Config::read(dev).map_err(io)?;
    change(&mut c);
    c.write(dev).map_err(io)?;
    proto::confirm(dev, &c).map_err(io)
}

fn dpi(dev: &HidRaw, spec: L7ModelSpec, value: u16, y_value: Option<u16>, stage: Option<u8>) -> R {
    check_dpi(spec, value)?;
    if let Some(yv) = y_value {
        check_dpi(spec, yv)?;
    }
    let current = Config::read(dev).map_err(io)?;
    let target = stage.unwrap_or(current.wireless_dpi_stage()) as usize;
    if target >= DPI_STAGES {
        return Err(format!("stage must be 0-{}", DPI_STAGES - 1));
    }
    backup_once(dev)?;
    let mut xs = current.dpi_all();
    let mut ys = current.dpi_y_all();
    xs[target] = value;
    ys[target] = y_value.unwrap_or(value);
    if current.supports_xy_dpi() {
        proto::set_dpi_xy(dev, current.wireless_dpi_stage(), current.enabled_stages(), &xs, &ys)
            .map_err(io)?;
    } else {
        edit(dev, |c| c.set_dpi_xy(target, value, y_value.unwrap_or(value)))?;
    }
    if let Some(yv) = y_value.filter(|&y| y != value) {
        println!("stage {target} set to X {value} / Y {yv} dpi");
    } else {
        println!("stage {target} set to {value} dpi");
    }
    Ok(())
}

fn dpi_count(dev: &HidRaw, count: u8) -> R {
    if !(1..=DPI_STAGES as u8).contains(&count) {
        return Err(format!("--count must be 1-{DPI_STAGES}"));
    }
    backup_once(dev)?;
    let c = Config::read(dev).map_err(io)?;
    let active = c.wireless_dpi_stage().min(count - 1);
    proto::set_dpi_xy(dev, active, count, &c.dpi_all(), &c.dpi_y_all()).map_err(io)?;
    println!("enabled DPI stages: {count}");
    Ok(())
}

fn dpi_reset(dev: &HidRaw, spec: L7ModelSpec) -> R {
    backup_once(dev)?;
    let d = spec.default_dpi;
    proto::set_dpi_xy(dev, 2, DPI_STAGES as u8, &d, &d).map_err(io)?;
    println!(
        "DPI restored to defaults: {}",
        d.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")
    );
    Ok(())
}

fn dpi_list(dev: &HidRaw, spec: L7ModelSpec, list: &str) -> R {
    let values: Vec<u16> = list
        .split(',')
        .map(|v| v.trim().parse::<u16>().map_err(|_| format!("{v:?} is not a DPI value")))
        .collect::<Result<_, _>>()?;
    if values.len() != DPI_STAGES {
        return Err(format!("--list takes exactly {DPI_STAGES} comma-separated values"));
    }
    for v in &values {
        check_dpi(spec, *v)?;
    }
    let mut arr = [0u16; DPI_STAGES];
    arr.copy_from_slice(&values);
    backup_once(dev)?;
    let c = Config::read(dev).map_err(io)?;
    proto::set_dpi_xy(dev, c.wireless_dpi_stage(), DPI_STAGES as u8, &arr, &arr).map_err(io)?;
    println!(
        "stages set to {}",
        values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")
    );
    Ok(())
}

fn check_dpi(spec: L7ModelSpec, value: u16) -> R {
    if value < proto::DPI_MIN || value > spec.dpi_max {
        return Err(format!(
            "{value} dpi is outside the sensor range ({} to {})",
            proto::DPI_MIN,
            spec.dpi_max
        ));
    }
    if value % 50 != 0 {
        return Err(format!("{value} dpi is not a multiple of 50"));
    }
    Ok(())
}

fn stage(dev: &HidRaw, n: u8) -> R {
    if n as usize >= DPI_STAGES {
        return Err(format!("stage must be 0-{}", DPI_STAGES - 1));
    }
    let c = edit(dev, |c| c.set_dpi_stage(n))?;
    println!("active stage {n} ({} dpi)", c.dpi(n as usize));
    Ok(())
}

fn rate(dev: &HidRaw, spec: L7ModelSpec, hz: u32) -> R {
    let index = spec
        .rates
        .iter()
        .position(|r| *r == hz)
        .ok_or_else(|| {
            let list = spec
                .rates
                .iter()
                .map(|r| r.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!("rate must be one of {list}")
        })? as u8;
    backup_once(dev)?;
    proto::set_report_rate(dev, index, index).map_err(io)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    let c = Config::read(dev).map_err(io)?;
    if c.wired_rate_index() != index && c.wireless_rate_index() != index {
        return Err(format!(
            "the mouse did not take {hz} Hz (it still reports {} wired, {} wireless)",
            rate_name(c.wired_rate_index()),
            rate_name(c.wireless_rate_index())
        ));
    }
    println!("report rate {hz} Hz");
    Ok(())
}

fn debounce(dev: &HidRaw, ms: u8) -> R {
    if ms > 30 {
        return Err("debounce is 0 to 30 ms".into());
    }
    backup_once(dev)?;
    proto::set_debounce(dev, ms).map_err(io)?;
    println!("debounce {ms} ms");
    Ok(())
}

fn sleep_minutes(dev: &HidRaw, minutes: u8) -> R {
    if minutes > 100 {
        return Err("sleep is 0 to 100 minutes, 0 disables".into());
    }
    backup_once(dev)?;
    proto::set_sleep(dev, minutes).map_err(io)?;
    if minutes == 0 {
        println!("sleep disabled");
    } else {
        println!("sleep after {minutes} min");
    }
    Ok(())
}

// ----------------------------------------------------------------- buttons

fn run_button(dev: &HidRaw, args: &[String]) -> R {
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" | "show" => {
            let c = Config::read(dev).map_err(io)?;
            let btns = buttons::buttons_from_config(&c, Some(dev));
            for slot in ButtonSlot::ALL {
                println!(
                    "{:<8}  {}",
                    slot.cli_name(),
                    btns[slot.index()].label_for(slot)
                );
            }
            Ok(())
        }
        "set" => {
            let slot_str = args.get(1).ok_or("usage: mchose button set <slot> <action>")?;
            let act_str = args.get(2).ok_or("usage: mchose button set <slot> <action>")?;
            let slot = ButtonSlot::parse(slot_str)?;
            let binding = ButtonBinding::parse_cli(act_str)?;
            backup_once(dev)?;
            match binding {
                ButtonBinding::Macro(name) => {
                    let m = buttons::load_macro(&name).map_err(io)?;
                    buttons::upload_macro(dev, slot, &m).map_err(io)?;
                    println!("{} -> macro {:?}", slot.cli_name(), m.name);
                }
                other => {
                    buttons::set_button(dev, slot, &other).map_err(io)?;
                    println!("{} -> {}", slot.cli_name(), other.label_for(slot));
                }
            }
            Ok(())
        }
        "reset" => {
            backup_once(dev)?;
            match args.get(1).map(String::as_str).unwrap_or("all") {
                "all" => {
                    proto::reset_buttons(dev).map_err(io)?;
                    println!("all buttons reset to defaults");
                    Ok(())
                }
                slot_str => {
                    let slot = ButtonSlot::parse(slot_str)?;
                    buttons::set_button(dev, slot, &ButtonBinding::Default).map_err(io)?;
                    println!("{} reset to default", slot.cli_name());
                    Ok(())
                }
            }
        }
        other => Err(format!("unknown button subcommand {other:?} (list, set, reset)")),
    }
}

// ------------------------------------------------------------------ macros

fn run_macro_offline(args: &[String], mode_opt: Option<&str>) -> R {
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" => {
            let list = buttons::list_macros();
            if list.is_empty() {
                println!("no saved macros in {}", buttons::macros_dir().display());
                return Ok(());
            }
            for m in list {
                println!("{:<20}  mode={:<10}  steps={}", m.name, m.mode, m.steps.len());
            }
            Ok(())
        }
        "show" => {
            let name = args.get(1).ok_or("usage: mchose macro show <name>")?;
            let m = buttons::load_macro(name).map_err(io)?;
            println!("{}", serde_json::to_string_pretty(&m).unwrap_or_default());
            Ok(())
        }
        "create" => {
            let name = args
                .get(1)
                .ok_or("usage: mchose macro create <name> [--mode once|hold|toggle|repeat:N] <steps...>")?;
            let mode = match mode_opt {
                Some(s) => MacroMode::parse(s)?,
                None => MacroMode::Once,
            };
            let mut steps = Vec::new();
            for tok in &args[2..] {
                steps.extend(MacroStep::parse_cli(tok)?);
            }
            if steps.is_empty() {
                return Err("provide at least one macro step (e.g. tap:F delay:50 tap:G)".into());
            }
            let m = Macro {
                name: name.clone(),
                mode,
                steps,
            };
            let p = buttons::save_macro(&m).map_err(io)?;
            println!("saved macro {name:?} ({} steps) to {}", m.steps.len(), p.display());
            Ok(())
        }
        "delete" => {
            let name = args.get(1).ok_or("usage: mchose macro delete <name>")?;
            buttons::delete_macro(name).map_err(io)?;
            println!("deleted macro {name:?}");
            Ok(())
        }
        "export" => {
            let name = args.get(1).ok_or("usage: mchose macro export <name> <file>")?;
            let file = args.get(2).ok_or("usage: mchose macro export <name> <file>")?;
            let m = buttons::load_macro(name).map_err(io)?;
            buttons::export_macro(&m, std::path::Path::new(file)).map_err(io)?;
            println!("exported macro {name:?} to {file}");
            Ok(())
        }
        "import" => {
            let file = args.get(1).ok_or("usage: mchose macro import <file>")?;
            let m = buttons::import_macro(std::path::Path::new(file)).map_err(io)?;
            let p = buttons::save_macro(&m).map_err(io)?;
            println!("imported macro {:?} to {}", m.name, p.display());
            Ok(())
        }
        other => Err(format!("unknown macro subcommand {other:?}")),
    }
}

fn run_macro_online(dev: &HidRaw, args: &[String], _mode_opt: Option<&str>) -> R {
    match args.first().map(String::as_str) {
        Some("bind") => {
            let slot_str = args.get(1).ok_or("usage: mchose macro bind <slot> <name>")?;
            let name = args.get(2).ok_or("usage: mchose macro bind <slot> <name>")?;
            let slot = ButtonSlot::parse(slot_str)?;
            let m = buttons::load_macro(name).map_err(io)?;
            backup_once(dev)?;
            buttons::upload_macro(dev, slot, &m).map_err(io)?;
            println!("bound macro {:?} to {}", m.name, slot.cli_name());
            Ok(())
        }
        other => Err(format!("unknown macro subcommand {:?}", other.unwrap_or(""))),
    }
}

// ----------------------------------------------------------------- lighting

fn print_dock_state(s: &dock::DockState) {
    println!("target      MCHOSE MagDock (FW {})", s.firmware);
    println!("power       {}", onoff_str(s.enabled));
    println!("mode        {}", s.mode);
    println!("brightness  {}/5", s.brightness);
    println!("speed       {}/5", s.speed);
    println!("color       {}", dock::format_hex_color(s.color));
    println!("direction   {}", s.direction.cli_name());
}

fn run_magdock_light(dock: &MagDock, args: &[String]) -> R {
    let sub = args.first().map(String::as_str).unwrap_or("show");
    match sub {
        "show" => {
            let s = dock.read_state().map_err(io)?;
            print_dock_state(&s);
            Ok(())
        }
        "on" | "off" => {
            let mut s = dock.read_state().map_err(io)?;
            s.enabled = sub == "on";
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "mode" => {
            let m = DockMode::parse(args.get(1).ok_or("usage: mchose light mode <static|breath|twinkle|cycle|flow>")?)?;
            let mut s = dock.read_state().map_err(io)?;
            s.mode = m;
            s.enabled = true;
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "color" => {
            let c = dock::parse_hex_color(args.get(1).ok_or("usage: mchose light color <#RRGGBB>")?)?;
            let mut s = dock.read_state().map_err(io)?;
            s.color = c;
            s.enabled = true;
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "brightness" => {
            let b: u8 = num(args.get(1), "light brightness <1-5>")?;
            if !(1..=5).contains(&b) {
                return Err("MagDock brightness is 1 to 5".into());
            }
            let mut s = dock.read_state().map_err(io)?;
            s.brightness = b;
            s.enabled = true;
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "speed" => {
            let sp: u8 = num(args.get(1), "light speed <1-5>")?;
            if !(1..=5).contains(&sp) {
                return Err("MagDock speed is 1 to 5".into());
            }
            let mut s = dock.read_state().map_err(io)?;
            s.speed = sp;
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "direction" => {
            let d = DockDirection::parse(args.get(1).ok_or("usage: mchose light direction <cw|ccw>")?)?;
            let mut s = dock.read_state().map_err(io)?;
            s.direction = d;
            let after = dock.write_state(&s).map_err(io)?;
            print_dock_state(&after);
            Ok(())
        }
        "reset" => {
            let after = dock.reset().map_err(io)?;
            println!("MagDock lighting reset");
            print_dock_state(&after);
            Ok(())
        }
        other => Err(format!("unknown light subcommand {other:?}")),
    }
}

fn print_mouse_light_state(l: &proto::MouseLight) {
    println!("target      mouse / wired dock RGB");
    println!("power       {}", onoff_str(l.enable));
    println!("mode        {}", dock::mouse_light_mode_name(l.id));
    println!("brightness  {}/100", l.brightness);
    println!("speed       {}/2", l.speed);
    println!("color       {}", dock::format_hex_color(l.color));
    println!("direction   {}", if l.direction == 0 { "cw" } else { "ccw" });
}

fn run_mouse_light(dev: &HidRaw, args: &[String]) -> R {
    let sub = args.first().map(String::as_str).unwrap_or("show");
    let mut l = proto::read_mouse_light(dev)
        .map_err(|_| "no lighting-capable dock or mouse connected (connect MagDock or K7 wired dock)".to_string())?;
    match sub {
        "show" => {
            print_mouse_light_state(&l);
            return Ok(());
        }
        "on" | "off" => l.enable = sub == "on",
        "mode" => {
            l.id = dock::parse_mouse_light_mode(args.get(1).ok_or("usage: mchose light mode <name>")?)?;
            l.enable = true;
        }
        "color" => {
            let c = dock::parse_hex_color(args.get(1).ok_or("usage: mchose light color <#RRGGBB>")?)?;
            l.color = c;
            l.color2 = c;
            l.enable = true;
        }
        "brightness" => {
            let b: u8 = num(args.get(1), "light brightness <0-100>")?;
            l.brightness = b.min(100);
            l.enable = b > 0;
        }
        "speed" => {
            let sp: u8 = num(args.get(1), "light speed <0-2>")?;
            l.speed = sp.min(2);
        }
        "direction" => {
            let d = DockDirection::parse(args.get(1).ok_or("usage: mchose light direction <cw|ccw>")?)?;
            l.direction = if d == DockDirection::Clockwise { 0 } else { 1 };
        }
        other => return Err(format!("unknown light subcommand {other:?}")),
    }
    proto::write_mouse_light(dev, &l).map_err(io)?;
    print_mouse_light_state(&l);
    Ok(())
}

struct BatteryStatus {
    percent: u8,
    online: bool,
    charging: bool,
}

fn read_mouse_battery(explicit: Option<&str>) -> Result<BatteryStatus, String> {
    let mouse = open_device(explicit)?;
    match mouse.family {
        Family::L7 => {
            let id = proto::identity(&mouse.dev).map_err(io)?;
            Ok(BatteryStatus {
                percent: id.battery,
                online: id.connected,
                charging: id.charging != 0,
            })
        }
        Family::G3 => {
            let wired = mouse.pid == 0x418c;
            let online = wired || g3::online(&mouse.dev).unwrap_or(1) != 0;
            let (percent, charging) = g3::battery(&mouse.dev).map_err(io)?;
            Ok(BatteryStatus {
                percent,
                online,
                charging,
            })
        }
        Family::V3 => {
            let info = v3::info(&mouse.dev).map_err(io)?;
            let wired = !v3::is_dongle(mouse.pid);
            Ok(BatteryStatus {
                percent: info.battery,
                online: wired || info.connect_status != 0 || info.battery > 0,
                charging: info.charging,
            })
        }
    }
}

fn apply_battery_to_magdock(
    dock: &MagDock,
    explicit: Option<&str>,
    low: u8,
    brightness: Option<u8>,
    off_when_offline: bool,
) -> R {
    let cur = dock.read_state().map_err(io)?;
    let status = match read_mouse_battery(explicit) {
        Ok(s) => s,
        Err(e) => {
            if off_when_offline {
                if cur.enabled {
                    let mut off = cur.clone();
                    off.enabled = false;
                    dock.write_state(&off).map_err(io)?;
                    println!("mouse offline ({e}); MagDock LED turned off");
                } else {
                    println!("mouse offline; MagDock LED already off");
                }
                return Ok(());
            }
            return Err(e);
        }
    };
    if !status.online {
        if off_when_offline {
            if cur.enabled {
                let mut off = cur.clone();
                off.enabled = false;
                dock.write_state(&off).map_err(io)?;
                println!("mouse offline; MagDock LED turned off");
            } else {
                println!("mouse offline; MagDock LED already off");
            }
        } else {
            println!("mouse is offline; leaving MagDock LED unchanged");
        }
        return Ok(());
    }
    let target = dock::battery_dock_state(&cur, status.percent, low, brightness);
    let color = dock::format_hex_color(target.color);
    let charge = if status.charging { ", charging" } else { "" };
    if dock::same_visual(&cur, &target) {
        println!(
            "battery {}%{charge} -> MagDock already {} {} (brightness {}/5)",
            status.percent, target.mode, color, target.brightness
        );
        return Ok(());
    }
    let after = dock.write_state(&target).map_err(io)?;
    println!(
        "battery {}%{charge} -> MagDock {} {} (brightness {}/5)",
        status.percent,
        after.mode,
        dock::format_hex_color(after.color),
        after.brightness
    );
    Ok(())
}

fn run_light_battery(
    explicit: Option<&str>,
    mouse_flag: bool,
    dock_flag: bool,
    low: u8,
    brightness: Option<u8>,
    watch_secs: Option<u64>,
    off_when_offline: bool,
) -> R {
    if !mouse_flag {
        if let Ok(dock) = MagDock::open() {
            if let Some(interval) = watch_secs {
                println!("watching mouse battery every {interval}s (low threshold {low}%); Ctrl+C to stop");
                loop {
                    if let Err(e) =
                        apply_battery_to_magdock(&dock, explicit, low, brightness, off_when_offline)
                    {
                        eprintln!("mchose: {e}");
                    }
                    std::thread::sleep(std::time::Duration::from_secs(interval));
                }
            }
            return apply_battery_to_magdock(&dock, explicit, low, brightness, off_when_offline);
        }
        if dock_flag {
            return Err("no MCHOSE MagDock found".into());
        }
    }
    // Fallback: native hardware battery mode (`id = 1`) on wired RGB docks (e.g. K7 Ultra 3837:1001).
    let mouse = open_device(explicit)?;
    if mouse.family != Family::L7 {
        return Err("no MCHOSE MagDock found".into());
    }
    let mut l = proto::read_mouse_light(&mouse.dev)
        .map_err(|_| "no lighting-capable dock or mouse connected (connect MagDock or K7 wired dock)".to_string())?;
    l.enable = true;
    l.id = 1; // battery level mode
    proto::write_mouse_light(&mouse.dev, &l).map_err(io)?;
    print_mouse_light_state(&l);
    Ok(())
}

// ----------------------------------------------------------------- profiles

fn run_profile(dev: &HidRaw, spec: L7ModelSpec, args: &[String], slot_opt: Option<&str>) -> R {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            let c = Config::read(dev).map_err(io)?;
            let names = profile::onboard_names(dev);
            println!("onboard profiles:");
            for (i, n) in names.iter().enumerate() {
                let mark = if i as u8 == c.profile() { "*" } else { " " };
                let label = if n.is_empty() { "(unnamed)" } else { n.as_str() };
                println!("  {mark} {i}  {label}");
            }
            let local = profile::list_profiles();
            if !local.is_empty() {
                println!("\nlocal profiles ({}):", profile::profiles_dir().display());
                for p in local {
                    let stage = (p.active_stage as usize).min(DPI_STAGES - 1);
                    println!("    {}  ({} dpi stage {}, {} Hz)", p.name, p.dpi_x[stage], stage, p.wireless_rate_hz);
                }
            }
            Ok(())
        }
        "rename" => {
            let slot: u8 = num(args.get(1), "profile rename <0-2> <name>")?;
            if slot > 2 {
                return Err("profile slot must be 0, 1 or 2".into());
            }
            let name = args.get(2).ok_or("usage: mchose profile rename <0-2> <name>")?;
            proto::write_profile_name(dev, slot, name).map_err(io)?;
            println!("profile {slot} renamed to {name:?}");
            Ok(())
        }
        "save" => {
            let name = args.get(1).ok_or("usage: mchose profile save <name>")?;
            let p = profile::capture_from_mouse(dev, spec, name).map_err(io)?;
            let path = profile::save_profile(&p).map_err(io)?;
            println!("saved profile {name:?} to {}", path.display());
            Ok(())
        }
        "load" => {
            let name = args.get(1).ok_or("usage: mchose profile load <name> [--slot 0-2]")?;
            let p = profile::load_profile(name).map_err(io)?;
            let slot = match slot_opt {
                Some(s) => s.parse::<u8>().map_err(|_| "--slot takes 0-2")?,
                None => Config::read(dev).map_err(io)?.profile(),
            };
            if slot > 2 {
                return Err("--slot takes 0-2".into());
            }
            backup_once(dev)?;
            profile::apply_to_onboard(dev, spec, slot, &p).map_err(io)?;
            println!("loaded profile {:?} into onboard slot {slot}", p.name);
            Ok(())
        }
        "delete" => {
            let name = args.get(1).ok_or("usage: mchose profile delete <name>")?;
            profile::delete_profile(name).map_err(io)?;
            println!("deleted profile {name:?}");
            Ok(())
        }
        "export" => {
            let name = args.get(1).ok_or("usage: mchose profile export <name> <file>")?;
            let file = args.get(2).ok_or("usage: mchose profile export <name> <file>")?;
            let p = profile::load_profile(name).map_err(io)?;
            profile::export_file(&p, std::path::Path::new(file)).map_err(io)?;
            println!("exported profile {name:?} to {file}");
            Ok(())
        }
        "import" => {
            let file = args.get(1).ok_or("usage: mchose profile import <file>")?;
            let p = profile::import_file(std::path::Path::new(file)).map_err(io)?;
            let path = profile::save_profile(&p).map_err(io)?;
            println!("imported profile {:?} to {}", p.name, path.display());
            Ok(())
        }
        s if matches!(s, "0" | "1" | "2") => {
            let p: u8 = s.parse().unwrap();
            proto::set_profile(dev, p).map_err(io)?;
            println!("profile {p}");
            Ok(())
        }
        other => Err(format!("unknown profile subcommand {other:?}")),
    }
}

// ------------------------------------------------------------------ backup

fn state_dir() -> PathBuf {
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state")
        });
    base.join("mchose")
}

fn backup(dev: &HidRaw, to: Option<PathBuf>) -> R {
    let c = Config::read(dev).map_err(io)?;
    let path = to.unwrap_or_else(|| state_dir().join("config.bin"));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    fs::write(&path, c.body).map_err(io)?;
    println!("saved {}", path.display());
    Ok(())
}

/// Keep one copy of the config as it was before this tool ever wrote to it.
fn backup_once(dev: &HidRaw) -> R {
    let path = state_dir().join("config.original.bin");
    if path.exists() {
        return Ok(());
    }
    let c = Config::read(dev).map_err(io)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    fs::write(&path, c.body).map_err(io)?;
    eprintln!("note: saved the config as it was to {}", path.display());
    Ok(())
}

fn restore(dev: &HidRaw, from: &str) -> R {
    let body = fs::read(from).map_err(io)?;
    if body.len() != 63 {
        return Err(format!("{from} is {} bytes, expected 63", body.len()));
    }
    let mut c = Config::read(dev).map_err(io)?;
    c.body.copy_from_slice(&body);
    c.write(dev).map_err(io)?;
    proto::confirm(dev, &c).map_err(io)?;
    println!("restored from {from}");
    Ok(())
}

// ----------------------------------------------------------------- presets

fn list_presets(dev: &HidRaw, spec: L7ModelSpec) -> R {
    let fw = proto::version_string(dev).unwrap_or_default();
    let max_gm = spec.max_game_mode(&fw);
    let now = preset::current(dev).ok();
    for (name, p) in preset::all() {
        let live = now.as_ref().is_some_and(|n| p.matches_live(n, max_gm));
        println!("{} {name}", if live { "*" } else { " " });
        describe(&p, "    ");
        println!();
    }
    if now.is_none() {
        return Ok(());
    }
    if !preset::all()
        .values()
        .any(|p| now.as_ref().is_some_and(|n| p.matches_live(n, max_gm)))
    {
        println!("  the mouse is on none of these. `mchose preset save <name>` keeps it.");
    }
    Ok(())
}

fn describe(p: &Preset, pad: &str) {
    println!("{pad}{} dpi on stage {}, {} Hz", p.dpi, p.stage, p.rate_hz);
    println!(
        "{pad}lift-off {} mm, motion sync {}, ripple {}, angle snap {}",
        if p.lod == 0 { 1 } else { 2 },
        onoff_str(p.motion_sync),
        onoff_str(p.ripple),
        onoff_str(p.angle_snap)
    );
    println!(
        "{pad}debounce {} ms, sleep {}, game mode {}",
        p.debounce_ms,
        if p.sleep_min == 0 { "off".into() } else { format!("{} min", p.sleep_min) },
        p.game_mode
    );
}

// --------------------------------------------------------------------- raw

fn raw(dev: &HidRaw, args: &[String]) -> R {
    let report = args
        .first()
        .and_then(|v| u8::from_str_radix(v.trim_start_matches("0x"), 16).ok())
        .ok_or("raw <11|12> <hex bytes...>")?;
    let body: Vec<u8> = args[1..]
        .iter()
        .map(|v| u8::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| format!("{v:?} is not a hex byte")))
        .collect::<Result<_, _>>()?;
    if body.is_empty() {
        return Err("give at least the command byte".into());
    }
    match proto::request(dev, report, &body) {
        Ok(reply) => println!("{}", proto::hex(&reply)),
        Err(e) => {
            proto::send(dev, report, &body).map_err(io)?;
            println!("sent, no matching reply ({e})");
        }
    }
    Ok(())
}

// --------------------------------------------------------------- g3 family
//
// Same commands, second wire protocol. The G3 family keeps its whole config
// in one frame (cmd 0x0E/0x0F), so every write is read-change-write-confirm.
// What the G3 V2 does not have (profiles, game mode, motion sync, ripple)
// gets a clear error instead of silently writing L7 frames into the void.

fn run_g3(
    m: &Mouse,
    command: &str,
    args: &[String],
    raw_flag: bool,
    stage_opt: Option<String>,
    list_opt: Option<String>,
) -> R {
    match command {
        "info" => g3_info(m),
        "show" => g3_show(m, raw_flag),
        "dpi" => {
            if let Some(list) = list_opt {
                g3_dpi_list(m, &list)
            } else {
                let value: u16 = num(args.get(1), "dpi <value>")?;
                let stage = match stage_opt {
                    Some(s) => Some(s.parse::<u8>().map_err(|_| "--stage takes 0-5")?),
                    None => None,
                };
                g3_dpi(m, value, stage)
            }
        }
        "stage" => g3_stage(m, num(args.get(1), "stage <0-5>")?),
        "rate" => g3_rate(m, num(args.get(1), "rate <hz>")?),
        "debounce" => g3_debounce(m, num(args.get(1), "debounce <ms>")?),
        "sleep" => g3_sleep(m, num(args.get(1), "sleep <minutes>")?),
        "lod" => {
            let mm: u8 = num(args.get(1), "lod <mm>")?;
            if !(1..=2).contains(&mm) {
                return Err("lod takes 1 or 2 (mm)".into());
            }
            g3_edit(m, |c| c.lod = mm)?;
            println!("lift-off distance {mm} mm");
            Ok(())
        }
        "angle-snap" => {
            let on = onoff(args.get(1))? == 1;
            // Bit 0 of the sensor flags is what the vendor UI calls line
            // correction; same idea as the L7 family's angle snapping.
            g3_edit(m, |c| c.sensor = if on { c.sensor | 1 } else { c.sensor & !1 })?;
            println!("angle snapping {}", onoff_str(on));
            Ok(())
        }
        "backup" => g3_backup(m, args.get(1).map(PathBuf::from)),
        "restore" => g3_restore(m, args.get(1).ok_or("usage: mchose restore <file>")?),
        "preset" => match args.get(1).map(String::as_str) {
            None => g3_list_presets(m),
            Some("save") => Err("preset save is only implemented for the L7 family".into()),
            Some(name) => g3_preset_apply(m, name),
        },
        "button" => g3_button(m, &args[1..]),
        "macro" => g3_macro_online(m, &args[1..]),
        "raw" => g3_raw(m, &args[1..]),
        "profile" | "game-mode" | "motion-sync" | "ripple" => Err(format!(
            "{command} is an L7-family command; this model does not have it"
        )),
        other => Err(format!("unknown command {other:?}, try --help")),
    }
}

/// Read, change, write back, then read again and confirm it landed.
fn g3_edit<F: Fn(&mut g3::Config)>(m: &Mouse, change: F) -> Result<g3::Config, String> {
    if let Some(path) = g3::backup_once(&m.dev).map_err(io)? {
        eprintln!("note: saved the config as it was to {}", path.display());
    }
    g3::edit(m, change).map_err(io)
}

fn g3_info(m: &Mouse) -> R {
    let version = g3::version(&m.dev).unwrap_or_else(|_| "unknown".into());
    println!("device      {:04x}:{:04x}  {}", m.vid, m.pid, m.name);
    println!("firmware    {version}");
    // The G3 V2's wired interface is pid 0x418c; anything else is a dongle.
    if g3::is_wired(m.vid, m.pid) {
        println!("link        wired");
    } else {
        let online = g3::online(&m.dev).map_err(io)?;
        println!(
            "link        2.4 GHz ({})",
            if online != 0 { "online" } else { "offline" }
        );
    }
    let (pct, charging) = g3::battery(&m.dev).map_err(io)?;
    println!("battery     {} %{}", pct, if charging { ", charging" } else { "" });
    Ok(())
}

fn g3_show(m: &Mouse, raw_flag: bool) -> R {
    let c = g3::Config::read(&m.dev).map_err(io)?;
    if c.stub {
        println!("note        this node serves no live config; these are the factory defaults");
    }
    println!("stages      {} enabled", c.dpi_count);
    for s in 0..g3::DPI_STAGES {
        let mark = if s == c.dpi_index as usize { "*" } else { " " };
        println!("  {mark} {s}       {} dpi", c.dpi[s]);
    }
    println!(
        "rate        {}",
        g3::RATES
            .get(c.rate as usize)
            .map(|hz| format!("{hz} Hz"))
            .unwrap_or_else(|| format!("index {}", c.rate))
    );
    println!("debounce    {} ms", c.debounce_ms);
    println!(
        "sleep       {}",
        if c.sleep_min == 0 { "off".to_string() } else { format!("{} min", c.sleep_min) }
    );
    println!("scroll      {}", if c.scroll_reverse { "reversed" } else { "normal" });
    println!("angle snap  {}", onoff_str(c.sensor & 1 != 0));
    println!("highspeed   {}", onoff_str(c.highspeed));
    println!("rotate      {}°", c.angle);
    println!("lod         {} mm", c.lod);
    let macros = buttons::list_macros();
    if let Ok(bindings) = g3::read_bindings(m, &macros) {
        println!("buttons");
        for slot in ButtonSlot::ALL {
            println!(
                "  {:<8}  {}",
                slot.cli_name(),
                bindings[slot.index()].label_for(slot)
            );
        }
    }
    if raw_flag {
        let raw = g3::read_raw(&m.dev).map_err(io)?;
        println!("\nraw config  {}", proto::hex(&raw));
    }
    Ok(())
}

fn g3_check_dpi(value: u16) -> R {
    if !(g3::DPI_MIN..=g3::DPI_MAX).contains(&value) {
        return Err(format!(
            "{value} dpi is outside the sensor range ({} to {})",
            g3::DPI_MIN,
            g3::DPI_MAX
        ));
    }
    Ok(())
}

fn g3_dpi(m: &Mouse, value: u16, stage: Option<u8>) -> R {
    g3_check_dpi(value)?;
    let current = g3::Config::read(&m.dev).map_err(io)?;
    let target = stage.unwrap_or(current.dpi_index) as usize;
    if target >= g3::DPI_STAGES {
        return Err(format!("stage must be 0-{}", g3::DPI_STAGES - 1));
    }
    g3_edit(m, |c| c.dpi[target] = value)?;
    println!("stage {target} set to {value} dpi");
    Ok(())
}

fn g3_dpi_list(m: &Mouse, list: &str) -> R {
    let values: Vec<u16> = list
        .split(',')
        .map(|v| v.trim().parse::<u16>().map_err(|_| format!("{v:?} is not a DPI value")))
        .collect::<Result<_, _>>()?;
    if values.len() != g3::DPI_STAGES {
        return Err(format!("--list takes exactly {} comma-separated values", g3::DPI_STAGES));
    }
    for v in &values {
        g3_check_dpi(*v)?;
    }
    g3_edit(m, |c| {
        c.dpi.copy_from_slice(&values);
        c.dpi_count = g3::DPI_STAGES as u8;
    })?;
    println!("stages set to {}", values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", "));
    Ok(())
}

fn g3_stage(m: &Mouse, n: u8) -> R {
    let current = g3::Config::read(&m.dev).map_err(io)?;
    if n >= current.dpi_count {
        return Err(format!("only stages 0-{} are enabled", current.dpi_count - 1));
    }
    let c = g3_edit(m, |c| c.dpi_index = n)?;
    println!("active stage {n} ({} dpi)", c.dpi[n as usize]);
    Ok(())
}

fn g3_rate(m: &Mouse, hz: u32) -> R {
    let index = g3::RATES
        .iter()
        .position(|r| *r == hz)
        .ok_or_else(|| format!("rate must be one of {}", g3::RATES.map(|r| r.to_string()).join(", ")))?
        as u8;
    g3_edit(m, |c| c.rate = index)?;
    println!("report rate {hz} Hz");
    Ok(())
}

fn g3_debounce(m: &Mouse, ms: u8) -> R {
    if ms > 30 {
        return Err("debounce is 0 to 30 ms".into());
    }
    g3_edit(m, |c| c.debounce_ms = ms)?;
    println!("debounce {ms} ms");
    Ok(())
}

fn g3_sleep(m: &Mouse, minutes: u8) -> R {
    if minutes > 100 {
        return Err("sleep is 0 to 100 minutes, 0 disables".into());
    }
    g3_edit(m, |c| c.sleep_min = minutes)?;
    if minutes == 0 {
        println!("sleep disabled");
    } else {
        println!("sleep after {minutes} min");
    }
    Ok(())
}

fn g3_backup(m: &Mouse, to: Option<PathBuf>) -> R {
    let raw = g3::read_raw(&m.dev).map_err(io)?;
    let path = to.unwrap_or_else(|| state_dir().join("config-g3.bin"));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    fs::write(&path, raw).map_err(io)?;
    println!("saved {}", path.display());
    Ok(())
}

fn g3_restore(m: &Mouse, from: &str) -> R {
    let raw = fs::read(from).map_err(io)?;
    if raw.len() != g3::FRAME {
        return Err(format!("{from} is {} bytes, expected {}", raw.len(), g3::FRAME));
    }
    let c = g3::Config::parse(&raw).map_err(io)?;
    c.write(&m.dev).map_err(io)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    let got = g3::Config::read(&m.dev).map_err(io)?;
    if got != c {
        return Err("the mouse did not take the restored config".into());
    }
    println!("restored from {from}");
    Ok(())
}

/// The L7-only preset fields (game mode, motion sync, ripple) are skipped.
fn g3_preset_apply(m: &Mouse, name: &str) -> R {
    let p = preset::get(name).ok_or_else(|| format!("no preset {name:?}. Try: mchose preset"))?;
    g3_check_dpi(p.dpi)?;
    g3_edit(m, |c| c.apply_preset(&p))?;
    println!("{name}");
    describe(&p, "  ");
    println!("  (game mode, motion sync and ripple are L7-only; left untouched)");
    Ok(())
}

fn g3_list_presets(m: &Mouse) -> R {
    let now = g3::Config::read(&m.dev).map_err(io)?;
    for (name, p) in preset::all() {
        let live = now.matches_preset(&p);
        println!("{} {name}", if live { "*" } else { " " });
        describe(&p, "    ");
        println!();
    }
    Ok(())
}

fn g3_raw(m: &Mouse, args: &[String]) -> R {
    let bytes: Vec<u8> = args
        .iter()
        .map(|v| u8::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| format!("{v:?} is not a hex byte")))
        .collect::<Result<_, _>>()?;
    let (cmd, rest) = bytes.split_first().ok_or("raw <cmd> <hex bytes...>")?;
    if rest.len() > g3::FRAME - 2 {
        return Err(format!("payload too long ({} bytes, max {})", rest.len(), g3::FRAME - 2));
    }
    match g3::request(&m.dev, *cmd, rest) {
        Ok(reply) => println!("{}", proto::hex(&reply)),
        Err(e) => return Err(format!("no matching reply ({e})")),
    }
    Ok(())
}

fn g3_button(m: &Mouse, args: &[String]) -> R {
    let macros = buttons::list_macros();
    match args.first().map(String::as_str).unwrap_or("list") {
        "list" | "show" => {
            let bindings = g3::read_bindings(m, &macros).map_err(io)?;
            for slot in ButtonSlot::ALL {
                println!(
                    "{:<8}  {}",
                    slot.cli_name(),
                    bindings[slot.index()].label_for(slot)
                );
            }
            Ok(())
        }
        "set" => {
            let slot_str = args.get(1).ok_or("usage: mchose button set <slot> <action>")?;
            let act_str = args.get(2).ok_or("usage: mchose button set <slot> <action>")?;
            let slot = ButtonSlot::parse(slot_str)?;
            let binding = ButtonBinding::parse_cli(act_str)?;
            match &binding {
                ButtonBinding::Macro(name) => {
                    g3::bind_macro(m, slot, name).map_err(io)?;
                    println!("{} -> macro {:?}", slot.cli_name(), name);
                }
                other => {
                    g3::set_button(m, slot, other, &macros).map_err(io)?;
                    println!("{} -> {}", slot.cli_name(), other.label_for(slot));
                }
            }
            Ok(())
        }
        "reset" => match args.get(1).map(String::as_str).unwrap_or("all") {
            "all" => {
                g3::reset_all_buttons(m).map_err(io)?;
                println!("all buttons reset to defaults");
                Ok(())
            }
            slot_str => {
                let slot = ButtonSlot::parse(slot_str)?;
                g3::set_button(m, slot, &ButtonBinding::Default, &macros).map_err(io)?;
                println!("{} reset to default", slot.cli_name());
                Ok(())
            }
        },
        other => Err(format!("unknown button subcommand {other:?} (list, set, reset)")),
    }
}

fn g3_macro_online(m: &Mouse, args: &[String]) -> R {
    match args.first().map(String::as_str) {
        Some("bind") => {
            let slot_str = args.get(1).ok_or("usage: mchose macro bind <slot> <name>")?;
            let name = args.get(2).ok_or("usage: mchose macro bind <slot> <name>")?;
            let slot = ButtonSlot::parse(slot_str)?;
            g3::bind_macro(m, slot, name).map_err(io)?;
            println!("bound macro {name:?} to {}", slot.cli_name());
            Ok(())
        }
        Some("list" | "show" | "create" | "delete" | "export" | "import") => {
            Err("macro library subcommands are handled before device access".into())
        }
        other => Err(format!("unknown macro subcommand {:?}", other.unwrap_or(""))),
    }
}

// --------------------------------------------------------------- v3 family
//
// Third wire protocol: 64-byte interrupt reports on report ID 0x4D with
// 16-bit command IDs and an XOR checksum (A7 V3, A7 V3 Ultra+, K7 V2 Ultra+,
// A5 V3, K5, R7 Ultra, V7, G3 V3).

fn run_v3(
    m: &Mouse,
    command: &str,
    args: &[String],
    raw_flag: bool,
    stage_opt: Option<String>,
    list_opt: Option<String>,
) -> R {
    match command {
        "info" => v3_info(m),
        "show" => v3_show(m, raw_flag),
        "dpi" => {
            if let Some(list) = list_opt {
                v3_dpi_list(m, &list)
            } else {
                let value: u16 = num(args.get(1), "dpi <value>")?;
                let stage = match stage_opt {
                    Some(s) => Some(s.parse::<u8>().map_err(|_| "--stage takes 0-5")?),
                    None => None,
                };
                v3_dpi(m, value, stage)
            }
        }
        "stage" => v3_stage(m, num(args.get(1), "stage <0-5>")?),
        "rate" => v3_rate(m, num(args.get(1), "rate <hz>")?),
        "debounce" => v3_debounce(m, num(args.get(1), "debounce <ms>")?),
        "sleep" => v3_sleep(m, num(args.get(1), "sleep <minutes>")?),
        "profile" => {
            let p: u8 = num(args.get(1), "profile <0-2>")?;
            if p > 2 {
                return Err("profile takes 0, 1 or 2".into());
            }
            v3::set_profile(&m.dev, p).map_err(io)?;
            println!("profile {p}");
            Ok(())
        }
        "lod" => {
            let spec = v3::model_spec(m.pid, &m.name);
            let raw = args.get(1).ok_or("usage: mchose lod <mm>")?;
            let index = spec.parse_lod(raw)?;
            v3_backup_once(m)?;
            v3::set_lod(m, index).map_err(io)?;
            println!("lift-off distance {}", spec.lod_label(index));
            Ok(())
        }
        "motion-sync" => {
            let on = onoff(args.get(1))? == 1;
            v3_edit_common(m, |c| {
                let (r, a) = (c.ripple(), c.angle_snap());
                c.set_perf_flags(r, a, on);
            })?;
            println!("motion sync {}", onoff_str(on));
            Ok(())
        }
        "ripple" => {
            let on = onoff(args.get(1))? == 1;
            v3_edit_common(m, |c| {
                let (a, ms) = (c.angle_snap(), c.motion_sync());
                c.set_perf_flags(on, a, ms);
            })?;
            println!("ripple control {}", onoff_str(on));
            Ok(())
        }
        "angle-snap" => {
            let on = onoff(args.get(1))? == 1;
            v3_edit_common(m, |c| {
                let (r, ms) = (c.ripple(), c.motion_sync());
                c.set_perf_flags(r, on, ms);
            })?;
            println!("angle snapping {}", onoff_str(on));
            Ok(())
        }
        "game-mode" => {
            let mode: u8 = num(args.get(1), "game-mode <1|2|3>")?;
            if !(1..=3).contains(&mode) {
                return Err("game-mode takes 1, 2 or 3".into());
            }
            v3_edit_common(m, |c| c.set_game_mode(mode))?;
            println!("game mode {mode}");
            Ok(())
        }
        "backup" => v3_backup(m, args.get(1).map(PathBuf::from)),
        "restore" => v3_restore(m, args.get(1).ok_or("usage: mchose restore <file>")?),
        "preset" => match args.get(1).map(String::as_str) {
            None => v3_list_presets(m),
            Some("save") => {
                let name = args.get(2).ok_or("usage: mchose preset save <name>")?;
                let now = v3_current_preset(m)?;
                preset::save(name, &now).map_err(io)?;
                println!("saved preset {name:?} to {}", preset::path().display());
                Ok(())
            }
            Some(name) => v3_preset_apply(m, name),
        },
        "raw" => v3_raw(m, &args[1..]),
        other => Err(format!("unknown command {other:?}, try --help")),
    }
}

fn v3_backup_once(m: &Mouse) -> R {
    if let Some(path) = v3::backup_once(m).map_err(io)? {
        eprintln!("note: saved the config as it was to {}", path.display());
    }
    Ok(())
}

fn v3_edit_common<F: Fn(&mut v3::CommonConfig)>(m: &Mouse, change: F) -> Result<v3::CommonConfig, String> {
    v3_backup_once(m)?;
    v3::edit_common(m, change).map_err(io)
}

fn v3_edit_dpi<F: Fn(&mut v3::DpiConfig)>(m: &Mouse, change: F) -> Result<v3::DpiConfig, String> {
    v3_backup_once(m)?;
    v3::edit_dpi(m, change).map_err(io)
}

fn v3_info(m: &Mouse) -> R {
    let info = v3::info(&m.dev).map_err(io)?;
    let mouse_ver = v3::version(&m.dev, 0).ok();
    let dongle_ver = if v3::is_dongle(m.pid) {
        v3::version(&m.dev, 1).ok()
    } else {
        None
    };
    println!("device      {:04x}:{:04x}  {}", m.vid, m.pid, m.name);
    match (mouse_ver, dongle_ver) {
        (Some(mv), Some(dv)) => println!("firmware    V{mv} (receiver V{dv})"),
        (Some(mv), None) => println!("firmware    V{mv}"),
        (None, Some(dv)) => println!("firmware    receiver V{dv}"),
        (None, None) => println!("firmware    unknown"),
    }
    if v3::is_dongle(m.pid) {
        println!(
            "link        2.4 GHz ({})",
            if info.connect_status != 0 || info.battery > 0 { "online" } else { "offline" }
        );
    } else {
        println!("link        wired");
    }
    println!(
        "battery     {} %{}",
        info.battery,
        if info.charging { ", charging" } else { "" }
    );
    Ok(())
}

fn v3_show(m: &Mouse, raw_flag: bool) -> R {
    let spec = v3::model_spec(m.pid, &m.name);
    let full = v3::FullConfig::read(m).map_err(io)?;
    let c = &full.common;
    let d = &full.dpi;
    let rate_str = |idx: u8| {
        spec.rates
            .get(idx as usize)
            .map(|hz| format!("{hz} Hz"))
            .unwrap_or_else(|| format!("index {idx}"))
    };
    println!("profile     {}", c.profile_index);
    println!("stages      {} enabled", d.dpi_count);
    for s in 0..v3::DPI_STAGES {
        let mark = if s == d.dpi_index as usize { "*" } else { " " };
        let axis = if d.has_y && d.dpi_y[s] != d.dpi[s] {
            format!("  (Y {})", d.dpi_y[s])
        } else {
            String::new()
        };
        println!("  {mark} {s}       {} dpi{axis}", d.dpi[s]);
    }
    println!(
        "rate        {} (wired), {} (wireless)",
        rate_str(c.usb_rate),
        rate_str(c.wireless_rate)
    );
    if c.left_debounce_ms == c.right_debounce_ms {
        println!("debounce    {} ms", c.left_debounce_ms);
    } else {
        println!("debounce    {} ms (left), {} ms (right)", c.left_debounce_ms, c.right_debounce_ms);
    }
    println!(
        "sleep       {}",
        if c.effective_sleep_min() == 0 {
            "off".to_string()
        } else {
            format!("{} min", c.effective_sleep_min())
        }
    );
    println!("ripple      {}", onoff_str(c.ripple()));
    println!("angle snap  {}", onoff_str(c.angle_snap()));
    println!("motion sync {}", onoff_str(c.motion_sync()));
    println!("game mode   {}", c.game_mode());
    println!("lod         {}", spec.lod_label(full.lod_index));
    println!("rotate      {}°", (c.rotate_val as i16) * 4);
    println!("sensor      {:#04x}", c.sensor);
    if raw_flag {
        println!("\nraw config  {}", proto::hex(&full.to_bytes()));
    }
    Ok(())
}

fn v3_check_dpi(m: &Mouse, value: u16) -> R {
    let spec = v3::model_spec(m.pid, &m.name);
    if !(v3::DPI_MIN..=spec.dpi_max).contains(&value) {
        return Err(format!(
            "{value} dpi is outside the sensor range ({} to {})",
            v3::DPI_MIN,
            spec.dpi_max
        ));
    }
    Ok(())
}

fn v3_dpi(m: &Mouse, value: u16, stage: Option<u8>) -> R {
    v3_check_dpi(m, value)?;
    let common = v3::CommonConfig::read(&m.dev).map_err(io)?;
    let current = v3::DpiConfig::read(&m.dev, common.profile_index).map_err(io)?;
    let target = stage.unwrap_or(current.dpi_index) as usize;
    if target >= v3::DPI_STAGES {
        return Err(format!("stage must be 0-{}", v3::DPI_STAGES - 1));
    }
    v3_edit_dpi(m, |d| {
        d.dpi[target] = value;
        d.dpi_y[target] = value;
    })?;
    println!("stage {target} set to {value} dpi");
    Ok(())
}

fn v3_dpi_list(m: &Mouse, list: &str) -> R {
    let values: Vec<u16> = list
        .split(',')
        .map(|v| v.trim().parse::<u16>().map_err(|_| format!("{v:?} is not a DPI value")))
        .collect::<Result<_, _>>()?;
    if values.len() != v3::DPI_STAGES {
        return Err(format!("--list takes exactly {} comma-separated values", v3::DPI_STAGES));
    }
    for v in &values {
        v3_check_dpi(m, *v)?;
    }
    v3_edit_dpi(m, |d| {
        d.dpi.copy_from_slice(&values);
        d.dpi_y.copy_from_slice(&values);
        d.dpi_count = v3::DPI_STAGES as u8;
    })?;
    println!("stages set to {}", values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", "));
    Ok(())
}

fn v3_stage(m: &Mouse, n: u8) -> R {
    let common = v3::CommonConfig::read(&m.dev).map_err(io)?;
    let current = v3::DpiConfig::read(&m.dev, common.profile_index).map_err(io)?;
    if n >= current.dpi_count {
        return Err(format!("only stages 0-{} are enabled", current.dpi_count - 1));
    }
    let d = v3_edit_dpi(m, |d| d.dpi_index = n)?;
    let _ = v3::edit_common(m, |c| c.dpi_index = n);
    println!("active stage {n} ({} dpi)", d.dpi[n as usize]);
    Ok(())
}

fn v3_rate(m: &Mouse, hz: u32) -> R {
    let spec = v3::model_spec(m.pid, &m.name);
    let index = spec
        .rates
        .iter()
        .position(|&r| r == hz)
        .ok_or_else(|| {
            let list = spec.rates.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(", ");
            format!("rate must be one of {list}")
        })? as u8;
    v3_edit_common(m, |c| {
        c.usb_rate = index;
        c.wireless_rate = index;
    })?;
    println!("report rate {hz} Hz");
    Ok(())
}

fn v3_debounce(m: &Mouse, ms: u8) -> R {
    if ms > 30 {
        return Err("debounce is 0 to 30 ms".into());
    }
    v3_edit_common(m, |c| {
        c.left_debounce_ms = ms;
        c.right_debounce_ms = ms;
    })?;
    println!("debounce {ms} ms");
    Ok(())
}

fn v3_sleep(m: &Mouse, minutes: u8) -> R {
    if minutes > 60 {
        return Err("sleep is 0 to 60 minutes, 0 disables".into());
    }
    v3_edit_common(m, |c| c.set_sleep_minutes(minutes))?;
    if minutes == 0 {
        println!("sleep disabled");
    } else {
        println!("sleep after {minutes} min");
    }
    Ok(())
}

fn v3_backup(m: &Mouse, to: Option<PathBuf>) -> R {
    let full = v3::FullConfig::read(m).map_err(io)?;
    let path = to.unwrap_or_else(|| state_dir().join("config-v3.bin"));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    fs::write(&path, full.to_bytes()).map_err(io)?;
    println!("saved {}", path.display());
    Ok(())
}

fn v3_restore(m: &Mouse, from: &str) -> R {
    let raw = fs::read(from).map_err(io)?;
    v3::restore(m, &raw).map_err(io)?;
    println!("restored from {from}");
    Ok(())
}

fn v3_current_preset(m: &Mouse) -> Result<Preset, String> {
    let spec = v3::model_spec(m.pid, &m.name);
    let full = v3::FullConfig::read(m).map_err(io)?;
    let stage = full.dpi.dpi_index.min(v3::DPI_STAGES as u8 - 1);
    let lod = if full.lod_index <= spec.preset_lod_index(0) { 0 } else { 1 };
    Ok(Preset {
        stage,
        dpi: full.dpi.dpi[stage as usize],
        rate_hz: spec.rates.get(full.common.wireless_rate as usize).copied().unwrap_or(0),
        lod,
        motion_sync: full.common.motion_sync(),
        ripple: full.common.ripple(),
        angle_snap: full.common.angle_snap(),
        debounce_ms: full.common.left_debounce_ms,
        sleep_min: full.common.effective_sleep_min(),
        game_mode: full.common.game_mode(),
    })
}

fn v3_preset_apply(m: &Mouse, name: &str) -> R {
    let p = preset::get(name).ok_or_else(|| format!("no preset {name:?}. Try: mchose preset"))?;
    v3_check_dpi(m, p.dpi)?;
    v3_backup_once(m)?;
    v3::apply_preset(m, &p).map_err(io)?;
    println!("{name}");
    describe(&p, "  ");
    Ok(())
}

fn v3_list_presets(m: &Mouse) -> R {
    let spec = v3::model_spec(m.pid, &m.name);
    let now = v3::FullConfig::read(m).map_err(io)?;
    for (name, p) in preset::all() {
        let live = now.matches_preset(&p, spec);
        println!("{} {name}", if live { "*" } else { " " });
        describe(&p, "    ");
        println!();
    }
    Ok(())
}

fn v3_raw(m: &Mouse, args: &[String]) -> R {
    let cmd_str = args.first().ok_or("raw <u16-hex-cmd> [hex bytes...]")?;
    let cmd = u16::from_str_radix(cmd_str.trim_start_matches("0x"), 16)
        .map_err(|_| format!("{cmd_str:?} is not a 16-bit hex command"))?;
    let data: Vec<u8> = args[1..]
        .iter()
        .map(|v| u8::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| format!("{v:?} is not a hex byte")))
        .collect::<Result<_, _>>()?;
    if data.len() > v3::FRAME - 9 {
        return Err(format!("payload too long ({} bytes, max {})", data.len(), v3::FRAME - 9));
    }
    match v3::request(&m.dev, cmd, &data) {
        Ok(reply) => println!("{}", proto::hex(&reply)),
        Err(e) => return Err(format!("no matching reply ({e})")),
    }
    Ok(())
}

// ------------------------------------------------------------------- utils

fn onoff_str(v: bool) -> &'static str {
    if v {
        "on"
    } else {
        "off"
    }
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

fn num<T: std::str::FromStr>(arg: Option<&String>, what: &str) -> Result<T, String> {
    arg.ok_or_else(|| format!("usage: mchose {what}"))?
        .parse()
        .map_err(|_| format!("usage: mchose {what}"))
}

fn onoff(arg: Option<&String>) -> Result<u8, String> {
    match arg.map(String::as_str) {
        Some("on" | "1" | "true") => Ok(1),
        Some("off" | "0" | "false") => Ok(0),
        _ => Err("takes on or off".into()),
    }
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        true
    } else {
        false
    }
}

fn take_option(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name || a.starts_with(&format!("{name}=")))?;
    let arg = args.remove(i);
    if let Some(v) = arg.strip_prefix(&format!("{name}=")) {
        return Some(v.to_string());
    }
    if i < args.len() {
        Some(args.remove(i))
    } else {
        None
    }
}

fn take_watch_opt(args: &mut Vec<String>, interval_opt: Option<&str>) -> Result<Option<u64>, String> {
    let explicit_interval = match interval_opt {
        Some(s) => Some(s.parse::<u64>().map_err(|_| "--interval takes seconds")?),
        None => None,
    };
    let Some(i) = args
        .iter()
        .position(|a| a == "--watch" || a.starts_with("--watch="))
    else {
        return Ok(None);
    };
    let arg = args.remove(i);
    if let Some(v) = arg.strip_prefix("--watch=") {
        let s = v.parse::<u64>().map_err(|_| "--watch takes seconds")?;
        return Ok(Some(s.max(5)));
    }
    if i < args.len() {
        if let Ok(s) = args[i].parse::<u64>() {
            args.remove(i);
            return Ok(Some(s.max(5)));
        }
    }
    Ok(Some(explicit_interval.unwrap_or(60).max(5)))
}
