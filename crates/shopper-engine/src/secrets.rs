//! Account credential vault: XChaCha20-Poly1305 with a random nonce and AAD
//! binding the ciphertext to person, source and account. The master key comes
//! from outside the database (Kubernetes Secret / environment) and carries a
//! version identifier stored beside each ciphertext.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use shopper_domain::accounts::{AccountState, EncryptedAccountSecret, SourceAccount};
use shopper_domain::ports::Repository;
use shopper_domain::source::{AccountSecretResolver, OperationName, ReadContext};
use shopper_domain::{AccountId, ErrorCode, PersonId, SourceError, SourceId};

use crate::error::EngineError;

pub const MASTER_KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;

/// A 32-byte master key with a version label. Debug never prints the bytes.
#[derive(Clone)]
pub struct MasterKey {
    version: String,
    bytes: [u8; MASTER_KEY_BYTES],
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterKey")
            .field("version", &self.version)
            .field("bytes", &"<redacted>")
            .finish()
    }
}

impl MasterKey {
    /// Parses a standard base64 32-byte key and validates its version label.
    pub fn from_base64(version: &str, encoded: &str) -> Result<Self, EngineError> {
        let version = version.trim();
        let valid_version = !version.is_empty()
            && version.len() <= 32
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid_version {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "master key version must be 1 to 32 letters, digits, . _ or -",
            ));
        }
        let raw = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|_| {
                EngineError::coded(ErrorCode::InvalidRequest, "master key must be valid base64")
            })?;
        let bytes: [u8; MASTER_KEY_BYTES] = raw.as_slice().try_into().map_err(|_| {
            EngineError::coded(
                ErrorCode::InvalidRequest,
                "master key must decode to exactly 32 bytes",
            )
        })?;
        Ok(Self {
            version: version.to_owned(),
            bytes,
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }
}

/// Holds the repository handle and optional master key. Without a master key
/// the rest of the product keeps working, but account connections and
/// credentials fail closed.
pub struct AccountVault {
    repo: Arc<dyn Repository>,
    key: Option<MasterKey>,
}

impl AccountVault {
    pub fn new(repo: Arc<dyn Repository>, key: Option<MasterKey>) -> Self {
        Self { repo, key }
    }

    pub fn enabled(&self) -> bool {
        self.key.is_some()
    }

    fn version(&self) -> Result<&str, EngineError> {
        self.key
            .as_ref()
            .map(|key| key.version.as_str())
            .ok_or_else(|| {
                EngineError::coded(
                    ErrorCode::UnsupportedOperation,
                    "account credential storage is not configured: SHOPPER_MASTER_KEY is missing",
                )
            })
    }

    fn aad(account: &SourceAccount) -> Vec<u8> {
        format!(
            "paapeshopper:account-secret:v1|person={}|source={}|account={}|origin={}",
            account.person_id, account.source_id, account.id, account.account_id
        )
        .into_bytes()
    }

    pub fn encrypt(
        &self,
        account: &SourceAccount,
        plaintext: &[u8],
    ) -> Result<EncryptedAccountSecret, EngineError> {
        self.seal(&Self::aad(account), plaintext)
    }

    /// Encrypts under a text that says what the secret is for; it opens only
    /// under the same text.
    pub(crate) fn seal(
        &self,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<EncryptedAccountSecret, EngineError> {
        let version = self.version()?.to_owned();
        let key = self.key.as_ref().expect("version checked the key");
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&key.bytes));
        let mut nonce = [0u8; NONCE_BYTES];
        getrandom::fill(&mut nonce)
            .map_err(|_| EngineError::coded(ErrorCode::InternalError, "nonce generation failed"))?;
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| EngineError::coded(ErrorCode::InternalError, "encryption failed"))?;
        Ok(EncryptedAccountSecret {
            ciphertext,
            nonce: nonce.to_vec(),
            key_version: version,
        })
    }

    pub fn decrypt(
        &self,
        account: &SourceAccount,
        secret: &EncryptedAccountSecret,
    ) -> Result<Vec<u8>, EngineError> {
        self.open(&Self::aad(account), secret)
    }

    pub(crate) fn open(
        &self,
        aad: &[u8],
        secret: &EncryptedAccountSecret,
    ) -> Result<Vec<u8>, EngineError> {
        let version = self.version()?;
        if secret.key_version != version {
            return Err(EngineError::coded(
                ErrorCode::InternalError,
                "account credential was encrypted with another key version",
            ));
        }
        let key = self.key.as_ref().expect("version checked the key");
        let cipher = XChaCha20Poly1305::new(Key::from_slice(&key.bytes));
        let nonce: [u8; NONCE_BYTES] = secret.nonce.as_slice().try_into().map_err(|_| {
            EngineError::coded(
                ErrorCode::InternalError,
                "account credential nonce is invalid",
            )
        })?;
        cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &secret.ciphertext,
                    aad,
                },
            )
            .map_err(|_| {
                EngineError::coded(
                    ErrorCode::InternalError,
                    "account credential could not be decrypted with this key",
                )
            })
    }

    async fn resolve_account(
        &self,
        ctx: &ReadContext,
        source_id: &SourceId,
        account_id: &AccountId,
    ) -> Result<(SourceAccount, String), SourceError> {
        let person: &PersonId = ctx.person_id.as_ref().ok_or_else(|| {
            SourceError::new(
                ErrorCode::AuthRequired,
                "this operation needs an authenticated person",
            )
        })?;
        let account = self
            .repo
            .get_account(person, account_id)
            .await
            .map_err(|_| SourceError::new(ErrorCode::InternalError, "account lookup failed"))?
            .ok_or_else(|| {
                SourceError::new(
                    ErrorCode::AuthRequired,
                    "account credential is not available for this person",
                )
            })?;
        if account.source_id != *source_id {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "account belongs to another source",
            ));
        }
        if account.state == AccountState::Revoked {
            return Err(SourceError::new(
                ErrorCode::PolicyBlocked,
                "account access was revoked",
            ));
        }
        if !account.state.is_usable() {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "account needs attention before use",
            ));
        }
        let secret = self
            .repo
            .get_account_secret(person, account_id)
            .await
            .map_err(|_| SourceError::new(ErrorCode::InternalError, "credential lookup failed"))?
            .ok_or_else(|| {
                SourceError::new(ErrorCode::AuthRequired, "account has no stored credential")
            })?;
        let plain = self
            .decrypt(&account, &secret)
            .map_err(|error| SourceError::new(error.code(), error.message()))?;
        let value = String::from_utf8(plain).map_err(|_| {
            SourceError::new(ErrorCode::InternalError, "stored credential is not text")
        })?;
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(SourceError::new(
                ErrorCode::InternalError,
                "stored credential is invalid",
            ));
        }
        Ok((account, value))
    }
}

#[async_trait]
impl AccountSecretResolver for AccountVault {
    async fn resolve_headers(
        &self,
        ctx: &ReadContext,
        source_id: &SourceId,
        operation: OperationName,
        header_name: &str,
    ) -> Result<Vec<(String, String)>, SourceError> {
        // The adapter calls this only after checking that the operation itself
        // declares API-key auth and a valid header; keep the operation in the
        // check so a credential is never handed out for another purpose.
        if operation.as_str().is_empty() || header_name.is_empty() {
            return Err(SourceError::new(
                ErrorCode::InvalidRequest,
                "operation cannot use account credentials",
            ));
        }
        let account_id = ctx
            .account_id
            .as_ref()
            .ok_or_else(|| SourceError::new(ErrorCode::AuthRequired, "account id is missing"))?;
        let (_, value) = self.resolve_account(ctx, source_id, account_id).await?;
        Ok(vec![(header_name.to_owned(), value)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shopper_domain::accounts::AccountState;
    use shopper_store::SqliteStore;
    use tempfile::tempdir;
    use time::macros::datetime;

    fn key(version: &str) -> MasterKey {
        let raw = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        MasterKey::from_base64(version, &raw).unwrap()
    }

    fn account(person: &str, source: &str, id: &str) -> SourceAccount {
        SourceAccount {
            id: AccountId::parse(id).unwrap(),
            person_id: PersonId::parse(person).unwrap(),
            source_id: SourceId::parse(source).unwrap(),
            account_id: "origin-account".into(),
            identity_hint: Some("maâ€¢â€¢â€¢".into()),
            state: AccountState::Active,
            last_validated_at: None,
            created_at: datetime!(2026-12-27 15:00 UTC),
            updated_at: datetime!(2026-12-27 15:00 UTC),
        }
    }

    #[tokio::test]
    async fn encrypts_with_random_nonce_binding_and_key_version() {
        let dir = tempdir().unwrap();
        let store = Arc::new(
            SqliteStore::open(&dir.path().join("shopper.db"))
                .await
                .unwrap(),
        );
        let vault = AccountVault::new(store.clone(), Some(key("v1")));
        let acc = account("ana", "loja-api-key", "acc_01j0000000000000000000001");
        let first = vault.encrypt(&acc, b"api-key-value").unwrap();
        let second = vault.encrypt(&acc, b"api-key-value").unwrap();
        assert_ne!(first.nonce, second.nonce);
        assert_ne!(first.ciphertext, second.ciphertext);
        assert_eq!(first.key_version, "v1");
        assert_eq!(vault.decrypt(&acc, &first).unwrap(), b"api-key-value");
        assert!(!format!("{first:?}").contains("api-key-value"));

        // AAD binds person, source and account identity.
        let other_person = account("bia", "loja-api-key", "acc_01j0000000000000000000001");
        let other_source = account("ana", "loja-exemplo", "acc_01j0000000000000000000001");
        let other_account = account("ana", "loja-api-key", "acc_01j0000000000000000000002");
        assert!(vault.decrypt(&other_person, &first).is_err());
        assert!(vault.decrypt(&other_source, &first).is_err());
        assert!(vault.decrypt(&other_account, &first).is_err());

        // A different key cannot decrypt, and a version mismatch is refused.
        let raw = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
        let wrong = AccountVault::new(
            store.clone(),
            Some(MasterKey::from_base64("v1", &raw).unwrap()),
        );
        assert_eq!(
            wrong.decrypt(&acc, &first).unwrap_err().code(),
            ErrorCode::InternalError
        );
        let other_version = AccountVault::new(store, Some(key("v2")));
        assert_eq!(
            other_version.decrypt(&acc, &first).unwrap_err().message(),
            "account credential was encrypted with another key version"
        );

        // Tampering with the ciphertext fails authentication.
        let mut tampered = first.clone();
        tampered.ciphertext[0] ^= 0x01;
        assert!(vault.decrypt(&acc, &tampered).is_err());
    }

    #[test]
    fn master_key_rejects_bad_material() {
        assert!(MasterKey::from_base64("v1", "not base64").is_err());
        let short = base64::engine::general_purpose::STANDARD.encode([0u8; 16]);
        assert!(MasterKey::from_base64("v1", &short).is_err());
        assert!(MasterKey::from_base64(
            "",
            &base64::engine::general_purpose::STANDARD.encode([0u8; 32])
        )
        .is_err());
        assert!(MasterKey::from_base64(
            "bad version!",
            &base64::engine::general_purpose::STANDARD.encode([0u8; 32])
        )
        .is_err());
    }
}
