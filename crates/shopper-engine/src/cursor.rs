//! Opaque, signed pagination cursors bound to one person, one search run and
//! an expiry. A tampered cursor, a cursor from another person or another
//! search, or an expired cursor is refused with `invalid_cursor`.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use shopper_domain::{PersonId, SearchId};

type HmacSha256 = Hmac<Sha256>;

/// Opaque error: callers answer invalid_cursor without saying why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorError;

impl std::fmt::Display for CursorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid cursor")
    }
}

impl std::error::Error for CursorError {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Payload {
    p: String,
    s: String,
    o: usize,
    e: i64,
}

fn sign(secret: &[u8], body: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(body.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

pub fn encode_cursor(
    secret: &[u8],
    person: &PersonId,
    search: &SearchId,
    offset: usize,
    expires_unix: i64,
) -> String {
    let payload = Payload {
        p: person.as_str().to_owned(),
        s: search.as_str().to_owned(),
        o: offset,
        e: expires_unix,
    };
    let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).expect("payload serializes"));
    let signature = sign(secret, &body);
    format!("{body}.{signature}")
}

pub fn decode_cursor(
    secret: &[u8],
    cursor: &str,
    person: &PersonId,
    search: &SearchId,
    now_unix: i64,
) -> Result<usize, CursorError> {
    let (body, signature) = cursor.split_once('.').ok_or(CursorError)?;
    if body.len() > 1024 || signature.len() > 128 {
        return Err(CursorError);
    }
    // Constant-time signature check over the encoded payload.
    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| CursorError)?;
    mac.update(body.as_bytes());
    let expected = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    let given_bytes = signature.as_bytes();
    let expected_bytes = expected.as_bytes();
    if given_bytes.len() != expected_bytes.len() {
        return Err(CursorError);
    }
    let mut diff = 0u8;
    for (a, b) in given_bytes.iter().zip(expected_bytes.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err(CursorError);
    }
    let bytes = URL_SAFE_NO_PAD.decode(body).map_err(|_| CursorError)?;
    let payload: Payload = serde_json::from_slice(&bytes).map_err(|_| CursorError)?;
    if payload.p != person.as_str() || payload.s != search.as_str() || payload.e < now_unix {
        return Err(CursorError);
    }
    Ok(payload.o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (PersonId, SearchId) {
        (
            PersonId::parse("ana").unwrap(),
            SearchId::parse("srch_01j0000000000000000000000a").unwrap(),
        )
    }

    #[test]
    fn cursor_round_trip_and_tamper_refusal() {
        let secret = b"0123456789abcdef0123456789abcdef";
        let (ana, search) = ids();
        let cursor = encode_cursor(secret, &ana, &search, 25, 1_000);
        assert_eq!(
            decode_cursor(secret, &cursor, &ana, &search, 999).unwrap(),
            25
        );

        // Tampered payload or signature is refused.
        let mut tampered = cursor.clone();
        tampered.push('x');
        assert!(decode_cursor(secret, &tampered, &ana, &search, 999).is_err());
        let parts: Vec<&str> = cursor.split('.').collect();
        let forged_body = URL_SAFE_NO_PAD
            .encode(br#"{"p":"ana","s":"srch_01j0000000000000000000000a","o":999,"e":9999}"#);
        let forged = format!("{forged_body}.{}", parts[1]);
        assert!(decode_cursor(secret, &forged, &ana, &search, 999).is_err());
        // Another secret is refused.
        assert!(decode_cursor(
            b"another-secret-key-0123456789abcd",
            &cursor,
            &ana,
            &search,
            999
        )
        .is_err());
        // Expired cursor is refused.
        assert!(decode_cursor(secret, &cursor, &ana, &search, 1_001).is_err());
        // Cursor of another person or another search is refused.
        let rui = PersonId::parse("rui").unwrap();
        assert!(decode_cursor(secret, &cursor, &rui, &search, 999).is_err());
        let other_search = SearchId::parse("srch_01j0000000000000000000000b").unwrap();
        assert!(decode_cursor(secret, &cursor, &ana, &other_search, 999).is_err());
        // Garbage is refused without panicking.
        assert!(decode_cursor(secret, "garbage", &ana, &search, 999).is_err());
        assert!(decode_cursor(secret, "", &ana, &search, 999).is_err());
    }
}
