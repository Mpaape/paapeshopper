//! Idempotent writes. A key is bound to person, operation and the SHA-256 of
//! the canonical request body: an identical replay returns the stored
//! response; the same key with another body is `idempotency_conflict`.

use serde::Serialize;
use sha2::{Digest, Sha256};
use shopper_domain::ports::IdempotencyRecord;
use shopper_domain::{ErrorCode, PersonId};

use crate::error::EngineError;

pub fn request_hash(body: &serde_json::Value) -> String {
    // Canonical form: object keys are sorted by serde_json::Map (BTreeMap by
    // default), so the hash is stable across equivalent JSON bodies.
    let canonical = serde_json::to_vec(body).unwrap_or_default();
    let digest = Sha256::digest(&canonical);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn validate_key(key: &str) -> Result<(), EngineError> {
    let valid = (1..=128).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    if valid {
        Ok(())
    } else {
        Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "idempotency key must be 1 to 128 letters, digits or - _ . :",
        ))
    }
}

impl crate::Engine {
    /// Runs `operation` at most once per `(person, operation, key)`.
    pub async fn idempotent<T, F, Fut>(
        &self,
        person: &PersonId,
        operation: &str,
        key: Option<&str>,
        request_body: &serde_json::Value,
        run: F,
    ) -> Result<(u16, serde_json::Value), EngineError>
    where
        T: Serialize,
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(u16, T), EngineError>>,
    {
        let Some(key) = key else {
            let (status, value) = run().await?;
            return Ok((
                status,
                serde_json::to_value(value).map_err(|e| {
                    EngineError::coded(
                        ErrorCode::InternalError,
                        format!("serialization failed: {e}"),
                    )
                })?,
            ));
        };
        validate_key(key)?;
        let hash = request_hash(request_body);
        if let Some(record) = self
            .repo
            .get_idempotency(person, operation, key)
            .await
            .map_err(EngineError::from)?
        {
            if record.request_hash != hash {
                return Err(EngineError::coded(
                    ErrorCode::IdempotencyConflict,
                    "this idempotency key was already used with a different request body",
                ));
            }
            let value: serde_json::Value =
                serde_json::from_str(&record.response_json).map_err(|_| {
                    EngineError::coded(
                        ErrorCode::InternalError,
                        "stored idempotent response is corrupt",
                    )
                })?;
            return Ok((record.status_code, value));
        }
        let (status, value) = run().await?;
        let value_json = serde_json::to_value(value).map_err(|e| {
            EngineError::coded(
                ErrorCode::InternalError,
                format!("serialization failed: {e}"),
            )
        })?;
        let response_json = serde_json::to_string(&value_json).map_err(|e| {
            EngineError::coded(
                ErrorCode::InternalError,
                format!("serialization failed: {e}"),
            )
        })?;
        let record = IdempotencyRecord {
            request_hash: hash.clone(),
            status_code: status,
            response_json,
        };
        // If another request stored the same key concurrently, the stored
        // first result wins; return what is stored when it matches.
        self.repo
            .put_idempotency(person, operation, key, &record, self.now())
            .await
            .map_err(EngineError::from)?;
        if let Some(stored) = self
            .repo
            .get_idempotency(person, operation, key)
            .await
            .map_err(EngineError::from)?
        {
            if stored.request_hash != hash {
                return Err(EngineError::coded(
                    ErrorCode::IdempotencyConflict,
                    "this idempotency key was already used with a different request body",
                ));
            }
            let stored_value: serde_json::Value =
                serde_json::from_str(&stored.response_json).unwrap_or(value_json);
            return Ok((stored.status_code, stored_value));
        }
        Ok((status, value_json))
    }
}
