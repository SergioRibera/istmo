//! KDE Plasma job views (`org.kde.JobViewServerV2` / `org.kde.JobViewV3`):
//! the progress UI Plasma draws for transfers, with a cancel button.
//! Used instead of a notification while one has progress, because
//! Plasma ignores the `value` hint.

use std::collections::HashMap;

use zbus::message::Flags;
use zbus::{OwnedObjectPath, Variant};

use super::bus::{Bus, wait};

pub(super) const SERVER: &str = "org.kde.JobViewServer";
const SERVER_PATH: &str = "/JobViewServer";
const SERVER_IFACE: &str = "org.kde.JobViewServerV2";
pub(super) const VIEW_IFACE: &str = "org.kde.JobViewV3";

/// The user can cancel the job (`cancelRequested`).
const KILLABLE: i32 = 0x0001;

/// What a job view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JobProps<'a> {
    pub(super) title: &'a str,
    pub(super) info: Option<&'a str>,
    pub(super) percent: Option<u32>,
}

impl JobProps<'_> {
    fn dict(&self) -> HashMap<&'static str, Variant<'_>> {
        // `request` adds two more.
        let mut out = HashMap::with_capacity(5);
        out.insert("title", Variant::from(self.title));
        if let Some(info) = self.info {
            out.insert("infoMessage", Variant::from(info));
        }
        if let Some(percent) = self.percent {
            out.insert("percent", Variant::from(percent));
        }
        out
    }
}

/// Whether a job server is on the bus.
pub(super) fn available(bus: &Bus) -> bool {
    bus.owner_of(SERVER).is_some()
}

/// A new job view for `desktop_entry`; its object path.
pub(super) fn request(
    bus: &Bus,
    desktop_entry: &str,
    props: &JobProps<'_>,
) -> zbus::Result<String> {
    let mut hints = props.dict();
    // Shown at once; the finished view goes away (the plugin posts the
    // final notification itself).
    hints.insert("immediate", Variant::from(true));
    hints.insert("transient", Variant::from(true));
    let reply = wait(bus.call_method(
        Some(SERVER),
        SERVER_PATH,
        Some(SERVER_IFACE),
        "requestView",
        &(desktop_entry, KILLABLE, hints),
    ))?;
    let path: OwnedObjectPath = reply.body().deserialize()?;
    let path = path.as_str().to_owned();
    // Plasma before 5.22 reads only `update`.
    update(bus, &path, props)?;
    Ok(path)
}

/// New properties for the view at `path`.
pub(super) fn update(bus: &Bus, path: &str, props: &JobProps<'_>) -> zbus::Result<()> {
    wait(bus.send(&no_reply(path, "update").build(&(props.dict(),))?))
}

/// Ends the view at `path` (no error).
pub(super) fn terminate(bus: &Bus, path: &str) -> zbus::Result<()> {
    let hints: HashMap<&str, Variant<'_>> = HashMap::new();
    wait(bus.send(&no_reply(path, "terminate").build(&(0_u32, "", hints))?))
}

/// `update` and `terminate` are `NoReply` methods: waiting for an answer
/// would wait for the call timeout.
fn no_reply<'a>(path: &'a str, member: &'a str) -> zbus::message::Builder<'a> {
    zbus::Message::method_call(path, member)
        .destination(SERVER)
        .interface(VIEW_IFACE)
        .with_flags(Flags::NO_REPLY_EXPECTED)
}
