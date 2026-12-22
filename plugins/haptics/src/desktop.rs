//! [`DesktopHaptics`]: trackpad feedback on macOS, nothing on Linux and
//! Windows.

use crate::{Feedback, Haptics, HapticsCapabilities, HapticsError};
#[cfg(target_os = "macos")]
use crate::{ImpactStyle, NotificationType};

/// Desktop backend.
///
/// * macOS — `NSHapticFeedbackManager.defaultPerformer`. A Force Touch
///   trackpad plays it while the user touches it; other pointing devices
///   play nothing, and macOS gives no way to tell, so
///   [`capabilities`](Haptics::capabilities) reports it available.
///   Selection changes play the *alignment* pattern, heavy and rigid
///   impacts and warnings and failures the *level change* pattern, the
///   rest the *generic* one.
/// * Linux and Windows — no haptics API for pointing devices: reports
///   nothing available and accepts every call without doing anything.
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopHaptics;

impl Haptics for DesktopHaptics {
    async fn capabilities(&self) -> HapticsCapabilities {
        HapticsCapabilities {
            available: cfg!(target_os = "macos"),
            enabled: true,
        }
    }

    async fn prepare(&self, _feedback: Feedback) -> Result<(), HapticsError> {
        Ok(())
    }

    async fn play(&self, feedback: Feedback) -> Result<(), HapticsError> {
        #[cfg(target_os = "macos")]
        macos::perform(feedback);
        #[cfg(not(target_os = "macos"))]
        let _ = feedback;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2_app_kit::{
        NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
        NSHapticFeedbackPerformer,
    };

    use super::{Feedback, ImpactStyle, NotificationType};

    pub(super) fn perform(feedback: Feedback) {
        let pattern = match feedback {
            Feedback::Selection => NSHapticFeedbackPattern::Alignment,
            Feedback::Impact(ImpactStyle::Heavy | ImpactStyle::Rigid)
            | Feedback::Notification(NotificationType::Warning | NotificationType::Failure) => {
                NSHapticFeedbackPattern::LevelChange
            }
            Feedback::Impact(ImpactStyle::Light | ImpactStyle::Medium | ImpactStyle::Soft)
            | Feedback::Notification(NotificationType::Success) => NSHapticFeedbackPattern::Generic,
        };
        NSHapticFeedbackManager::defaultPerformer()
            .performFeedbackPattern_performanceTime(pattern, NSHapticFeedbackPerformanceTime::Now);
    }
}
