//! Source accounts: the person's own sessions at an origin. Separate from
//! paapeOS identity and from API tokens; a revoked account loses secrets and
//! private caches and stops dependent jobs.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::DomainError;
use crate::ids::{AccountId, PersonId, SourceId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    Disconnected,
    Connecting,
    Active,
    ActionRequired,
    Expired,
    Revoked,
}

impl AccountState {
    /// State machine of PRD section 7.2.
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Disconnected, Self::Connecting)
                | (Self::Connecting, Self::Active | Self::ActionRequired)
                | (
                    Self::Active,
                    Self::Expired | Self::ActionRequired | Self::Revoked
                )
                | (Self::ActionRequired, Self::Connecting)
                | (Self::Expired, Self::Connecting)
                | (Self::Revoked, Self::Disconnected)
        )
    }

    pub fn is_usable(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Ciphertext stored for a source account. Never serialized or logged with
/// its contents; the key version travels beside the ciphertext so a restored
/// database decrypts only with the matching master key.
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptedAccountSecret {
    pub ciphertext: Vec<u8>,
    pub nonce: Vec<u8>,
    pub key_version: String,
}

impl std::fmt::Debug for EncryptedAccountSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedAccountSecret")
            .field("ciphertext_len", &self.ciphertext.len())
            .field("nonce_len", &self.nonce.len())
            .field("key_version", &self.key_version)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAccount {
    pub id: AccountId,
    pub person_id: PersonId,
    pub source_id: SourceId,
    /// Identifier of the account at the origin, opaque to everybody else.
    pub account_id: String,
    /// Masked hint shown to the owner (never a token, cookie or password).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_hint: Option<String>,
    pub state: AccountState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_validated_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl SourceAccount {
    pub fn transition(
        &mut self,
        next: AccountState,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        if self.state == next {
            return Ok(());
        }
        if !self.state.can_transition_to(next) {
            return Err(DomainError::invalid(format!(
                "account cannot move from {:?} to {:?}",
                self.state, next
            )));
        }
        self.state = next;
        self.updated_at = now;
        Ok(())
    }

    pub fn mark_validated(&mut self, now: OffsetDateTime) {
        self.last_validated_at = Some(now);
        self.updated_at = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_machine_matches_the_prd() {
        assert!(AccountState::Disconnected.can_transition_to(AccountState::Connecting));
        assert!(AccountState::Connecting.can_transition_to(AccountState::Active));
        assert!(AccountState::Connecting.can_transition_to(AccountState::ActionRequired));
        assert!(AccountState::Active.can_transition_to(AccountState::Expired));
        assert!(AccountState::Active.can_transition_to(AccountState::ActionRequired));
        assert!(AccountState::Active.can_transition_to(AccountState::Revoked));
        assert!(AccountState::Expired.can_transition_to(AccountState::Connecting));
        assert!(AccountState::ActionRequired.can_transition_to(AccountState::Connecting));
        assert!(AccountState::Revoked.can_transition_to(AccountState::Disconnected));

        assert!(!AccountState::Revoked.can_transition_to(AccountState::Active));
        assert!(!AccountState::Disconnected.can_transition_to(AccountState::Active));
        assert!(!AccountState::Expired.can_transition_to(AccountState::Active));
        assert!(AccountState::Active.is_usable());
        assert!(!AccountState::Expired.is_usable());
    }
}
