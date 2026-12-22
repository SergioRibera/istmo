//! Pure-Rust `DeviceInfo` sampler.
//!
//! Reads whatever can be resolved without a dep (OS name, arch,
//! CPU core count via `std`; RAM total via `/proc/meminfo` on Linux;
//! kernel release from `/proc` on Linux, Foundation on macOS,
//! `RtlGetVersion` on Windows) plus the device name ([`device_name`]).
//! Native-side publishers on Android / iOS / macOS / Windows / Web are
//! expected to overwrite this snapshot with richer values (model,
//! manufacturer, screen).

use super::{DeviceInfo, rust_fallback};
use crate::early::LatestPublisher;

/// Publishes the device snapshot the host can resolve.
pub type DeviceInfoPublisher = LatestPublisher<DeviceInfo>;

impl LatestPublisher<DeviceInfo> {
    /// Publish the sampled snapshot. Idempotent — calls after the first
    /// successful publish are no-ops. Call once from app startup after
    /// the runtime is built; native-side bridges remain free to publish
    /// a richer snapshot later.
    pub fn publish(&mut self) {
        if !self.has_published() {
            self.publish_if_changed(enrich(rust_fallback()));
        }
    }
}

/// The name the user knows this device by, read from the OS on every
/// call (see [`DeviceInfo::name`] for the source per platform).
///
/// Needs no runtime: a desktop service or CLI can call it directly.
/// Blocking: on Linux it may ask systemd-hostnamed over the system bus.
/// `None` when no source answers or the name is empty.
#[must_use]
pub fn device_name() -> Option<String> {
    #[cfg(target_os = "linux")]
    let name = linux::device_name();
    #[cfg(target_os = "macos")]
    let name = apple::computer_name();
    #[cfg(target_os = "windows")]
    let name = windows::computer_name();
    name.map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The snapshot this host resolves now, without a runtime.
///
/// What [`DeviceInfoPublisher::publish`] publishes (OS version, memory,
/// the device name), for a desktop service or CLI describing its platform
/// (diagnostics). Blocking like [`device_name`].
#[must_use]
pub fn sample() -> DeviceInfo {
    enrich(rust_fallback())
}

fn enrich(mut base: DeviceInfo) -> DeviceInfo {
    base.name = device_name();
    #[cfg(target_os = "linux")]
    {
        if let Some(bytes) = linux::ram_total_bytes() {
            base.ram_total_bytes = Some(bytes);
        }
        if let Some(release) = linux::kernel_release() {
            base.os_version = Some(release);
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        if let Some(v) = apple::os_version() {
            base.os_version = Some(v);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(bytes) = windows::ram_total_bytes() {
            base.ram_total_bytes = Some(bytes);
        }
        if let Some(v) = windows::os_version() {
            base.os_version = Some(v);
        }
    }
    base
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;

    use zbus::blocking::Connection;

    use super::machine_info_pretty_hostname;

    const HOSTNAMED: &str = "org.freedesktop.hostname1";
    const HOSTNAMED_PATH: &str = "/org/freedesktop/hostname1";
    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

    /// hostnamed first (it applies the distribution's fallbacks and sees
    /// the host's files from inside a sandbox that may not), then the
    /// files it reads itself.
    pub(super) fn device_name() -> Option<String> {
        match hostnamed() {
            Ok(Some(name)) => return Some(name),
            Ok(None) => {}
            Err(err) => {
                tracing::debug!(target: "istmo.device_info", %err, "hostnamed unavailable, reading files");
            }
        }
        fs::read_to_string("/etc/machine-info")
            .ok()
            .and_then(|text| machine_info_pretty_hostname(&text))
            .or_else(|| {
                fs::read_to_string("/proc/sys/kernel/hostname")
                    .ok()
                    .map(|name| name.trim().to_owned())
            })
            .filter(|name| !name.is_empty())
    }

    /// `PrettyHostname`, else `Hostname` (the transient one, which
    /// hostnamed resolves to the static name when one is set).
    fn hostnamed() -> zbus::Result<Option<String>> {
        let bus = Connection::system()?;
        for property in ["PrettyHostname", "Hostname"] {
            let value: zbus::zvariant::OwnedValue = bus
                .call_method(
                    Some(HOSTNAMED),
                    HOSTNAMED_PATH,
                    Some(PROPERTIES),
                    "Get",
                    &(HOSTNAMED, property),
                )?
                .body()
                .deserialize()?;
            if let Ok(name) = value.downcast_ref::<&str>()
                && !name.trim().is_empty()
            {
                return Ok(Some(name.trim().to_owned()));
            }
        }
        Ok(None)
    }

    pub(super) fn ram_total_bytes() -> Option<u64> {
        let s = fs::read_to_string("/proc/meminfo").ok()?;
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kib * 1024);
            }
        }
        None
    }

    pub(super) fn kernel_release() -> Option<String> {
        // `/proc/sys/kernel/osrelease` is single-line, portable across
        // Linux distros without needing `uname` FFI.
        fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .map(|s| s.trim().to_owned())
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
mod apple {
    #[cfg(target_os = "macos")]
    use std::ffi::c_void;
    use std::ffi::{CStr, c_char};

    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};

    pub(super) fn os_version() -> Option<String> {
        // The pool drains the autoreleased NSString before returning, so
        // repeated calls off the main run loop do not accumulate it.
        autoreleasepool(|_| {
            // SAFETY: `NSProcessInfo.processInfo` is a Foundation
            // singleton; `operatingSystemVersionString` returns an
            // autoreleased NSString that lives until this pool drains,
            // and its `UTF8String` buffer is copied before that.
            unsafe {
                let cls = AnyClass::get(c"NSProcessInfo")?;
                let info: *mut AnyObject = msg_send![cls, processInfo];
                if info.is_null() {
                    return None;
                }
                let ns: *mut AnyObject = msg_send![info, operatingSystemVersionString];
                if ns.is_null() {
                    return None;
                }
                let bytes: *const c_char = msg_send![ns, UTF8String];
                if bytes.is_null() {
                    return None;
                }
                CStr::from_ptr(bytes).to_str().ok().map(ToOwned::to_owned)
            }
        })
    }

    #[cfg(target_os = "macos")]
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        /// `CFStringRef SCDynamicStoreCopyComputerName(SCDynamicStoreRef, CFStringEncoding *)`.
        fn SCDynamicStoreCopyComputerName(
            store: *const c_void,
            encoding: *mut u32,
        ) -> *const c_void;
    }

    #[cfg(target_os = "macos")]
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// The computer name of System Settings > General > Sharing.
    #[cfg(target_os = "macos")]
    pub(super) fn computer_name() -> Option<String> {
        // SAFETY: a null store asks the dynamic store for the value
        // directly and a null encoding pointer is allowed; the result is
        // a +1 CFString or null.
        let name =
            unsafe { SCDynamicStoreCopyComputerName(std::ptr::null(), std::ptr::null_mut()) };
        if name.is_null() {
            return None;
        }
        // SAFETY: CFString is toll-free bridged to NSString, so
        // `UTF8String` is valid on it; the buffer lives as long as the
        // string, which is released only after the copy.
        let copied = unsafe {
            let bytes: *const c_char = msg_send![name.cast::<AnyObject>(), UTF8String];
            (!bytes.is_null())
                .then(|| CStr::from_ptr(bytes).to_str().ok().map(ToOwned::to_owned))
                .flatten()
        };
        // SAFETY: `name` came from a Copy function, so this call owns it.
        unsafe { CFRelease(name) };
        copied
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
        OSVERSIONINFOW,
    };

    /// The DNS host name of this machine with its case preserved: the
    /// "Device name" of Settings > System > About.
    pub(super) fn computer_name() -> Option<String> {
        let mut len = 0_u32;
        // SAFETY: a null buffer with a zero length asks for the required
        // length (in UTF-16 units, terminator included); the call fails
        // with ERROR_MORE_DATA and writes it to `len`.
        unsafe {
            GetComputerNameExW(
                ComputerNamePhysicalDnsHostname,
                std::ptr::null_mut(),
                &raw mut len,
            );
        }
        if len == 0 {
            return None;
        }
        let mut buf = vec![0_u16; usize::try_from(len).ok()?];
        // SAFETY: `buf` holds `len` UTF-16 units; on success `len` is
        // set to the number written, terminator excluded.
        let ok = unsafe {
            GetComputerNameExW(
                ComputerNamePhysicalDnsHostname,
                buf.as_mut_ptr(),
                &raw mut len,
            )
        };
        if ok == 0 {
            return None;
        }
        buf.truncate(usize::try_from(len).ok()?);
        String::from_utf16(&buf).ok()
    }

    pub(super) fn ram_total_bytes() -> Option<u64> {
        let mut info: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        info.dwLength = u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).ok()?;
        // SAFETY: `GlobalMemoryStatusEx` fills `info` when `dwLength`
        // matches `size_of::<MEMORYSTATUSEX>()`.
        let ok = unsafe { GlobalMemoryStatusEx(&raw mut info) };
        if ok == 0 {
            return None;
        }
        Some(info.ullTotalPhys)
    }

    pub(super) fn os_version() -> Option<String> {
        // `GetVersionExW` lies on Windows 10/11 processes without a
        // side-by-side compatibility manifest (returns 6.2.9200).
        // `RtlGetVersion` from ntdll always returns the true version.
        let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        info.dwOSVersionInfoSize = u32::try_from(std::mem::size_of::<OSVERSIONINFOW>()).ok()?;
        // SAFETY: `RtlGetVersion` writes the version fields on success
        // (returns 0 = STATUS_SUCCESS).
        let status = unsafe { RtlGetVersion(&raw mut info) };
        if status != 0 {
            return None;
        }
        Some(format!(
            "{}.{}.{}",
            info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
        ))
    }
}

/// `PRETTY_HOSTNAME` of an `/etc/machine-info` file: newline-separated
/// shell-style `KEY=value` assignments, the value optionally quoted
/// (`machine-info(5)`). `None` when absent or empty.
#[cfg(any(target_os = "linux", test))]
fn machine_info_pretty_hostname(text: &str) -> Option<String> {
    let value = text.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("PRETTY_HOSTNAME=")
            .map(str::trim_end)
    })?;
    let unquoted = shell_unquote(value);
    let trimmed = unquoted.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The value of one shell-style assignment: `'…'` verbatim, `"…"` with
/// `\"`, `\\`, `\$` and `` \` `` unescaped, bare text with `\x` → `x`.
#[cfg(any(target_os = "linux", test))]
fn shell_unquote(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => out.extend(chars.by_ref().take_while(|&c| c != '\'')),
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(next @ ('"' | '\\' | '$' | '`')) => out.push(next),
                            Some(next) => {
                                out.push('\\');
                                out.push(next);
                            }
                            None => out.push('\\'),
                        },
                        other => out.push(other),
                    }
                }
            }
            '\\' => out.extend(chars.next()),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::machine_info_pretty_hostname;

    #[test]
    fn pretty_hostname_is_read_and_unquoted() {
        let text =
            "CHASSIS=laptop\nPRETTY_HOSTNAME=\"Ana's \\\"Work\\\" Laptop\"\nDEPLOYMENT=prod\n";
        assert_eq!(
            machine_info_pretty_hostname(text).as_deref(),
            Some("Ana's \"Work\" Laptop")
        );
        assert_eq!(
            machine_info_pretty_hostname("PRETTY_HOSTNAME='Bob\\s box'").as_deref(),
            Some("Bob\\s box")
        );
        assert_eq!(
            machine_info_pretty_hostname("PRETTY_HOSTNAME=plain\\ name").as_deref(),
            Some("plain name")
        );
    }

    #[test]
    fn missing_or_empty_pretty_hostname_is_none() {
        assert_eq!(machine_info_pretty_hostname("CHASSIS=desktop\n"), None);
        assert_eq!(machine_info_pretty_hostname("PRETTY_HOSTNAME=\"\"\n"), None);
        assert_eq!(machine_info_pretty_hostname("PRETTY_HOSTNAME=  \n"), None);
        assert_eq!(machine_info_pretty_hostname(""), None);
    }
}
