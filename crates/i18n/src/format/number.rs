//! Numbers and percentages.

use super::{Formatter, Fraction};

/// `value` (not negative) rounded to `fraction`, as ASCII integer and
/// fraction digits, trailing zeros beyond the minimum dropped.
pub(super) fn digits(value: f64, fraction: Fraction) -> (String, String) {
    let text = format!("{:.*}", usize::from(fraction.max()), value);
    let (int, frac) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let keep = frac
        .trim_end_matches('0')
        .len()
        .max(usize::from(fraction.min()));
    (int.to_owned(), frac.get(..keep).unwrap_or(frac).to_owned())
}

impl Formatter {
    /// `value` with the user's separators and `fraction` digits:
    /// `1,234.5` in English, `1.234,5` in Spanish.
    #[must_use]
    pub fn number(&self, value: f64, fraction: Fraction) -> String {
        self.number_with(value, fraction, true)
    }

    /// A whole number with the user's group separator.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        reason = "integers past 2^53 lose precision; counts shown to people never get there"
    )]
    pub fn integer(&self, value: i64) -> String {
        self.number(value as f64, Fraction::NONE)
    }

    /// `ratio` (`0.25` for 25 %) as a percentage with the language's
    /// pattern: `25%` in English, `25 %` in Spanish.
    #[must_use]
    pub fn percent(&self, ratio: f64, fraction: Fraction) -> String {
        let number = self.number(ratio * 100.0, fraction);
        let data = self.inner.data;
        // CLDR percent patterns are `#,##0%`-like: the number part, with
        // a prefix or suffix around it.
        let pattern = data.percent_pattern;
        let start = pattern.find(['#', '0']).unwrap_or(0);
        let end = pattern.rfind(['#', '0']).map_or(pattern.len(), |i| i + 1);
        let affix = |part: &str| part.replace('%', data.percent_sign);
        let text = format!(
            "{}{number}{}",
            affix(pattern.get(..start).unwrap_or_default()),
            affix(pattern.get(end..).unwrap_or_default())
        );
        self.finish(text)
    }

    pub(crate) fn number_with(&self, value: f64, fraction: Fraction, grouping: bool) -> String {
        if value.is_nan() {
            return "NaN".to_owned();
        }
        let data = self.inner.data;
        if value.is_infinite() {
            let sign = if value < 0.0 { data.minus } else { "" };
            return format!("{sign}∞");
        }
        let (int, frac) = digits(value.abs(), fraction);
        let negative = value < 0.0 && (int.bytes().chain(frac.bytes()).any(|b| b != b'0'));
        let mut out = String::with_capacity(int.len() + frac.len() + 4);
        if negative {
            out.push_str(data.minus);
        }
        let group_needed =
            grouping && int.len() >= 3 + usize::from(data.minimum_grouping_digits.max(1));
        if group_needed {
            let first = int.len() % 3;
            for (index, digit) in int.char_indices() {
                if index > 0 && (index + 3 - first) % 3 == 0 {
                    out.push_str(&self.inner.group);
                }
                out.push(digit);
            }
        } else {
            out.push_str(&int);
        }
        if !frac.is_empty() {
            out.push_str(&self.inner.decimal);
            out.push_str(&frac);
        }
        self.finish(out)
    }
}

#[cfg(test)]
mod tests {
    use super::digits;
    use crate::format::Fraction;

    #[test]
    fn rounding_and_trailing_zeros() {
        assert_eq!(digits(1.25, Fraction::up_to(1)), ("1".into(), "2".into()));
        assert_eq!(digits(1.0, Fraction::up_to(2)), ("1".into(), String::new()));
        assert_eq!(digits(1.0, Fraction::exactly(2)), ("1".into(), "00".into()));
        assert_eq!(digits(2.5, Fraction::NONE), ("2".into(), String::new()));
        assert_eq!(
            digits(1234.567, Fraction::between(1, 2)),
            ("1234".into(), "57".into())
        );
    }
}
