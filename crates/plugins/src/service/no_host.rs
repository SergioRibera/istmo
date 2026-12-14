//! Targets without a desktop service host: no link ever exists, so a
//! [`ServiceContext`](super::ServiceContext) talks to nothing beyond the
//! `istmo.service_control` plugin.

use std::convert::Infallible;
use std::io;
use std::time::Duration;

use super::ServiceManager;

/// Never constructed off desktop.
#[derive(Debug)]
pub(crate) struct HostLink {
    never: Infallible,
}

impl HostLink {
    pub(crate) const fn service_id(&self) -> &str {
        match self.never {}
    }

    pub(crate) const fn manager(&self) -> ServiceManager {
        match self.never {}
    }

    pub(crate) const fn ready(&self) -> io::Result<()> {
        match self.never {}
    }

    pub(crate) const fn status(&self, _text: &str) -> io::Result<()> {
        match self.never {}
    }

    pub(crate) const fn watchdog_interval(&self) -> Option<Duration> {
        match self.never {}
    }

    pub(crate) const fn watchdog(&self) -> io::Result<()> {
        match self.never {}
    }

    pub(crate) const fn finished(&self, _outcome: Result<(), String>) {
        match self.never {}
    }
}
