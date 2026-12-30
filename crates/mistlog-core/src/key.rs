use std::fmt::{self, Write as _};
use std::str::FromStr;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{MistLogError, Result};
use crate::log_index::LogEntry;

const CACHE_KEY_HEX_LEN: usize = 64;

/// Validated 64-character lowercase SHA-256 hex digest identifying a combat log and its cached
/// artifacts.
///
/// ```
/// use mistlog_core::CacheKey;
///
/// let key = CacheKey::from_parts("boss/20261225-200000.zevtc", 1024, 1_700_000_000);
/// assert_eq!(key.as_str().len(), 64);
/// assert_eq!(key.as_str().parse::<CacheKey>().unwrap(), key);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct CacheKey(String);

impl CacheKey {
    /// Computes a deterministic SHA-256 hex key from normalized relative path, file size, and mtime.
    pub fn from_parts(source_id: &str, size_bytes: u64, modified_unix_secs: u64) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(source_id.as_bytes());
        hasher.update([0]);
        hasher.update(size_bytes.to_le_bytes());
        hasher.update(modified_unix_secs.to_le_bytes());

        let mut hex = String::with_capacity(CACHE_KEY_HEX_LEN);
        for byte in hasher.finalize() {
            let _ = write!(hex, "{byte:02x}");
        }
        Self(hex)
    }

    /// Computes a portable key from `entry.rel_path`, `entry.size_bytes`, and
    /// `entry.modified_unix_secs`.
    pub fn from_log_entry(entry: &LogEntry) -> Self {
        Self::from_parts(&entry.rel_path, entry.size_bytes, entry.modified_unix_secs)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CacheKey {
    type Err = MistLogError;

    fn from_str(raw: &str) -> Result<Self> {
        let valid = raw.len() == CACHE_KEY_HEX_LEN
            && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !valid {
            return Err(MistLogError::CacheCodec(format!(
                "invalid cache key '{raw}': expected {CACHE_KEY_HEX_LEN} lowercase hex characters"
            )));
        }
        Ok(Self(raw.to_owned()))
    }
}

impl TryFrom<String> for CacheKey {
    type Error = MistLogError;

    fn try_from(value: String) -> Result<Self> {
        Self::from_str(&value)
    }
}

impl<'de> Deserialize<'de> for CacheKey {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_str(&raw).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hex_and_rejects_invalid_keys() {
        let key = CacheKey::from_parts("Harvest Temple/20261202-230138.zevtc", 512, 1_700_000_000);
        assert_eq!(key.as_str().len(), 64);
        assert_eq!(key.as_str().parse::<CacheKey>().unwrap(), key);

        assert!("too-short".parse::<CacheKey>().is_err());
        assert!(
            key.as_str()
                .to_ascii_uppercase()
                .parse::<CacheKey>()
                .is_err()
        );
        let mut bad = key.as_str().to_owned();
        bad.replace_range(0..1, "g");
        assert!(bad.parse::<CacheKey>().is_err());
    }
}
