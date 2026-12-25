//! Windows: the registry, and Windows PowerShell for what only WMI tells
//! (its answers are numbers and dates, not translated text).

use std::ffi::c_void;
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime};

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegEnumKeyW,
    RegGetValueW,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::command::run;
use super::iso_date;

/// Windows PowerShell takes seconds to start on a busy computer.
const POWERSHELL_WAIT: Duration = Duration::from_secs(20);
/// Most characters of a value or key read here.
const MAX_TEXT: usize = 256;

const PROFILES: [&str; 3] = ["DomainProfile", "StandardProfile", "PublicProfile"];
const FIREWALL: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy";
const FIREWALL_POLICY: &str = r"SOFTWARE\Policies\Microsoft\WindowsFirewall";
const SYSTEM_POLICY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const POWER_SCHEMES: &str = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
/// "Require a password on wakeup" in a power scheme.
const LOCK_ON_WAKE: &str =
    r"fea3413e-7e05-4911-9a71-700331f1c294\0e796bdb-100d-47d6-a2d5-f7d2daa51f51";
/// `DelayLockInterval` of "Never" ask to sign in again.
const NEVER: u32 = u32::MAX;

pub(super) fn disk_encrypted() -> Option<bool> {
    let status = powershell(
        "(Get-CimInstance -Namespace root/CIMV2/Security/MicrosoftVolumeEncryption \
         -ClassName Win32_EncryptableVolume -Filter \"DriveLetter='$env:SystemDrive'\")\
         .ProtectionStatus",
    )?;
    // 2 is a locked volume, which the running system's is not.
    match status.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

pub(super) fn firewall() -> Option<bool> {
    let mut every = true;
    for profile in PROFILES {
        let on = |path: &str| {
            dword(
                HKEY_LOCAL_MACHINE,
                &format!(r"{path}\{profile}"),
                "EnableFirewall",
            )
        };
        every &= on(FIREWALL_POLICY).or_else(|| on(FIREWALL))? != 0;
    }
    Some(every)
}

pub(super) fn screen_lock() -> Option<bool> {
    let people = signed_in();
    if people.is_empty() {
        return None;
    }
    let inactivity = dword(HKEY_LOCAL_MACHINE, SYSTEM_POLICY, "InactivityTimeoutSecs");
    if inactivity.is_some_and(|seconds| seconds > 0) {
        return Some(true);
    }
    let on_wake = lock_on_wake();
    Some(
        people
            .iter()
            .all(|person| secure_screen_saver(person) || (on_wake && asks_again(person))),
    )
}

pub(super) fn updated_at() -> Option<SystemTime> {
    let update = powershell(
        "(Get-HotFix | Where-Object InstalledOn | Sort-Object InstalledOn | \
         Select-Object -Last 1).InstalledOn.ToString('yyyy-MM-dd')",
    )
    .and_then(|day| iso_date(&day));
    // A new version of Windows starts with no updates of its own.
    let installed = dword(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "InstallDate",
    )
    .and_then(|at| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(at.into())));
    update.max(installed)
}

/// Whether the power scheme in use locks when the computer wakes; it does
/// unless told otherwise.
fn lock_on_wake() -> bool {
    text(HKEY_LOCAL_MACHINE, POWER_SCHEMES, "ActivePowerScheme")
        .and_then(|scheme| {
            dword(
                HKEY_LOCAL_MACHINE,
                &format!(r"{POWER_SCHEMES}\{scheme}\{LOCK_ON_WAKE}"),
                "ACSettingIndex",
            )
        })
        .is_none_or(|index| index != 0)
}

/// "If you've been away, when should Windows require you to sign in".
fn asks_again(person: &str) -> bool {
    dword(
        HKEY_USERS,
        &format!(r"{person}\Control Panel\Desktop"),
        "DelayLockInterval",
    ) != Some(NEVER)
}

fn secure_screen_saver(person: &str) -> bool {
    let set = |name: &str| {
        text(
            HKEY_USERS,
            &format!(r"{person}\Software\Policies\Microsoft\Windows\Control Panel\Desktop"),
            name,
        )
        .or_else(|| {
            text(
                HKEY_USERS,
                &format!(r"{person}\Control Panel\Desktop"),
                name,
            )
        })
        .and_then(|value| value.trim().parse::<u32>().ok())
        .is_some_and(|value| value > 0)
    };
    set("ScreenSaveActive") && set("ScreenSaverIsSecure") && set("ScreenSaveTimeOut")
}

/// The people whose settings are loaded, local (`S-1-5-21`) or of an
/// organization (`S-1-12-1`), by security id.
fn signed_in() -> Vec<String> {
    let mut people = Vec::new();
    for index in 0.. {
        let mut name = [0u16; MAX_TEXT];
        // SAFETY: `name` is writable for the characters its length says.
        let code = unsafe {
            RegEnumKeyW(
                HKEY_USERS,
                index,
                name.as_mut_ptr(),
                u32::try_from(name.len()).unwrap_or(0),
            )
        };
        if code != ERROR_SUCCESS {
            break;
        }
        let name = from_wide(&name);
        if (name.starts_with("S-1-5-21-") || name.starts_with("S-1-12-1-"))
            && !name.ends_with("_Classes")
        {
            people.push(name);
        }
    }
    people
}

fn dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    let (key, name) = (wide(key), wide(name));
    // SAFETY: both texts are NUL-terminated and `value` holds the `size`
    // bytes a DWORD takes; other types are refused.
    let code = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast::<c_void>(),
            &raw mut size,
        )
    };
    (code == ERROR_SUCCESS).then_some(value)
}

fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut value = [0u16; MAX_TEXT];
    let mut size = u32::try_from(size_of_val(&value)).ok()?;
    let (key, name) = (wide(key), wide(name));
    // SAFETY: both texts are NUL-terminated and `value` is writable for
    // `size` bytes; a longer text is refused.
    let code = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast::<c_void>(),
            &raw mut size,
        )
    };
    (code == ERROR_SUCCESS).then(|| from_wide(&value))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn from_wide(text: &[u16]) -> String {
    let end = text
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

fn powershell(script: &str) -> Option<String> {
    // By its full path: a service must not run whatever `PATH` finds.
    let program = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(program);
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW);
    run(&mut command, POWERSHELL_WAIT).map(|output| output.stdout)
}
