//! The trust root: one minisign public key, fixed when the binary is built.

use minisign_verify::{PublicKey, Signature};

/// The build-time variable holding the release public key (the base64 line of
/// a minisign `.pub` file). Builds without it refuse every update.
pub const PUBLIC_KEY_ENV: &str = "ONEIRIC_UPDATE_PUBLIC_KEY";

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum KeyError {
    #[error(
        "this build has no update public key ({PUBLIC_KEY_ENV} was not set when it was built), so it cannot update itself"
    )]
    Missing,
    #[error("the update public key is not a valid minisign key: {0}")]
    Invalid(String),
}

/// A minisign public key that release manifests must be signed with.
#[derive(Clone)]
pub struct TrustedKey(PublicKey);

impl std::fmt::Debug for TrustedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustedKey(..)")
    }
}

impl TrustedKey {
    /// The key baked into this build through [`PUBLIC_KEY_ENV`].
    pub fn from_build() -> Result<Self, KeyError> {
        Self::from_optional(option_env!("ONEIRIC_UPDATE_PUBLIC_KEY"))
    }

    fn from_optional(value: Option<&str>) -> Result<Self, KeyError> {
        match value.map(str::trim) {
            None | Some("") => Err(KeyError::Missing),
            Some(key) => Self::from_base64(key),
        }
    }

    /// A key from the base64 line of a minisign `.pub` file.
    pub fn from_base64(key: &str) -> Result<Self, KeyError> {
        PublicKey::from_base64(key.trim())
            .map(Self)
            .map_err(|err| KeyError::Invalid(err.to_string()))
    }

    /// Check a detached minisign signature (the text of a `.minisig` file)
    /// over `data`. Legacy (non-prehashed) Ed25519 signatures are refused;
    /// minisign 0.10 and later never produce them.
    pub fn verify(&self, data: &[u8], signature: &str) -> Result<(), String> {
        let signature = Signature::decode(signature).map_err(|err| err.to_string())?;
        self.0
            .verify(data, &signature, false)
            .map_err(|err| err.to_string())
    }
}

/// The committed test keypair. Test code only: see `test-fixtures/README.md`.
#[cfg(test)]
pub(crate) mod test_key {
    pub(crate) const PUBLIC: &str = include_str!("../test-fixtures/test-update-key.pub");
    const SECRET: &str = include_str!("../test-fixtures/test-update-key.key");

    pub(crate) fn trusted() -> super::TrustedKey {
        let line = PUBLIC.lines().nth(1).unwrap();
        super::TrustedKey::from_base64(line).unwrap()
    }

    /// Sign `data` the way `minisign -S` does (prehashed Ed25519).
    pub(crate) fn sign(data: &[u8]) -> String {
        let sk = minisign::SecretKeyBox::from_string(SECRET)
            .unwrap()
            .into_unencrypted_secret_key()
            .unwrap();
        minisign::sign(None, &sk, data, Some("test manifest"), None)
            .unwrap()
            .to_string()
    }

    /// A signature from a different, freshly generated key.
    pub(crate) fn sign_with_other_key(data: &[u8]) -> String {
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
        minisign::sign(None, &pair.sk, data, None, None)
            .unwrap()
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_without_a_key_refuses_to_update() {
        assert_eq!(
            TrustedKey::from_optional(None).unwrap_err(),
            KeyError::Missing
        );
        assert_eq!(
            TrustedKey::from_optional(Some("  ")).unwrap_err(),
            KeyError::Missing
        );
    }

    #[test]
    fn a_malformed_key_is_rejected() {
        assert!(matches!(
            TrustedKey::from_optional(Some("not a key")),
            Err(KeyError::Invalid(_))
        ));
    }

    #[test]
    fn a_signature_from_the_trusted_key_verifies() {
        let data = b"some manifest bytes";
        test_key::trusted()
            .verify(data, &test_key::sign(data))
            .unwrap();
    }

    #[test]
    fn a_signature_over_other_bytes_fails() {
        let signature = test_key::sign(b"original");
        assert!(test_key::trusted().verify(b"tampered", &signature).is_err());
    }

    #[test]
    fn a_signature_from_another_key_fails() {
        let data = b"some manifest bytes";
        let signature = test_key::sign_with_other_key(data);
        assert!(test_key::trusted().verify(data, &signature).is_err());
    }

    #[test]
    fn garbage_instead_of_a_signature_fails() {
        assert!(
            test_key::trusted()
                .verify(b"data", "not a signature")
                .is_err()
        );
    }
}
