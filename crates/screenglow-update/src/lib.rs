//! Software updates for the installer-free ScreenGlow distribution.
//!
//! The pieces, from network to disk:
//!
//! - [`release`]: provider-independent releases, channels and the choice of an update.
//! - [`github`]: the GitHub Releases provider (public API, no token, conditional requests,
//!   rate limits) and verified downloads restricted to the official repository.
//! - [`manifest`] and [`signature`]: the signed release manifest (Ed25519 over the exact
//!   bytes) that names every artifact with its platform, size and SHA-256 and every file of
//!   the distribution.
//! - [`archive`]: extraction that accepts only the manifest's files and rejects traversal,
//!   links, encryption and oversized content.
//! - [`transaction`]: the external updater's file replacement with backups, self-test,
//!   restart confirmation, rollback and recovery after interruption.
//! - [`trust`]: the official repository and public keys, compiled into the application.
//!
//! Nothing here reads or writes user configuration except the transaction's compatibility
//! snapshot, which is restored only when a rollback would leave a document the previous
//! version cannot read.

pub mod archive;
pub mod check;
pub mod disk;
pub mod github;
pub mod manifest;
pub mod release;
pub mod schedule;
pub mod signature;
pub mod transaction;
pub mod trust;

use std::io::{self, Read};

/// The product name every manifest must carry.
pub const PRODUCT: &str = "ScreenGlow";

/// Lower-case hexadecimal encoding.
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// Decodes hexadecimal text (either case); `None` for odd lengths or other characters.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

/// SHA-256 of a byte slice, as lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// Streams `reader` through SHA-256; returns the digest as hex and the byte count.
pub fn sha256_reader(mut reader: impl Read) -> io::Result<(String, u64)> {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
        total += read as u64;
    }
    Ok((to_hex(context.finish().as_ref()), total))
}

/// The operating system and architecture a distribution is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    /// `linux`, `windows` or `macos`, as in [`std::env::consts::OS`].
    pub os: &'static str,
    /// `x86_64` or `aarch64`, as in [`std::env::consts::ARCH`].
    pub arch: &'static str,
}

impl Platform {
    /// The platform this program was built for.
    pub const fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }

    /// File name of the desktop executable in a distribution for this platform.
    pub fn gui_executable(self) -> &'static str {
        if self.os == "windows" {
            "screenglow.exe"
        } else {
            "screenglow"
        }
    }

    /// File name of the console executable in a distribution for this platform.
    pub fn cli_executable(self) -> &'static str {
        if self.os == "windows" {
            "screenglow-cli.exe"
        } else {
            "screenglow-cli"
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}-{}", self.os, self.arch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_rejects_garbage() {
        let bytes = [0_u8, 1, 0xab, 0xff];
        assert_eq!(to_hex(&bytes), "0001abff");
        assert_eq!(from_hex("0001ABff").as_deref(), Some(&bytes[..]));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }

    #[test]
    fn sha256_matches_the_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let (digest, size) = sha256_reader(&b"abc"[..]).expect("hashed");
        assert_eq!((digest.as_str(), size), (sha256_hex(b"abc").as_str(), 3));
    }
}
