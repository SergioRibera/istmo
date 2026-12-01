//! Plain data shared by the typed API and the istmo plugin. With the
//! `istmo` feature these types also travel on the bus.

use std::fmt;

use istmo_menu::MenuError;

/// How often an animation runs.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Repeat {
    #[default]
    Forever,
    /// Runs this many times, then keeps showing the last frame.
    Times(u32),
}

/// What a left click on the icon does.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PrimaryAction {
    /// Opens the menu.
    #[default]
    ShowMenu,
    /// Reports a click ([`Event::Click`](crate::Event::Click)); a right
    /// click opens the menu.
    Activate,
}

/// Text shown when hovering the icon.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tooltip {
    pub title: String,
    /// A second paragraph, where the platform shows one.
    pub body: Option<String>,
}

impl Tooltip {
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: None,
        }
    }

    #[must_use]
    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }
}

impl From<&str> for Tooltip {
    fn from(title: &str) -> Self {
        Self::new(title)
    }
}

impl From<String> for Tooltip {
    fn from(title: String) -> Self {
        Self::new(title)
    }
}

/// A rectangle in screen coordinates, physical pixels.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where the icon is on screen, as far as the platform tells.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub rect: Rect,
    /// Scale of the monitor holding the rect (1.0 when unknown).
    pub scale: f64,
    pub precision: AnchorPrecision,
}

/// How much an [`Anchor`] can be trusted.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AnchorPrecision {
    /// The icon's own rectangle.
    IconRect,
    /// The point clicked; the rect is 0 × 0.
    ClickPoint,
    /// A point from the tray host whose meaning varies by host
    /// (Wayland panels often send 0, 0).
    Unreliable,
}

/// A click on the icon.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    /// Where the icon is, to place a window next to it.
    pub anchor: Option<Anchor>,
}

/// A scroll over the icon.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScrollDelta {
    /// Steps as the host reports them (120 per wheel notch on most);
    /// positive is down / right.
    pub delta: i32,
    pub orientation: Orientation,
}

/// Axis of a [`ScrollDelta`].
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Orientation {
    Vertical,
    Horizontal,
}

/// Whether something shows tray items right now.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HostState {
    Available,
    /// Nothing shows tray items (GNOME without the `AppIndicator`
    /// extension). Items appear when a host does.
    Missing,
    /// The tray host restarted (explorer.exe, the panel); items were
    /// added again.
    Restarted,
}

/// The platform service a backend talks to.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TrayBackend {
    /// Linux `StatusNotifierItem` + `com.canonical.dbusmenu`.
    Sni,
    /// Windows notification area.
    Win32,
    /// macOS menu bar.
    AppKit,
    /// The browser tab's favicon.
    Favicon,
    /// No tray on this platform.
    Unavailable,
}

/// How a backend provides a feature.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Support {
    Native,
    /// Built by the crate from other platform features.
    Emulated,
    /// Sent to the tray host, which may or may not show it.
    HostDependent,
    /// Ignored.
    Unsupported,
}

/// Menu features per backend.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MenuSupport {
    pub check: Support,
    pub mixed: Support,
    pub radio: Support,
    pub item_icons: Support,
    pub shortcuts: Support,
    pub header: Support,
    pub subtitle: Support,
    pub badge: Support,
    pub default_item: Support,
    pub mnemonics: Support,
    /// Changes show while the menu is open.
    pub live_while_open: Support,
}

impl MenuSupport {
    /// No menu at all.
    pub const NONE: Self = Self {
        check: Support::Unsupported,
        mixed: Support::Unsupported,
        radio: Support::Unsupported,
        item_icons: Support::Unsupported,
        shortcuts: Support::Unsupported,
        header: Support::Unsupported,
        subtitle: Support::Unsupported,
        badge: Support::Unsupported,
        default_item: Support::Unsupported,
        mnemonics: Support::Unsupported,
        live_while_open: Support::Unsupported,
    };
}

/// Events per backend.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventSupport {
    pub activate: Support,
    pub secondary: Support,
    pub double_click: Support,
    pub scroll: Support,
    pub menu_open_close: Support,
}

impl EventSupport {
    /// No events at all.
    pub const NONE: Self = Self {
        activate: Support::Unsupported,
        secondary: Support::Unsupported,
        double_click: Support::Unsupported,
        scroll: Support::Unsupported,
        menu_open_close: Support::Unsupported,
    };
}

/// What the running backend does natively, emulates or ignores.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayCapabilities {
    pub backend: TrayBackend,
    pub host: HostState,
    /// Most items at once; `None` = no limit.
    pub max_items: Option<u32>,
    /// Shortest animation frame the backend shows.
    pub min_frame_ms: u32,
    pub image_names: Support,
    pub template_images: Support,
    pub title: Support,
    pub tooltip_body: Support,
    pub menu: MenuSupport,
    pub events: EventSupport,
    pub anchor: Option<AnchorPrecision>,
}

impl TrayCapabilities {
    /// A report where nothing is supported.
    #[must_use]
    pub const fn none(backend: TrayBackend) -> Self {
        Self {
            backend,
            host: HostState::Missing,
            max_items: Some(0),
            min_frame_ms: 0,
            image_names: Support::Unsupported,
            template_images: Support::Unsupported,
            title: Support::Unsupported,
            tooltip_body: Support::Unsupported,
            menu: MenuSupport::NONE,
            events: EventSupport::NONE,
            anchor: None,
        }
    }
}

/// A call or part of a spec the backend cannot honour at all.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    Tray,
    Menu,
    Title,
    Tooltip,
    Visibility,
    PlatformNames,
}

/// A bound a call went past.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LimitKind {
    /// More tray items than the backend shows.
    Items,
    /// An image file larger than the crate decodes.
    ImageBytes,
    /// A decoded image larger than the crate keeps.
    ImageSize,
    /// More animation frames than the crate keeps.
    Frames,
    /// A text longer than the crate accepts.
    Text,
}

/// Why an image was refused.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageError {
    /// The animation frame, `0` for a static icon.
    pub frame: u32,
    /// The representation within the icon.
    pub rep: u32,
    pub reason: ImageFailure,
}

/// What was wrong with an image.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImageFailure {
    /// The icon lists no representation the backend can show.
    NothingUsable,
    /// The bytes do not decode.
    Decode(String),
    /// The format's cargo feature is off.
    FormatNotCompiled,
    /// The image has no pixels.
    Empty,
}

/// Why a tray call failed.
#[cfg_attr(feature = "istmo", istmo_macros::message(crate = "::istmo_core"))]
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TrayError {
    Unsupported(Feature),
    /// The tray item was removed.
    UnknownTray,
    UnknownIcon,
    InvalidMenu(MenuError),
    Image(ImageError),
    Limit(LimitKind),
    /// An OS call failed; the text is for logs.
    Platform(String),
    ShutDown,
    /// The runtime answered with an error of its own; the text is for
    /// logs.
    Bus(String),
    /// An action the menu does not have.
    UnknownAction,
    /// Two items of a menu share an action.
    DuplicateAction,
    /// A shortcut that does not parse; the text says why.
    InvalidShortcut(String),
}

impl fmt::Display for TrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(feature) => write!(f, "tray: {feature:?} is not supported here"),
            Self::UnknownTray => f.write_str("tray: the tray item was removed"),
            Self::UnknownIcon => f.write_str("tray: no such registered icon"),
            Self::InvalidMenu(err) => write!(f, "tray: invalid menu: {err}"),
            Self::Image(err) => write!(
                f,
                "tray: icon frame {} representation {}: {}",
                err.frame, err.rep, err.reason
            ),
            Self::Limit(kind) => write!(f, "tray: {kind:?} limit exceeded"),
            Self::Platform(msg) => write!(f, "tray: platform error: {msg}"),
            Self::ShutDown => f.write_str("tray: the backend has shut down"),
            Self::Bus(msg) => write!(f, "tray: {msg}"),
            Self::UnknownAction => f.write_str("tray: the menu has no item with that action"),
            Self::DuplicateAction => f.write_str("tray: two menu items share an action"),
            Self::InvalidShortcut(msg) => write!(f, "tray: invalid shortcut: {msg}"),
        }
    }
}

impl fmt::Display for ImageFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingUsable => f.write_str("no representation this backend can show"),
            Self::Decode(msg) => write!(f, "does not decode: {msg}"),
            Self::FormatNotCompiled => f.write_str("format not compiled in"),
            Self::Empty => f.write_str("image has no pixels"),
        }
    }
}

impl std::error::Error for TrayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidMenu(err) => Some(err),
            _ => None,
        }
    }
}

impl From<MenuError> for TrayError {
    fn from(err: MenuError) -> Self {
        Self::InvalidMenu(err)
    }
}
