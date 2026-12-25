//! Single-pass chart response envelope.
//!
//! The four Rust `/api/run` builders used to assemble the envelope with the `json!` macro and then
//! serialize the resulting `Value` tree into a `BytesMut`:
//!
//! * `data` (the biggest member, up to hundreds of KB) was materialised inside yet another `Value`
//!   tree before being serialized;
//! * `config`/`highchartsConfig` were serialized to a `String` first and then escaped **again** by
//!   the envelope serializer (two passes over the same JSON text, one extra `String` allocation);
//! * the body was built in a growable `BytesMut` with a `serde_json::to_writer` writer adapter.
//!
//! This module writes the final response body directly into one `Vec<u8>` with the final capacity:
//!
//! * `member_value` serializes a `Value` straight into the buffer (one pass, no envelope tree);
//! * `member_json_text` streams `Value` -> JSON into an escaping writer, i.e. the inner JSON text
//!   is escaped into the buffer as it is produced — no intermediate `String` copy;
//! * `finish` hands the buffer to `axum::body::Body` (one write, no `BytesMut` growth/copy).
//!
//! The wire format is unchanged: `config`/`highchartsConfig` remain JSON **strings**, the member
//! order is the same, and the escaping matches `serde_json`'s (the inner text produced by the
//! serializer contains no raw control bytes, so escaping `"` and `\` reproduces it exactly).

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use serde_json::Value;
use std::io::{self, Write};

/// One response body being built; call [`Envelope::finish`] to turn it into an axum response.
pub struct Envelope {
    buffer: Vec<u8>,
    first_member: bool,
}

impl Envelope {
    /// `capacity` is a hint: chart responses are usually 16-64 KB, so this avoids `Vec` growth.
    pub fn with_capacity(capacity: usize) -> Self {
        let mut buffer = Vec::with_capacity(capacity);
        buffer.push(b'{');
        Self {
            buffer,
            first_member: true,
        }
    }

    fn key(&mut self, key: &str) {
        if !self.first_member {
            self.buffer.push(b',');
        }
        self.first_member = false;
        self.buffer.push(b'"');
        escape_into(&mut self.buffer, key.as_bytes());
        self.buffer.extend_from_slice(b"\":");
    }

    /// `"key": <value>` — `serde_json` serializes the value directly into the body.
    pub fn member_value(&mut self, key: &str, value: &Value) -> io::Result<()> {
        self.key(key);
        serde_json::to_writer(&mut self.buffer, value).map_err(to_io)
    }

    /// `"key": <serializable value>` — the typed equivalent of [`Self::member_value`].
    pub fn member_serialize<T: serde::Serialize>(&mut self, key: &str, value: &T) -> io::Result<()> {
        self.key(key);
        serde_json::to_writer(&mut self.buffer, value).map_err(to_io)
    }

    /// `"key": "<json text>"` for a typed value (the typed [`Self::member_json_text`]).
    pub fn member_json_text_serialize<T: serde::Serialize>(
        &mut self,
        key: &str,
        value: &T,
    ) -> io::Result<()> {
        self.key(key);
        self.buffer.push(b'"');
        {
            let mut writer = EscapeWriter {
                out: &mut self.buffer,
            };
            serde_json::to_writer(&mut writer, value).map_err(to_io)?;
        }
        self.buffer.push(b'"');
        Ok(())
    }

    /// `"key": "<json text>"` — the value is serialized straight into an escaping writer.
    ///
    /// This is the `config` / `highchartsConfig` path: the response contract stores these members
    /// as JSON strings, so the inner JSON has to be escaped, but it no longer needs a `String`.
    pub fn member_json_text(&mut self, key: &str, value: &Value) -> io::Result<()> {
        self.key(key);
        self.buffer.push(b'"');
        {
            let mut writer = EscapeWriter {
                out: &mut self.buffer,
            };
            serde_json::to_writer(&mut writer, value).map_err(to_io)?;
        }
        self.buffer.push(b'"');
        Ok(())
    }

    /// `"key": "<json text>"` for a JSON fragment that is already a `&str`
    /// (`metric`'s config is a static literal, `"{}"` for `highchartsConfig`).
    pub fn member_json_literal(&mut self, key: &str, text: &str) -> io::Result<()> {
        self.key(key);
        self.buffer.push(b'"');
        escape_into(&mut self.buffer, text.as_bytes());
        self.buffer.push(b'"');
        Ok(())
    }

    /// `"key": <raw JSON token>` for `null` / `{}` without building a `Value`.
    pub fn member_raw(&mut self, key: &str, raw: &str) -> io::Result<()> {
        self.key(key);
        self.buffer.extend_from_slice(raw.as_bytes());
        Ok(())
    }

    /// `"key": <raw JSON>` written by `write` straight into the response buffer.
    ///
    /// The callback must append exactly one complete JSON value. This is the streaming
    /// counterpart of [`Self::member_serialize`]: the table data writer emits its tokens
    /// directly (one pass, no intermediate buffer / `RawValue` copy).
    ///
    /// On error the partially written key/value is rolled back, so the caller can write a
    /// fallback member. Debug builds also re-parse the written slice as a cheap structural
    /// check that the hand-written JSON is complete and valid.
    pub fn member_raw_json<F>(&mut self, key: &str, write: F) -> io::Result<()>
    where
        F: FnOnce(&mut Vec<u8>) -> io::Result<()>,
    {
        let start = self.buffer.len();
        let first_member = self.first_member;
        self.key(key);
        #[cfg(debug_assertions)]
        let value_start = self.buffer.len();
        match write(&mut self.buffer) {
            Ok(()) => {
                #[cfg(debug_assertions)]
                debug_assert!(
                    serde_json::from_slice::<serde::de::IgnoredAny>(
                        &self.buffer[value_start..],
                    )
                    .is_ok(),
                    "member `{key}` raw JSON writer produced an invalid value",
                );
                Ok(())
            }
            Err(error) => {
                self.buffer.truncate(start);
                self.first_member = first_member;
                Err(error)
            }
        }
    }

    pub fn member_str(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.key(key);
        self.buffer.push(b'"');
        escape_into(&mut self.buffer, value.as_bytes());
        self.buffer.push(b'"');
        Ok(())
    }

    /// Close the object and return the raw response bytes (no copy).
    pub fn finish_bytes(mut self) -> Vec<u8> {
        self.buffer.push(b'}');
        self.buffer
    }

    /// Close the object and return the response; the buffer is moved into the body (no copy).
    ///
    /// Large bodies keep the old response policy: they are handed out as `256 KiB` chunks
    /// of the same buffer (zero-copy slices) instead of one huge body.
    pub fn finish(self) -> Result<Response, (StatusCode, String)> {
        let bytes = Bytes::from(self.finish_bytes());
        Ok(Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(chunked_body(bytes))
            .expect("envelope response"))
    }
}

/// The chunked-body policy of the chart response path (the old `response_body` helper):
/// bodies over 256 KiB are streamed as zero-copy slices of the one response buffer.
pub fn chunked_body(bytes: Bytes) -> Body {
    const CHUNK: usize = 256 * 1024;
    if bytes.len() <= CHUNK {
        return Body::from(bytes);
    }
    let mut chunks: Vec<Result<Bytes, std::io::Error>> = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + CHUNK).min(bytes.len());
        chunks.push(Ok(bytes.slice(offset..end)));
        offset = end;
    }
    Body::from_stream(tokio_stream::iter(chunks))
}

/// Serialize a complete `Value` response in one pass (`pivot` still returns a `Value` envelope).
pub fn write_response(value: &Value, capacity: usize) -> Result<Response, (StatusCode, String)> {
    let mut buffer = Vec::with_capacity(capacity);
    serde_json::to_writer(&mut buffer, value)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(Bytes::from(buffer)))
        .expect("envelope response"))
}

fn to_io(error: serde_json::Error) -> io::Error {
    io::Error::other(error)
}

/// `io::Write` adapter that JSON-escapes everything written to it into `out`.
struct EscapeWriter<'a> {
    out: &'a mut Vec<u8>,
}

impl Write for EscapeWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        escape_into(self.out, data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Escape bytes for a JSON string body. `serde_json`'s output only needs `"` and `\` escaped (it
/// already emits control characters as `\u00XX`), but the full table is kept for correctness.
fn escape_into(out: &mut Vec<u8>, bytes: &[u8]) {
    for &byte in bytes {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            0x0a => out.extend_from_slice(b"\\n"),
            0x0d => out.extend_from_slice(b"\\r"),
            0x09 => out.extend_from_slice(b"\\t"),
            byte if byte < 0x20 => {
                out.extend_from_slice(b"\\u00");
                out.push(hex(byte >> 4));
                out.push(hex(byte & 0x0f));
            }
            byte => out.push(byte),
        }
    }
}

fn hex(nibble: u8) -> u8 {
    match nibble {
        0..=9 => b'0' + nibble,
        _ => b'a' + (nibble - 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chunked_body_keeps_the_bytes_for_small_and_large_bodies() {
        let small = Bytes::from_static(br#"{"a":1}"#);
        let collected = axum::body::to_bytes(chunked_body(small.clone()), usize::MAX)
            .await
            .expect("small body");
        assert_eq!(collected, small);

        // Larger than the 256 KiB chunk boundary: the body is streamed as slices of the
        // same buffer and must still deliver every byte.
        let large = Bytes::from(vec![b'x'; 256 * 1024 + 17]);
        let collected = axum::body::to_bytes(chunked_body(large.clone()), usize::MAX)
            .await
            .expect("large body");
        assert_eq!(collected.len(), large.len());
        assert_eq!(collected, large);
    }

    #[test]
    fn json_literal_member_is_escaped_like_serde_json() {
        let text = "{\"title\":\"a\\\"b\\\\c\\n\",\"u\":\"Москва 🙂\",\"c\":\"\\u0001\"}";
        let mut envelope = Envelope::with_capacity(64);
        envelope.member_json_literal("config", text).expect("literal");
        let bytes = envelope.finish_bytes();
        assert_eq!(
            bytes,
            serde_json::json!({"config": text}).to_string().as_bytes()
        );
        let value: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(value["config"], text);
    }

    #[tokio::test]
    async fn raw_json_member_is_appended_unmodified() {
        let mut envelope = Envelope::with_capacity(64);
        envelope.member_str("before", "x").expect("member");
        envelope
            .member_raw_json("raw", |out| {
                out.extend_from_slice(br#"{"n":1}"#);
                Ok(())
            })
            .expect("raw member");
        envelope.member_raw("after", "{}").expect("after");
        let bytes = envelope.finish_bytes();
        assert_eq!(bytes, br#"{"before":"x","raw":{"n":1},"after":{}}"#);
        let value: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(
            value,
            serde_json::json!({"before": "x", "raw": {"n": 1}, "after": {}})
        );
    }

    #[tokio::test]
    async fn finish_returns_the_closed_envelope_bytes() {
        let mut envelope = Envelope::with_capacity(64);
        envelope.member_str("key", "value").expect("member");
        let bytes = envelope.finish_bytes();
        assert_eq!(bytes, br#"{"key":"value"}"#);
        let value: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(value, serde_json::json!({"key": "value"}));
    }
}
