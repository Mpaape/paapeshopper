//! Source accounts: personal marketplace credentials encrypted in
//! `account_secrets`, masked listing, authorized use and revocation.

use shopper_domain::accounts::{AccountState, SourceAccount};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::AuditEntry;
use shopper_domain::source::{AuthKind, ReadContext};
use shopper_domain::{AccountId, ErrorCode, SourceId};

use crate::activity::Fact;
use crate::error::EngineError;
use crate::{source_not_found, Engine};

/// Input of `POST /api/v1/accounts/connect` for an official API-key source.
#[derive(Debug, Clone)]
pub struct ConnectAccountInput {
    pub source_id: SourceId,
    pub api_key: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountVerification {
    pub account_id: AccountId,
    pub source_id: SourceId,
    pub state: AccountState,
    pub checked_at: time::OffsetDateTime,
    pub operation: String,
}

pub(crate) fn masked_hint(label: Option<&str>) -> String {
    let text = label.unwrap_or("").trim();
    if text.is_empty() {
        return "API key oculta".into();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 4 {
        return "••••".into();
    }
    let first: String = chars.iter().take(2).collect();
    let last: String = chars
        .iter()
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{first}•••{last}")
}

fn validate_api_key(raw: &str) -> Result<String, EngineError> {
    let value = raw.trim();
    if value.len() < 4 || value.len() > 4096 {
        return Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "api_key must have 4 to 4096 characters",
        ));
    }
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "api_key must not contain whitespace or control characters",
        ));
    }
    Ok(value.to_owned())
}

fn validate_label(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > 80 || text.chars().any(char::is_control) {
        return Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "label must have at most 80 visible characters",
        ));
    }
    Ok(Some(masked_hint(Some(text))))
}

impl Engine {
    pub(crate) async fn audit_account(
        &self,
        principal: &Principal,
        operation: &str,
        target: &str,
        result: &str,
    ) {
        let agent = self.agent_of(principal).await.ok().flatten();
        // A target that is a store says where; an account has another form.
        let source = SourceId::parse(target).ok();
        self.record(Fact {
            person: &principal.person_id,
            agent: agent.as_ref().map(|agent| agent.label.as_str()),
            operation,
            target: Some(target),
            source: source.as_ref(),
            result,
        })
        .await;
    }

    pub async fn list_accounts(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SourceAccount>, EngineError> {
        self.repo
            .list_accounts(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    /// Connects an official API-key account for the authenticated person.
    /// The secret is encrypted before storage and only a masked hint plus an
    /// opaque internal account id are returned to callers.
    pub async fn connect_account(
        &self,
        principal: &Principal,
        input: ConnectAccountInput,
    ) -> Result<SourceAccount, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let descriptor = self
            .registry
            .descriptor(&input.source_id)
            .ok_or_else(|| source_not_found(&input.source_id))?;
        let has_api_key = descriptor
            .operations
            .iter()
            .any(|op| op.auth == AuthKind::ApiKey);
        let has_account_op = descriptor
            .operations
            .iter()
            .any(|op| op.auth != AuthKind::None);
        if !has_api_key {
            if has_account_op {
                return Err(EngineError::coded(
                    ErrorCode::UnsupportedOperation,
                    "this source does not accept API key authentication; OAuth and browser sessions are not part of this delivery",
                ));
            }
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "this source needs no account; enable it directly",
            ));
        }
        let api_key = validate_api_key(&input.api_key)?;
        let identity_hint = validate_label(input.label.as_deref())?;
        if !self.vault.enabled() {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "account credential storage is not configured: master key is missing",
            ));
        }
        let now = self.now();
        let account = SourceAccount {
            id: AccountId::parse(format!(
                "acc_{}",
                ulid::Ulid::new().to_string().to_ascii_lowercase()
            ))
            .map_err(EngineError::from)?,
            person_id: principal.person_id.clone(),
            source_id: input.source_id.clone(),
            account_id: format!(
                "origin_{}",
                ulid::Ulid::new().to_string().to_ascii_lowercase()
            ),
            identity_hint,
            state: AccountState::Active,
            last_validated_at: None,
            created_at: now,
            updated_at: now,
        };
        let secret = self.vault.encrypt(&account, api_key.as_bytes())?;
        self.repo
            .create_account_with_secret(&account, &secret)
            .await
            .map_err(EngineError::from)?;
        self.audit_account(principal, "account.connect", account.id.as_str(), "ok")
            .await;
        Ok(account)
    }

    /// Runs the source's authorized probe/search with the account credential.
    /// Ownership, state, source, operation and AAD are all checked before the
    /// decrypted key can reach the fetcher.
    pub async fn verify_account(
        &self,
        principal: &Principal,
        id: &AccountId,
    ) -> Result<AccountVerification, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let mut account = self
            .repo
            .get_account(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "account not found"))?;
        if account.state == AccountState::Revoked {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "account access was revoked",
            ));
        }
        if account.state != AccountState::Active {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "account needs attention before use",
            ));
        }
        let adapter = self
            .registry
            .adapter(&account.source_id)
            .ok_or_else(|| source_not_found(&account.source_id))?;
        let now = self.now();
        let ctx = ReadContext {
            now,
            person_id: Some(principal.person_id.clone()),
            account_id: Some(account.id.clone()),
            correlation_id: format!("account-verify-{}", account.id),
            deadline: Some(now + time::Duration::seconds(15)),
        };
        match adapter.probe(&ctx).await {
            Ok(_) => {
                account.mark_validated(now);
                account.state = AccountState::Active;
                self.repo
                    .update_account(&account)
                    .await
                    .map_err(EngineError::from)?;
                self.audit_account(principal, "account.use", account.id.as_str(), "ok")
                    .await;
                Ok(AccountVerification {
                    account_id: account.id.clone(),
                    source_id: account.source_id.clone(),
                    state: account.state,
                    checked_at: now,
                    operation: "search".into(),
                })
            }
            Err(error) => {
                if matches!(
                    error.code,
                    ErrorCode::AuthRequired
                        | ErrorCode::AuthExpired
                        | ErrorCode::ChallengeRequired
                        | ErrorCode::PolicyBlocked
                ) && account.state == AccountState::Active
                {
                    account.state = AccountState::ActionRequired;
                    account.updated_at = now;
                    let _ = self.repo.update_account(&account).await;
                }
                self.audit_account(
                    principal,
                    "account.use",
                    account.id.as_str(),
                    error.code.as_str(),
                )
                .await;
                Err(EngineError::from(error))
            }
        }
    }

    pub async fn revoke_account(
        &self,
        principal: &Principal,
        id: &AccountId,
    ) -> Result<(), EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let now = self.now();
        let removed = self
            .repo
            .revoke_account(&principal.person_id, id, now)
            .await
            .map_err(EngineError::from)?;
        if !removed {
            return Err(EngineError::coded(ErrorCode::NotFound, "account not found"));
        }
        self.audit_account(principal, "account.revoke", id.as_str(), "ok")
            .await;
        Ok(())
    }

    /// What the installation holds about the person, for a token of theirs.
    /// An agent has no use for all of it at once, and what was asked of the
    /// person and their limits are read only where the person is known: see
    /// `export_mine`.
    pub async fn export_person(
        &self,
        principal: &Principal,
    ) -> Result<serde_json::Value, EngineError> {
        if self.agent_of(principal).await?.is_some() {
            return Err(EngineError::from(shopper_domain::DomainError::Forbidden));
        }
        let mut all = self
            .repo
            .export_person(&principal.person_id)
            .await
            .map_err(EngineError::from)?;
        if let Some(fields) = all.as_object_mut() {
            fields.remove("requests");
            fields.remove("limits");
        }
        Ok(all)
    }

    pub async fn list_audit(
        &self,
        principal: &Principal,
        limit: u16,
    ) -> Result<Vec<AuditEntry>, EngineError> {
        principal
            .require(Scope::AdminSources)
            .map_err(EngineError::from)?;
        self.repo.list_audit(limit).await.map_err(EngineError::from)
    }
}
