//! Base64 and PEM helpers.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

/// Unpadded base64url (JWT segments, VAPID keys, Web Push keys).
pub(crate) fn url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes base64url with or without padding; also accepts the standard
/// alphabet, which some clients hand out for Web Push keys.
pub(crate) fn decode_any(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD.decode(trimmed).ok().or_else(|| {
        let standard: String = trimmed
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                other => other,
            })
            .collect();
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(standard)
            .ok()
    })
}

/// The DER bytes of the first PEM block labelled `label`, or of a bare
/// base64 body without armour.
pub(crate) fn pem_body(text: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let body = match (text.find(&begin), text.find(&end)) {
        (Some(start), Some(stop)) if start < stop => &text[start + begin.len()..stop],
        (None, None) => text,
        _ => return None,
    };
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(compact).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_both_alphabets_with_and_without_padding() {
        let bytes = [0xfb_u8, 0xff, 0xbf, 0x01];
        assert_eq!(decode_any(&url(&bytes)), Some(bytes.to_vec()));
        assert_eq!(decode_any("+/+/AQ=="), Some(bytes.to_vec()));
    }

    #[test]
    fn pem_body_reads_armoured_and_bare_bodies() {
        let pem = "-----BEGIN PRIVATE KEY-----\nAAEC\nAw==\n-----END PRIVATE KEY-----\n";
        assert_eq!(pem_body(pem, "PRIVATE KEY"), Some(vec![0, 1, 2, 3]));
        assert_eq!(pem_body("AAECAw==", "PRIVATE KEY"), Some(vec![0, 1, 2, 3]));
        assert_eq!(
            pem_body("-----BEGIN PRIVATE KEY-----\nAAEC", "PRIVATE KEY"),
            None
        );
    }
}
