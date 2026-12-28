//! How a process of the desktop ends without cutting an action short. A
//! phone ends its processes by itself.

use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use istmo_core::sync::lock;

use super::{Runs, Work};

/// How long the runs in progress may take to end once the app has to leave.
const PATIENCE: Duration = Duration::from_secs(5);

/// How long they may take to notice that they were cancelled.
const LAST_PATIENCE: Duration = Duration::from_secs(2);

impl Work {
    /// Accepts nothing more.
    pub(crate) fn leave(&self) {
        lock(&self.0.0).leaving = true;
        self.0.1.notify_all();
    }

    /// Waits until the app has to leave, or until nothing ran for `idle`
    /// while `is_busy` says no. From then on nothing starts.
    pub(crate) fn wait(&self, idle: Duration, is_busy: impl Fn() -> bool) {
        let mut runs = lock(&self.0.0);
        while !runs.leaving {
            let quiet = runs.ended.elapsed();
            let left = if runs.cancels.is_empty() {
                idle.saturating_sub(quiet)
            } else {
                idle
            };
            if left.is_zero() {
                drop(runs);
                let busy = is_busy();
                runs = lock(&self.0.0);
                if !busy && runs.cancels.is_empty() && runs.ended.elapsed() >= idle {
                    runs.leaving = true;
                    break;
                }
                if busy {
                    runs = self.pause(runs, Duration::from_millis(500));
                }
                continue;
            }
            runs = self.pause(runs, left);
        }
        runs = self.until_quiet(runs, PATIENCE);
        for cancel in runs.cancels.values() {
            cancel.cancel();
        }
        runs = self.until_quiet(runs, LAST_PATIENCE);
        if !runs.cancels.is_empty() {
            tracing::warn!("an action did not stop in time");
        }
        drop(runs);
    }

    fn until_quiet<'a>(
        &'a self,
        mut runs: MutexGuard<'a, Runs>,
        most: Duration,
    ) -> MutexGuard<'a, Runs> {
        let started = Instant::now();
        while !runs.cancels.is_empty() {
            let Some(left) = most
                .checked_sub(started.elapsed())
                .filter(|left| !left.is_zero())
            else {
                break;
            };
            runs = self.pause(runs, left);
        }
        runs
    }

    fn pause<'a>(&self, runs: MutexGuard<'a, Runs>, most: Duration) -> MutexGuard<'a, Runs> {
        self.0
            .1
            .wait_timeout(runs, most)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }
}
