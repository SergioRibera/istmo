//! Icons: decoded once when made, cheap to clone and to swap.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use istmo_menu::{IconImage, ImageData};

use crate::engine::{DecodedIcon, IconFrames};
use crate::{Repeat, TrayError};

/// A picture for the tray or a menu item.
///
/// Decoding happens here, once: swapping icons later costs a pointer
/// copy. SVG is rasterised at each size a tray host asks for, PNG and
/// JPEG are scaled. Clones share the decoded image.
///
/// ```no_run
/// use istmo_tray::Icon;
///
/// let idle = Icon::svg(std::fs::read("idle.svg")?)?.template();
/// let busy = Icon::png(std::fs::read("busy.png")?)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Icon {
    decoded: Arc<DecodedIcon>,
    /// Identity in menus: a changed icon is a changed item.
    serial: u64,
}

impl std::fmt::Debug for Icon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Icon").field(&self.serial).finish()
    }
}

impl PartialEq for Icon {
    fn eq(&self, other: &Self) -> bool {
        self.serial == other.serial
    }
}

impl Eq for Icon {}

impl Icon {
    /// An SVG document. Needs the `svg` feature (on by default).
    ///
    /// # Errors
    /// [`TrayError::Image`] when it does not parse or the feature is off.
    pub fn svg(bytes: impl Into<Vec<u8>>) -> Result<Self, TrayError> {
        Self::from_image(&IconImage::new(ImageData::Svg(bytes.into())))
    }

    /// A PNG file.
    ///
    /// # Errors
    /// [`TrayError::Image`] when it does not decode or is too large.
    pub fn png(bytes: impl Into<Vec<u8>>) -> Result<Self, TrayError> {
        Self::from_image(&IconImage::new(ImageData::Png(bytes.into())))
    }

    /// A JPEG file (no transparency). Needs the `jpeg` feature (on by
    /// default).
    ///
    /// # Errors
    /// [`TrayError::Image`] when it does not decode or the feature is off.
    pub fn jpeg(bytes: impl Into<Vec<u8>>) -> Result<Self, TrayError> {
        Self::from_image(&IconImage::new(ImageData::Jpeg(bytes.into())))
    }

    /// A platform icon name: an SF Symbol on macOS, an icon theme name
    /// on Linux. Where there are no names (Windows, the web) setting it
    /// fails; [`from_image`](Self::from_image) takes a name with a
    /// picture to fall back on.
    ///
    /// # Errors
    /// Never today; kept fallible like the other constructors.
    pub fn named(name: impl Into<String>) -> Result<Self, TrayError> {
        Self::from_image(&IconImage::new(ImageData::PlatformName(name.into())))
    }

    /// An icon with several representations (an SVG, PNGs of several
    /// sizes, a platform name with a picture to fall back on), tried in
    /// order.
    ///
    /// # Errors
    /// [`TrayError::Image`] naming the representation that failed.
    pub fn from_image(image: &IconImage) -> Result<Self, TrayError> {
        Ok(Self::wrap(DecodedIcon::decode(image, 0)?))
    }

    /// The same picture as a macOS template image: only its alpha is
    /// used, and the system tints it for the menu bar's appearance.
    /// Ignored elsewhere.
    #[must_use]
    pub fn template(self) -> Self {
        Self::wrap(self.decoded.with_template(true))
    }

    fn wrap(decoded: DecodedIcon) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        Self {
            decoded: Arc::new(decoded),
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub(crate) const fn decoded(&self) -> &Arc<DecodedIcon> {
        &self.decoded
    }

    pub(crate) const fn serial(&self) -> u64 {
        self.serial
    }
}

impl TryFrom<&IconImage> for Icon {
    type Error = TrayError;

    fn try_from(image: &IconImage) -> Result<Self, TrayError> {
        Self::from_image(image)
    }
}

/// Frames shown in turn on the crate's own timer.
///
/// ```no_run
/// use std::time::Duration;
/// use istmo_tray::{Animation, Icon};
///
/// # fn frames() -> Vec<Icon> { Vec::new() }
/// let spinner = Animation::uniform(frames(), Duration::from_millis(90));
/// let blink = Animation::new([(frames()[0].clone(), Duration::from_millis(500))]).times(3);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Animation {
    frames: Vec<(Icon, Duration)>,
    repeat: Repeat,
}

impl Animation {
    /// Frames with their own durations, looping forever. Durations
    /// shorter than the backend shows are raised to its minimum.
    pub fn new(frames: impl IntoIterator<Item = (Icon, Duration)>) -> Self {
        Self {
            frames: frames.into_iter().collect(),
            repeat: Repeat::Forever,
        }
    }

    /// Frames shown `every` apart, looping forever.
    pub fn uniform(frames: impl IntoIterator<Item = Icon>, every: Duration) -> Self {
        Self::new(frames.into_iter().map(|icon| (icon, every)))
    }

    /// Runs `times` times, then keeps the last frame.
    #[must_use]
    pub const fn times(mut self, times: u32) -> Self {
        self.repeat = Repeat::Times(times);
        self
    }

    /// Runs once, then keeps the last frame.
    #[must_use]
    pub const fn once(self) -> Self {
        self.times(1)
    }

    #[must_use]
    pub const fn repeat(mut self, repeat: Repeat) -> Self {
        self.repeat = repeat;
        self
    }
}

/// What the tray icon shows: a picture or an animation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayIcon {
    Static(Icon),
    Animated(Animation),
}

impl From<Icon> for TrayIcon {
    fn from(icon: Icon) -> Self {
        Self::Static(icon)
    }
}

impl From<&Icon> for TrayIcon {
    fn from(icon: &Icon) -> Self {
        Self::Static(icon.clone())
    }
}

impl From<Animation> for TrayIcon {
    fn from(animation: Animation) -> Self {
        Self::Animated(animation)
    }
}

impl TrayIcon {
    pub(crate) fn frames(&self) -> IconFrames {
        match self {
            Self::Static(icon) => IconFrames::single(Arc::clone(icon.decoded())),
            Self::Animated(animation) => IconFrames {
                frames: animation
                    .frames
                    .iter()
                    .map(|(icon, duration)| (Arc::clone(icon.decoded()), *duration))
                    .collect(),
                repeat: animation.repeat,
            },
        }
    }
}
