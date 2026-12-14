//! The official update source and release signing keys, compiled into the application.
//!
//! `release-trust.json` next to this crate's manifest is the single, reviewed place that
//! names the official GitHub repository (`"owner/name"`) and the hex Ed25519 public keys
//! accepted for release manifests. Without them the application reports that no official
//! update channel is configured: it never guesses a repository and never accepts a manifest it
//! cannot verify.

use serde::Deserialize;

use crate::signature::TrustedKey;

/// The reviewed trust configuration.
const OFFICIAL: &str = include_str!("../release-trust.json");

/// A GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// Account or organization.
    pub owner: String,
    /// Repository name.
    pub name: String,
}

impl Repository {
    /// Parses `owner/name`; both parts use GitHub's allowed characters.
    pub fn parse(text: &str) -> Option<Self> {
        let (owner, name) = text.split_once('/')?;
        let valid = |part: &str| {
            !part.is_empty()
                && part.len() <= 100
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        };
        (valid(owner) && valid(name)).then(|| Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

impl std::fmt::Display for Repository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}/{}", self.owner, self.name)
    }
}

/// Where updates come from and which keys sign them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateTrust {
    /// The official repository; `None` until the project owner configures it.
    pub repository: Option<Repository>,
    /// Accepted release manifest keys.
    pub keys: Vec<TrustedKey>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    repository: Option<String>,
    keys: Vec<String>,
}

impl UpdateTrust {
    /// The configuration compiled into this build.
    pub fn official() -> Self {
        Self::parse(OFFICIAL).unwrap_or_default()
    }

    /// Parses a trust document; `None` when any entry is invalid.
    pub fn parse(text: &str) -> Option<Self> {
        let document: Document = serde_json::from_str(text).ok()?;
        let repository = match document.repository {
            Some(text) => Some(Repository::parse(&text)?),
            None => None,
        };
        let keys = document
            .keys
            .iter()
            .map(|key| TrustedKey::from_hex(key))
            .collect::<Option<Vec<_>>>()?;
        Some(Self { repository, keys })
    }

    /// Whether updates can be checked and verified with this configuration.
    pub fn is_configured(&self) -> bool {
        self.repository.is_some() && !self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiled_configuration_names_the_official_channel() {
        let official = UpdateTrust::official();
        assert_eq!(official, UpdateTrust::parse(OFFICIAL).expect("valid document"));
        assert!(official.is_configured());
        assert_eq!(
            official.repository.expect("repository").to_string(),
            "Patternity/ScreenGlow"
        );
        // The production release key (key ID a21451c3c500a9b5).
        assert_eq!(
            official
                .keys
                .iter()
                .map(|key| key.id.as_str())
                .collect::<Vec<_>>(),
            ["a21451c3c500a9b5"]
        );
    }

    #[test]
    fn repositories_and_keys_are_validated() {
        let key = "11".repeat(32);
        let trust = UpdateTrust::parse(&format!(
            r#"{{"repository":"Owner/Screen.Glow","keys":["{key}"]}}"#
        ))
        .expect("valid");
        assert!(trust.is_configured());
        assert_eq!(
            trust.repository.expect("repository").to_string(),
            "Owner/Screen.Glow"
        );
        for bad in [
            r#"{"repository":"owner","keys":[]}"#,
            r#"{"repository":"../x","keys":[]}"#,
            r#"{"repository":"o/n/x","keys":[]}"#,
            r#"{"repository":null,"keys":["abcd"]}"#,
            r#"{"repository":null,"keys":[],"extra":1}"#,
        ] {
            assert_eq!(UpdateTrust::parse(bad), None, "{bad}");
        }
    }
}
