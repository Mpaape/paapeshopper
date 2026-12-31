//! Idempotent writes. A key is bound to person, operation and the SHA-256 of
//! the canonical request body: an identical replay returns the stored
//! response; the same key with another body is `idempotency_conflict`.
//!
//! The key is written before the operation runs. Of two equal calls at the
//! same moment the second waits for the answer of the first; a call that was
//! cut in the middle leaves its key behind, and whoever comes with it again
//! hears that the end is not known instead of running it twice.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// How long an equal call waits for the first one to answer.
const WAIT: Duration = Duration::from_secs(60);
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// A key in use by a call of this process. It is free again when the call
/// ends in any way, also when whoever asked went away.
struct InUse<'a> {
    keys: &'a Mutex<HashSet<String>>,
    name: String,
}

impl<'a> InUse<'a> {
    fn enter(keys: &'a Mutex<HashSet<String>>, name: &str) -> Option<Self> {
        let mut held = keys.lock().unwrap_or_else(|e| e.into_inner());
        held.insert(name.to_owned()).then(|| Self {
            keys,
            name: name.to_owned(),
        })
    }
}

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        let mut held = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        held.remove(&self.name);
    }
}

fn unserializable(error: serde_json::Error) -> EngineError {
    EngineError::coded(
        ErrorCode::InternalError,
        format!("serialization failed: {error}"),
    )
}

impl crate::Engine {
    /// Runs `operation` at most once per `(person, operation, key)`. An
    /// operation that answers with an error did nothing, so its key is free.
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
            return Ok((status, serde_json::to_value(value).map_err(unserializable)?));
        };
        validate_key(key)?;
        let hash = request_hash(request_body);
        let name = format!("{person}|{operation}|{key}");
        let since = Instant::now();
        let _mine = loop {
            if let Some(mine) = InUse::enter(&self.keys_in_use, &name) {
                break mine;
            }
            if since.elapsed() > WAIT {
                return Err(EngineError::coded(
                    ErrorCode::Conflict,
                    "the first call with this idempotency key has not answered yet; ask again with the same key",
                ));
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        };
        let claimed = self
            .repo
            .claim_idempotency(person, operation, key, &hash, self.now())
            .await
            .map_err(EngineError::from)?;
        if !claimed {
            return self.replay(person, operation, key, &hash).await;
        }
        let (status, value) = match run().await {
            Ok(answer) => answer,
            Err(error) => {
                self.repo
                    .release_idempotency(person, operation, key)
                    .await
                    .map_err(EngineError::from)?;
                return Err(error);
            }
        };
        let value = serde_json::to_value(value).map_err(unserializable)?;
        let record = IdempotencyRecord {
            request_hash: hash,
            status_code: status,
            response_json: serde_json::to_string(&value).map_err(unserializable)?,
        };
        self.repo
            .put_idempotency(person, operation, key, &record, self.now())
            .await
            .map_err(EngineError::from)?;
        Ok((status, value))
    }

    /// The answer an earlier call with this key had.
    async fn replay(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
        hash: &str,
    ) -> Result<(u16, serde_json::Value), EngineError> {
        let record = self
            .repo
            .get_idempotency(person, operation, key)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| {
                EngineError::coded(
                    ErrorCode::Conflict,
                    "this idempotency key was just forgotten; ask again",
                )
            })?;
        if record.request_hash != hash {
            return Err(EngineError::coded(
                ErrorCode::IdempotencyConflict,
                "this idempotency key was already used with a different request body",
            ));
        }
        // No call of this process holds it, so the one that wrote it was cut.
        if record.is_pending() {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "the first call with this idempotency key was cut in the middle and its end is not known; read how things stand before asking with another key",
            ));
        }
        let value = serde_json::from_str(&record.response_json).map_err(|_| {
            EngineError::coded(
                ErrorCode::InternalError,
                "stored idempotent response is corrupt",
            )
        })?;
        Ok((record.status_code, value))
    }
}
