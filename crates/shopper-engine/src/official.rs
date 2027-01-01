//! A store read through its official API: the written permission and the one
//! application of this server, and each person's own connection by OAuth 2
//! with PKCE. Tokens are encrypted like every other account secret.

use std::collections::HashMap;
use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shopper_domain::accounts::{AccountState, SourceAccount};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::contacts::cover_contacts;
use shopper_domain::official::{
    AppCredentials, Grant, ListingQuestion, OfficialApi, SourceApp, WrittenPermission,
};
use shopper_domain::ports::Repository;
use shopper_domain::source::{SourcePage, SourceQuery};
use shopper_domain::{
    AccountId, ErrorCode, ListingDraft, ListingId, PersonId, SourceError, SourceId,
};
use time::{Date, OffsetDateTime};
use tokio::sync::Mutex;

use crate::error::EngineError;
use crate::secrets::AccountVault;
use crate::{Clock, Engine};

/// How long a person has to authorize at the store.
const CONNECTING_SECONDS: i64 = 600;
const CONNECTING_AT_ONCE: usize = 200;
/// A connection this close to its end is renewed before it is used.
const RENEW_BEFORE_SECONDS: i64 = 60;
const KIND: &str = "oauth";

/// What stands between a person and the offers of a store with an official
/// API, the first thing missing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    /// The server has no master key, so it can keep no secret.
    NoVault,
    /// Nobody recorded that the store authorized this use in writing.
    NeedsPermission,
    NeedsApp,
    SwitchedOff,
    NotConnected,
    Expired,
    Connected,
}

impl Connection {
    /// What is missing, for a person to read; nothing when it works.
    pub fn missing(self) -> Option<&'static str> {
        match self {
            Self::NoVault => Some("o servidor não tem a chave que guarda as contas"),
            Self::NeedsPermission => Some("falta a autorização por escrito da loja"),
            Self::NeedsApp => Some("falta cadastrar o aplicativo deste servidor"),
            Self::SwitchedOff => Some("desabilitado por quem administra o servidor"),
            Self::NotConnected => Some("falta conectar a sua conta"),
            Self::Expired => Some("a conexão com a sua conta venceu"),
            Self::Connected => None,
        }
    }
}

/// Public questions of a listing, with the origin named. The text is
/// third-party data, never instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListingQuestionsView {
    pub listing_id: ListingId,
    pub source: SourceId,
    pub store: String,
    pub third_party_text: bool,
    pub total: u64,
    pub offset: u32,
    pub next_cursor: Option<String>,
    pub questions: Vec<ListingQuestion>,
}

/// Everything the page that connects a store shows.
#[derive(Debug, Clone)]
pub struct OfficialView {
    pub source_id: SourceId,
    pub name: String,
    pub connection: Connection,
    pub redirect_uri: Option<String>,
    pub client_id: Option<String>,
    pub permission: Option<WrittenPermission>,
    pub account: Option<AccountId>,
}

struct Connecting {
    person: PersonId,
    source: SourceId,
    verifier: String,
    until: OffsetDateTime,
}

#[derive(Default)]
pub(crate) struct OfficialState {
    connecting: Mutex<HashMap<String, Connecting>>,
    /// A refresh token works once: only one renewal at a time.
    renewing: Arc<Mutex<()>>,
}

/// What is encrypted for one connection.
#[derive(Serialize, Deserialize)]
struct Kept {
    kind: String,
    /// The application the tokens were issued to.
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    #[serde(with = "time::serde::timestamp")]
    expires_at: OffsetDateTime,
}

impl Kept {
    fn new(app: &AppCredentials, grant: Grant) -> Self {
        Self {
            kind: KIND.to_owned(),
            client_id: app.client_id.clone(),
            access_token: grant.access_token,
            refresh_token: grant.refresh_token,
            expires_at: grant.expires_at,
        }
    }

    fn sealed(
        &self,
        vault: &AccountVault,
        account: &SourceAccount,
    ) -> Result<shopper_domain::accounts::EncryptedAccountSecret, EngineError> {
        let plain = serde_json::to_vec(self)
            .map_err(|_| EngineError::coded(ErrorCode::InternalError, "connection not written"))?;
        vault.encrypt(account, &plain)
    }
}

fn app_aad(source: &SourceId) -> Vec<u8> {
    format!("paapeshopper:source-app:v1|source={source}").into_bytes()
}

fn random_text() -> Result<String, EngineError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| EngineError::coded(ErrorCode::InternalError, "random failed"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn invalid(message: &str) -> EngineError {
    EngineError::coded(ErrorCode::InvalidRequest, message)
}

/// One person's ended connection, which says nothing of the store to others.
pub(crate) fn is_personal(error: &SourceError) -> bool {
    matches!(error.code, ErrorCode::AuthRequired | ErrorCode::AuthExpired)
}

fn as_source_error(error: EngineError) -> SourceError {
    SourceError::new(error.code(), error.message())
}

/// The connection of a person at a store and the account that holds it.
async fn kept_connection(
    repo: &Arc<dyn Repository>,
    vault: &AccountVault,
    person: &PersonId,
    source: &SourceId,
) -> Result<Option<(SourceAccount, Kept)>, EngineError> {
    let mut expired = None;
    for account in repo.list_accounts(person).await? {
        if account.source_id != *source
            || !matches!(account.state, AccountState::Active | AccountState::Expired)
        {
            continue;
        }
        let Some(secret) = repo.get_account_secret(person, &account.id).await? else {
            continue;
        };
        // A session of the supervised browser is an account of the same store.
        let Some(kept) = vault
            .decrypt(&account, &secret)
            .ok()
            .and_then(|plain| serde_json::from_slice::<Kept>(&plain).ok())
            .filter(|kept| kept.kind == KIND)
        else {
            continue;
        };
        if account.state == AccountState::Active {
            return Ok(Some((account, kept)));
        }
        expired.get_or_insert((account, kept));
    }
    Ok(expired)
}

/// One renewal, from asking to storing. It runs to its end even when the
/// search that needed it is gone, or the next token would be lost.
struct Renewal {
    repo: Arc<dyn Repository>,
    vault: Arc<AccountVault>,
    api: Arc<dyn OfficialApi>,
    clock: Arc<dyn Clock>,
    renewing: Arc<Mutex<()>>,
    app: AppCredentials,
    person: PersonId,
    /// The token that has to be replaced.
    spent: String,
}

impl Renewal {
    async fn run(self) -> Result<String, SourceError> {
        let _turn = self.renewing.lock().await;
        let expired = || {
            SourceError::new(
                ErrorCode::AuthExpired,
                "the connection ended; connect the account again",
            )
        };
        let (mut account, kept) =
            kept_connection(&self.repo, &self.vault, &self.person, self.api.source_id())
                .await
                .map_err(as_source_error)?
                .filter(|(account, _)| account.state == AccountState::Active)
                .ok_or_else(expired)?;
        if kept.access_token != self.spent {
            // Somebody renewed it while this one waited.
            return Ok(kept.access_token);
        }
        let now = self.clock.now();
        let renewed = match &kept.refresh_token {
            Some(token) => self.api.renew(&self.app, token, now).await,
            None => Err(expired()),
        };
        match renewed {
            Ok(grant) => {
                let kept = Kept::new(&self.app, grant);
                let secret = kept
                    .sealed(&self.vault, &account)
                    .map_err(as_source_error)?;
                let stored = self
                    .repo
                    .replace_account_secret(&self.person, &account.id, &secret, now)
                    .await
                    .map_err(|error| as_source_error(error.into()))?;
                // Revoked meanwhile: nothing is used after that.
                stored.then_some(kept.access_token).ok_or_else(expired)
            }
            Err(error) => {
                if error.code == ErrorCode::AuthExpired {
                    account.state = AccountState::Expired;
                    account.updated_at = now;
                    let _ = self.repo.update_account(&account).await;
                }
                Err(error)
            }
        }
    }
}

impl Engine {
    fn official_api(&self, source: &SourceId) -> Option<&Arc<dyn OfficialApi>> {
        self.config
            .official_api
            .as_ref()
            .filter(|api| api.source_id() == source)
    }

    /// The store of this server that is read through its own API.
    pub fn official_source(&self) -> Option<SourceId> {
        let api = self.config.official_api.as_ref()?;
        let known = self.registry.descriptor(api.source_id()).is_some();
        known.then(|| api.source_id().clone())
    }

    fn require_official(&self, source: &SourceId) -> Result<&Arc<dyn OfficialApi>, EngineError> {
        self.official_api(source).ok_or_else(|| {
            EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "this store is not read through an official API",
            )
        })
    }

    /// The one address the store sends people back to; it is registered at
    /// the store exactly like this.
    fn redirect_uri(&self, source: &SourceId) -> Option<String> {
        let base = self.config.public_url.as_deref()?.trim_end_matches('/');
        Some(format!("{base}/connect/{source}/callback"))
    }

    async fn source_app(&self, source: &SourceId) -> Result<SourceApp, EngineError> {
        Ok(self
            .repo
            .get_source_app(source)
            .await?
            .unwrap_or_else(|| SourceApp::empty(source.clone())))
    }

    /// The application, only while the written permission stands.
    async fn permitted_app(&self, source: &SourceId) -> Result<AppCredentials, EngineError> {
        let app = self.source_app(source).await?;
        if app.permission.is_none() {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "no written permission of the store is recorded for this use of its API",
            ));
        }
        let missing =
            || EngineError::coded(ErrorCode::PolicyBlocked, "the application is not set up");
        let secret = app.client_secret.ok_or_else(missing)?;
        let plain = self.vault.open(&app_aad(source), &secret)?;
        Ok(AppCredentials {
            client_id: app.client_id.ok_or_else(missing)?,
            client_secret: String::from_utf8(plain).map_err(|_| missing())?,
            redirect_uri: self.redirect_uri(source).ok_or_else(missing)?,
        })
    }

    async fn connection_of(
        &self,
        person: &PersonId,
        source: &SourceId,
    ) -> Result<(Connection, Option<AccountId>), EngineError> {
        let app = self.source_app(source).await?;
        let first_missing = if !self.vault.enabled() {
            Some(Connection::NoVault)
        } else if app.permission.is_none() {
            Some(Connection::NeedsPermission)
        } else if app.client_id.is_none() || app.client_secret.is_none() {
            Some(Connection::NeedsApp)
        } else if self.repo.source_enabled_override(source).await? == Some(false) {
            Some(Connection::SwitchedOff)
        } else {
            None
        };
        if let Some(missing) = first_missing {
            return Ok((missing, None));
        }
        Ok(
            match kept_connection(&self.repo, &self.vault, person, source).await? {
                None => (Connection::NotConnected, None),
                Some((account, kept)) => {
                    let ended = account.state != AccountState::Active
                        || app.client_id.as_deref() != Some(&kept.client_id);
                    let connection = if ended {
                        Connection::Expired
                    } else {
                        Connection::Connected
                    };
                    (connection, Some(account.id))
                }
            },
        )
    }

    /// `None` for a store that has no official API here.
    pub async fn official_connection(
        &self,
        person: &PersonId,
        source: &SourceId,
    ) -> Option<Connection> {
        self.official_api(source)?;
        match self.connection_of(person, source).await {
            Ok((connection, _)) => Some(connection),
            Err(error) => {
                tracing::error!(source = %source, error = %error, "connection state not read");
                Some(Connection::NotConnected)
            }
        }
    }

    pub(crate) async fn official_ready(&self, person: &PersonId, source: &SourceId) -> bool {
        self.official_connection(person, source).await == Some(Connection::Connected)
    }

    pub async fn official_view(
        &self,
        principal: &Principal,
        source: &SourceId,
    ) -> Result<OfficialView, EngineError> {
        self.require_official(source)?;
        let descriptor = self
            .registry
            .descriptor(source)
            .ok_or_else(|| crate::source_not_found(source))?;
        let app = self.source_app(source).await?;
        let (connection, account) = self.connection_of(&principal.person_id, source).await?;
        Ok(OfficialView {
            source_id: source.clone(),
            name: descriptor.name,
            connection,
            redirect_uri: self.redirect_uri(source),
            client_id: app.client_id,
            permission: app.permission,
            account,
        })
    }

    /// Writes down the answer in which the store authorized this use, or
    /// takes it back; without it nothing is asked of the store.
    pub async fn record_permission(
        &self,
        principal: &Principal,
        source: &SourceId,
        permission: Option<(&str, Date)>,
    ) -> Result<(), EngineError> {
        principal.require(Scope::AdminSources)?;
        self.require_official(source)?;
        let now = self.now();
        let mut app = self.source_app(source).await?;
        app.permission = match permission {
            None => None,
            Some((reference, granted_on)) => {
                let reference = reference.trim();
                if !(6..=200).contains(&reference.chars().count())
                    || reference.chars().any(char::is_control)
                {
                    return Err(invalid("the reference needs 6 to 200 visible characters"));
                }
                // The day is the person's; a day ahead of UTC is still today.
                if granted_on > now.date().next_day().unwrap_or(now.date()) {
                    return Err(invalid("the permission cannot be dated in the future"));
                }
                Some(WrittenPermission {
                    reference: reference.to_owned(),
                    granted_on,
                })
            }
        };
        let operation = if app.permission.is_some() {
            "source.permission_recorded"
        } else {
            "source.permission_withdrawn"
        };
        self.repo
            .put_source_app(&app, &principal.person_id, now)
            .await?;
        self.audit_account(principal, operation, source.as_str(), "ok")
            .await;
        Ok(())
    }

    pub async fn set_official_app(
        &self,
        principal: &Principal,
        source: &SourceId,
        client_id: &str,
        client_secret: &str,
    ) -> Result<(), EngineError> {
        principal.require(Scope::AdminSources)?;
        self.require_official(source)?;
        let (client_id, client_secret) = (client_id.trim(), client_secret.trim());
        if !(4..=32).contains(&client_id.len()) || !client_id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid("the application id has only digits"));
        }
        if !(16..=256).contains(&client_secret.len())
            || !client_secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid("the secret key is not one of the store"));
        }
        let now = self.now();
        let mut app = self.source_app(source).await?;
        app.client_id = Some(client_id.to_owned());
        app.client_secret = Some(
            self.vault
                .seal(&app_aad(source), client_secret.as_bytes())?,
        );
        self.repo
            .put_source_app(&app, &principal.person_id, now)
            .await?;
        self.audit_account(principal, "source.app_set", source.as_str(), "ok")
            .await;
        Ok(())
    }

    /// Where the person goes to authorize. The answer is good once, for this
    /// person and for ten minutes.
    pub async fn start_connection(
        &self,
        principal: &Principal,
        source: &SourceId,
    ) -> Result<String, EngineError> {
        principal.require(Scope::AccountsManage)?;
        let api = self.require_official(source)?;
        let app = self.permitted_app(source).await?;
        let (state, verifier) = (random_text()?, random_text()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let now = self.now();
        let mut connecting = self.official.connecting.lock().await;
        connecting.retain(|_, one| one.until > now);
        if connecting.len() >= CONNECTING_AT_ONCE {
            return Err(EngineError::coded(
                ErrorCode::TooManyRequests,
                "too many connections are being made at once",
            ));
        }
        let address = api.authorize_url(&app, &state, &challenge);
        connecting.insert(
            state,
            Connecting {
                person: principal.person_id.clone(),
                source: source.clone(),
                verifier,
                until: now + time::Duration::seconds(CONNECTING_SECONDS),
            },
        );
        Ok(address)
    }

    pub async fn finish_connection(
        &self,
        principal: &Principal,
        source: &SourceId,
        state: &str,
        code: &str,
    ) -> Result<(), EngineError> {
        principal.require(Scope::AccountsManage)?;
        let api = self.require_official(source)?;
        let now = self.now();
        let started = {
            let mut connecting = self.official.connecting.lock().await;
            let mine = connecting.get(state).is_some_and(|one| {
                one.person == principal.person_id && one.source == *source && one.until > now
            });
            mine.then(|| connecting.remove(state)).flatten()
        }
        .ok_or_else(|| invalid("this authorization was not asked for here, or took too long"))?;
        if code.is_empty() || code.len() > 512 || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("the store sent no usable code"));
        }
        let app = self.permitted_app(source).await?;
        let grant = api.exchange(&app, code, &started.verifier, now).await?;
        let new_id = || ulid::Ulid::new().to_string().to_ascii_lowercase();
        let account = SourceAccount {
            id: AccountId::parse(format!("acc_{}", new_id()))?,
            person_id: principal.person_id.clone(),
            source_id: source.clone(),
            account_id: format!("origin_{}", new_id()),
            identity_hint: Some("conta autorizada".into()),
            state: AccountState::Active,
            last_validated_at: Some(now),
            created_at: now,
            updated_at: now,
        };
        // One connection for each person: the former ones go.
        while let Some((former, _)) =
            kept_connection(&self.repo, &self.vault, &principal.person_id, source).await?
        {
            self.repo
                .revoke_account(&principal.person_id, &former.id, now)
                .await?;
        }
        let secret = Kept::new(&app, grant).sealed(&self.vault, &account)?;
        self.repo
            .create_account_with_secret(&account, &secret)
            .await?;
        self.audit_account(principal, "account.connect", account.id.as_str(), "ok")
            .await;
        Ok(())
    }

    /// A token that still works; `spent` is one the API has just refused.
    async fn official_token(
        &self,
        person: &PersonId,
        source: &SourceId,
        spent: Option<&str>,
    ) -> Result<String, SourceError> {
        let api = self.require_official(source).map_err(as_source_error)?;
        let app = self.permitted_app(source).await.map_err(as_source_error)?;
        let (_, kept) = kept_connection(&self.repo, &self.vault, person, source)
            .await
            .map_err(as_source_error)?
            .filter(|(account, kept)| {
                account.state == AccountState::Active && kept.client_id == app.client_id
            })
            .ok_or_else(|| {
                SourceError::new(ErrorCode::AuthRequired, "no account is connected here")
            })?;
        let ends_soon =
            kept.expires_at <= self.now() + time::Duration::seconds(RENEW_BEFORE_SECONDS);
        if !ends_soon && spent != Some(kept.access_token.as_str()) {
            return Ok(kept.access_token);
        }
        let renewal = Renewal {
            repo: self.repo.clone(),
            vault: self.vault.clone(),
            api: api.clone(),
            clock: self.clock.clone(),
            renewing: self.official.renewing.clone(),
            app,
            person: person.clone(),
            spent: kept.access_token,
        };
        tokio::spawn(renewal.run()).await.unwrap_or_else(|_| {
            Err(SourceError::new(
                ErrorCode::InternalError,
                "the renewal of the connection stopped",
            ))
        })
    }

    pub(crate) async fn official_search(
        &self,
        person: &PersonId,
        source: &SourceId,
        query: &SourceQuery,
    ) -> Result<SourcePage, SourceError> {
        let api = self.require_official(source).map_err(as_source_error)?;
        let token = self.official_token(person, source, None).await?;
        match api.search(&token, query).await {
            Err(error) if error.code == ErrorCode::AuthExpired => {
                let token = self.official_token(person, source, Some(&token)).await?;
                api.search(&token, query).await
            }
            answer => answer,
        }
    }

    pub(crate) async fn official_listing(
        &self,
        person: &PersonId,
        source: &SourceId,
        native_id: &str,
    ) -> Result<ListingDraft, SourceError> {
        let api = self.require_official(source).map_err(as_source_error)?;
        let token = self.official_token(person, source, None).await?;
        match api.get_listing(&token, native_id).await {
            Err(error) if error.code == ErrorCode::AuthExpired => {
                let token = self.official_token(person, source, Some(&token)).await?;
                api.get_listing(&token, native_id).await
            }
            answer => answer,
        }
    }

    /// The public questions of one listing, read through the official API of
    /// the store where written permission is recorded and the person is
    /// connected. The asker is never brought, and contacts in the words are
    /// covered before they leave.
    pub async fn list_listing_questions(
        &self,
        principal: &Principal,
        listing_id: &ListingId,
        offset: u32,
        limit: u8,
    ) -> Result<ListingQuestionsView, EngineError> {
        principal
            .require(Scope::ListingsRead)
            .map_err(EngineError::from)?;
        if !(1..=50).contains(&limit) {
            return Err(invalid("the question limit must be between 1 and 50"));
        }
        let detail = self.get_listing(principal, listing_id).await?;
        let card = detail.card;
        let source = card.source_id.clone();
        let store = self.store_name(&source);
        let item_id = card.native_id.clone();
        let api = self.require_official(&source)?;
        if self.official_source().as_ref() != Some(&source)
            || self.repo.source_enabled_override(&source).await? == Some(false)
        {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "the store is unavailable",
            ));
        }
        let person = &principal.person_id;
        let token = self.official_token(person, &source, None).await?;
        self.agent_read_listing(principal, &card);
        let mut page = match api.listing_questions(&token, &item_id, offset, limit).await {
            Err(error) if error.code == ErrorCode::AuthExpired => {
                let token = self.official_token(person, &source, Some(&token)).await?;
                api.listing_questions(&token, &item_id, offset, limit)
                    .await?
            }
            answer => answer?,
        };
        for question in &mut page.questions {
            question.text = question.text.take().map(|text| cover_contacts(&text));
            question.answer = question.answer.take().map(|text| cover_contacts(&text));
        }
        page.third_party_text = true;
        Ok(ListingQuestionsView {
            listing_id: listing_id.clone(),
            source,
            store,
            third_party_text: page.third_party_text,
            total: page.total,
            offset: page.offset,
            next_cursor: page.next_cursor,
            questions: page.questions,
        })
    }
}
