use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{VaultError, VaultResult};

fn validate_hex_64(kind: &'static str, raw: &str) -> VaultResult<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 {
        return Err(VaultError::InvalidId {
            kind,
            detail: format!("expected 64 hex chars, got {}", trimmed.len()),
        });
    }
    let mut normalized = String::with_capacity(64);
    for ch in trimmed.chars() {
        if !ch.is_ascii_hexdigit() {
            return Err(VaultError::InvalidId {
                kind,
                detail: format!("non-hex character '{ch}'"),
            });
        }
        normalized.push(ch.to_ascii_lowercase());
    }
    Ok(normalized)
}

fn validate_slug(kind: &'static str, raw: &str, allow_slash: bool) -> VaultResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return Err(VaultError::InvalidId {
            kind,
            detail: "must be non-empty without leading or trailing whitespace".into(),
        });
    }
    if trimmed.len() > 128 {
        return Err(VaultError::InvalidId {
            kind,
            detail: "exceeds maximum length of 128 bytes".into(),
        });
    }
    if trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("//")
    {
        return Err(VaultError::InvalidId {
            kind,
            detail: "contains forbidden path traversal or separator pattern".into(),
        });
    }
    if !allow_slash && trimmed.contains('/') {
        return Err(VaultError::InvalidId {
            kind,
            detail: "must not contain '/'".into(),
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(VaultError::InvalidId {
            kind,
            detail: "must not contain whitespace or control characters".into(),
        });
    }
    Ok(trimmed.to_string())
}

/// Content-addressed BLAKE3 object identifier (64 lowercase hex characters).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    pub fn parse(raw: impl AsRef<str>) -> VaultResult<Self> {
        Ok(Self(validate_hex_64("ObjectId", raw.as_ref())?))
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        let mut out = String::with_capacity(64);
        for &b in bytes {
            let hi = b >> 4;
            let lo = b & 0x0f;
            out.push(if hi < 10 {
                (b'0' + hi) as char
            } else {
                (b'a' + hi - 10) as char
            });
            out.push(if lo < 10 {
                (b'0' + lo) as char
            } else {
                (b'a' + lo - 10) as char
            });
        }
        Self(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ObjectId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ObjectId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(s).map_err(serde::de::Error::custom)
    }
}

/// Immutable Merkle commit identifier (64 lowercase hex characters).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitId(String);

impl CommitId {
    pub fn parse(raw: impl AsRef<str>) -> VaultResult<Self> {
        Ok(Self(validate_hex_64("CommitId", raw.as_ref())?))
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(ObjectId::from_bytes(bytes).as_str().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for CommitId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for CommitId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(s).map_err(serde::de::Error::custom)
    }
}

macro_rules! validated_slug_id {
    ($name:ident, $label:literal, $allow_slash:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(raw: impl AsRef<str>) -> VaultResult<Self> {
                Ok(Self(validate_slug($label, raw.as_ref(), $allow_slash)?))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                Self::new(s).map_err(serde::de::Error::custom)
            }
        }
    };
}

validated_slug_id!(
    CaseId,
    "CaseId",
    false,
    "Validated identifier for a clinical case or study."
);
validated_slug_id!(
    LockId,
    "LockId",
    false,
    "Validated identifier for an immutable version lockdown."
);
validated_slug_id!(
    ReleaseId,
    "ReleaseId",
    false,
    "Validated identifier for a named collection of locked versions."
);
validated_slug_id!(
    BranchName,
    "BranchName",
    true,
    "Validated mutable branch name within a case."
);
validated_slug_id!(
    ActorId,
    "ActorId",
    false,
    "Validated user, clinician, or service actor identifier."
);
