//! Ports the engine needs from the outside world. `shopper-store` implements
//! `Repository` over SQLite; the engine never names the database.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::accounts::SourceAccount;
use crate::auth::TokenRecord;
use crate::device_terms::StoreConsent;
use crate::devices::DeviceRecord;
use crate::error::{DomainError, ErrorCode, SourceError};
use crate::ids::{
    AccountId, AuditId, CollectionId, DeviceId, FavoriteId, HistoryId, ListingId, OccurrenceId,
    PersonId, PictureId, SavedSearchId, SearchId, SourceId, TokenId, WatchId,
};
use crate::listing::{ListingDraft, ListingObservation, Offer};
use crate::money::Money;
use crate::search::{
    ListingCard, ListingDetail, SearchRequest, SearchRun, SearchState, SourceStatus,
};
use crate::source::{OperationName, SourceHealth};
use crate::validated_url::ValidatedUrl;
use crate::watch::{Occurrence, QueryWatchCommit, Watch, WatchCommit};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedListing {
    pub listing_id: ListingId,
    pub observation_id: crate::ids::ObservationId,
    pub created: bool,
    pub card: ListingCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceOutcome {
    pub at: OffsetDateTime,
    pub ok: bool,
    pub error: Option<SourceError>,
    pub latency_ms: Option<u64>,
    /// How long the circuit stays open after enough consecutive failures.
    pub circuit_cooldown_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHistoryEntry {
    pub id: HistoryId,
    pub person_id: PersonId,
    pub request: SearchRequest,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub id: SavedSearchId,
    pub person_id: PersonId,
    pub title: String,
    pub request: SearchRequest,
    pub paused: bool,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Favorite {
    pub id: FavoriteId,
    pub person_id: PersonId,
    pub listing_id: ListingId,
    pub note: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteView {
    pub favorite: Favorite,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<ListingCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: CollectionId,
    pub person_id: PersonId,
    pub title: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// A listing whose latest price is below the one observed before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceDrop {
    pub card: ListingCard,
    pub before: Money,
    pub before_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertView {
    pub occurrence: Occurrence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<ListingCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxRow {
    pub id: i64,
    pub occurrence_id: OccurrenceId,
    pub owner: PersonId,
    pub channel: String,
    pub delivery_state: String,
    pub attempts: u32,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdempotencyRecord {
    pub request_hash: String,
    /// Zero while the call that wrote the key has not answered.
    pub status_code: u16,
    pub response_json: String,
}

impl IdempotencyRecord {
    pub fn is_pending(&self) -> bool {
        self.status_code == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: AuditId,
    pub actor: String,
    pub operation: String,
    pub target: Option<String>,
    pub result: String,
    pub correlation_id: Option<String>,
    pub created_at: OffsetDateTime,
}

/// What is kept of the Android devices of each person, and of the listings
/// only that person may see.
#[async_trait]
pub trait DeviceRepository: Send + Sync {
    async fn create_device(&self, device: &DeviceRecord) -> Result<(), DomainError>;
    /// The devices of everyone: who may use each is decided by its record.
    async fn all_devices(&self) -> Result<Vec<DeviceRecord>, DomainError>;
    /// Writes what changes in a device: when it was seen, its applications
    /// and its last search.
    async fn update_device(&self, device: &DeviceRecord) -> Result<(), DomainError>;
    async fn delete_device(&self, person: &PersonId, id: &DeviceId) -> Result<bool, DomainError>;
    /// The yes of everyone for each store, with what stopped it since.
    async fn all_consents(&self) -> Result<Vec<StoreConsent>, DomainError>;
    async fn put_consent(&self, consent: &StoreConsent) -> Result<(), DomainError>;
    /// Writes only the stop of a yes that still stands: one taken back in the
    /// meantime does not return. False when there is none.
    async fn set_consent_stop(&self, consent: &StoreConsent) -> Result<bool, DomainError>;
    async fn delete_consent(&self, person: &PersonId, app: &SourceId) -> Result<bool, DomainError>;
    /// `public`, or the scope of whoever alone may see the listing.
    async fn listing_scope(&self, id: &ListingId) -> Result<Option<String>, DomainError>;
    /// Puts the address of the offer itself in the place of a search for its
    /// title. The price history does not change.
    async fn set_listing_link(&self, id: &ListingId, url: &ValidatedUrl)
        -> Result<(), DomainError>;
    /// Keeps a picture until `expires_at` and drops those already expired.
    async fn put_picture(
        &self,
        id: &PictureId,
        person: &PersonId,
        jpeg: &[u8],
        now: OffsetDateTime,
        expires_at: OffsetDateTime,
    ) -> Result<(), DomainError>;
    async fn picture(
        &self,
        person: &PersonId,
        id: &PictureId,
        now: OffsetDateTime,
    ) -> Result<Option<Vec<u8>>, DomainError>;
}

/// The persistence port. Every method is scoped to what the engine needs; the
/// store owns transactions and unique constraints.
#[async_trait]
pub trait Repository: DeviceRepository {
    // ---- installation metadata -------------------------------------------
    /// Returns the named secret, creating it with `length` random bytes on
    /// first use. Used for cursor signing without a config file.
    async fn get_or_init_secret(&self, name: &str, length: usize) -> Result<Vec<u8>, DomainError>;

    // ---- sources ---------------------------------------------------------
    /// Operator override of a source's manifest `enabled` flag.
    async fn source_enabled_override(
        &self,
        source_id: &SourceId,
    ) -> Result<Option<bool>, DomainError>;
    async fn set_source_enabled(
        &self,
        source_id: &SourceId,
        enabled: bool,
        actor: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError>;
    async fn source_health_all(&self) -> Result<Vec<SourceHealth>, DomainError>;
    async fn source_health(
        &self,
        source_id: &SourceId,
        operation: OperationName,
    ) -> Result<Option<SourceHealth>, DomainError>;
    async fn record_source_outcome(
        &self,
        source_id: &SourceId,
        operation: OperationName,
        outcome: &SourceOutcome,
    ) -> Result<SourceHealth, DomainError>;

    // ---- listings --------------------------------------------------------
    async fn record_listing(
        &self,
        source_id: &SourceId,
        scope: &str,
        draft: &ListingDraft,
        now: OffsetDateTime,
        extractor_version: &str,
    ) -> Result<RecordedListing, DomainError>;
    async fn get_listing_card(&self, id: &ListingId) -> Result<Option<ListingCard>, DomainError>;
    async fn get_listing_detail(
        &self,
        id: &ListingId,
    ) -> Result<Option<ListingDetail>, DomainError>;
    async fn find_listing(
        &self,
        source_id: &SourceId,
        scope: &str,
        native_id: &str,
    ) -> Result<Option<ListingId>, DomainError>;
    async fn mark_listing_refresh_failed(
        &self,
        id: &ListingId,
        attempt_at: OffsetDateTime,
    ) -> Result<(), DomainError>;
    async fn listing_prices(&self, id: &ListingId) -> Result<Vec<Offer>, DomainError>;
    async fn listings_existing(&self, ids: &[ListingId]) -> Result<Vec<ListingId>, DomainError>;
    async fn latest_observation(
        &self,
        id: &ListingId,
    ) -> Result<Option<ListingObservation>, DomainError>;

    // ---- search runs -----------------------------------------------------
    async fn create_search_run(
        &self,
        run: &SearchRun,
        statuses: &[SourceStatus],
    ) -> Result<(), DomainError>;
    async fn get_search_run(&self, id: &SearchId) -> Result<Option<SearchRun>, DomainError>;
    /// The person's own runs, newest first.
    async fn recent_search_runs(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<SearchRun>, DomainError>;
    /// Stores whose first answer a query monitor already has.
    async fn watch_sources(&self, id: &WatchId) -> Result<Vec<SourceId>, DomainError>;
    /// Forgets listings nobody kept, watches or was told about, last seen
    /// before `before`, and the searches of that time. At most `limit` of
    /// each at once, so the store is never held for long.
    async fn forget_old_listings(
        &self,
        before: OffsetDateTime,
        limit: u32,
    ) -> Result<u64, DomainError>;
    /// Reductions among the person's favorites, watched listings and recent
    /// results; same currency, price kind and variant only.
    async fn price_drops(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<PriceDrop>, DomainError>;
    async fn update_source_status(
        &self,
        search_id: &SearchId,
        status: &SourceStatus,
    ) -> Result<(), DomainError>;
    async fn finish_search_run(
        &self,
        id: &SearchId,
        state: SearchState,
        finished_at: OffsetDateTime,
        applied: &[String],
        unsupported: &[String],
        excluded: &BTreeMap<String, u32>,
    ) -> Result<(), DomainError>;
    async fn replace_search_results(
        &self,
        id: &SearchId,
        listing_ids: &[ListingId],
    ) -> Result<(), DomainError>;
    /// Appends results that arrived while the search is still running; a
    /// listing already present for this run is ignored.
    async fn append_search_results(
        &self,
        id: &SearchId,
        listing_ids: &[ListingId],
    ) -> Result<(), DomainError>;
    async fn search_cards(&self, id: &SearchId) -> Result<Vec<ListingCard>, DomainError>;
    async fn search_source_statuses(&self, id: &SearchId)
        -> Result<Vec<SourceStatus>, DomainError>;
    /// Marks a non-terminal search as cancelled and returns whether the row
    /// changed (false when it had already finished).
    async fn cancel_search_run(
        &self,
        id: &SearchId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;

    // ---- history and saved searches -------------------------------------
    async fn add_search_history(
        &self,
        person: &PersonId,
        request: &SearchRequest,
        now: OffsetDateTime,
    ) -> Result<SearchHistoryEntry, DomainError>;
    async fn list_search_history(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<SearchHistoryEntry>, DomainError>;
    async fn delete_search_history_entry(
        &self,
        person: &PersonId,
        id: &HistoryId,
    ) -> Result<bool, DomainError>;
    async fn clear_search_history(&self, person: &PersonId) -> Result<u64, DomainError>;
    async fn create_saved_search(
        &self,
        person: &PersonId,
        title: &str,
        request: &SearchRequest,
        now: OffsetDateTime,
    ) -> Result<SavedSearch, DomainError>;
    async fn list_saved_searches(&self, person: &PersonId)
        -> Result<Vec<SavedSearch>, DomainError>;
    async fn get_saved_search(
        &self,
        person: &PersonId,
        id: &SavedSearchId,
    ) -> Result<Option<SavedSearch>, DomainError>;
    async fn update_saved_search(&self, saved: &SavedSearch) -> Result<(), DomainError>;
    async fn delete_saved_search(
        &self,
        person: &PersonId,
        id: &SavedSearchId,
    ) -> Result<bool, DomainError>;

    // ---- favorites -------------------------------------------------------
    async fn add_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
        note: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<Favorite, DomainError>;
    async fn remove_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
    ) -> Result<bool, DomainError>;
    async fn get_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
    ) -> Result<Option<Favorite>, DomainError>;
    async fn list_favorites(&self, person: &PersonId) -> Result<Vec<FavoriteView>, DomainError>;

    // ---- collections -----------------------------------------------------
    async fn create_collection(
        &self,
        person: &PersonId,
        title: &str,
        now: OffsetDateTime,
    ) -> Result<Collection, DomainError>;
    async fn list_collections(&self, person: &PersonId) -> Result<Vec<Collection>, DomainError>;
    async fn get_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
    ) -> Result<Option<Collection>, DomainError>;
    async fn rename_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
        title: &str,
        now: OffsetDateTime,
    ) -> Result<Option<Collection>, DomainError>;
    async fn delete_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
    ) -> Result<bool, DomainError>;
    async fn add_collection_item(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
        listing_id: &ListingId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;
    async fn remove_collection_item(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
        listing_id: &ListingId,
    ) -> Result<bool, DomainError>;
    /// `None` when the collection does not exist for this person.
    async fn list_collection_cards(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
    ) -> Result<Option<Vec<ListingCard>>, DomainError>;

    // ---- watches and alerts ---------------------------------------------
    async fn create_watch(&self, watch: &Watch) -> Result<(), DomainError>;
    async fn get_watch(
        &self,
        person: &PersonId,
        id: &WatchId,
    ) -> Result<Option<Watch>, DomainError>;
    async fn list_watches(&self, person: &PersonId) -> Result<Vec<Watch>, DomainError>;
    async fn update_watch(&self, watch: &Watch) -> Result<(), DomainError>;
    async fn delete_watch(&self, person: &PersonId, id: &WatchId) -> Result<bool, DomainError>;
    /// Leases due active watches atomically; each returned watch is owned by
    /// this worker until the lease expires.
    async fn lease_due_watches(
        &self,
        now: OffsetDateTime,
        lease_seconds: u64,
        limit: u32,
    ) -> Result<Vec<Watch>, DomainError>;
    async fn watch_state(&self, watch_id: &WatchId) -> Result<Option<String>, DomainError>;
    async fn commit_listing_watch(
        &self,
        commit: &WatchCommit,
    ) -> Result<Vec<Occurrence>, DomainError>;
    async fn commit_query_watch(
        &self,
        commit: &QueryWatchCommit,
    ) -> Result<Vec<Occurrence>, DomainError>;
    async fn list_alerts(
        &self,
        person: &PersonId,
        unread_only: bool,
        limit: u16,
    ) -> Result<Vec<AlertView>, DomainError>;
    async fn mark_alert_read(
        &self,
        person: &PersonId,
        occurrence: &OccurrenceId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;
    async fn unread_alert_count(&self, person: &PersonId) -> Result<u64, DomainError>;
    async fn claim_outbox(
        &self,
        now: OffsetDateTime,
        limit: u32,
    ) -> Result<Vec<OutboxRow>, DomainError>;
    async fn mark_outbox_delivered(&self, id: i64, now: OffsetDateTime) -> Result<(), DomainError>;
    async fn fail_outbox(
        &self,
        id: i64,
        next_attempt_at: OffsetDateTime,
    ) -> Result<(), DomainError>;

    // ---- source accounts -------------------------------------------------
    async fn create_account(&self, account: &SourceAccount) -> Result<(), DomainError>;
    async fn create_account_with_secret(
        &self,
        account: &SourceAccount,
        secret: &crate::accounts::EncryptedAccountSecret,
    ) -> Result<(), DomainError>;
    /// Loads the encrypted secret only when the account belongs to `person`.
    async fn get_account_secret(
        &self,
        person: &PersonId,
        id: &AccountId,
    ) -> Result<Option<crate::accounts::EncryptedAccountSecret>, DomainError>;
    /// Puts a newer secret in the place of the one an account has; false when
    /// the account is not this person's or has no secret any more.
    async fn replace_account_secret(
        &self,
        person: &PersonId,
        id: &AccountId,
        secret: &crate::accounts::EncryptedAccountSecret,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;
    async fn get_source_app(
        &self,
        source_id: &SourceId,
    ) -> Result<Option<crate::official::SourceApp>, DomainError>;
    async fn put_source_app(
        &self,
        app: &crate::official::SourceApp,
        actor: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError>;
    async fn list_accounts(&self, person: &PersonId) -> Result<Vec<SourceAccount>, DomainError>;
    async fn get_account(
        &self,
        person: &PersonId,
        id: &AccountId,
    ) -> Result<Option<SourceAccount>, DomainError>;
    async fn update_account(&self, account: &SourceAccount) -> Result<(), DomainError>;
    /// Revokes the account, removes its secret and private cache in one
    /// transaction and returns whether the account existed for this person.
    async fn revoke_account(
        &self,
        person: &PersonId,
        id: &AccountId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;

    // ---- people of paapeOS -----------------------------------------------
    async fn paapeos_person(&self, name: &str) -> Result<Option<PersonId>, DomainError>;
    /// Links a name to a profile. What was kept under `provisional` before
    /// the link existed moves to the profile in the same transaction.
    async fn link_paapeos_person(
        &self,
        name: &str,
        person: &PersonId,
        provisional: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError>;

    // ---- tokens ----------------------------------------------------------
    async fn create_token(&self, record: &TokenRecord) -> Result<(), DomainError>;
    async fn find_token_by_hash(&self, hash: &str) -> Result<Option<TokenRecord>, DomainError>;
    async fn list_tokens(&self, person: &PersonId) -> Result<Vec<TokenRecord>, DomainError>;
    async fn revoke_token(
        &self,
        person: &PersonId,
        id: &TokenId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;
    async fn touch_token(&self, id: &TokenId, now: OffsetDateTime) -> Result<(), DomainError>;

    // ---- idempotency -----------------------------------------------------
    async fn get_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
    ) -> Result<Option<IdempotencyRecord>, DomainError>;
    /// Writes the key before the operation runs. False when it is already
    /// there, answered or not.
    async fn claim_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
        request_hash: &str,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError>;
    /// Frees a key whose operation did nothing. An answered one stays.
    async fn release_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
    ) -> Result<(), DomainError>;
    /// Keeps the answer of a key; the first answer stands.
    async fn put_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
        record: &IdempotencyRecord,
        now: OffsetDateTime,
    ) -> Result<(), DomainError>;

    // ---- audit -----------------------------------------------------------
    async fn append_audit(&self, entry: &AuditEntry) -> Result<(), DomainError>;
    async fn list_audit(&self, limit: u16) -> Result<Vec<AuditEntry>, DomainError>;

    // ---- personal data ---------------------------------------------------
    async fn export_person(&self, person: &PersonId) -> Result<serde_json::Value, DomainError>;
}

/// Convenience: builds a `SourceError` from an error code for port results.
pub fn source_error(code: ErrorCode, message: &str) -> SourceError {
    SourceError::new(code, message)
}
