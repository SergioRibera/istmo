//! Linux: files the kernel and the package managers keep, nftables or
//! iptables, and logind plus each session's own bus for the screen lock.

mod session;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use super::command::run;
use super::{date, firewall as rules};

pub(super) use session::screen_lock;

/// Nesting of block devices followed at most (dm on LVM on RAID on ...).
const MAX_DEPTH: usize = 8;
/// How long a tool may take to answer.
const TOOL_WAIT: Duration = Duration::from_secs(3);

/// Package databases whose modification time tells when packages last
/// changed.
const PACKAGE_DATABASES: [&str; 10] = [
    // Debian, Ubuntu and what derives from them.
    "var/lib/dpkg/status",
    // Fedora and Red Hat 9 on; Red Hat 8; openSUSE and SUSE.
    "usr/lib/sysimage/rpm/rpmdb.sqlite",
    "var/lib/rpm/rpmdb.sqlite",
    "var/lib/rpm/Packages",
    "usr/lib/sysimage/rpm/Packages.db",
    "var/lib/rpm/Packages.db",
    // Arch, Alpine, Void.
    "var/lib/pacman/local",
    "lib/apk/db/installed",
    "usr/lib/apk/db/installed",
    "var/db/xbps/pkgdb-0.38.plist",
];

/// Where the volume of the running system is mounted: image-based systems
/// (Silverblue, Kinoite, `CoreOS`) put a read-only image over `/` and the
/// disk it is on in `/sysroot`.
const SYSTEM_MOUNTS: [&str; 2] = ["/", "/sysroot"];

pub(super) fn disk_encrypted() -> Option<bool> {
    let root = Path::new("/");
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    SYSTEM_MOUNTS.iter().find_map(|point| {
        let mount = SystemMount::find(&mountinfo, point)?;
        if mount.filesystem == "zfs" {
            let mut zfs = Command::new("zfs");
            zfs.args(["get", "-H", "-o", "value", "encryption", &mount.source]);
            return zfs_encrypted(&run(&mut zfs, TOOL_WAIT)?.stdout);
        }
        let name = mount.block_name(root)?;
        Some(encrypted(root, &name, 0))
    })
}

pub(super) fn firewall() -> Option<bool> {
    if std::fs::read_to_string("/etc/ufw/ufw.conf").is_ok_and(|conf| ufw_enabled(&conf)) {
        return Some(true);
    }
    let nft = run(Command::new("nft").args(["list", "ruleset"]), TOOL_WAIT)
        .map(|output| rules::nft(&output.stdout));
    if nft == Some(true) {
        return nft;
    }
    // Rules of the older kernel interface, which nft does not list.
    let iptables = run(Command::new("iptables").arg("-S"), TOOL_WAIT)
        .map(|output| rules::iptables(&output.stdout));
    iptables.or(nft)
}

pub(super) fn updated_at() -> Option<SystemTime> {
    updated_at_in(Path::new("/"))
}

fn updated_at_in(root: &Path) -> Option<SystemTime> {
    // NixOS: every configuration change makes a new generation, so its age
    // says nothing about updates; the version carries the packages' date.
    let nixos = root.join("run/current-system/nixos-version");
    if let Ok(version) = std::fs::read_to_string(nixos) {
        return nixos_date(&version)
            .or_else(|| modified(&root.join("nix/var/nix/profiles/system")));
    }
    // Image-based systems (Silverblue) ship the package database with a
    // fixed time; the boot entries change with every deployment.
    if root.join("run/ostree-booted").exists() {
        return modified(&root.join("boot/loader"));
    }
    PACKAGE_DATABASES
        .iter()
        .filter_map(|database| modified(&root.join(database)))
        .max()
}

/// When `path` itself (not what a link points to) last changed.
fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(path).ok()?.modified().ok()
}

/// The date in `26.05.20261118.a1b2c3d (Yarara)`.
fn nixos_date(version: &str) -> Option<SystemTime> {
    version.split(['.', ' ']).find_map(|part| {
        if part.len() != 8 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        date(
            part[..4].parse().ok()?,
            part[4..6].parse().ok()?,
            part[6..].parse().ok()?,
        )
    })
}

fn zfs_encrypted(value: &str) -> Option<bool> {
    match value.trim() {
        "" | "-" => None,
        value => Some(value != "off"),
    }
}

fn ufw_enabled(conf: &str) -> bool {
    conf.lines().any(|line| {
        line.trim()
            .strip_prefix("ENABLED=")
            .is_some_and(|value| value.trim().trim_matches(['"', '\'']) == "yes")
    })
}

/// Whether the block device `name` or any it is built on (LVM, RAID) is a
/// dm-crypt mapping (LUKS or plain).
fn encrypted(root: &Path, name: &str, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let device = root.join("sys/class/block").join(name);
    if std::fs::read_to_string(device.join("dm/uuid"))
        .is_ok_and(|uuid| uuid.trim_start().starts_with("CRYPT-"))
    {
        return true;
    }
    let Ok(below) = std::fs::read_dir(device.join("slaves")) else {
        return false;
    };
    below
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .any(|name| encrypted(root, &name, depth + 1))
}

/// A mount in `/proc/self/mountinfo`.
#[derive(Debug, PartialEq, Eq)]
struct SystemMount {
    major: u32,
    minor: u32,
    filesystem: String,
    source: String,
}

impl SystemMount {
    /// The last mount on `point` (later mounts hide earlier ones).
    fn find(mountinfo: &str, point: &str) -> Option<Self> {
        mountinfo
            .lines()
            .filter_map(|line| Self::parse(line, point))
            .next_back()
    }

    fn parse(line: &str, point: &str) -> Option<Self> {
        let (fields, rest) = line.split_once(" - ")?;
        let mut fields = fields.split_whitespace();
        let device = fields.nth(2)?;
        if fields.nth(1)? != point {
            return None;
        }
        let (major, minor) = device.split_once(':')?;
        let mut rest = rest.split_whitespace();
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
            filesystem: rest.next()?.to_owned(),
            source: rest.next()?.to_owned(),
        })
    }

    /// The `/sys/class/block` name of the mount's device.
    fn block_name(&self, root: &Path) -> Option<String> {
        if self.major != 0 {
            let link = root.join(format!("sys/dev/block/{}:{}", self.major, self.minor));
            if let Some(name) = std::fs::read_link(link).ok().and_then(|to| file_name(&to)) {
                return Some(name);
            }
        }
        // Btrfs reports an anonymous device number: follow the source
        // (`/dev/mapper/root` leads to `/dev/dm-0`).
        let source = root.join(self.source.strip_prefix('/')?);
        let resolved: PathBuf = std::fs::canonicalize(source).ok()?;
        let name = file_name(&resolved)?;
        root.join("sys/class/block")
            .join(&name)
            .exists()
            .then_some(name)
    }
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name()?.to_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A directory standing for `/`, removed when the test ends.
    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "istmo-vpn-security-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("root");
            Self(path)
        }

        fn write(&self, path: &str, content: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            std::fs::write(path, content).expect("file");
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mountinfo(device: &str, filesystem: &str, source: &str) -> String {
        format!(
            "22 1 0:21 / /proc rw - proc proc rw\n\
             25 1 {device} / / rw,relatime shared:1 - {filesystem} {source} rw\n\
             30 25 0:25 / /tmp rw - tmpfs tmpfs rw\n"
        )
    }

    #[test]
    fn the_root_mount_is_found() {
        let mount =
            SystemMount::find(&mountinfo("259:2", "ext4", "/dev/nvme0n1p2"), "/").expect("root");
        assert_eq!((mount.major, mount.minor), (259, 2));
        assert_eq!(mount.filesystem, "ext4");
        assert_eq!(mount.source, "/dev/nvme0n1p2");
        assert_eq!(
            SystemMount::find("22 1 0:21 / /proc rw - proc proc rw\n", "/"),
            None
        );
    }

    #[test]
    fn luks_under_lvm_is_encrypted_and_a_bare_partition_is_not() {
        let root = Root::new();
        root.write("sys/class/block/dm-1/dm/uuid", "LVM-abc\n");
        root.write("sys/class/block/dm-1/slaves/dm-0/x", "");
        root.write("sys/class/block/dm-0/dm/uuid", "CRYPT-LUKS2-abc\n");
        root.write("sys/class/block/nvme0n1p2/size", "1");
        assert!(encrypted(&root.0, "dm-1", 0));
        assert!(!encrypted(&root.0, "nvme0n1p2", 0));
    }

    #[test]
    fn a_btrfs_root_is_followed_through_its_source() {
        let root = Root::new();
        root.write("sys/class/block/dm-0/dm/uuid", "CRYPT-LUKS2-abc\n");
        root.write("dev/dm-0", "");
        std::fs::create_dir_all(root.0.join("dev/mapper")).expect("directory");
        symlink(root.0.join("dev/dm-0"), root.0.join("dev/mapper/root")).expect("link");
        let mount =
            SystemMount::find(&mountinfo("0:33", "btrfs", "/dev/mapper/root"), "/").expect("root");
        assert_eq!(mount.block_name(&root.0).as_deref(), Some("dm-0"));
    }

    #[test]
    fn an_image_over_the_root_leads_to_the_disk_under_it() {
        let root = Root::new();
        root.write("sys/class/block/dm-0/dm/uuid", "CRYPT-LUKS2-abc\n");
        root.write("dev/dm-0", "");
        let mounts = "25 1 0:33 / / ro - overlay composefs ro\n\
                      26 25 0:34 /root /sysroot ro - btrfs /dev/dm-0 rw\n";
        let image = SystemMount::find(mounts, "/").expect("image");
        assert_eq!(image.block_name(&root.0), None);
        let disk = SystemMount::find(mounts, "/sysroot").expect("disk");
        assert_eq!(disk.block_name(&root.0).as_deref(), Some("dm-0"));
    }

    #[test]
    fn every_package_manager_s_database_counts() {
        for database in PACKAGE_DATABASES {
            let root = Root::new();
            root.write(database, "");
            assert!(updated_at_in(&root.0).is_some(), "{database}");
        }
    }

    #[test]
    fn zfs_tells_its_encryption() {
        assert_eq!(zfs_encrypted("aes-256-gcm\n"), Some(true));
        assert_eq!(zfs_encrypted("off\n"), Some(false));
        assert_eq!(zfs_encrypted("-\n"), None);
    }

    #[test]
    fn ufw_is_read_from_its_configuration() {
        assert!(ufw_enabled("# comment\nENABLED=yes\n"));
        assert!(!ufw_enabled("ENABLED=no\n"));
    }

    #[test]
    fn nixos_counts_from_its_packages_date() {
        let root = Root::new();
        root.write(
            "run/current-system/nixos-version",
            "26.05.20261118.a1b2c3d\n",
        );
        root.write("var/lib/dpkg/status", "");
        assert_eq!(updated_at_in(&root.0), date(2026, 11, 18));
    }

    #[test]
    fn package_databases_count_from_their_last_change() {
        let root = Root::new();
        assert_eq!(updated_at_in(&root.0), None);
        root.write("var/lib/dpkg/status", "");
        let age = updated_at_in(&root.0)
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .expect("age");
        assert!(age < Duration::from_mins(5));
    }
}
