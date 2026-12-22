//! System back navigation for [`istmo`](https://docs.rs/istmo).
//!
//! Android's back button and back gesture belong to the app only while it
//! has somewhere to go back to: a dialog to close, a screen to pop. With
//! predictive back (apps opt in from Android 13, which this plugin does;
//! the system animations are on by default from Android 15) the system
//! must know that *before* the gesture starts, to show either the app's
//! own animation or the back-to-home one. So the Rust UI keeps the platform told
//! ([`set_enabled`](BackNavigation::set_enabled)) and receives the
//! gestures it then owns ([`events`](BackNavigation::events)):
//!
//! ```ignore
//! let back = BackNavigationClient::from_runtime(&runtime)?;
//! let events = back.events()?;           // subscribe first
//! back.set_enabled(stack.len() > 1).await?;
//! while let Ok(StreamItem::Event(event)) = events.recv_async().await {
//!     match event {
//!         BackEvent::Progressed(p) => ui.peek_previous(p.progress),
//!         BackEvent::Cancelled => ui.settle(),
//!         BackEvent::Invoked => {
//!             if !ui.pop() {
//!                 back.default_back().await?; // nothing left: leave the app
//!             }
//!         }
//!         BackEvent::Started(_) => {}
//!     }
//! }
//! ```
//!
//! * Android — `OnBackPressedCallback` on a `ComponentActivity` (any API
//!   level; progress on API 34+), else the platform
//!   `OnBackInvokedDispatcher` (API 33+; `OnBackAnimationCallback`
//!   progress on 34+).
//! * iOS — no system back: [`capabilities`](BackNavigation::capabilities)
//!   says so, `set_enabled` is accepted and the event stream ends at once.
//!   Swipe-to-go-back is a gesture the app's own navigation draws.
//! * Desktop and web — [`NoSystemBack`], same answers. Escape, the mouse
//!   back button, `Alt+Left` (`Cmd+[` on macOS) and the browser's back
//!   are keyboard and pointer input the app's UI toolkit delivers; map
//!   them to the same "go back" action.

#![doc(html_root_url = "https://docs.rs/istmo-back")]

use std::fmt;

use istmo_macros::{message, plugin, stream};

/// Wire identifier for the back navigation plugin.
pub const BACK_PLUGIN_ID: &str = "istmo.back";

/// What the platform offers.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BackCapabilities {
    /// The platform has a system back (Android) this plugin delivers.
    pub system_back: bool,
    /// Back gestures report their progress ([`BackEvent::Started`],
    /// [`BackEvent::Progressed`], [`BackEvent::Cancelled`]): Android 14+.
    /// Without it only [`BackEvent::Invoked`] comes.
    pub predictive: bool,
}

/// The screen edge a back swipe started from.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackEdge {
    /// The left edge.
    Left,
    /// The right edge.
    Right,
    /// No edge: a button or a key (Android 16+ reports it).
    NoEdge,
}

/// Where a predictive back gesture is.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackProgress {
    /// How far the gesture went, 0.0 to 1.0.
    pub progress: f32,
    /// Touch position, in window pixels.
    pub touch_x: f32,
    /// Touch position, in window pixels.
    pub touch_y: f32,
    /// The edge the swipe started from.
    pub edge: BackEdge,
}

/// A back press or gesture the app owns (sent only while enabled).
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackEvent {
    /// A back gesture started.
    Started(BackProgress),
    /// The gesture moved.
    Progressed(BackProgress),
    /// The user let go without going back.
    Cancelled,
    /// Back: a gesture completed, or the button or key was pressed. Go
    /// back, or call [`default_back`](BackNavigation::default_back) when
    /// there is nowhere to go.
    Invoked,
}

/// Why a back navigation call failed.
#[message(crate = "::istmo_core")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BackError {
    /// No activity to act on (Android, between activities).
    NoActivity,
    /// A platform failure, with its message.
    Backend(String),
}

impl fmt::Display for BackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoActivity => f.write_str("no activity to handle back"),
            Self::Backend(msg) => write!(f, "back navigation backend error: {msg}"),
        }
    }
}

impl std::error::Error for BackError {}

/// Recover the typed error from a failed [`BackNavigationClient`] call.
impl From<istmo_core::IstmoError> for BackError {
    fn from(err: istmo_core::IstmoError) -> Self {
        match err {
            istmo_core::IstmoError::PluginError { bytes } => {
                istmo_core::codec::decode::<Self>(&bytes).map_or_else(
                    |e| Self::Backend(format!("decode plugin error payload: {e}")),
                    |(err, _)| err,
                )
            }
            other => Self::Backend(other.to_string()),
        }
    }
}

/// The plugin trait.
#[plugin(name = "istmo.back", crate = "::istmo_core")]
pub trait BackNavigation {
    /// What the platform offers.
    async fn capabilities(&self) -> BackCapabilities;

    /// Whether the app consumes back now: true while it has a dialog to
    /// close or a screen to pop. While false, back does what the system
    /// does with it (leave the app) and no events come. Starts false.
    async fn set_enabled(&self, enabled: bool) -> Result<(), BackError>;

    /// Back presses and gestures while enabled. Every subscriber gets
    /// every event; events with no subscriber are lost, so subscribe
    /// before enabling. Ends at once where there is no system back.
    #[stream]
    fn events(&self) -> BackEvent;

    /// What back does when the app does not take it: finish the activity
    /// or move the task to the back (Android). For an
    /// [`BackEvent::Invoked`] the app found nothing to go back to.
    async fn default_back(&self) -> Result<(), BackError>;
}

/// Backend for targets without a system back (desktop, the web, or tests):
/// reports none, accepts [`set_enabled`](BackNavigation::set_enabled) and
/// [`default_back`](BackNavigation::default_back) without doing anything,
/// and ends every event stream at once.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSystemBack;

impl BackNavigation for NoSystemBack {
    async fn capabilities(&self) -> BackCapabilities {
        BackCapabilities::default()
    }

    async fn set_enabled(&self, _enabled: bool) -> Result<(), BackError> {
        Ok(())
    }

    fn events(&self) -> flume::Receiver<BackEvent> {
        // The sender goes away at once: the stream ends.
        flume::bounded(1).1
    }

    async fn default_back(&self) -> Result<(), BackError> {
        Ok(())
    }
}
