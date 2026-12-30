//! Source contract: what an origin declares, what the engine asks it, and what
//! an adapter returns. Every adapter, declarative or compiled, speaks this.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::{ErrorCode, SourceError};
use crate::ids::{AccountId, PersonId, SourceId};
use crate::listing::{Condition, ListingDraft};
use crate::money::{Currency, Money};
use crate::search::{LocationFilter, SortOrder};
use crate::validated_url::ValidatedUrl;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Marketplace,
    Classifieds,
    Retail,
    Auction,
    Comparator,
    B2b,
    Specialized,
}

/// How collection from an origin is authorized. Only the first four permit
/// collection; `pending_review` and `disallowed` keep the origin visible but
/// not executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessBasis {
    OfficialApi,
    AuthorizedFeed,
    PublicHtml,
    UserSession,
    PendingReview,
    Disallowed,
}

impl AccessBasis {
    pub fn permits_collection(self) -> bool {
        matches!(
            self,
            Self::OfficialApi | Self::AuthorizedFeed | Self::PublicHtml | Self::UserSession
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationName {
    Search,
    GetListing,
    ResolveUrl,
    GetImages,
    GetShipping,
    AuthenticatedSearch,
    ListFeeds,
    BrowseFeed,
    GetFilterOptions,
}

impl OperationName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::GetListing => "get_listing",
            Self::ResolveUrl => "resolve_url",
            Self::GetImages => "get_images",
            Self::GetShipping => "get_shipping",
            Self::AuthenticatedSearch => "authenticated_search",
            Self::ListFeeds => "list_feeds",
            Self::BrowseFeed => "browse_feed",
            Self::GetFilterOptions => "get_filter_options",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterName {
    Text,
    PriceMin,
    PriceMax,
    Condition,
    Category,
    Location,
    Seller,
    Currency,
}

impl FilterName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::PriceMin => "price_min",
            Self::PriceMax => "price_max",
            Self::Condition => "condition",
            Self::Category => "category",
            Self::Location => "location",
            Self::Seller => "seller",
            Self::Currency => "currency",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    #[default]
    None,
    ApiKey,
    Oauth,
    WebSession,
}

impl AuthKind {
    pub fn requires_account(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// What one operation is allowed to do and what it accepts from the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSpec {
    pub operation: OperationName,
    #[serde(default)]
    pub auth: AuthKind,
    #[serde(default)]
    pub filters: Vec<FilterName>,
    #[serde(default)]
    pub orders: Vec<SortOrder>,
    #[serde(default)]
    pub currencies: Vec<Currency>,
    #[serde(default)]
    pub pagination: bool,
    #[serde(default = "default_max_pages")]
    pub max_pages: u16,
}

fn default_max_pages() -> u16 {
    1
}

impl OperationSpec {
    pub fn accepts_filter(&self, filter: FilterName) -> bool {
        self.filters.contains(&filter)
    }

    pub fn accepts_order(&self, order: SortOrder) -> bool {
        self.orders.contains(&order)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePolicy {
    pub access_basis: AccessBasis,
    /// False when the origin is under review or forbidden. An operator cannot
    /// turn an unauthorized origin on by clicking enable.
    pub enabled: bool,
    pub max_concurrent: u16,
    pub min_interval_ms: u64,
    pub cache_ttl_seconds: u64,
    pub detail_cache_ttl_seconds: u64,
    pub request_timeout_ms: u64,
    pub max_body_bytes: u64,
}

impl SourcePolicy {
    pub fn permits_collection(&self) -> bool {
        self.enabled && self.access_basis.permits_collection()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDescriptor {
    pub id: SourceId,
    pub name: String,
    pub version: String,
    pub kind: SourceKind,
    pub domains: Vec<String>,
    pub policy: SourcePolicy,
    pub operations: Vec<OperationSpec>,
    /// Departments the manifest itself declares; the catalog may name more.
    #[serde(default)]
    pub tags: Vec<String>,
}

impl SourceDescriptor {
    pub fn operation(&self, operation: OperationName) -> Option<&OperationSpec> {
        self.operations.iter().find(|o| o.operation == operation)
    }

    pub fn supports(&self, operation: OperationName) -> bool {
        self.operation(operation).is_some()
    }

    pub fn is_collectible(&self) -> bool {
        self.policy.permits_collection() && !self.operations.is_empty()
    }

    /// Policy basis plus whether a specific operation can run without login.
    pub fn operation_is_executable(&self, operation: OperationName) -> bool {
        self.is_collectible() && self.operation(operation).is_some()
    }

    pub fn host_allowed(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.domains.iter().any(|domain| {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            host == domain || host.ends_with(&format!(".{domain}"))
        })
    }
}

/// Context of one read: who asks, through which account, for which
/// correlation, and with what deadline. Public reads carry no person.
#[derive(Debug, Clone)]
pub struct ReadContext {
    pub now: OffsetDateTime,
    pub person_id: Option<PersonId>,
    pub account_id: Option<AccountId>,
    pub correlation_id: String,
    pub deadline: Option<OffsetDateTime>,
}

impl ReadContext {
    pub fn public(now: OffsetDateTime, correlation_id: impl Into<String>) -> Self {
        Self {
            now,
            person_id: None,
            account_id: None,
            correlation_id: correlation_id.into(),
            deadline: None,
        }
    }
}

/// The engine's normalized ask for one source page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceQuery {
    pub text: String,
    /// 1-based page number.
    pub page: u32,
    pub min_price: Option<Money>,
    pub max_price: Option<Money>,
    pub condition: Option<Condition>,
    pub category: Option<String>,
    pub location: Option<LocationFilter>,
    pub order: SortOrder,
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePage {
    pub listings: Vec<ListingDraft>,
    /// Set when the source declares more pages and the response is not the last.
    pub next_page: Option<u32>,
    /// True only when the page structurally confirms absence of items (empty
    /// marker) or lists items. False with zero listings is evidence of drift.
    pub valid_empty: bool,
    pub total_reported: Option<u32>,
    pub extractor_version: String,
    /// Items the source returned that were rejected during parsing.
    #[serde(default)]
    pub rejected: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedNativeKey {
    pub native_id: String,
    pub canonical_url: ValidatedUrl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Unknown,
    Healthy,
    Degraded,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceHealth {
    pub source_id: SourceId,
    pub operation: OperationName,
    pub state: HealthState,
    pub last_success_at: Option<OffsetDateTime>,
    pub last_attempt_at: Option<OffsetDateTime>,
    pub consecutive_failures: u32,
    pub circuit_open_until: Option<OffsetDateTime>,
    pub last_error_code: Option<ErrorCode>,
    pub message: Option<String>,
}

impl SourceHealth {
    pub fn unknown(source_id: SourceId, operation: OperationName) -> Self {
        Self {
            source_id,
            operation,
            state: HealthState::Unknown,
            last_success_at: None,
            last_attempt_at: None,
            consecutive_failures: 0,
            circuit_open_until: None,
            last_error_code: None,
            message: None,
        }
    }

    pub fn circuit_open(&self, now: OffsetDateTime) -> bool {
        self.circuit_open_until.is_some_and(|until| until > now)
    }
}

/// The one contract between the engine and an origin. Implementations are
/// either the generic manifest adapter or a compiled Rust adapter; both are
/// registered the same way.
#[async_trait]
pub trait SourceAdapter: Send + Sync {
    fn descriptor(&self) -> &SourceDescriptor;

    async fn search(
        &self,
        ctx: &ReadContext,
        query: &SourceQuery,
    ) -> Result<SourcePage, SourceError>;

    async fn get_listing(
        &self,
        ctx: &ReadContext,
        native_id: &str,
    ) -> Result<ListingDraft, SourceError>;

    async fn resolve_url(
        &self,
        _ctx: &ReadContext,
        _url: &ValidatedUrl,
    ) -> Result<ResolvedNativeKey, SourceError> {
        Err(SourceError::new(
            ErrorCode::UnsupportedOperation,
            "this source does not resolve URLs",
        ))
    }

    async fn probe(&self, ctx: &ReadContext) -> Result<SourceHealth, SourceError>;
}

/// Resolves the credential headers for one authorized operation. The
/// implementation checks the person, account, source and operation before it
/// decrypts anything; public operations never call it.
#[async_trait]
pub trait AccountSecretResolver: Send + Sync {
    async fn resolve_headers(
        &self,
        ctx: &ReadContext,
        source_id: &SourceId,
        operation: OperationName,
        header_name: &str,
    ) -> Result<Vec<(String, String)>, SourceError>;
}

/// The registry the engine sees: descriptors for listing and adapters by id.
pub trait SourceRegistry: Send + Sync {
    fn descriptors(&self) -> Vec<SourceDescriptor>;
    fn descriptor(&self, id: &SourceId) -> Option<SourceDescriptor>;
    fn adapter(&self, id: &SourceId) -> Option<std::sync::Arc<dyn SourceAdapter>>;
    fn is_fixture(&self, id: &SourceId) -> bool;
}
