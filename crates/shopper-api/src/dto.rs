//! Request bodies and response envelopes of the REST API.

use serde::{Deserialize, Serialize};
use shopper_domain::search::SearchRequest;
use shopper_domain::watch::{NewWatch, WatchPatch};
use shopper_domain::{CollectionId, ListingId, SourceId};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveListingBody {
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddFavoriteBody {
    pub listing_id: ListingId,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub collection_id: Option<CollectionId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCollectionBody {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCollectionBody {
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionItemBody {
    pub listing_id: ListingId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSavedSearchBody {
    pub title: String,
    pub request: SearchRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSavedSearchBody {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub request: Option<SearchRequest>,
    #[serde(default)]
    pub paused: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateWatchBody(pub NewWatch);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateWatchBody(pub WatchPatch);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectAccountBody {
    pub source_id: SourceId,
    /// Official API key; accepted only in this authenticated request body,
    /// encrypted at rest and never returned or logged.
    pub api_key: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub unread: Option<bool>,
    #[serde(default)]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourcesEnvelope {
    pub sources: Vec<shopper_engine::sources::SourceView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountsEnvelope {
    pub accounts: Vec<shopper_domain::accounts::SourceAccount>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FavoritesEnvelope {
    pub items: Vec<shopper_domain::ports::FavoriteView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectionsEnvelope {
    pub collections: Vec<shopper_domain::ports::Collection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CollectionDetail {
    pub collection: shopper_domain::ports::Collection,
    pub items: Vec<shopper_domain::search::ListingCard>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AddedEnvelope {
    pub added: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryEnvelope {
    pub items: Vec<shopper_domain::ports::SearchHistoryEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClearedEnvelope {
    pub cleared: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedSearchesEnvelope {
    pub items: Vec<shopper_domain::ports::SavedSearch>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WatchesEnvelope {
    pub watches: Vec<shopper_domain::watch::Watch>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OccurrencesEnvelope {
    pub occurrences: Vec<shopper_domain::watch::Occurrence>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertsEnvelope {
    pub alerts: Vec<shopper_domain::ports::AlertView>,
    pub unread: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricesEnvelope {
    pub listing_id: ListingId,
    pub points: Vec<shopper_domain::Offer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditEnvelope {
    pub entries: Vec<shopper_domain::ports::AuditEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthEnvelope {
    pub status: &'static str,
    pub version: &'static str,
}
