//! Source accounts, personal export and audit listing.

use shopper_domain::accounts::SourceAccount;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::AuditEntry;
use shopper_domain::source::AuthKind;
use shopper_domain::{AccountId, ErrorCode, SourceId};

use crate::error::EngineError;
use crate::{source_not_found, Engine};

impl Engine {
    pub async fn list_accounts(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SourceAccount>, EngineError> {
        self.repo
            .list_accounts(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    /// Starts an account connection. P0 ships account records, the state
    /// machine and revocation; interactive browser sign-in and OAuth flows
    /// are Phase 2 and report `unsupported_operation` instead of pretending.
    pub async fn connect_account(
        &self,
        principal: &Principal,
        source_id: &SourceId,
    ) -> Result<SourceAccount, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let descriptor = self
            .registry
            .descriptor(source_id)
            .ok_or_else(|| source_not_found(source_id))?;
        let needs_account = descriptor
            .operations
            .iter()
            .any(|op| op.auth != AuthKind::None);
        if !needs_account {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "this source needs no account; enable it directly",
            ));
        }
        Err(EngineError::coded(
            ErrorCode::UnsupportedOperation,
            "interactive sign-in and OAuth account flows are not available in this build; no account was created",
        ))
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
        let entry = AuditEntry {
            id: shopper_domain::AuditId::parse(format!(
                "aud_{}",
                ulid::Ulid::new().to_string().to_ascii_lowercase()
            ))
            .map_err(EngineError::from)?,
            actor: principal.person_id.as_str().to_owned(),
            operation: "account.revoke".into(),
            target: Some(id.as_str().to_owned()),
            result: "ok".into(),
            correlation_id: None,
            created_at: now,
        };
        let _ = self.repo.append_audit(&entry).await;
        Ok(())
    }

    /// Everything the installation holds about the caller, as JSON.
    pub async fn export_person(
        &self,
        principal: &Principal,
    ) -> Result<serde_json::Value, EngineError> {
        self.repo
            .export_person(&principal.person_id)
            .await
            .map_err(EngineError::from)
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
