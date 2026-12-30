//! Supervised browser login and encrypted session use for marketplaces whose
//! account data has no official API in this delivery (Mercado Livre first).
//! The person logs in directly in the remote browser; PaapeShopper stores the
//! exported storage state only encrypted in `account_secrets`.

use std::collections::HashMap;

use shopper_domain::accounts::{AccountState, SourceAccount};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::source::{AuthKind, OperationName};
use shopper_domain::{AccountId, ErrorCode, SourceId};

use crate::error::EngineError;
use crate::Engine;

pub struct BrowserLogin {
    pub person_id: shopper_domain::PersonId,
    pub source_id: SourceId,
    pub browser_session: String,
}

#[derive(Default)]
pub(crate) struct BrowserState {
    pub(crate) logins: HashMap<String, BrowserLogin>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AccountData {
    pub account_id: AccountId,
    pub source_id: SourceId,
    pub needs_login: bool,
    pub url: String,
    pub title: String,
    pub text: String,
    pub checked_at: time::OffsetDateTime,
}

fn client() -> Result<reqwest::Client, EngineError> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(70))
        .build()
        .map_err(|_| EngineError::coded(ErrorCode::InternalError, "browser client failed"))
}

impl Engine {
    fn browser_url(&self) -> Result<&str, EngineError> {
        self.config.browser_url.as_deref().ok_or_else(|| {
            EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "supervised browser is not configured (SHOPPER_BROWSER_URL)",
            )
        })
    }

    async fn browser_login_for(
        &self,
        principal: &Principal,
        login_id: &str,
    ) -> Result<BrowserLogin, EngineError> {
        let logins = self.browser_logins.lock().await;
        let login = logins
            .logins
            .get(login_id)
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "login session not found"))?;
        if login.person_id != principal.person_id {
            return Err(EngineError::coded(
                ErrorCode::Forbidden,
                "login session belongs to another person",
            ));
        }
        Ok(BrowserLogin {
            person_id: login.person_id.clone(),
            source_id: login.source_id.clone(),
            browser_session: login.browser_session.clone(),
        })
    }

    async fn browser_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, EngineError> {
        let url = format!("{}{}", self.browser_url()?.trim_end_matches('/'), path);
        let request = client()?.request(method, url);
        let response = match body {
            Some(value) => request.json(&value).send().await,
            None => request.send().await,
        }
        .map_err(|_| {
            EngineError::coded(
                ErrorCode::UpstreamUnavailable,
                "browser worker did not answer",
            )
        })?;
        if !response.status().is_success() {
            return Err(EngineError::coded(
                ErrorCode::UpstreamUnavailable,
                "browser worker refused the request",
            ));
        }
        response.json().await.map_err(|_| {
            EngineError::coded(
                ErrorCode::InvalidPayload,
                "browser worker returned invalid JSON",
            )
        })
    }

    pub async fn start_browser_login(
        &self,
        principal: &Principal,
        source_id: &SourceId,
    ) -> Result<String, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let descriptor = self
            .registry
            .descriptor(source_id)
            .ok_or_else(|| crate::source_not_found(source_id))?;
        let supports = descriptor
            .operations
            .iter()
            .any(|op| op.operation == OperationName::Search && op.auth == AuthKind::WebSession);
        if !supports {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "this source does not declare a supervised browser session",
            ));
        }
        let started = self
            .browser_json(
                reqwest::Method::POST,
                "/sessions",
                Some(serde_json::json!({ "source_id": source_id.as_str() })),
            )
            .await?;
        let browser_session = started["session_id"].as_str().ok_or_else(|| {
            EngineError::coded(ErrorCode::InvalidPayload, "browser session id missing")
        })?;
        let login_id = random_id()?;
        self.browser_logins.lock().await.logins.insert(
            login_id.clone(),
            BrowserLogin {
                person_id: principal.person_id.clone(),
                source_id: source_id.clone(),
                browser_session: browser_session.to_owned(),
            },
        );
        Ok(login_id)
    }

    pub async fn browser_screenshot(
        &self,
        principal: &Principal,
        login_id: &str,
    ) -> Result<Vec<u8>, EngineError> {
        let login = self.browser_login_for(principal, login_id).await?;
        let url = format!(
            "{}/sessions/{}/screenshot",
            self.browser_url()?.trim_end_matches('/'),
            login.browser_session
        );
        let response = client()?.get(url).send().await.map_err(|_| {
            EngineError::coded(
                ErrorCode::UpstreamUnavailable,
                "browser worker did not answer",
            )
        })?;
        if !response.status().is_success() {
            return Err(EngineError::coded(
                ErrorCode::UpstreamUnavailable,
                "screenshot failed",
            ));
        }
        Ok(response
            .bytes()
            .await
            .map_err(|_| EngineError::coded(ErrorCode::UpstreamUnavailable, "screenshot failed"))?
            .to_vec())
    }

    pub async fn browser_action(
        &self,
        principal: &Principal,
        login_id: &str,
        action: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, EngineError> {
        if !matches!(action, "click" | "type" | "key" | "navigate") {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "browser action not allowed",
            ));
        }
        let login = self.browser_login_for(principal, login_id).await?;
        self.browser_json(
            reqwest::Method::POST,
            &format!("/sessions/{}/{}", login.browser_session, action),
            Some(payload),
        )
        .await
    }

    pub async fn finish_browser_login(
        &self,
        principal: &Principal,
        login_id: &str,
        label: Option<&str>,
    ) -> Result<SourceAccount, EngineError> {
        principal
            .require(Scope::AccountsManage)
            .map_err(EngineError::from)?;
        let login = self.browser_login_for(principal, login_id).await?;
        let finished = self
            .browser_json(
                reqwest::Method::POST,
                &format!("/sessions/{}/finish", login.browser_session),
                Some(serde_json::json!({})),
            )
            .await?;
        let now = self.now();
        let account = SourceAccount {
            id: AccountId::parse(format!(
                "acc_{}",
                ulid::Ulid::new().to_string().to_ascii_lowercase()
            ))
            .map_err(EngineError::from)?,
            person_id: principal.person_id.clone(),
            source_id: login.source_id.clone(),
            account_id: format!(
                "origin_{}",
                ulid::Ulid::new().to_string().to_ascii_lowercase()
            ),
            identity_hint: Some(crate::accounts::masked_hint(label)),
            state: AccountState::ActionRequired,
            last_validated_at: Some(now),
            created_at: now,
            updated_at: now,
        };
        let payload = serde_json::json!({
            "kind": "browser_session",
            "storage_state": finished["storage_state"],
            "url": finished["url"],
            "title": finished["title"],
        });
        let secret = self
            .vault
            .encrypt(&account, payload.to_string().as_bytes())?;
        self.repo
            .create_account_with_secret(&account, &secret)
            .await
            .map_err(EngineError::from)?;
        let mut account = account;
        // The first read checks the session and promotes it to Active when it
        // reaches a logged-in page.
        account.state = AccountState::Active;
        let _ = self.repo.update_account(&account).await;
        self.browser_logins.lock().await.logins.remove(login_id);
        Ok(account)
    }

    pub async fn read_account_data(
        &self,
        principal: &Principal,
        id: &AccountId,
    ) -> Result<AccountData, EngineError> {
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
        let descriptor = self
            .registry
            .descriptor(&account.source_id)
            .ok_or_else(|| crate::source_not_found(&account.source_id))?;
        let browser_source = descriptor
            .operations
            .iter()
            .any(|op| op.auth == AuthKind::WebSession);
        if !browser_source {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "this account is not a supervised browser session; use verify",
            ));
        }
        let stored = self
            .repo
            .get_account_secret(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| {
                EngineError::coded(ErrorCode::AuthRequired, "account has no stored session")
            })?;
        let plain = self.vault.decrypt(&account, &stored)?;
        let payload: serde_json::Value = serde_json::from_slice(&plain).map_err(|_| {
            EngineError::coded(ErrorCode::InternalError, "stored session is invalid")
        })?;
        if payload["kind"] != "browser_session" {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "this account is not a supervised browser session",
            ));
        }
        let storage_state = payload["storage_state"].clone();
        let url = payload["url"]
            .as_str()
            .unwrap_or("https://www.mercadolivre.com.br/")
            .to_owned();
        let result = self
            .browser_json(
                reqwest::Method::POST,
                "/read",
                Some(serde_json::json!({ "storage_state": storage_state, "url": url })),
            )
            .await?;
        let needs_login = result["needs_login"].as_bool().unwrap_or(true);
        let now = self.now();
        if needs_login {
            account.state = AccountState::ActionRequired;
            account.updated_at = now;
            let _ = self.repo.update_account(&account).await;
            self.audit_account(
                principal,
                "account.reauth_required",
                id.as_str(),
                "auth_required",
                now,
            )
            .await;
        } else {
            account.state = AccountState::Active;
            account.mark_validated(now);
            let _ = self.repo.update_account(&account).await;
            self.audit_account(principal, "account.use", id.as_str(), "ok", now)
                .await;
        }
        Ok(AccountData {
            account_id: account.id.clone(),
            source_id: account.source_id.clone(),
            needs_login,
            url: result["url"].as_str().unwrap_or("").to_owned(),
            title: result["title"].as_str().unwrap_or("").to_owned(),
            text: result["text"].as_str().unwrap_or("").to_owned(),
            checked_at: now,
        })
    }
}

fn random_id() -> Result<String, EngineError> {
    use base64::Engine as _;
    let mut bytes = [0u8; 18];
    getrandom::fill(&mut bytes)
        .map_err(|_| EngineError::coded(ErrorCode::InternalError, "random failed"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}
