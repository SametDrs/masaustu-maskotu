//! Stands for what a tool was given. All that is ever asked of that is whether two are the same, so
//! nobody needs to be told, or to remember, a command or a file.

use serde_json::Value;
use std::fmt;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

/// The SHA-256 of a JSON value. Equal values have the same, in whatever order their fields come;
/// nobody can make up two others that do. The default stands for nothing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Digest([u8; 32]);

impl Digest {
    pub fn of(value: &Value) -> Self {
        let mut text = Vec::new();
        write(value, &mut text);
        let mut digest = Self::default();
        // SAFETY: the handle is a constant of Windows, and both buffers are slices.
        let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &text, &mut digest.0) };
        // Not known to ever fail. The name of the tool decides alone then.
        if status.is_ok() { digest } else { Self::default() }
    }

    /// Reads what `to_string` wrote.
    pub fn parse(text: &str) -> Option<Self> {
        let digit = |c: u8| (c as char).to_digit(16).map(|digit| digit as u8);
        let mut digest = Self::default();
        if text.len() != 2 * digest.0.len() {
            return None;
        }
        for (byte, [high, low]) in digest.0.iter_mut().zip(text.as_bytes().as_chunks().0) {
            *byte = digit(*high)? << 4 | digit(*low)?;
        }
        Some(digest)
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// The value as JSON, with the fields of every object in order. As deep as `value`, which the parser
/// has limited.
fn write(value: &Value, text: &mut Vec<u8>) {
    match value {
        Value::Array(list) => {
            text.push(b'[');
            for (n, value) in list.iter().enumerate() {
                if n > 0 {
                    text.push(b',');
                }
                write(value, text);
            }
            text.push(b']');
        }
        Value::Object(map) => {
            let mut fields: Vec<_> = map.iter().collect();
            fields.sort_unstable_by_key(|(key, _)| *key);
            text.push(b'{');
            for (n, (key, value)) in fields.into_iter().enumerate() {
                if n > 0 {
                    text.push(b',');
                }
                write_plain(key, text);
                text.push(b':');
                write(value, text);
            }
            text.push(b'}');
        }
        plain => write_plain(plain, text),
    }
}

/// A text, a number, a truth value or null, which always can be written.
fn write_plain(value: &(impl serde::Serialize + ?Sized), text: &mut Vec<u8>) {
    let _ = serde_json::to_writer(text, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(text: &str) -> Digest {
        Digest::of(&serde_json::from_str(text).unwrap())
    }

    #[test]
    fn it_is_the_sha_256_of_the_json() {
        // As `printf '{}' | sha256sum` tells it.
        let empty = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
        assert_eq!(Digest::of(&json!({})).to_string(), empty);
        assert_eq!(Digest::parse(empty), Some(Digest::of(&json!({}))));
    }

    #[test]
    fn the_order_of_the_fields_does_not_count() {
        assert_eq!(of(r#"{"a":1,"b":{"c":[1,2],"d":"x"}}"#), of(r#"{ "b": { "d": "x", "c": [1, 2] }, "a": 1 }"#));
    }

    #[test]
    fn whatever_else_differs_counts() {
        let all = [
            "null", "{}", "[]", "\"\"", "0", "1", "1.0", "\"1\"", "true", "[1,2]", "[2,1]", "[[1],2]", "[[1,2]]",
            r#"{"a":1}"#, r#"{"a":"1"}"#, r#"{"a":{"b":1}}"#, r#"{"a":{},"b":1}"#, r#"{"a,b":1}"#,
            r#"{"a":"\",\"b\":\""}"#, r#"{"a":"","b":""}"#, r#"{"a":"x\ny"}"#, r#"{"a":"x y"}"#,
        ];
        for (n, one) in all.iter().enumerate() {
            for other in &all[n + 1..] {
                assert_ne!(of(one), of(other), "{one} {other}");
            }
            assert_ne!(of(one), Digest::default(), "{one}");
        }
    }

    #[test]
    fn only_what_was_written_is_read() {
        let digest = Digest::of(&json!({ "command": "echo" }));
        let text = digest.to_string();
        assert_eq!(Digest::parse(&text), Some(digest));
        for wrong in ["", "44", &text[1..], &format!("{text}00"), &format!("+{}", &text[1..]), &"ş".repeat(32)] {
            assert_eq!(Digest::parse(wrong), None, "{wrong}");
        }
    }
}
