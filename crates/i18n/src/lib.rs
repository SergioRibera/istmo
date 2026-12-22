//! Localization for [`istmo`](https://docs.rs/istmo) apps.
//!
//! * **Messages** — [Fluent](https://projectfluent.org/) files under
//!   `locales/<language>/*.ftl`, embedded at compile time. The build
//!   script ([`build::emit`]) refuses files that do not parse, messages
//!   defined twice, and languages that miss messages of the reference
//!   language, add messages it lacks or read other variables in one.
//!   [`t!`] looks a message up in the interface language through the
//!   fallback chain; plurals and selectors live in the catalogs.
//! * **Language** — [`I18n`] negotiates the interface language from the
//!   app's choice and the system's preferred languages against the
//!   languages the app ships, and wakes a [`Changes`] feed whenever it or
//!   the regional preferences change, so a UI can remount on
//!   [`I18n::generation`]. With the `istmo` feature,
//!   `I18n::follow_system` keeps it in step with istmo's
//!   `SystemInfoClient`.
//! * **Formatting** — [`Formatter`] writes numbers, percentages, dates,
//!   times, weekdays, relative days, durations and units with CLDR names
//!   and patterns ([`Formatter::covers`] lists the embedded languages)
//!   and the user's separators, clock, first weekday and unit system.
//!
//! Framework-agnostic: nothing here knows about a UI toolkit.
//!
//! ```ignore
//! // build.rs
//! fn main() {
//!     istmo_i18n::build::emit();
//! }
//!
//! // lib.rs
//! istmo_i18n::catalog!();
//!
//! fn start(system: &istmo::plugins::SystemInfoClient) -> std::io::Result<()> {
//!     let i18n = istmo_i18n::I18n::global();
//!     i18n.set_supported(CATALOG.languages());
//!     let _follower = i18n.follow_system(system)?;
//!     let title = istmo_i18n::t!("home-title");
//!     let sets = istmo_i18n::t!("sets-done", count = 3);
//!     Ok(())
//! }
//! ```

#![doc(html_root_url = "https://docs.rs/istmo-i18n")]

pub mod build;
pub mod calendar;
mod catalog;
pub mod check;
mod cldr;
pub mod format;
mod i18n;
mod language;
#[cfg(feature = "istmo")]
mod system;

pub use calendar::{CalendarError, Date, Time, Weekday};
pub use catalog::{Arg, Catalog, Embedded};
pub use format::{FormatPreferences, Formatter, Fraction, Plural};
pub use i18n::{Changes, I18n};
pub use language::{Language, LanguageError};
#[cfg(feature = "istmo")]
pub use system::{SystemFollower, system_languages};

/// Declare this crate's `CATALOG` from the files
/// [`build::emit`] found. Invoke once at the crate root.
#[macro_export]
macro_rules! catalog {
    () => {
        /// This crate's messages in every language it ships.
        pub(crate) static CATALOG: $crate::Catalog =
            $crate::Catalog::new(include!(concat!(env!("OUT_DIR"), "/istmo_i18n_catalog.rs")));
    };
}

/// A message of the invoking crate's [`catalog!`] in the language of
/// [`I18n::global`]: `t!("id")`, or `t!("id", name = value, …)`.
///
/// Numbers select plural forms and are shown with the user's
/// separators; anything else is shown through `Display`. Use
/// [`Arg::number_with`] for a number with fixed fraction digits.
// `crate::CATALOG` is the invoking crate's catalog on purpose.
#[expect(
    clippy::crate_in_macro_def,
    reason = "the macro reads the invoking crate's CATALOG"
)]
#[macro_export]
macro_rules! t {
    ($id:literal $(,)?) => {
        crate::CATALOG.text($id)
    };
    ($id:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        #[allow(unused_imports, reason = "one of the three applies per argument")]
        use $crate::__private::{ArgArg as _, DisplayArg as _, NumberArg as _};
        crate::CATALOG.text_with(
            $id,
            &[$((stringify!($name), (&&&$crate::__private::Wrap(&$value)).to_arg())),+],
        )
    }};
}

#[doc(hidden)]
pub mod __private {
    //! Picks the argument kind by autoref on `&&&Wrap<T>`: `ArgArg`
    //! (`&&Wrap<Arg>`) first, then `NumberArg` (`&Wrap<T>`) for numbers,
    //! then `DisplayArg` (`Wrap<T>`) for anything shown with `Display`.

    use std::fmt::Display;

    use super::Arg;

    #[derive(Debug)]
    pub struct Wrap<'a, T: ?Sized>(pub &'a T);

    pub trait Number: Copy {
        fn to_f64(self) -> f64;
        const WHOLE: bool;
    }

    macro_rules! numbers {
        ($whole:literal: $($ty:ty),*) => {$(
            impl Number for $ty {
                const WHOLE: bool = $whole;
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_lossless,
                    reason = "values shown to people; which lint fires depends on the type"
                )]
                fn to_f64(self) -> f64 {
                    self as f64
                }
            }
        )*};
    }

    numbers!(true: u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize);
    numbers!(false: f32, f64);

    pub trait ArgArg {
        fn to_arg(&self) -> Arg;
    }

    impl ArgArg for &&Wrap<'_, Arg> {
        fn to_arg(&self) -> Arg {
            self.0.clone()
        }
    }

    pub trait NumberArg {
        fn to_arg(&self) -> Arg;
    }

    impl<T: Number> NumberArg for &Wrap<'_, T> {
        fn to_arg(&self) -> Arg {
            if T::WHOLE {
                Arg::number_with(self.0.to_f64(), crate::Fraction::NONE)
            } else {
                Arg::number(self.0.to_f64())
            }
        }
    }

    pub trait DisplayArg {
        fn to_arg(&self) -> Arg;
    }

    impl<T: Display + ?Sized> DisplayArg for Wrap<'_, T> {
        fn to_arg(&self) -> Arg {
            Arg::text(self.0.to_string())
        }
    }
}
