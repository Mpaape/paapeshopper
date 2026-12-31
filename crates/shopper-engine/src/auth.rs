//! Token issuing and authentication. Tokens are random 256-bit values shown
//! once by `paapeshopperd token create`; only their SHA-256 hash is stored.
//! The optional bootstrap token from configuration maps to the person
//! `operator` with every scope and is compared in constant time.

use sha2::{Digest, Sha256};
use shopper_domain::auth::{Principal, Scope, TokenKind, TokenRecord};
use shopper_domain::{ErrorCode, PersonId, TokenId};
use time::OffsetDateTime;

use crate::activity::Fact;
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

/// How long the token of an agent works.
pub const AGENT_TOKEN_DAYS: i64 = 90;

impl Engine {
    /// Resolves a bearer token to a principal, or `None` when it is unknown,
    /// revoked, over or malformed.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Principal>, EngineError> {
        Ok(self.look_up(token).await?.map(|(principal, _)| principal))
    }

    /// The same for a session of the web interface. The token of an agent
    /// opens none: the pages are where a person decides.
    pub async fn authenticate_session(
        &self,
        token: &str,
    ) -> Result<Option<Principal>, EngineError> {
        Ok(self
            .look_up(token)
            .await?
            .filter(|(_, kind)| *kind == TokenKind::Personal)
            .map(|(principal, _)| principal))
    }

    async fn look_up(&self, token: &str) -> Result<Option<(Principal, TokenKind)>, EngineError> {
        let token = token.trim();
        if token.is_empty() || token.len() > 256 {
            return Ok(None);
        }
        if let Some(admin) = &self.config.admin_token {
            if constant_time_eq(admin.as_bytes(), token.as_bytes()) {
                let operator = Principal {
                    person_id: PersonId::parse("operator").expect("operator is a valid key"),
                    scopes: Scope::ALL.to_vec(),
                    token_id: None,
                };
                return Ok(Some((operator, TokenKind::Personal)));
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
        if !record.is_valid_at(self.now()) {
            return Ok(None);
        }
        let _ = self.repo.touch_token(&record.id, self.now()).await;
        let principal = Principal {
            person_id: record.person_id,
            scopes: record.scopes,
            token_id: Some(record.id),
        };
        Ok(Some((principal, record.kind)))
    }

    /// Creates a personal token and returns the record plus the only copy of
    /// the plaintext token. The caller shows it once and forgets it.
    pub async fn create_token(
        &self,
        person: PersonId,
        label: String,
        scopes: Vec<Scope>,
    ) -> Result<(TokenRecord, String), EngineError> {
        self.issue_token(person, label, scopes, TokenKind::Personal)
            .await
    }

    /// Creates the token of one agent: it opens no page, holds no scope of
    /// the person's own and ends by itself.
    pub async fn create_agent_token(
        &self,
        person: PersonId,
        label: String,
        scopes: Vec<Scope>,
    ) -> Result<(TokenRecord, String), EngineError> {
        let (record, plaintext) = self
            .issue_token(person, label, scopes, TokenKind::Agent)
            .await?;
        self.record(Fact {
            person: &record.person_id,
            agent: Some(&record.label),
            operation: "agent.create",
            target: Some(record.id.as_str()),
            source: None,
            result: "ok",
        })
        .await;
        Ok((record, plaintext))
    }

    /// The agent a principal is, or `None` for a person.
    pub async fn agent_of(
        &self,
        principal: &Principal,
    ) -> Result<Option<TokenRecord>, EngineError> {
        let Some(id) = &principal.token_id else {
            return Ok(None);
        };
        Ok(self
            .list_tokens(&principal.person_id)
            .await?
            .into_iter()
            .find(|record| record.id == *id && record.kind == TokenKind::Agent))
    }

    /// For what no agent does, whatever its scopes.
    pub(crate) async fn only_the_person(&self, principal: &Principal) -> Result<(), EngineError> {
        match self.agent_of(principal).await? {
            Some(_) => Err(EngineError::from(shopper_domain::DomainError::Forbidden)),
            None => Ok(()),
        }
    }

    async fn issue_token(
        &self,
        person: PersonId,
        label: String,
        scopes: Vec<Scope>,
        kind: TokenKind,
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
            if !scope.fits(kind) {
                return Err(EngineError::coded(
                    ErrorCode::InvalidRequest,
                    match kind {
                        TokenKind::Agent => format!("an agent token cannot hold {scope}"),
                        TokenKind::Personal => {
                            format!("{scope} is only for the token of an agent")
                        }
                    },
                ));
            }
            if !unique.contains(&scope) {
                unique.push(scope);
            }
        }
        let plaintext = random_token()?;
        let now = self.now();
        let record = TokenRecord {
            id: TokenId::parse(new_ulid(TokenId::PREFIX)).map_err(EngineError::from)?,
            kind,
            person_id: person,
            label,
            token_hash: hash_token(&plaintext),
            scopes: unique,
            created_at: now,
            last_used_at: None,
            revoked_at: None,
            expires_at: (kind == TokenKind::Agent)
                .then(|| now + time::Duration::days(AGENT_TOKEN_DAYS)),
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
        let revoked = self
            .repo
            .revoke_token(person, id, now)
            .await
            .map_err(EngineError::from)?;
        let agent = self
            .list_tokens(person)
            .await?
            .into_iter()
            .find(|token| token.id == *id && token.kind == TokenKind::Agent);
        if let (true, Some(agent)) = (revoked, agent) {
            self.record(Fact {
                person,
                agent: Some(&agent.label),
                operation: "agent.revoke",
                target: Some(id.as_str()),
                source: None,
                result: "ok",
            })
            .await;
        }
        Ok(revoked)
    }
}
