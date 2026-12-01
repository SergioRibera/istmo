use std::fmt;
use std::str::FromStr;

use crate::validate::{KEY_NAMES, is_valid_key};
use crate::{Modifiers, Shortcut};

/// Why a shortcut string did not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShortcutParseError {
    /// Nothing after the last `+`.
    MissingKey,
    /// A part before the key is not a modifier name.
    UnknownModifier(String),
    /// The key is not one character or a known key name.
    BadKey(String),
}

impl fmt::Display for ShortcutParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey => f.write_str("the shortcut has no key"),
            Self::UnknownModifier(name) => write!(f, "`{name}` is not a modifier"),
            Self::BadKey(key) => write!(f, "`{key}` is not a key"),
        }
    }
}

impl std::error::Error for ShortcutParseError {}

impl Shortcut {
    #[must_use]
    pub fn new(modifiers: Modifiers, key: impl Into<String>) -> Self {
        Self {
            modifiers,
            key: key.into(),
        }
    }
}

/// Parses `Ctrl+Shift+S`, `Cmd+,`, `Alt+F4`.
///
/// Modifier names are case-insensitive: `Ctrl` / `Control`, `Shift`,
/// `Alt` / `Option`, `Super` / `Cmd` / `Command` / `Meta` / `Win`, and
/// `CmdOrCtrl` (`Cmd` on macOS, `Ctrl` elsewhere). A one-letter key is
/// upper-cased; key names (`Enter`, `PageUp`, `F5`) are matched without
/// regard to case.
///
/// ```
/// use istmo_menu::{Modifiers, Shortcut};
///
/// let save: Shortcut = "ctrl+shift+s".parse().unwrap();
/// assert_eq!(save, Shortcut::new(Modifiers::CONTROL | Modifiers::SHIFT, "S"));
/// assert!("Ctrl+".parse::<Shortcut>().is_err());
/// ```
impl FromStr for Shortcut {
    type Err = ShortcutParseError;

    fn from_str(text: &str) -> Result<Self, ShortcutParseError> {
        // `Ctrl++` and a lone `+` bind the plus key itself.
        let text = text.trim();
        let (mods, key) = if text == "+" {
            ("", "+")
        } else if let Some(head) = text.strip_suffix("++") {
            (head, "+")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };
        let key = canonical_key(key.trim())?;
        let mut modifiers = Modifiers::NONE;
        for name in mods.split('+').map(str::trim).filter(|n| !n.is_empty()) {
            modifiers = modifiers | modifier(name)?;
        }
        Ok(Self { modifiers, key })
    }
}

fn modifier(name: &str) -> Result<Modifiers, ShortcutParseError> {
    let lower = name.to_ascii_lowercase();
    Ok(match lower.as_str() {
        "ctrl" | "control" => Modifiers::CONTROL,
        "shift" => Modifiers::SHIFT,
        "alt" | "option" | "opt" => Modifiers::ALT,
        "super" | "cmd" | "command" | "meta" | "win" => Modifiers::SUPER,
        "cmdorctrl" | "commandorcontrol" => {
            if cfg!(target_os = "macos") {
                Modifiers::SUPER
            } else {
                Modifiers::CONTROL
            }
        }
        _ => return Err(ShortcutParseError::UnknownModifier(name.to_owned())),
    })
}

fn canonical_key(key: &str) -> Result<String, ShortcutParseError> {
    if key.is_empty() {
        return Err(ShortcutParseError::MissingKey);
    }
    let mut chars = key.chars();
    let canonical = if let (Some(c), None) = (chars.next(), chars.next()) {
        c.to_uppercase().collect()
    } else if let Some(name) = KEY_NAMES.iter().find(|n| n.eq_ignore_ascii_case(key)) {
        (*name).to_owned()
    } else if let Some(number) = key.strip_prefix(['f', 'F']) {
        format!("F{number}")
    } else {
        key.to_owned()
    };
    let parsed = Shortcut::new(Modifiers::NONE, canonical);
    if is_valid_key(&parsed) {
        Ok(parsed.key)
    } else {
        Err(ShortcutParseError::BadKey(key.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_keys() {
        let cases = [
            ("Ctrl+O", Modifiers::CONTROL, "O"),
            ("shift + alt + f5", Modifiers::SHIFT | Modifiers::ALT, "F5"),
            ("Cmd+,", Modifiers::SUPER, ","),
            ("Ctrl++", Modifiers::CONTROL, "+"),
            ("pageup", Modifiers::NONE, "PageUp"),
            ("+", Modifiers::NONE, "+"),
        ];
        for (text, modifiers, key) in cases {
            assert_eq!(text.parse(), Ok(Shortcut::new(modifiers, key)), "{text}");
        }
    }

    #[test]
    fn refuses_what_is_not_a_shortcut() {
        assert_eq!(
            "Ctrl+".parse::<Shortcut>(),
            Err(ShortcutParseError::MissingKey)
        );
        assert_eq!(
            "Hyper+K".parse::<Shortcut>(),
            Err(ShortcutParseError::UnknownModifier("Hyper".to_owned()))
        );
        assert_eq!(
            "Ctrl+F25".parse::<Shortcut>(),
            Err(ShortcutParseError::BadKey("F25".to_owned()))
        );
    }
}
