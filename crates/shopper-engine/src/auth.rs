//! Token issuing and authentication. Tokens are random 256-bit values shown
//! once by `paapeshopperd token create`; only their SHA-256 hash is stored.
//! The optional bootstrap token from configuration maps to the person
//! `operator` with every scope and is compared in constant time.

use sha2::{Digest, Sha256};
use shopper_domain::auth::{Principal, Scope, TokenRecord};
use shopper_domain::{ErrorCode, PersonId, TokenId};
use time::OffsetDateTime;

use crate::error::EngineError;
use crate::Engine;

pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn random_token() -> Result<String, EngineError> {
    let mut bytes = [0u8; 32];
    // OS CSPRNG: 256 bits of entropy for every token.
    getrandom::fill(&mut bytes).map_err(|_| {
        EngineError::coded(
            ErrorCode::InternalError,
            "the operating system random source is unavailable",
        )
    })?;
    let mut out = String::with_capacity(4 + 64);
    out.push_str("psh_");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

fn new_ulid(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        ulid::Ulid::new().to_string().to_ascii_lowercase()
    )
}

impl Engine {
    /// Resolves a bearer token to a principal, or `None` when it is unknown,
    /// revoked or malformed.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Principal>, EngineError> {
        let token = token.trim();
        if token.is_empty() || token.len() > 256 {
            return Ok(None);
        }
        if let Some(admin) = &self.config.admin_token {
            if constant_time_eq(admin.as_bytes(), token.as_bytes()) {
                return Ok(Some(Principal {
                    person_id: PersonId::parse("operator").expect("operator is a valid key"),
                    scopes: Scope::ALL.to_vec(),
                    token_id: None,
                }));
            }
        }
        let hash = hash_token(token);
        let record = self
            .repo
            .find_token_by_hash(&hash)
            .await
            .map_err(EngineError::from)?;
        let Some(record) = record else {
            return Ok(None);
        };
        if !record.is_active() {
            return Ok(None);
        }
        let _ = self.repo.touch_token(&record.id, self.now()).await;
        Ok(Some(Principal {
            person_id: record.person_id,
            scopes: record.scopes,
            token_id: Some(record.id),
        }))
    }

    /// Creates a token and returns the record plus the only copy of the
    /// plaintext token. The caller shows it once and forgets it.
    pub async fn create_token(
        &self,
        person: PersonId,
        label: String,
        scopes: Vec<Scope>,
    ) -> Result<(TokenRecord, String), EngineError> {
        let label = label.trim().to_owned();
        if label.is_empty() || label.chars().count() > 80 || label.chars().any(|c| c.is_control()) {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "token label must have 1 to 80 printable characters",
            ));
        }
        if scopes.is_empty() {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "a token needs at least one scope",
            ));
        }
        let mut unique = Vec::new();
        for scope in scopes {
            if !unique.contains(&scope) {
                unique.push(scope);
            }
        }
        let plaintext = random_token()?;
        let record = TokenRecord {
            id: TokenId::parse(new_ulid(TokenId::PREFIX)).map_err(EngineError::from)?,
            person_id: person,
            label,
            token_hash: hash_token(&plaintext),
            scopes: unique,
            created_at: self.now(),
            last_used_at: None,
            revoked_at: None,
        };
        self.repo
            .create_token(&record)
            .await
            .map_err(EngineError::from)?;
        Ok((record, plaintext))
    }

    pub async fn list_tokens(&self, person: &PersonId) -> Result<Vec<TokenRecord>, EngineError> {
        self.repo
            .list_tokens(person)
            .await
            .map_err(EngineError::from)
    }

    pub async fn revoke_token(&self, person: &PersonId, id: &TokenId) -> Result<bool, EngineError> {
        let now: OffsetDateTime = self.now();
        self.repo
            .revoke_token(person, id, now)
            .await
            .map_err(EngineError::from)
    }
}
