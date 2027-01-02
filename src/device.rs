//! Node discovery and probing.
//!
//! Three protocol families show up under the MCHOSE vendor IDs (0x5253,
//! 0x3837 and 0xA8A5, the latter used by the G3 A wired interface) on vendor
//! collection 0xFF01:
//! - L7: feature reports 0x11 / 0x12 with inverted payloads
//! - G3: unnumbered 64-byte interrupt IN/OUT reports (`55 <cmd>` / `AA <cmd>`)
//! - V3: 64-byte interrupt IN/OUT reports on report ID 0x4D with XOR checksum

use crate::g3;
use crate::hidraw::{self, HidRaw, Node};
use crate::logln;
use crate::proto;
use crate::v3;
use std::io;
use std::path::Path;

/// Vendor IDs we have seen MCHOSE mice use.
pub const VENDORS: [u16; 3] = [0x5253, 0x3837, 0xA8A5];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    L7,
    G3,
    V3,
}

impl Family {
    pub fn label(self) -> &'static str {
        match self {
            Family::L7 => "L7",
            Family::G3 => "G3",
            Family::V3 => "V3",
        }
    }
}

/// An opened, probed mouse.
pub struct Mouse {
    pub dev: HidRaw,
    pub family: Family,
    pub vid: u16,
    pub pid: u16,
    pub name: String,
}

impl Mouse {
    fn new(dev: HidRaw, family: Family, node: &Node) -> Self {
        Self {
            dev,
            family,
            vid: node.vid,
            pid: node.pid,
            name: node.name.clone(),
        }
    }
}

/// Nodes whose report descriptor has the vendor collection (usage page
/// 0xFF01) this tool speaks.
pub fn candidates() -> io::Result<Vec<Node>> {
    let nodes = hidraw::nodes()?;
    Ok(nodes
        .into_iter()
        .filter(|n| VENDORS.contains(&n.vid) && hidraw::has_config_collection(&n.descriptor))
        .collect())
}

/// MagDock wireless charging base nodes (3837:1012, usage page 0xFF00).
pub fn dock_candidates() -> io::Result<Vec<Node>> {
    let nodes = hidraw::nodes()?;
    Ok(nodes
        .into_iter()
        .filter(|n| {
            n.vid == 0x3837
                && n.pid == 0x1012
                && hidraw::has_usage_page(&n.descriptor, 0xFF00)
        })
        .collect())
}

pub fn family_of(node: &Node) -> Family {
    if v3::is_v3_device(node.vid, node.pid, &node.descriptor) {
        Family::V3
    } else if hidraw::has_feature_report(&node.descriptor) {
        Family::L7
    } else {
        Family::G3
    }
}

fn is_preferred_wired(node: &Node) -> bool {
    match family_of(node) {
        Family::L7 => !proto::is_dongle_pid(node.pid),
        Family::G3 => node.pid == 0x418c,
        Family::V3 => !v3::is_dongle(node.pid),
    }
}

fn first_responsive<T>(
    nodes: Vec<Node>,
    mut probe: impl FnMut(&Node) -> io::Result<T>,
) -> io::Result<T> {
    let mut failures = Vec::new();
    for node in nodes {
        match probe(&node) {
            Ok(device) => return Ok(device),
            Err(error) => failures.push(format!("{}: {error}", node.dev.display())),
        }
    }
    let detail = if failures.is_empty() {
        "Connect the mouse by USB cable or its receiver.".to_string()
    } else {
        failures.join("; ")
    };
    Err(io::Error::new(
        io::ErrorKind::NotConnected,
        format!("No responding MCHOSE mouse. {detail}"),
    ))
}

/// EPIPE is the mouse stalling a feature report: it carries the vendor
/// collection but speaks a different protocol.
fn refused(node: &Node, error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(libc::EPIPE) => io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{} ({:04x}:{:04x}) is not supported: it refuses the L7-family protocol this tool speaks",
                node.name, node.vid, node.pid
            ),
        ),
        Some(libc::EACCES) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "permission denied (install 70-mchose.rules)",
        ),
        _ => error,
    }
}

/// Discover and probe the first responding mouse. Wired nodes are preferred
/// ahead of dongles so an idle or caching receiver does not shadow a cabled
/// mouse.
pub fn open() -> io::Result<Mouse> {
    let mut found = candidates()?;
    found.sort_by_key(|n| !is_preferred_wired(n));
    first_responsive(found, |node| {
        let dev = HidRaw::open(&node.dev).map_err(|e| refused(node, e))?;
        let family = family_of(node);
        probe(&dev, family, node).map_err(|e| refused(node, e))?;
        Ok(Mouse::new(dev, family, node))
    })
}

/// An explicitly named node (`--device /dev/hidrawN`), probed the same way.
/// When sysfs knows the node its descriptor and PID pick the first family to
/// try; otherwise L7, V3 and G3 are tried in order.
pub fn open_path(path: &Path) -> io::Result<Mouse> {
    let dev = HidRaw::open(path)?;
    let node = hidraw::nodes()?
        .into_iter()
        .find(|n| n.dev == path)
        .unwrap_or_else(|| Node {
            dev: path.to_path_buf(),
            vid: 0,
            pid: 0,
            name: String::new(),
            descriptor: Vec::new(),
        });
    let order = if node.descriptor.is_empty() && node.vid == 0 {
        [Family::L7, Family::V3, Family::G3]
    } else {
        match family_of(&node) {
            Family::L7 => [Family::L7, Family::V3, Family::G3],
            Family::V3 => [Family::V3, Family::L7, Family::G3],
            Family::G3 => [Family::G3, Family::V3, Family::L7],
        }
    };
    let mut last_err = None;
    for family in order {
        match probe(&dev, family, &node) {
            Ok(_) => return Ok(Mouse::new(dev, family, &node)),
            Err(e) if e.kind() == io::ErrorKind::NotConnected => return Err(e),
            Err(e) => last_err = Some(refused(&node, e)),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no response")))
}

/// Wire check for each family.
fn probe(dev: &HidRaw, family: Family, node: &Node) -> io::Result<Family> {
    match family {
        Family::L7 => {
            let id = proto::identity(dev)?;
            if id.connect_mode == 1 && !id.connected {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "receiver has no active mouse",
                ));
            }
            logln!("device {:04x}:{:04x} answered (L7 family)", id.vid, id.pid);
        }
        Family::G3 => {
            g3::version(dev)?;
            logln!("device answered (G3 family)");
        }
        Family::V3 => {
            let info = v3::info(dev)?;
            if v3::is_dongle(node.pid) && info.vid == 0 && info.pid == 0 && info.battery == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "receiver has no active mouse",
                ));
            }
            logln!(
                "device {:04x}:{:04x} answered (V3 family)",
                info.vid,
                info.pid
            );
        }
    }
    Ok(family)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(path: &str) -> Node {
        Node {
            dev: path.into(),
            vid: 0x5253,
            pid: 0,
            name: String::new(),
            descriptor: vec![],
        }
    }

    #[test]
    fn idle_receiver_does_not_hide_wired_mouse() {
        let mut attempts = Vec::new();
        let selected = first_responsive(vec![node("receiver"), node("mouse")], |n| {
            attempts.push(n.dev.clone());
            if n.dev.to_str() == Some("receiver") {
                Err(io::ErrorKind::NotConnected.into())
            } else {
                Ok(n.dev.clone())
            }
        })
        .unwrap();
        assert_eq!(selected.to_str(), Some("mouse"));
        assert_eq!(attempts.len(), 2);
    }

    #[test]
    fn stalled_request_names_the_unsupported_model() {
        let g3 = Node {
            dev: "g3".into(),
            vid: 0x3837,
            pid: 0x4245,
            name: "YJX-CHIP MCHOSE G3 V2".into(),
            descriptor: vec![],
        };
        let error = refused(&g3, io::Error::from_raw_os_error(libc::EPIPE));
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert!(error.to_string().contains("MCHOSE G3 V2 (3837:4245) is not supported"));
        let other = refused(&g3, io::ErrorKind::PermissionDenied.into());
        assert_eq!(other.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn no_device_is_an_error_not_empty_success() {
        assert!(first_responsive::<()>(vec![], |_| Ok(())).is_err());
    }

    #[test]
    fn inaccessible_device_does_not_hide_next_device() {
        let selected = first_responsive(vec![node("denied"), node("ok")], |n| {
            if n.dev.to_str() == Some("denied") {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                Ok(n.dev.clone())
            }
        })
        .unwrap();
        assert_eq!(selected.to_str(), Some("ok"));
    }

    #[test]
    fn family_detection_splits_l7_g3_and_v3() {
        let l7 = Node {
            dev: "l7".into(),
            vid: 0x5253,
            pid: 0x1020,
            name: "RealTek MCHOSE L7 Pro".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x85, 0x11, 0xb1, 0x02],
        };
        assert_eq!(family_of(&l7), Family::L7);

        let g3 = Node {
            dev: "g3".into(),
            vid: 0x3837,
            pid: 0x4245,
            name: "YJX-CHIP MCHOSE G3 V2".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x81, 0x02, 0x91, 0x02],
        };
        assert_eq!(family_of(&g3), Family::G3);

        // A7 V3 dongle (3837:1018) with empty descriptor still classifies as V3 via PID table.
        let a7v3_dongle = Node {
            dev: "a7v3".into(),
            vid: 0x3837,
            pid: 0x1018,
            name: "MCHOSE MCHOSE A7 V3".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x81, 0x02, 0x91, 0x02],
        };
        assert_eq!(family_of(&a7v3_dongle), Family::V3);

        // Future V3 device with unknown PID classifies as V3 via Report ID 0x4D in descriptor.
        let unknown_v3 = Node {
            dev: "v3".into(),
            vid: 0x3837,
            pid: 0x9999,
            name: "MCHOSE Future".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x85, 0x4d, 0x81, 0x02, 0x91, 0x02],
        };
        assert_eq!(family_of(&unknown_v3), Family::V3);
    }

    #[test]
    fn wired_l7_preferred_over_dongles() {
        let dongle = Node {
            dev: "dongle".into(),
            vid: 0x5253,
            pid: 0x1020,
            name: "RealTek MCHOSE K7 Ultra".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x85, 0x11, 0xb1, 0x02],
        };
        let wired_k7 = Node {
            dev: "wired".into(),
            vid: 0x3837,
            pid: 0x4150,
            name: "MCHOSE K7 Ultra".into(),
            descriptor: vec![0x06, 0x01, 0xff, 0x85, 0x11, 0xb1, 0x02],
        };
        assert!(!is_preferred_wired(&dongle));
        assert!(is_preferred_wired(&wired_k7));
    }
}
