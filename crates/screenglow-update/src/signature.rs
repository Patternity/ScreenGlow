//! Ed25519 signatures over release manifests.
//!
//! The signature file published next to a manifest is a small JSON document:
//!
//! ```json
//! {"algorithm": "ed25519", "key_id": "1a2b3c4d5e6f7081", "signature": "<128 hex>"}
//! ```
//!
//! `key_id` is the first eight bytes of SHA-256 over the 32-byte public key. A manifest is
//! accepted only when the key is one of the [trusted keys](crate::trust) compiled into the
//! application and the signature over the exact manifest bytes verifies. Private keys never
//! live in the repository or the application: the `release-tool` feature reads one from a
//! file given at signing time.

use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::from_hex;

/// The only supported algorithm.
pub const ALGORITHM: &str = "ed25519";
/// Largest accepted signature document.
pub const MAX_SIGNATURE_BYTES: u64 = 4096;

/// A public key the application trusts for release manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    /// [`key_id`] of the key.
    pub id: String,
    /// The raw Ed25519 public key.
    pub public_key: [u8; 32],
}

impl TrustedKey {
    /// A trusted key from its hex encoding.
    pub fn from_hex(text: &str) -> Option<Self> {
        let public_key: [u8; 32] = from_hex(text)?.try_into().ok()?;
        Some(Self {
            id: key_id(&public_key),
            public_key,
        })
    }
}

/// The published signature document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureFile {
    /// Always `ed25519`.
    pub algorithm: String,
    /// Identifier of the signing key.
    pub key_id: String,
    /// The 64-byte signature in hex.
    pub signature: String,
}

/// Why a manifest signature was rejected.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SignatureError {
    /// This build has no trusted release key.
    #[error("this build trusts no release signing key")]
    NoTrustedKey,
    /// The signature file is malformed.
    #[error("malformed release signature: {0}")]
    Malformed(String),
    /// The manifest was signed with a key this build does not trust.
    #[error("the release was signed with an untrusted key {0}")]
    UntrustedKey(String),
    /// The signature does not match the manifest.
    #[error("the release manifest signature is invalid")]
    Invalid,
}

/// The identifier of a public key.
pub fn key_id(public_key: &[u8; 32]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, public_key);
    crate::to_hex(&digest.as_ref()[..8])
}

/// Verifies `manifest` against the signature document; returns the signing key's id.
pub fn verify(
    manifest: &[u8],
    signature_file: &[u8],
    trusted: &[TrustedKey],
) -> Result<String, SignatureError> {
    if trusted.is_empty() {
        return Err(SignatureError::NoTrustedKey);
    }
    if signature_file.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err(SignatureError::Malformed("the document is too large".into()));
    }
    let document: SignatureFile = serde_json::from_slice(signature_file)
        .map_err(|error| SignatureError::Malformed(error.to_string()))?;
    if document.algorithm != ALGORITHM {
        return Err(SignatureError::Malformed(format!(
            "unsupported algorithm {:?}",
            document.algorithm
        )));
    }
    let signature = from_hex(&document.signature)
        .filter(|bytes| bytes.len() == 64)
        .ok_or_else(|| SignatureError::Malformed("the signature is not 64 bytes of hex".into()))?;
    let key = trusted
        .iter()
        .find(|key| key.id == document.key_id)
        .ok_or_else(|| SignatureError::UntrustedKey(document.key_id.clone()))?;
    UnparsedPublicKey::new(&ED25519, key.public_key)
        .verify(manifest, &signature)
        .map_err(|_| SignatureError::Invalid)?;
    Ok(key.id.clone())
}

/// Release signing (the `release-tool` feature and tests only).
#[cfg(any(test, feature = "release-tool"))]
pub mod signing {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    use super::{ALGORITHM, SignatureFile, TrustedKey, key_id};
    use crate::to_hex;

    /// Generates a new key pair; returns the PKCS#8 private key document and the public key.
    pub fn generate() -> Result<(Vec<u8>, TrustedKey), String> {
        let document =
            Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|error| error.to_string())?;
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|error| error.to_string())?;
        let public_key: [u8; 32] = pair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected public key length".to_owned())?;
        Ok((
            document.as_ref().to_vec(),
            TrustedKey {
                id: key_id(&public_key),
                public_key,
            },
        ))
    }

    /// Signs `manifest` with a PKCS#8 Ed25519 private key.
    pub fn sign(private_key: &[u8], manifest: &[u8]) -> Result<SignatureFile, String> {
        let pair = Ed25519KeyPair::from_pkcs8(private_key)
            .map_err(|error| format!("invalid private key: {error}"))?;
        let public_key: [u8; 32] = pair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected public key length".to_owned())?;
        Ok(SignatureFile {
            algorithm: ALGORITHM.into(),
            key_id: key_id(&public_key),
            signature: to_hex(pair.sign(manifest).as_ref()),
        })
    }

    /// The public key of a PKCS#8 private key.
    pub fn public_key(private_key: &[u8]) -> Result<TrustedKey, String> {
        let pair = Ed25519KeyPair::from_pkcs8(private_key)
            .map_err(|error| format!("invalid private key: {error}"))?;
        let public_key: [u8; 32] = pair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| "unexpected public key length".to_owned())?;
        Ok(TrustedKey {
            id: key_id(&public_key),
            public_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trusted_keys_and_exact_bytes_verify() {
        let (private, trusted) = signing::generate().expect("key");
        let (other_private, other) = signing::generate().expect("other key");
        let manifest = b"{\"version\":\"0.2.0\"}\n";
        let signed = serde_json::to_vec(&signing::sign(&private, manifest).expect("signed")).expect("json");
        assert_eq!(
            verify(manifest, &signed, std::slice::from_ref(&trusted)),
            Ok(trusted.id.clone())
        );
        assert_eq!(
            verify(
                b"{\"version\":\"0.2.1\"}\n",
                &signed,
                std::slice::from_ref(&trusted)
            ),
            Err(SignatureError::Invalid),
            "one changed byte"
        );
        assert_eq!(verify(manifest, &signed, &[]), Err(SignatureError::NoTrustedKey));
        assert!(matches!(
            verify(manifest, &signed, std::slice::from_ref(&other)),
            Err(SignatureError::UntrustedKey(_))
        ));
        // A signature by another key that claims the trusted key's id.
        let mut forged = signing::sign(&other_private, manifest).expect("signed");
        forged.key_id.clone_from(&trusted.id);
        let forged = serde_json::to_vec(&forged).expect("json");
        assert_eq!(
            verify(manifest, &forged, std::slice::from_ref(&trusted)),
            Err(SignatureError::Invalid)
        );
        for malformed in [
            &b"not json"[..],
            br#"{"algorithm":"rsa","key_id":"x","signature":"00"}"#,
            br#"{"algorithm":"ed25519","key_id":"x","signature":"zz"}"#,
        ] {
            assert!(matches!(
                verify(manifest, malformed, std::slice::from_ref(&trusted)),
                Err(SignatureError::Malformed(_))
            ));
        }
        assert_eq!(
            TrustedKey::from_hex(&crate::to_hex(&trusted.public_key)),
            Some(trusted.clone())
        );
        assert_eq!(signing::public_key(&private).expect("public"), trusted);
    }
}
