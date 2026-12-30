//! Feature-report access to a hidraw node, straight on the ioctls.
//! No hidapi, so the binary has no C dependency beyond libc.

use std::ffi::c_int;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u64 {
    ((dir << 30) | (size << 16) | (ty << 8) | nr) as u64
}
fn hidioc_sfeature(len: u32) -> u64 {
    ioc(IOC_WRITE | IOC_READ, b'H' as u32, 0x06, len)
}
fn hidioc_gfeature(len: u32) -> u64 {
    ioc(IOC_WRITE | IOC_READ, b'H' as u32, 0x07, len)
}

pub struct HidRaw {
    file: File,
    #[allow(dead_code)]
    pub path: PathBuf,
}

impl HidRaw {
    pub fn open(path: &Path) -> io::Result<Self> {
        // Nonblocking so input reports can be polled with a timeout (the G3
        // family talks over interrupt OUT/IN, not feature reports).
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        Ok(Self { file, path: path.to_path_buf() })
    }

    /// Interrupt OUT: one frame, `payload[0]` must already hold the report ID
    /// (0 when the interface declares no report IDs).
    pub fn write_report(&self, payload: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let n = (&self.file).write(payload)?;
        if n != payload.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!("short write: {n} of {} bytes", payload.len()),
            ));
        }
        Ok(())
    }

    /// Interrupt IN: wait up to `timeout` for one input report.
    pub fn read_report(&self, timeout: std::time::Duration) -> io::Result<Vec<u8>> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remain = deadline.saturating_duration_since(std::time::Instant::now());
            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = remain.as_millis().min(i32::MAX as u128) as i32;
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if rc == 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no input report"));
            }
            let mut buf = vec![0u8; 256];
            let n = unsafe {
                libc::read(
                    self.file.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "no input report"));
                    }
                    continue;
                }
                return Err(err);
            }
            buf.truncate(n as usize);
            return Ok(buf);
        }
    }

    /// SET_REPORT(Feature). `buf[0]` must already hold the report ID.
    pub fn set_feature(&self, buf: &[u8]) -> io::Result<()> {
        let rc = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                hidioc_sfeature(buf.len() as u32),
                buf.as_ptr(),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// GET_REPORT(Feature). `buf[0]` carries the requested report ID in, the
    /// whole report out.
    pub fn get_feature(&self, buf: &mut [u8]) -> io::Result<usize> {
        let rc: c_int = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                hidioc_gfeature(buf.len() as u32),
                buf.as_mut_ptr(),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(rc as usize)
    }
}

/// One candidate hidraw node, with what sysfs says about it.
pub struct Node {
    pub dev: PathBuf,
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub descriptor: Vec<u8>,
}

/// Every hidraw node on the machine, cheapest fields first.
pub fn nodes() -> io::Result<Vec<Node>> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else {
        return Ok(out);
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let sys = entry.path();
        let uevent = fs::read_to_string(sys.join("device/uevent")).unwrap_or_default();
        let mut vid = 0u16;
        let mut pid = 0u16;
        let mut name = String::new();
        for line in uevent.lines() {
            if let Some(id) = line.strip_prefix("HID_ID=") {
                // bus:vendor:product, all hex, vendor and product zero-padded to 8
                let mut parts = id.split(':');
                parts.next();
                vid = parts.next().and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0) as u16;
                pid = parts.next().and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0) as u16;
            } else if let Some(n) = line.strip_prefix("HID_NAME=") {
                name = n.trim().to_string();
            }
        }
        let descriptor = fs::read(sys.join("device/report_descriptor")).unwrap_or_default();
        out.push(Node {
            dev: PathBuf::from("/dev").join(entry.file_name()),
            vid,
            pid,
            name,
            descriptor,
        });
    }
    Ok(out)
}

/// True when the descriptor declares the given 16-bit vendor usage page:
/// `06 LO HI` = Usage Page (16-bit little-endian).
pub fn has_usage_page(descriptor: &[u8], page: u16) -> bool {
    let lo = (page & 0xFF) as u8;
    let hi = (page >> 8) as u8;
    descriptor.windows(3).any(|w| w == [0x06, lo, hi])
}

/// True when the descriptor declares the vendor usage page the config
/// protocol lives on: `06 01 FF` = Usage Page (Vendor 0xFF01).
pub fn has_config_collection(descriptor: &[u8]) -> bool {
    has_usage_page(descriptor, 0xFF01)
}

/// True when the descriptor declares any Feature report. L7-family mice
/// configure through feature reports 0x11/0x12, while G3 and V3 mice speak
/// interrupt IN/OUT frames.
pub fn has_feature_report(descriptor: &[u8]) -> bool {
    let mut i = 0;
    while i < descriptor.len() {
        let b = descriptor[i];
        if b == 0xFE {
            // Long item: length byte, tag byte, then the data.
            let len = descriptor.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + len;
            continue;
        }
        let size = match b & 0x03 {
            3 => 4,
            s => s as usize,
        };
        if b & 0xFC == 0xB0 {
            // Main item, tag 1011: Feature.
            return true;
        }
        i += 1 + size;
    }
    false
}

/// True when the descriptor declares a Global `Report ID` item with `report_id`.
pub fn has_report_id(descriptor: &[u8], report_id: u8) -> bool {
    let mut i = 0;
    while i < descriptor.len() {
        let b = descriptor[i];
        if b == 0xFE {
            let len = descriptor.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + len;
            continue;
        }
        let size = match b & 0x03 {
            3 => 4,
            s => s as usize,
        };
        // Global item (type 01), tag 1000 (Report ID), 1-byte payload -> 0x85.
        if b == 0x85 && descriptor.get(i + 1) == Some(&report_id) {
            return true;
        }
        i += 1 + size;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured report descriptor from a real MCHOSE L7 Pro (5253:1020).
    const L7_PRO_DESC: &[u8] = &[
        0x06, 0x0b, 0xff, 0x0a, 0x04, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08,
        0x95, 0x3c, 0x85, 0x2a, 0x09, 0x60, 0x82, 0x02, 0x01, 0x09, 0x61, 0x92, 0x02, 0x01, 0x09,
        0x62, 0xb2, 0x02, 0x01, 0x85, 0x2b, 0x09, 0x65, 0xb2, 0x02, 0x01, 0x17, 0x00, 0x00, 0x00,
        0x80, 0x27, 0xff, 0xff, 0xff, 0x7f, 0x75, 0x20, 0x95, 0x04, 0x85, 0x2c, 0x19, 0x66, 0x29,
        0x69, 0x81, 0x02, 0x85, 0x2d, 0x19, 0x8a, 0x29, 0x8d, 0x81, 0x02, 0x19, 0x8e, 0x29, 0x91,
        0x91, 0x02, 0xc0, 0x06, 0x01, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x11, 0x19, 0x00, 0x29,
        0xff, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x14, 0x09, 0x20, 0x91, 0x02, 0x09,
        0x21, 0x81, 0x00, 0x09, 0x22, 0xb1, 0x02, 0x85, 0x12, 0x19, 0x00, 0x29, 0xff, 0x15, 0x00,
        0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x09, 0x23, 0x91, 0x02, 0x09, 0x24, 0x81, 0x00,
        0x09, 0x25, 0xb1, 0x02, 0x85, 0x13, 0x19, 0x00, 0x29, 0xff, 0x15, 0x00, 0x26, 0xff, 0x00,
        0x75, 0x08, 0x95, 0x14, 0x81, 0x00, 0x85, 0x14, 0x19, 0x00, 0x29, 0xff, 0x15, 0x00, 0x26,
        0xff, 0x00, 0x75, 0x08, 0x95, 0x14, 0x09, 0x26, 0x91, 0x02, 0x09, 0x27, 0x81, 0x00, 0x09,
        0x28, 0xb1, 0x02, 0xc0,
    ];

    #[test]
    fn real_l7_pro_descriptor_classification() {
        assert!(has_config_collection(L7_PRO_DESC));
        assert!(has_feature_report(L7_PRO_DESC));
        assert!(has_report_id(L7_PRO_DESC, 0x11));
        assert!(has_report_id(L7_PRO_DESC, 0x12));
        assert!(!has_report_id(L7_PRO_DESC, 0x4D));
    }

    #[test]
    fn g3_and_v3_descriptor_classification() {
        // Minimal G3 vendor collection: 0xFF01, 64B input + 64B output, no feature, no report ID.
        let g3_desc = [
            0x06, 0x01, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08,
            0x95, 0x40, 0x09, 0x02, 0x81, 0x02, 0x09, 0x03, 0x91, 0x02, 0xc0,
        ];
        assert!(has_config_collection(&g3_desc));
        assert!(!has_feature_report(&g3_desc));
        assert!(!has_report_id(&g3_desc, 0x4D));

        // Minimal V3 vendor collection: 0xFF01, Report ID 0x4D, 63B input + 63B output.
        let v3_desc = [
            0x06, 0x01, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x4d, 0x15, 0x00, 0x26, 0xff, 0x00,
            0x75, 0x08, 0x95, 0x3f, 0x09, 0x02, 0x81, 0x02, 0x09, 0x03, 0x91, 0x02, 0xc0,
        ];
        assert!(has_config_collection(&v3_desc));
        assert!(!has_feature_report(&v3_desc));
        assert!(has_report_id(&v3_desc, 0x4D));
    }

    #[test]
    fn magdock_descriptor_usage_page_0xff00() {
        // Captured report descriptor from a real MCHOSE MagDock (3837:1012).
        const MAGDOCK_DESC: &[u8] = &[
            0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x09, 0x02, 0x15, 0x00, 0x26, 0x00, 0xff,
            0x75, 0x08, 0x95, 0x40, 0x81, 0x06, 0x09, 0x02, 0x15, 0x00, 0x26, 0x00, 0xff, 0x75,
            0x08, 0x95, 0x40, 0x91, 0x06, 0xc0,
        ];
        assert!(has_usage_page(MAGDOCK_DESC, 0xFF00));
        assert!(!has_config_collection(MAGDOCK_DESC));
        assert!(!has_feature_report(MAGDOCK_DESC));
    }
}
