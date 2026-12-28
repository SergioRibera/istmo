//! Files dragged into and out of a Flatpak sandbox, through the document
//! portal.
//!
//! A sandboxed app cannot open the host paths a `text/uri-list` names.
//! Sources that know about portals (GTK, Qt, Firefox, file managers)
//! also offer `application/vnd.portal.filetransfer`: its payload is a
//! key, and `org.freedesktop.portal.FileTransfer.RetrieveFiles` trades
//! it for paths under the document portal that the sandbox can read.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use istmo_bus::{Bus, wait};
use istmo_core::sync::lock;
use zbus::{Fd, Variant};

/// MIME type of a portal file transfer.
pub(super) const FILE_TRANSFER: &str = "application/vnd.portal.filetransfer";

/// Whether this process runs inside a Flatpak sandbox.
pub(super) fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// Trade the key a drag carried for the dropped files' paths.
pub(super) fn retrieve(payload: &[u8]) -> Result<Vec<PathBuf>, String> {
    let key = std::str::from_utf8(payload)
        .map_err(|err| format!("transfer key is not text: {err}"))?
        .trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if key.is_empty() {
        return Err("empty transfer key".to_owned());
    }
    let bus = Bus::session("istmo-dnd-bus").map_err(|err| err.to_string())?;
    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    let reply = wait(bus.call_method(
        Some("org.freedesktop.portal.Documents"),
        "/org/freedesktop/portal/documents",
        Some("org.freedesktop.portal.FileTransfer"),
        "RetrieveFiles",
        &(key, options),
    ))
    .map_err(|err| err.to_string())?;
    let paths: Vec<String> = reply.body().deserialize().map_err(|err| err.to_string())?;
    Ok(paths.into_iter().map(PathBuf::from).collect())
}

/// The transfers this app offers.
///
/// The portal ends the transfers of a connection when it closes, and the
/// target may trade the key after the drag is over, so one connection
/// stays open for all of them.
#[derive(Debug, Default)]
pub(super) struct Transfers {
    bus: Mutex<Option<Bus>>,
}

impl Transfers {
    /// Register `files` for a transfer out of the sandbox; the key goes to
    /// the target, which trades it with the portal for the files.
    pub(super) fn start(&self, files: &[PathBuf]) -> Result<String, String> {
        let opened: Vec<File> = files
            .iter()
            .map(File::open)
            .collect::<Result<_, _>>()
            .map_err(|err| err.to_string())?;
        let bus = self.bus().map_err(|err| err.to_string())?;
        let started = Self::register(&bus, &opened);
        // The session bus went away: the next drag connects again. After any
        // other error the connection still has the transfers under way.
        if matches!(started, Err(zbus::Error::InputOutput(_))) {
            *lock(&self.bus) = None;
        }
        started.map_err(|err| err.to_string())
    }

    fn bus(&self) -> zbus::Result<Bus> {
        let mut bus = lock(&self.bus);
        if let Some(open) = bus.as_ref() {
            return Ok(open.clone());
        }
        let opened = Bus::session("istmo-dnd-bus")?;
        *bus = Some(opened.clone());
        drop(bus);
        Ok(opened)
    }

    fn register(bus: &Bus, files: &[File]) -> zbus::Result<String> {
        let mut options: HashMap<&str, Variant<'_>> = HashMap::new();
        options.insert("writable", Variant::from(false));
        options.insert("autostop", Variant::from(true));
        let reply = wait(bus.call_method(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            Some("org.freedesktop.portal.FileTransfer"),
            "StartTransfer",
            &(options,),
        ))?;
        let key: String = reply.body().deserialize()?;
        let fds: Vec<Fd<'_>> = files.iter().map(Fd::from).collect();
        let none: HashMap<&str, Variant<'_>> = HashMap::new();
        wait(bus.call_method(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            Some("org.freedesktop.portal.FileTransfer"),
            "AddFiles",
            &(key.as_str(), fds, none),
        ))?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs against a real document portal: `tests/live/run.sh`.
    #[test]
    fn a_transfer_can_be_retrieved_after_it_was_offered() {
        if std::env::var_os("ISTMO_DND_TEST_PORTAL").is_none() {
            return;
        }
        let file = std::env::temp_dir().join(format!("istmo-dnd-{}.txt", std::process::id()));
        std::fs::write(&file, "dragged").unwrap();
        let transfers = Transfers::default();
        for _ in 0..2 {
            let key = transfers.start(std::slice::from_ref(&file)).unwrap();
            // The target asks from its own connection, some time later.
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert_eq!(
                retrieve(key.as_bytes()).unwrap(),
                std::slice::from_ref(&file)
            );
        }
        std::fs::remove_file(&file).unwrap();
    }
}
