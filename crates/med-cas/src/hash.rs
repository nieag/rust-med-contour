use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{CasError, CasResult};

const DOMAIN_SEP: &[u8] = b"med-cas/blob/v1";

/// 256-bit BLAKE3 content hash formatted as 64 lowercase hex characters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CasHash([u8; 32]);

impl CasHash {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for b in self.0 {
            out.push(nibble_to_hex(b >> 4));
            out.push(nibble_to_hex(b & 0x0f));
        }
        out
    }

    pub fn from_hex(hex: &str) -> CasResult<Self> {
        let trimmed = hex.trim();
        if trimmed.len() != 64 {
            return Err(CasError::InvalidHash(format!(
                "expected 64 hex chars, got {}",
                trimmed.len()
            )));
        }
        let mut bytes = [0u8; 32];
        let raw = trimmed.as_bytes();
        for (i, slot) in bytes.iter_mut().enumerate() {
            let hi = hex_to_nibble(raw[i * 2])?;
            let lo = hex_to_nibble(raw[i * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Debug for CasHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CasHash({})", self.to_hex())
    }
}

impl fmt::Display for CasHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for CasHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for CasHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

/// Computes the domain-separated BLAKE3 hash for an uncompressed blob payload and tag.
pub fn hash_blob(tag: u8, uncompressed: &[u8]) -> CasHash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN_SEP);
    hasher.update(&[tag]);
    hasher.update(&(uncompressed.len() as u64).to_le_bytes());
    hasher.update(uncompressed);
    CasHash::from_bytes(*hasher.finalize().as_bytes())
}

fn nibble_to_hex(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => '0',
    }
}

fn hex_to_nibble(b: u8) -> CasResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        other => Err(CasError::InvalidHash(format!(
            "invalid hex byte 0x{other:02x}"
        ))),
    }
}
