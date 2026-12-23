//! Compact JWS signing (ES256 for APNs and VAPID, RS256 for Google
//! service accounts) over `ring`.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair,
};

use crate::CredentialsError;
use crate::b64;

/// Seconds since the Unix epoch.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `base64url(header) . base64url(claims)`.
fn signing_input(header: &serde_json::Value, claims: &serde_json::Value) -> String {
    format!(
        "{}.{}",
        b64::url(header.to_string().as_bytes()),
        b64::url(claims.to_string().as_bytes())
    )
}

/// An ECDSA P-256 key signing with SHA-256 (`ES256`, JWS fixed-size
/// `r || s` signatures).
pub(crate) struct Es256 {
    pair: EcdsaKeyPair,
}

impl fmt::Debug for Es256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Es256").finish_non_exhaustive()
    }
}

impl Es256 {
    /// From a PKCS#8 document (an Apple `.p8` file's DER). `ring` needs
    /// the public key inside the document, which Apple and OpenSSL
    /// (`openssl pkcs8 -topk8`) both write.
    pub(crate) fn from_pkcs8(der: &[u8]) -> Result<Self, CredentialsError> {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &SystemRandom::new())
            .map(|pair| Self { pair })
            .map_err(|_| CredentialsError::Rejected("not a P-256 PKCS#8 key with its public key"))
    }

    /// From a raw 32-byte private scalar and its 65-byte uncompressed
    /// public point (the usual VAPID key pair format).
    pub(crate) fn from_raw(private: &[u8], public: &[u8]) -> Result<Self, CredentialsError> {
        EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            private,
            public,
            &SystemRandom::new(),
        )
        .map(|pair| Self { pair })
        .map_err(|_| CredentialsError::Rejected("not a matching P-256 key pair"))
    }

    /// Uncompressed public point (65 bytes).
    pub(crate) fn public_key(&self) -> &[u8] {
        self.pair.public_key().as_ref()
    }

    /// A signed compact JWT.
    pub(crate) fn sign(
        &self,
        header: &serde_json::Value,
        claims: &serde_json::Value,
    ) -> Result<String, CredentialsError> {
        let input = signing_input(header, claims);
        let signature = self
            .pair
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| CredentialsError::Signing)?;
        Ok(format!("{input}.{}", b64::url(signature.as_ref())))
    }
}

/// An RSA key signing with PKCS#1 v1.5 and SHA-256 (`RS256`).
pub(crate) struct Rs256 {
    pair: RsaKeyPair,
}

impl fmt::Debug for Rs256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rs256").finish_non_exhaustive()
    }
}

impl Rs256 {
    /// From a PKCS#8 document (a service account's `private_key`).
    pub(crate) fn from_pkcs8(der: &[u8]) -> Result<Self, CredentialsError> {
        RsaKeyPair::from_pkcs8(der)
            .map(|pair| Self { pair })
            .map_err(|_| CredentialsError::Rejected("not an RSA PKCS#8 key"))
    }

    /// A signed compact JWT.
    pub(crate) fn sign(
        &self,
        header: &serde_json::Value,
        claims: &serde_json::Value,
    ) -> Result<String, CredentialsError> {
        let input = signing_input(header, claims);
        let mut signature = vec![0; self.pair.public().modulus_len()];
        self.pair
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                input.as_bytes(),
                &mut signature,
            )
            .map_err(|_| CredentialsError::Signing)?;
        Ok(format!("{input}.{}", b64::url(&signature)))
    }
}

#[cfg(test)]
mod tests {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use serde_json::json;

    use super::*;

    #[test]
    fn es256_tokens_verify_with_the_public_key() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let key = Es256::from_pkcs8(pkcs8.as_ref()).unwrap();
        let token = key
            .sign(
                &json!({"alg": "ES256", "kid": "K"}),
                &json!({"iss": "T", "iat": 1}),
            )
            .unwrap();
        let (input, signature) = token.rsplit_once('.').unwrap();
        let signature = b64::decode_any(signature).unwrap();
        assert_eq!(signature.len(), 64);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key.public_key())
            .verify(input.as_bytes(), &signature)
            .unwrap();
        let header = b64::decode_any(input.split('.').next().unwrap()).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&header).unwrap(),
            json!({"alg": "ES256", "kid": "K"})
        );
    }
}
