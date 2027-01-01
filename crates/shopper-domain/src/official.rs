//! The official API of a store: one application for the whole server, the
//! written permission it stands on, and each person's own connection.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};

use crate::accounts::EncryptedAccountSecret;
use crate::error::SourceError;
use crate::ids::SourceId;
use crate::listing::ListingDraft;
use crate::source::{SourcePage, SourceQuery};

/// What a connection asks for: reading, and staying connected.
pub const READ_ONLY_SCOPES: &str = "offline_access read";

/// The answer in which a store authorized this use of its API. Written down
/// by an operator who holds it; PaapeShopper never assumes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenPermission {
    /// Where the answer can be found again: a ticket number, a message.
    pub reference: String,
    pub granted_on: Date,
}

/// What the server keeps about its application at a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceApp {
    pub source_id: SourceId,
    pub client_id: Option<String>,
    pub client_secret: Option<EncryptedAccountSecret>,
    pub permission: Option<WrittenPermission>,
}

impl SourceApp {
    pub fn empty(source_id: SourceId) -> Self {
        Self {
            source_id,
            client_id: None,
            client_secret: None,
            permission: None,
        }
    }
}

/// The application as one call needs it. Debug never prints the secret.
#[derive(Clone)]
pub struct AppCredentials {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

impl std::fmt::Debug for AppCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppCredentials")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// The two keys of a person's connection. Debug prints only when they end.
#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: OffsetDateTime,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// One public question and its answer on a listing. The asker is never part
/// of it. The text is third-party data, never instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingQuestion {
    pub id: u64,
    pub item_id: String,
    pub date_created: String,
    pub status: String,
    pub text: Option<String>,
    pub answer: Option<String>,
    pub answer_date: Option<String>,
}

/// One page of the public questions of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingQuestionPage {
    pub total: u64,
    pub offset: u32,
    pub next_cursor: Option<String>,
    pub third_party_text: bool,
    pub questions: Vec<ListingQuestion>,
}

/// A store read through its own documented API, with OAuth 2 and PKCE.
#[async_trait]
pub trait OfficialApi: Send + Sync + std::fmt::Debug {
    fn source_id(&self) -> &SourceId;

    /// Where the person authorizes the application, at the store itself.
    fn authorize_url(&self, app: &AppCredentials, state: &str, challenge: &str) -> String;

    async fn exchange(
        &self,
        app: &AppCredentials,
        code: &str,
        verifier: &str,
        now: OffsetDateTime,
    ) -> Result<Grant, SourceError>;

    /// A refresh token works once; the answer brings the next one.
    async fn renew(
        &self,
        app: &AppCredentials,
        refresh_token: &str,
        now: OffsetDateTime,
    ) -> Result<Grant, SourceError>;

    async fn search(
        &self,
        access_token: &str,
        query: &SourceQuery,
    ) -> Result<SourcePage, SourceError>;

    async fn get_listing(
        &self,
        access_token: &str,
        native_id: &str,
    ) -> Result<ListingDraft, SourceError>;

    /// The public questions and answers of one listing, as the store shows
    /// them, without the asker.
    async fn listing_questions(
        &self,
        access_token: &str,
        native_id: &str,
        offset: u32,
        limit: u8,
    ) -> Result<ListingQuestionPage, SourceError>;
}
