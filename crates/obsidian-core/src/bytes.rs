// SPDX-License-Identifier: Apache-2.0

//! Byte strings for names, paths and arguments.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Bytes that are usually text but aren't guaranteed to be valid UTF-8.
///
/// Linux file names, process names and arguments are arbitrary bytes, so they
/// are kept exactly as received. [`fmt::Display`] shows them as text, replacing
/// invalid UTF-8 and escaping control characters, so printing one can't mess
/// up a terminal.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ByteString(Vec<u8>);

impl ByteString {
    /// Creates a byte string from raw bytes.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Creates a byte string from a fixed-size C buffer, stopping at the first
    /// NUL byte.
    pub fn from_c_buf(buf: &[u8]) -> Self {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Self(buf[..end].to_vec())
    }

    /// The raw bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Whether the string has no bytes.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<&str> for ByteString {
    fn from(s: &str) -> Self {
        Self(s.as_bytes().to_vec())
    }
}

impl fmt::Display for ByteString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            for c in chunk.valid().chars() {
                if c.is_control() {
                    write!(f, "{}", c.escape_default())?;
                } else {
                    write!(f, "{c}")?;
                }
            }
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Debug for ByteString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

/// Serialized as a plain string when the bytes are valid UTF-8 (almost
/// always), otherwise as `{"bytes": [..]}`, so nothing is lost.
impl Serialize for ByteString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match std::str::from_utf8(&self.0) {
            Ok(text) => serializer.serialize_str(text),
            Err(_) => Raw {
                bytes: self.0.clone(),
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ByteString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Repr::deserialize(deserializer)? {
            Repr::Text(text) => Ok(Self(text.into_bytes())),
            Repr::Raw(raw) => Ok(Self(raw.bytes)),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Raw {
    bytes: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Repr {
    Text(String),
    Raw(Raw),
}

/// Splits a NUL-separated argument buffer (as in `/proc/<pid>/cmdline`) into
/// arguments. A trailing NUL doesn't produce an empty last argument.
pub fn split_args(buf: &[u8]) -> Vec<ByteString> {
    let buf = buf.strip_suffix(&[0]).unwrap_or(buf);
    if buf.is_empty() {
        return Vec::new();
    }
    buf.split(|&b| b == 0).map(ByteString::new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_c_buf_stops_at_nul() {
        assert_eq!(ByteString::from_c_buf(b"bash\0\0garbage"), "bash".into());
        assert_eq!(ByteString::from_c_buf(b"no-nul"), "no-nul".into());
    }

    #[test]
    fn display_escapes_control_characters() {
        let s = ByteString::new(b"evil\x1b[31m\n".to_vec());
        assert_eq!(s.to_string(), "evil\\u{1b}[31m\\n");
    }

    #[test]
    fn display_replaces_invalid_utf8() {
        let s = ByteString::new(b"caf\xe9".to_vec());
        assert_eq!(s.to_string(), "caf\u{FFFD}");
    }

    #[test]
    fn serializes_text_as_string_and_other_bytes_as_array() {
        let text = ByteString::from("ls");
        assert_eq!(serde_json::to_string(&text).unwrap(), r#""ls""#);
        let binary = ByteString::new(vec![0xff, b'a']);
        let json = serde_json::to_string(&binary).unwrap();
        assert_eq!(json, r#"{"bytes":[255,97]}"#);
        for value in [text, binary] {
            let json = serde_json::to_string(&value).unwrap();
            assert_eq!(serde_json::from_str::<ByteString>(&json).unwrap(), value);
        }
    }

    #[test]
    fn split_args_handles_trailing_nul() {
        assert_eq!(split_args(b"ls\0-la\0"), vec!["ls".into(), "-la".into()]);
        assert_eq!(
            split_args(b"ls\0-la"),
            vec![ByteString::from("ls"), "-la".into()]
        );
        assert_eq!(
            split_args(b"a\0\0b\0"),
            vec![ByteString::from("a"), "".into(), "b".into()]
        );
        assert!(split_args(b"").is_empty());
        assert!(split_args(b"\0").is_empty());
    }
}
