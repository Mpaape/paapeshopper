//! SQLite WAL implementation of the `Repository` port.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};
use shopper_domain::accounts::{AccountState, EncryptedAccountSecret, SourceAccount};
use shopper_domain::auth::{Scope, TokenRecord};
use shopper_domain::official::{SourceApp, WrittenPermission};
use shopper_domain::ports::{
    ActivityQuery, AlertView, AuditEntry, Collection, DraftRepository, Favorite, FavoriteView,
    IdempotencyRecord, OutboxRow, PriceDrop, RecordedListing, Repository, RequestRepository,
    SavedSearch, SearchHistoryEntry, SourceOutcome,
};
use shopper_domain::requests::RequestContent;
use shopper_domain::search::{
    ListingCard, ListingDetail, SearchRequest, SearchRun, SearchState, SourceRunState, SourceStatus,
};
use shopper_domain::source::{OperationName, SourceHealth};
use shopper_domain::watch::{query_fingerprint, Occurrence, QueryWatchCommit, Watch, WatchCommit};
use shopper_domain::{
    AccountId, AuditId, Availability, CollectionId, Condition, Currency, DomainError, ErrorCode,
    FavoriteId, FieldProvenance, HistoryId, Installments, ListingDraft, ListingId,
    ListingObservation, Location, Money, ObservationId, OccurrenceId, Offer, OfferId, PersonId,
    PriceKind, SavedSearchId, SearchId, Seller, Shipping, SourceId, TokenId, ValidatedUrl, WatchId,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, SqlitePool};
use time::format_description::well_known::{Iso8601, Rfc3339};
use time::OffsetDateTime;
use ulid::Ulid;

pub(crate) fn storage(message: impl Into<String>) -> DomainError {
    DomainError::Storage(message.into())
}

pub(crate) fn db(error: sqlx::Error) -> DomainError {
    DomainError::Storage(error.to_string())
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", Ulid::new().to_string().to_ascii_lowercase())
}

pub(crate) fn to_rfc(value: OffsetDateTime) -> String {
    value
        .to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

pub(crate) fn from_rfc(value: &str) -> Result<OffsetDateTime, DomainError> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map(|dt| dt.to_offset(time::UtcOffset::UTC))
        .map_err(|e| storage(format!("invalid stored timestamp: {e}")))
}

pub(crate) fn to_rfc_opt(value: Option<OffsetDateTime>) -> Option<String> {
    value.map(to_rfc)
}

pub(crate) fn from_rfc_opt(value: Option<String>) -> Result<Option<OffsetDateTime>, DomainError> {
    value.as_deref().map(from_rfc).transpose()
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<String, DomainError> {
    serde_json::to_string(value).map_err(|e| storage(format!("could not encode JSON: {e}")))
}

pub(crate) fn from_json<T: DeserializeOwned>(value: &str) -> Result<T, DomainError> {
    serde_json::from_str(value).map_err(|e| storage(format!("could not decode stored JSON: {e}")))
}

pub(crate) fn enum_from_str<T: DeserializeOwned>(value: &str) -> Result<T, DomainError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|e| storage(format!("invalid stored enum value '{value}': {e}")))
}

fn enum_to_str<T: Serialize>(value: &T) -> Result<String, DomainError> {
    match serde_json::to_value(value).map_err(|e| storage(e.to_string()))? {
        serde_json::Value::String(text) => Ok(text),
        other => Ok(other.to_string()),
    }
}

/// Join fragment shared by every query that builds a `ListingCard`: the
/// listing, its latest observation and its latest offer.
const CARD_FROM: &str = "
FROM listings l
JOIN listing_observations o ON o.id = (
    SELECT id FROM listing_observations
    WHERE listing_id = l.id ORDER BY observed_at DESC, rowid DESC LIMIT 1
)
LEFT JOIN offers f ON f.id = (
    SELECT id FROM offers WHERE listing_id = l.id ORDER BY observed_at DESC, rowid DESC LIMIT 1
)";

const CARD_COLUMNS: &str = "
SELECT l.id AS listing_id, l.source_id AS source_id, l.native_id AS native_id,
       l.canonical_url AS canonical_url, l.first_seen_at AS first_seen_at,
       l.last_seen_at AS last_seen_at, o.observed_at AS observed_at, o.title AS title,
       o.url AS url, o.image_url AS image_url,
       o.condition AS condition, o.condition_raw AS condition_raw,
       o.availability AS availability, o.category AS category, o.seller_name AS seller_name,
       o.seller_public_id AS seller_public_id, o.city AS city, o.state AS state,
       o.country AS country, o.postal_code AS postal_code, o.published_at AS published_at,
       o.shipping_label AS shipping_label, o.gallery_json AS gallery_json,
       f.previous_minor_units AS previous_minor_units,
       o.stale AS stale, f.price_kind AS price_kind, f.currency AS currency,
       f.minor_units AS minor_units, f.installments_count AS installments_count,
       f.installments_minor_units AS installments_minor_units,
       o.attributes_json AS attributes_json, o.provenance_json AS provenance_json,
       o.extractor_version AS extractor_version, o.description AS description,
       o.gtin AS gtin, o.variant_key AS obs_variant_key, o.last_success_at AS last_success_at,
       o.last_attempt_at AS last_attempt_at
";

fn erased_beside(database: &Path) -> PathBuf {
    let mut name = database.file_name().unwrap_or_default().to_os_string();
    name.push(".erased");
    database.with_file_name(name)
}

#[derive(Clone)]
pub struct SqliteStore {
    pool: SqlitePool,
    /// Who was erased, beside the database and not inside it.
    erased: PathBuf,
}

impl SqliteStore {
    /// Opens (creating if needed) the database file, switches it to WAL and
    /// applies embedded migrations.
    pub async fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| storage(format!("could not create database directory: {e}")))?;
            }
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(db)?;
        sqlx::migrate!("../../migrations")
            .run(&pool)
            .await
            .map_err(|e| storage(format!("migration failed: {e}")))?;
        Ok(Self {
            pool,
            erased: erased_beside(path),
        })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub(crate) fn erased_file(&self) -> &Path {
        &self.erased
    }

    /// Writes a consistent online copy of the whole database (favorites,
    /// watches, history and outbox included) to `target`.
    pub async fn backup_to(&self, target: &Path) -> Result<(), DomainError> {
        if target.exists() {
            return Err(DomainError::Conflict("backup target already exists".into()));
        }
        let target = target.to_string_lossy().to_string();
        sqlx::query("VACUUM INTO ?")
            .bind(target)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Opens an existing database without running migrations (used to verify
    /// a restored backup).
    pub async fn open_existing(path: &Path) -> Result<Self, DomainError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(db)?;
        Ok(Self {
            pool,
            erased: erased_beside(path),
        })
    }

    pub(crate) async fn begin(&self) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, DomainError> {
        // BEGIN IMMEDIATE takes the write lock up front, so two sources
        // recording listings concurrently wait on busy_timeout instead of
        // failing with SQLITE_BUSY when a deferred read upgrades to write.
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        Ok(tx)
    }
}

/// What a store said about a listing, in one short text. How each field was
/// found is part of it only by the reader's version.
fn content_digest(draft: &ListingDraft, extractor_version: &str) -> Result<String, DomainError> {
    let said = ListingDraft {
        provenance: Vec::new(),
        ..draft.clone()
    };
    let text = format!("{extractor_version}|{}", to_json(&said)?);
    Ok(format!("{:x}", Sha256::digest(text.as_bytes())))
}

fn row_to_card(row: &SqliteRow) -> Result<ListingCard, DomainError> {
    let get_opt = |name: &str| -> Result<Option<String>, DomainError> {
        row.try_get::<Option<String>, _>(name).map_err(db)
    };
    let listing_id = ListingId::parse(row.try_get::<String, _>("listing_id").map_err(db)?)?;
    let source_id = SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?)?;
    let currency = get_opt("currency")?;
    let minor_units: Option<i64> = row.try_get("minor_units").map_err(db)?;
    let price = match (currency.as_deref(), minor_units) {
        (Some(code), Some(units)) => Some(Money::new(Currency::parse(code)?, units)?),
        _ => None,
    };
    let price_kind = match get_opt("price_kind")? {
        Some(text) => enum_from_str::<PriceKind>(&text)?,
        None => PriceKind::Unknown,
    };
    let inst_count: Option<i64> = row.try_get("installments_count").map_err(db)?;
    let inst_amount: Option<i64> = row.try_get("installments_minor_units").map_err(db)?;
    let installments = match (inst_count, inst_amount, currency.as_deref()) {
        (Some(count), Some(amount), Some(code)) => Some(Installments {
            count: count as u16,
            amount: Money::new(Currency::parse(code)?, amount)?,
        }),
        _ => None,
    };
    let previous_units: Option<i64> = row.try_get("previous_minor_units").map_err(db)?;
    let previous_price = match (previous_units, currency.as_deref()) {
        (Some(units), Some(code)) => Some(Money::new(Currency::parse(code)?, units)?),
        _ => None,
    };
    let shipping = get_opt("shipping_label")?.and_then(|label| Shipping::from_raw_label(&label));
    let image_url = get_opt("image_url")?
        .map(|raw| ValidatedUrl::parse(&raw))
        .transpose()?;
    let seller_name = get_opt("seller_name")?;
    let seller_public_id = get_opt("seller_public_id")?;
    let seller = if seller_name.is_some() || seller_public_id.is_some() {
        Some(Seller {
            name: seller_name,
            public_id: seller_public_id,
        })
    } else {
        None
    };
    let city = get_opt("city")?;
    let state = get_opt("state")?;
    let country = get_opt("country")?;
    let postal_code = get_opt("postal_code")?;
    let location =
        if city.is_some() || state.is_some() || country.is_some() || postal_code.is_some() {
            Some(Location {
                city,
                state,
                country,
                postal_code,
            })
        } else {
            None
        };
    Ok(ListingCard {
        listing_id,
        source_id,
        native_id: row.try_get::<String, _>("native_id").map_err(db)?,
        title: row.try_get::<String, _>("title").map_err(db)?,
        url: ValidatedUrl::parse(&row.try_get::<String, _>("url").map_err(db)?)?,
        price,
        price_kind,
        previous_price,
        shipping,
        installments,
        condition: enum_from_str(&row.try_get::<String, _>("condition").map_err(db)?)?,
        condition_raw: get_opt("condition_raw")?,
        availability: enum_from_str(&row.try_get::<String, _>("availability").map_err(db)?)?,
        image_url,
        category: get_opt("category")?,
        location,
        seller,
        gtin: get_opt("gtin")?,
        published_at: from_rfc_opt(get_opt("published_at")?)?,
        observed_at: from_rfc(&row.try_get::<String, _>("observed_at").map_err(db)?)?,
        first_seen_at: from_rfc(&row.try_get::<String, _>("first_seen_at").map_err(db)?)?,
        last_seen_at: from_rfc(&row.try_get::<String, _>("last_seen_at").map_err(db)?)?,
        stale: row.try_get::<i64, _>("stale").map_err(db)? != 0,
        stated: shopper_domain::devices::stated_on_card(&from_json(
            &row.try_get::<String, _>("attributes_json").map_err(db)?,
        )?),
    })
}

fn run_from_row(row: &SqliteRow) -> Result<SearchRun, DomainError> {
    Ok(SearchRun {
        id: SearchId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        request: from_json(&row.try_get::<String, _>("request_json").map_err(db)?)?,
        state: enum_from_str(&row.try_get::<String, _>("state").map_err(db)?)?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        deadline_at: from_rfc(&row.try_get::<String, _>("deadline_at").map_err(db)?)?,
        finished_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("finished_at")
                .map_err(db)?,
        )?,
        excluded: from_json(&row.try_get::<String, _>("excluded_json").map_err(db)?)?,
        applied_filters: from_json(&row.try_get::<String, _>("applied_json").map_err(db)?)?,
        unsupported_filters: from_json(&row.try_get::<String, _>("unsupported_json").map_err(db)?)?,
    })
}

fn watch_from_row(row: &SqliteRow) -> Result<Watch, DomainError> {
    let id = WatchId::parse(row.try_get::<String, _>("id").map_err(db)?)?;
    let person_id = PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?;
    let kind: shopper_domain::watch::WatchKind =
        enum_from_str(&row.try_get::<String, _>("kind").map_err(db)?)?;
    let listing_id = row
        .try_get::<Option<String>, _>("listing_id")
        .map_err(db)?
        .map(ListingId::parse)
        .transpose()?;
    let query = row
        .try_get::<Option<String>, _>("query_json")
        .map_err(db)?
        .map(|text| from_json::<SearchRequest>(&text))
        .transpose()?;
    let rule = from_json(&row.try_get::<String, _>("rule_json").map_err(db)?)?;
    Ok(Watch {
        id,
        person_id,
        kind,
        listing_id,
        query,
        rule,
        rule_version: row.try_get::<i64, _>("rule_version").map_err(db)? as u16,
        interval_seconds: row.try_get::<i64, _>("interval_seconds").map_err(db)? as u32,
        state: enum_from_str(&row.try_get::<String, _>("state").map_err(db)?)?,
        next_run_at: from_rfc(&row.try_get::<String, _>("next_run_at").map_err(db)?)?,
        last_run_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_run_at")
                .map_err(db)?,
        )?,
        last_success_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_success_at")
                .map_err(db)?,
        )?,
        baseline_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("baseline_at")
                .map_err(db)?,
        )?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        updated_at: from_rfc(&row.try_get::<String, _>("updated_at").map_err(db)?)?,
    })
}

fn occurrence_from_row(row: &SqliteRow) -> Result<Occurrence, DomainError> {
    Ok(Occurrence {
        id: OccurrenceId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        watch_id: WatchId::parse(row.try_get::<String, _>("watch_id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        fingerprint: row.try_get::<String, _>("fingerprint").map_err(db)?,
        event_kind: row.try_get::<String, _>("event_kind").map_err(db)?,
        listing_id: ListingId::parse(row.try_get::<String, _>("listing_id").map_err(db)?)?,
        payload: from_json::<serde_json::Value>(
            &row.try_get::<String, _>("payload_json").map_err(db)?,
        )?,
        rule_version: row.try_get::<i64, _>("rule_version").map_err(db)? as u16,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        read_at: from_rfc_opt(row.try_get::<Option<String>, _>("read_at").map_err(db)?)?,
    })
}

fn token_from_row(row: &SqliteRow) -> Result<TokenRecord, DomainError> {
    Ok(TokenRecord {
        id: TokenId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        kind: enum_from_str(&row.try_get::<String, _>("kind").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        label: row.try_get::<String, _>("label").map_err(db)?,
        token_hash: row.try_get::<String, _>("token_hash").map_err(db)?,
        scopes: from_json(&row.try_get::<String, _>("scopes_json").map_err(db)?)?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        last_used_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_used_at")
                .map_err(db)?,
        )?,
        revoked_at: from_rfc_opt(row.try_get::<Option<String>, _>("revoked_at").map_err(db)?)?,
        expires_at: from_rfc_opt(row.try_get::<Option<String>, _>("expires_at").map_err(db)?)?,
    })
}

fn account_from_row(row: &SqliteRow) -> Result<SourceAccount, DomainError> {
    Ok(SourceAccount {
        id: AccountId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        source_id: SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?)?,
        account_id: row.try_get::<String, _>("account_id").map_err(db)?,
        identity_hint: row
            .try_get::<Option<String>, _>("identity_hint")
            .map_err(db)?,
        state: enum_from_str(&row.try_get::<String, _>("state").map_err(db)?)?,
        last_validated_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_validated_at")
                .map_err(db)?,
        )?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        updated_at: from_rfc(&row.try_get::<String, _>("updated_at").map_err(db)?)?,
    })
}

pub(crate) fn audit_from_row(row: &SqliteRow) -> Result<AuditEntry, DomainError> {
    Ok(AuditEntry {
        id: AuditId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        actor: row.try_get::<String, _>("actor").map_err(db)?,
        operation: row.try_get::<String, _>("operation").map_err(db)?,
        target: row.try_get::<Option<String>, _>("target").map_err(db)?,
        result: row.try_get::<String, _>("result").map_err(db)?,
        correlation_id: row
            .try_get::<Option<String>, _>("correlation_id")
            .map_err(db)?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        person_id: row
            .try_get::<Option<String>, _>("person_id")
            .map_err(db)?
            .map(PersonId::parse)
            .transpose()?,
        agent: row.try_get::<Option<String>, _>("agent").map_err(db)?,
        source_id: row
            .try_get::<Option<String>, _>("source_id")
            .map_err(db)?
            .map(SourceId::parse)
            .transpose()?,
    })
}

#[async_trait]
impl Repository for SqliteStore {
    async fn get_or_init_secret(&self, name: &str, length: usize) -> Result<Vec<u8>, DomainError> {
        if let Some(value) = sqlx::query("SELECT value FROM meta WHERE key = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
        {
            let value: Vec<u8> = value.try_get("value").map_err(db)?;
            if value.len() >= length {
                return Ok(value[..length].to_vec());
            }
        }
        let mut bytes = Vec::with_capacity(length);
        while bytes.len() < length {
            let chunk = uuid::Uuid::new_v4();
            bytes.extend_from_slice(chunk.as_bytes());
        }
        bytes.truncate(length);
        sqlx::query("INSERT OR IGNORE INTO meta (key, value) VALUES (?, ?)")
            .bind(name)
            .bind(&bytes)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        let stored: Vec<u8> = sqlx::query("SELECT value FROM meta WHERE key = ?")
            .bind(name)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?
            .try_get("value")
            .map_err(db)?;
        Ok(stored.into_iter().take(length).collect())
    }

    async fn source_enabled_override(
        &self,
        source_id: &SourceId,
    ) -> Result<Option<bool>, DomainError> {
        let row = sqlx::query("SELECT enabled FROM source_settings WHERE source_id = ?")
            .bind(source_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        match row {
            None => Ok(None),
            Some(row) => {
                let enabled: Option<i64> = row.try_get("enabled").map_err(db)?;
                Ok(enabled.map(|v| v != 0))
            }
        }
    }

    async fn set_source_enabled(
        &self,
        source_id: &SourceId,
        enabled: bool,
        actor: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO source_settings (source_id, enabled, updated_at, updated_by) VALUES (?, ?, ?, ?)
             ON CONFLICT(source_id) DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at, updated_by = excluded.updated_by",
        )
        .bind(source_id.as_str())
        .bind(i64::from(enabled))
        .bind(to_rfc(now))
        .bind(actor.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn source_health_all(&self) -> Result<Vec<SourceHealth>, DomainError> {
        let rows = sqlx::query("SELECT * FROM source_health ORDER BY source_id, operation")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter().map(health_from_row).collect()
    }

    async fn source_health(
        &self,
        source_id: &SourceId,
        operation: OperationName,
    ) -> Result<Option<SourceHealth>, DomainError> {
        let row = sqlx::query("SELECT * FROM source_health WHERE source_id = ? AND operation = ?")
            .bind(source_id.as_str())
            .bind(operation.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(health_from_row).transpose()
    }

    async fn record_source_outcome(
        &self,
        source_id: &SourceId,
        operation: OperationName,
        outcome: &SourceOutcome,
    ) -> Result<SourceHealth, DomainError> {
        let previous = self.source_health(source_id, operation).await?;
        let mut health =
            previous.unwrap_or_else(|| SourceHealth::unknown(source_id.clone(), operation));
        health.last_attempt_at = Some(outcome.at);
        if outcome.ok {
            health.state = shopper_domain::source::HealthState::Healthy;
            health.last_success_at = Some(outcome.at);
            health.consecutive_failures = 0;
            health.circuit_open_until = None;
            health.last_error_code = None;
            health.message = None;
        } else {
            let error = outcome.error.clone().unwrap_or_else(|| {
                shopper_domain::SourceError::new(ErrorCode::InternalError, "source failed")
            });
            health.consecutive_failures = health.consecutive_failures.saturating_add(1);
            health.state = match error.code {
                ErrorCode::PolicyBlocked => shopper_domain::source::HealthState::Blocked,
                _ => shopper_domain::source::HealthState::Degraded,
            };
            health.last_error_code = Some(error.code);
            health.message = Some(error.message.chars().take(300).collect());
            if shopper_sources_circuit_open(health.consecutive_failures) {
                health.circuit_open_until = Some(
                    outcome.at + time::Duration::seconds(outcome.circuit_cooldown_seconds as i64),
                );
            } else if health
                .circuit_open_until
                .is_some_and(|until| until <= outcome.at)
            {
                health.circuit_open_until = None;
            }
        }
        let state = enum_to_str(&health.state)?;
        let error_code = health.last_error_code.map(|c| c.as_str().to_owned());
        sqlx::query(
            "INSERT INTO source_health (source_id, operation, state, last_success_at, last_attempt_at,
                consecutive_failures, circuit_open_until, last_error_code, message)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(source_id, operation) DO UPDATE SET
                state = excluded.state, last_success_at = excluded.last_success_at,
                last_attempt_at = excluded.last_attempt_at,
                consecutive_failures = excluded.consecutive_failures,
                circuit_open_until = excluded.circuit_open_until,
                last_error_code = excluded.last_error_code, message = excluded.message",
        )
        .bind(source_id.as_str())
        .bind(operation.as_str())
        .bind(state)
        .bind(to_rfc_opt(health.last_success_at))
        .bind(to_rfc_opt(health.last_attempt_at))
        .bind(health.consecutive_failures as i64)
        .bind(to_rfc_opt(health.circuit_open_until))
        .bind(error_code)
        .bind(health.message.clone())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(health)
    }

    async fn record_listing(
        &self,
        source_id: &SourceId,
        scope: &str,
        draft: &ListingDraft,
        now: OffsetDateTime,
        extractor_version: &str,
    ) -> Result<RecordedListing, DomainError> {
        let mut tx = self.begin().await?;
        let observed = to_rfc(now);
        let existing = sqlx::query(
            "SELECT id, first_seen_at FROM listings WHERE source_id = ? AND native_id = ? AND scope_id = ?",
        )
        .bind(source_id.as_str())
        .bind(&draft.native_id)
        .bind(scope)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let (listing_id, created) = match existing {
            Some(row) => (
                ListingId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
                false,
            ),
            None => {
                let id = ListingId::parse(new_id(ListingId::PREFIX))?;
                sqlx::query(
                    "INSERT INTO listings (id, source_id, native_id, scope_id, canonical_url, first_seen_at, last_seen_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.as_str())
                .bind(source_id.as_str())
                .bind(&draft.native_id)
                .bind(scope)
                .bind(draft.url.as_str())
                .bind(&observed)
                .bind(&observed)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                (id, true)
            }
        };
        sqlx::query("UPDATE listings SET canonical_url = ?, last_seen_at = ? WHERE id = ?")
            .bind(draft.url.as_str())
            .bind(&observed)
            .bind(listing_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;

        // The first and the last time of a stretch in which nothing changed
        // tell all of it: a third equal answer moves the last one forward.
        let digest = content_digest(draft, extractor_version)?;
        let last_two = sqlx::query(
            "SELECT id, content_digest, stale FROM listing_observations WHERE listing_id = ?
             ORDER BY observed_at DESC, rowid DESC LIMIT 2",
        )
        .bind(listing_id.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        let mut same = Vec::with_capacity(2);
        for row in &last_two {
            let equal = row
                .try_get::<Option<String>, _>("content_digest")
                .map_err(db)?
                .is_some_and(|known| known == digest);
            let stale: bool = row.try_get("stale").map_err(db)?;
            if equal && !stale {
                same.push(row.try_get::<String, _>("id").map_err(db)?);
            }
        }
        if same.len() == 2 {
            let observation_id = ObservationId::parse(same.swap_remove(0))?;
            sqlx::query(
                "UPDATE listing_observations
                 SET observed_at = ?1, last_success_at = ?1, last_attempt_at = ?1 WHERE id = ?2",
            )
            .bind(&observed)
            .bind(observation_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query("UPDATE offers SET observed_at = ? WHERE observation_id = ?")
                .bind(&observed)
                .bind(observation_id.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            tx.commit().await.map_err(db)?;
            let card = self
                .get_listing_card(&listing_id)
                .await?
                .ok_or_else(|| storage("listing vanished after recording"))?;
            return Ok(RecordedListing {
                listing_id,
                observation_id,
                created,
                card,
            });
        }

        let observation_id = ObservationId::parse(new_id(ObservationId::PREFIX))?;
        let attributes_json = to_json(&draft.attributes)?;
        let provenance_json = to_json(&draft.provenance)?;
        let condition = enum_to_str(&draft.condition)?;
        let availability = enum_to_str(&draft.availability)?;
        let (seller_name, seller_public_id) = match &draft.seller {
            Some(seller) => (seller.name.clone(), seller.public_id.clone()),
            None => (None, None),
        };
        let (city, state, country, postal_code) = match &draft.location {
            Some(location) => (
                location.city.clone(),
                location.state.clone(),
                location.country.clone(),
                location.postal_code.clone(),
            ),
            None => (None, None, None, None),
        };
        sqlx::query(
            "INSERT INTO listing_observations (id, listing_id, observed_at, title, url, image_url, shipping_label, gallery_json, description,
                condition, condition_raw, availability, availability_raw, seller_name, seller_public_id,
                city, state, country, postal_code, category, published_at, variant_key, attributes_json,
                extractor_version, provenance_json, gtin, content_digest, stale, last_success_at, last_attempt_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(observation_id.as_str())
        .bind(listing_id.as_str())
        .bind(&observed)
        .bind(&draft.title)
        .bind(draft.url.as_str())
        .bind(draft.image_url.as_ref().map(|url| url.as_str()))
        .bind(draft.shipping.as_ref().map(|shipping| &shipping.label))
        .bind(to_json(&draft.gallery)?)
        .bind(&draft.description)
        .bind(&condition)
        .bind(&draft.condition_raw)
        .bind(&availability)
        .bind(&draft.availability_raw)
        .bind(&seller_name)
        .bind(&seller_public_id)
        .bind(&city)
        .bind(&state)
        .bind(&country)
        .bind(&postal_code)
        .bind(&draft.category)
        .bind(to_rfc_opt(draft.published_at))
        .bind(&draft.variant_key)
        .bind(&attributes_json)
        .bind(extractor_version)
        .bind(&provenance_json)
        .bind(&draft.gtin)
        .bind(&digest)
        .bind(&observed)
        .bind(&observed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;

        if let Some(price) = &draft.price {
            let price_kind = if draft.price_kind == PriceKind::Unknown {
                PriceKind::Fixed
            } else {
                draft.price_kind
            };
            let kind_text = enum_to_str(&price_kind)?;
            let (inst_count, inst_amount) = match &draft.installments {
                Some(installments) => (
                    Some(i64::from(installments.count)),
                    Some(installments.amount.minor_units()),
                ),
                None => (None, None),
            };
            sqlx::query(
                "INSERT INTO offers (id, listing_id, observation_id, variant_key, context, price_kind,
                    currency, minor_units, previous_minor_units, installments_count, installments_minor_units,
                    coupon_conditions, observed_at)
                 VALUES (?, ?, ?, ?, 'public', ?, ?, ?, ?, ?, ?, NULL, ?)",
            )
            .bind(new_id(OfferId::PREFIX))
            .bind(listing_id.as_str())
            .bind(observation_id.as_str())
            .bind(&draft.variant_key)
            .bind(&kind_text)
            .bind(price.currency().code())
            .bind(price.minor_units())
            .bind(
                draft
                    .previous_price
                    .as_ref()
                    .filter(|previous| previous.currency() == price.currency())
                    .map(Money::minor_units),
            )
            .bind(inst_count)
            .bind(inst_amount)
            .bind(&observed)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;

        let card = self
            .get_listing_card(&listing_id)
            .await?
            .ok_or_else(|| storage("listing vanished after recording"))?;
        Ok(RecordedListing {
            listing_id,
            observation_id,
            created,
            card,
        })
    }

    async fn get_listing_card(&self, id: &ListingId) -> Result<Option<ListingCard>, DomainError> {
        let sql = format!("{CARD_COLUMNS} {CARD_FROM} WHERE l.id = ?");
        let row = sqlx::query(&sql)
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(row_to_card).transpose()
    }

    async fn get_listing_detail(
        &self,
        id: &ListingId,
    ) -> Result<Option<ListingDetail>, DomainError> {
        let Some(card) = self.get_listing_card(id).await? else {
            return Ok(None);
        };
        let sql = format!("{CARD_COLUMNS} {CARD_FROM} WHERE l.id = ?");
        let row = sqlx::query(&sql)
            .bind(id.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        let attributes: BTreeMap<String, String> =
            from_json(&row.try_get::<String, _>("attributes_json").map_err(db)?)?;
        let provenance: Vec<FieldProvenance> =
            from_json(&row.try_get::<String, _>("provenance_json").map_err(db)?)?;
        let variant_key: Option<String> = row.try_get("obs_variant_key").map_err(db)?;
        Ok(Some(ListingDetail {
            card,
            gallery: from_json(&row.try_get::<String, _>("gallery_json").map_err(db)?)?,
            description: row
                .try_get::<Option<String>, _>("description")
                .map_err(db)?,
            category: row.try_get::<Option<String>, _>("category").map_err(db)?,
            attributes,
            variant_key,
            provenance,
            extractor_version: Some(row.try_get::<String, _>("extractor_version").map_err(db)?),
            last_success_at: from_rfc_opt(
                row.try_get::<Option<String>, _>("last_success_at")
                    .map_err(db)?,
            )?,
            last_attempt_at: from_rfc_opt(
                row.try_get::<Option<String>, _>("last_attempt_at")
                    .map_err(db)?,
            )?,
        }))
    }

    async fn find_listing(
        &self,
        source_id: &SourceId,
        scope: &str,
        native_id: &str,
    ) -> Result<Option<ListingId>, DomainError> {
        let row = sqlx::query(
            "SELECT id FROM listings WHERE source_id = ? AND scope_id = ? AND native_id = ?",
        )
        .bind(source_id.as_str())
        .bind(scope)
        .bind(native_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        row.map(|row| ListingId::parse(row.try_get::<String, _>("id").map_err(db)?))
            .transpose()
    }

    async fn mark_listing_refresh_failed(
        &self,
        id: &ListingId,
        attempt_at: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE listing_observations SET stale = 1, last_attempt_at = ?
             WHERE id = (SELECT id FROM listing_observations WHERE listing_id = ? ORDER BY observed_at DESC, rowid DESC LIMIT 1)",
        )
        .bind(to_rfc(attempt_at))
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn listing_prices(&self, id: &ListingId) -> Result<Vec<Offer>, DomainError> {
        let rows = sqlx::query(
            "SELECT id, listing_id, observation_id, variant_key, context, price_kind, currency,
                    minor_units, installments_count, installments_minor_units, coupon_conditions, observed_at
             FROM offers WHERE listing_id = ? ORDER BY observed_at ASC, rowid ASC",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut offers = Vec::with_capacity(rows.len());
        for row in &rows {
            let inst_count: Option<i64> = row.try_get("installments_count").map_err(db)?;
            let inst_amount: Option<i64> = row.try_get("installments_minor_units").map_err(db)?;
            let currency = Currency::parse(row.try_get::<String, _>("currency").map_err(db)?)?;
            let installments = match (inst_count, inst_amount) {
                (Some(count), Some(amount)) => Some(Installments {
                    count: count as u16,
                    amount: Money::new(currency.clone(), amount)?,
                }),
                _ => None,
            };
            offers.push(Offer {
                id: OfferId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
                listing_id: ListingId::parse(row.try_get::<String, _>("listing_id").map_err(db)?)?,
                observation_id: row
                    .try_get::<Option<String>, _>("observation_id")
                    .map_err(db)?
                    .map(ObservationId::parse)
                    .transpose()?,
                variant_key: row
                    .try_get::<Option<String>, _>("variant_key")
                    .map_err(db)?,
                context: row.try_get::<String, _>("context").map_err(db)?,
                price_kind: enum_from_str(&row.try_get::<String, _>("price_kind").map_err(db)?)?,
                currency,
                minor_units: row.try_get::<i64, _>("minor_units").map_err(db)?,
                installments,
                coupon_conditions: row
                    .try_get::<Option<String>, _>("coupon_conditions")
                    .map_err(db)?,
                observed_at: from_rfc(&row.try_get::<String, _>("observed_at").map_err(db)?)?,
            });
        }
        Ok(offers)
    }

    async fn listings_existing(&self, ids: &[ListingId]) -> Result<Vec<ListingId>, DomainError> {
        let mut found = Vec::new();
        for id in ids {
            let exists = sqlx::query("SELECT 1 FROM listings WHERE id = ?")
                .bind(id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(db)?;
            if exists.is_some() {
                found.push(id.clone());
            }
        }
        Ok(found)
    }

    async fn latest_observation(
        &self,
        id: &ListingId,
    ) -> Result<Option<ListingObservation>, DomainError> {
        let sql = format!("{CARD_COLUMNS} {CARD_FROM} WHERE l.id = ?");
        let row = sqlx::query(&sql)
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        let attributes: BTreeMap<String, String> =
            from_json(&row.try_get::<String, _>("attributes_json").map_err(db)?)?;
        let provenance: Vec<FieldProvenance> =
            from_json(&row.try_get::<String, _>("provenance_json").map_err(db)?)?;
        // ListingObservation needs the observation id; fetch it separately.
        let obs_id: String = sqlx::query(
            "SELECT id FROM listing_observations WHERE listing_id = ? ORDER BY observed_at DESC, rowid DESC LIMIT 1",
        )
        .bind(id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(db)?
        .try_get("id")
        .map_err(db)?;
        Ok(Some(ListingObservation {
            id: ObservationId::parse(obs_id)?,
            listing_id: id.clone(),
            source_id: SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?)?,
            observed_at: from_rfc(&row.try_get::<String, _>("observed_at").map_err(db)?)?,
            title: row.try_get::<String, _>("title").map_err(db)?,
            url: ValidatedUrl::parse(&row.try_get::<String, _>("url").map_err(db)?)?,
            description: row
                .try_get::<Option<String>, _>("description")
                .map_err(db)?,
            condition: enum_from_str(&row.try_get::<String, _>("condition").map_err(db)?)?,
            condition_raw: row
                .try_get::<Option<String>, _>("condition_raw")
                .map_err(db)?,
            availability: enum_from_str(&row.try_get::<String, _>("availability").map_err(db)?)?,
            availability_raw: None,
            seller: None,
            location: None,
            category: row.try_get::<Option<String>, _>("category").map_err(db)?,
            published_at: from_rfc_opt(
                row.try_get::<Option<String>, _>("published_at")
                    .map_err(db)?,
            )?,
            attributes,
            variant_key: row
                .try_get::<Option<String>, _>("obs_variant_key")
                .map_err(db)?,
            extractor_version: row.try_get::<String, _>("extractor_version").map_err(db)?,
            provenance,
            stale: row.try_get::<i64, _>("stale").map_err(db)? != 0,
            last_success_at: from_rfc_opt(
                row.try_get::<Option<String>, _>("last_success_at")
                    .map_err(db)?,
            )?,
            last_attempt_at: from_rfc(&row.try_get::<String, _>("last_attempt_at").map_err(db)?)?,
        }))
    }

    async fn create_search_run(
        &self,
        run: &SearchRun,
        statuses: &[SourceStatus],
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "INSERT INTO search_runs (id, person_id, request_json, state, created_at, deadline_at,
                excluded_json, applied_json, unsupported_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(run.id.as_str())
        .bind(run.person_id.as_str())
        .bind(to_json(&run.request)?)
        .bind(enum_to_str(&run.state)?)
        .bind(to_rfc(run.created_at))
        .bind(to_rfc(run.deadline_at))
        .bind(to_json(&run.excluded)?)
        .bind(to_json(&run.applied_filters)?)
        .bind(to_json(&run.unsupported_filters)?)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        for status in statuses {
            upsert_source_status(&mut tx, &run.id, status).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn get_search_run(&self, id: &SearchId) -> Result<Option<SearchRun>, DomainError> {
        let row = sqlx::query("SELECT * FROM search_runs WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(run_from_row).transpose()
    }

    async fn recent_search_runs(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<SearchRun>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM search_runs WHERE person_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
        )
        .bind(person.as_str())
        .bind(i64::from(limit.clamp(1, 200)))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(run_from_row).collect()
    }

    async fn watch_sources(&self, id: &WatchId) -> Result<Vec<SourceId>, DomainError> {
        sqlx::query("SELECT source_id FROM watch_sources WHERE watch_id = ? ORDER BY source_id")
            .bind(id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|row| SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?))
            .collect()
    }

    async fn forget_old_listings(
        &self,
        before: OffsetDateTime,
        limit: u32,
    ) -> Result<u64, DomainError> {
        let before = to_rfc(before);
        sqlx::query(
            "DELETE FROM search_runs WHERE id IN
                (SELECT id FROM search_runs WHERE created_at < ? ORDER BY created_at LIMIT ?)",
        )
        .bind(&before)
        .bind(limit)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        let gone = sqlx::query(
            "DELETE FROM listings WHERE id IN (
                SELECT l.id FROM listings l WHERE l.last_seen_at < ? AND l.scope_id = 'public'
                AND NOT EXISTS (SELECT 1 FROM favorites f WHERE f.listing_id = l.id)
                AND NOT EXISTS (SELECT 1 FROM collection_items c WHERE c.listing_id = l.id)
                AND NOT EXISTS (SELECT 1 FROM watches w WHERE w.listing_id = l.id)
                AND NOT EXISTS (SELECT 1 FROM watch_seen s WHERE s.listing_id = l.id)
                AND NOT EXISTS (SELECT 1 FROM watch_occurrences o WHERE o.listing_id = l.id)
                LIMIT ?)",
        )
        .bind(&before)
        .bind(limit)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(gone.rows_affected())
    }

    async fn price_drops(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<PriceDrop>, DomainError> {
        let sql = format!(
            "WITH mine AS (
                SELECT listing_id FROM favorites WHERE person_id = ?1
                UNION SELECT listing_id FROM watches WHERE person_id = ?1 AND listing_id IS NOT NULL
                UNION SELECT listing_id FROM search_results WHERE search_id IN (
                    SELECT id FROM search_runs WHERE person_id = ?1 ORDER BY created_at DESC LIMIT 20)
             ), seen AS (
                SELECT listing_id, minor_units, currency, price_kind, variant_key, observed_at,
                       ROW_NUMBER() OVER (PARTITION BY listing_id ORDER BY observed_at DESC, rowid DESC) AS n
                FROM offers WHERE listing_id IN (SELECT listing_id FROM mine)
             ), drops AS (
                SELECT cur.listing_id AS listing_id, was.minor_units AS before_units,
                       was.observed_at AS before_at, cur.minor_units AS now_units
                FROM seen cur JOIN seen was ON was.listing_id = cur.listing_id AND was.n = (
                    SELECT MIN(p.n) FROM seen p WHERE p.listing_id = cur.listing_id
                    AND p.minor_units <> cur.minor_units AND p.currency = cur.currency
                    AND p.price_kind = cur.price_kind AND p.variant_key IS cur.variant_key)
                WHERE cur.n = 1 AND was.minor_units > cur.minor_units
             )
             {CARD_COLUMNS}, d.before_units AS before_units, d.before_at AS before_at
             {CARD_FROM} JOIN drops d ON d.listing_id = l.id
             ORDER BY (d.before_units - d.now_units) * 1.0 / d.before_units DESC, l.id LIMIT ?2"
        );
        let rows = sqlx::query(&sql)
            .bind(person.as_str())
            .bind(i64::from(limit.clamp(1, 100)))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut drops = Vec::with_capacity(rows.len());
        for row in &rows {
            let card = row_to_card(row)?;
            let Some(price) = card.price.as_ref() else {
                continue;
            };
            let before = Money::new(
                price.currency().clone(),
                row.try_get("before_units").map_err(db)?,
            )?;
            drops.push(PriceDrop {
                before,
                before_at: from_rfc(&row.try_get::<String, _>("before_at").map_err(db)?)?,
                card,
            });
        }
        Ok(drops)
    }

    async fn update_source_status(
        &self,
        search_id: &SearchId,
        status: &SourceStatus,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        upsert_source_status(&mut tx, search_id, status).await?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn finish_search_run(
        &self,
        id: &SearchId,
        state: SearchState,
        finished_at: OffsetDateTime,
        applied: &[String],
        unsupported: &[String],
        excluded: &BTreeMap<String, u32>,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "UPDATE search_runs SET state = ?, finished_at = ?, applied_json = ?, unsupported_json = ?, excluded_json = ? WHERE id = ?",
        )
        .bind(enum_to_str(&state)?)
        .bind(to_rfc(finished_at))
        .bind(to_json(&applied)?)
        .bind(to_json(&unsupported)?)
        .bind(to_json(excluded)?)
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn replace_search_results(
        &self,
        id: &SearchId,
        listing_ids: &[ListingId],
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query("DELETE FROM search_results WHERE search_id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        for (position, listing_id) in listing_ids.iter().enumerate() {
            sqlx::query(
                "INSERT INTO search_results (search_id, position, listing_id) VALUES (?, ?, ?)",
            )
            .bind(id.as_str())
            .bind(position as i64)
            .bind(listing_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn append_search_results(
        &self,
        id: &SearchId,
        listing_ids: &[ListingId],
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        let mut position: i64 = sqlx::query(
            "SELECT COALESCE(MAX(position) + 1, 0) AS next FROM search_results WHERE search_id = ?",
        )
        .bind(id.as_str())
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?
        .try_get("next")
        .map_err(db)?;
        for listing_id in listing_ids {
            let result = sqlx::query(
                "INSERT OR IGNORE INTO search_results (search_id, position, listing_id) VALUES (?, ?, ?)",
            )
            .bind(id.as_str())
            .bind(position)
            .bind(listing_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if result.rows_affected() == 1 {
                position += 1;
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn search_cards(&self, id: &SearchId) -> Result<Vec<ListingCard>, DomainError> {
        let sql = format!(
            "{CARD_COLUMNS} {CARD_FROM} JOIN search_results sr ON sr.listing_id = l.id WHERE sr.search_id = ? ORDER BY sr.position ASC"
        );
        let rows = sqlx::query(&sql)
            .bind(id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter().map(row_to_card).collect()
    }

    async fn search_source_statuses(
        &self,
        id: &SearchId,
    ) -> Result<Vec<SourceStatus>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM source_run_status WHERE search_id = ? ORDER BY source_id ASC",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(SourceStatus {
                source_id: SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?)?,
                status: enum_from_str(&row.try_get::<String, _>("status").map_err(db)?)?,
                count: row.try_get::<i64, _>("count").map_err(db)? as u32,
                error_code: row
                    .try_get::<Option<String>, _>("error_code")
                    .map_err(db)?
                    .map(|text| enum_from_str::<ErrorCode>(&text))
                    .transpose()?,
                message: row.try_get::<Option<String>, _>("message").map_err(db)?,
                latency_ms: row
                    .try_get::<Option<i64>, _>("latency_ms")
                    .map_err(db)?
                    .map(|v| v as u64),
                started_at: from_rfc_opt(
                    row.try_get::<Option<String>, _>("started_at").map_err(db)?,
                )?,
                finished_at: from_rfc_opt(
                    row.try_get::<Option<String>, _>("finished_at")
                        .map_err(db)?,
                )?,
            });
        }
        Ok(out)
    }

    async fn cancel_search_run(
        &self,
        id: &SearchId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query(
            "UPDATE search_runs SET state = 'cancelled', finished_at = ? WHERE id = ? AND state IN ('queued', 'running')",
        )
        .bind(to_rfc(now))
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn add_search_history(
        &self,
        person: &PersonId,
        request: &SearchRequest,
        now: OffsetDateTime,
    ) -> Result<SearchHistoryEntry, DomainError> {
        let id = HistoryId::parse(new_id(HistoryId::PREFIX))?;
        sqlx::query("INSERT INTO search_history (id, person_id, request_json, created_at) VALUES (?, ?, ?, ?)")
            .bind(id.as_str())
            .bind(person.as_str())
            .bind(to_json(request)?)
            .bind(to_rfc(now))
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(SearchHistoryEntry {
            id,
            person_id: person.clone(),
            request: request.clone(),
            created_at: now,
        })
    }

    async fn list_search_history(
        &self,
        person: &PersonId,
        limit: u16,
    ) -> Result<Vec<SearchHistoryEntry>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM search_history WHERE person_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?",
        )
        .bind(person.as_str())
        .bind(i64::from(limit.clamp(1, 500)))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut out = Vec::new();
        for row in &rows {
            out.push(SearchHistoryEntry {
                id: HistoryId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
                person_id: person.clone(),
                request: from_json(&row.try_get::<String, _>("request_json").map_err(db)?)?,
                created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
            });
        }
        Ok(out)
    }

    async fn delete_search_history_entry(
        &self,
        person: &PersonId,
        id: &HistoryId,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query("DELETE FROM search_history WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn clear_search_history(&self, person: &PersonId) -> Result<u64, DomainError> {
        let result = sqlx::query("DELETE FROM search_history WHERE person_id = ?")
            .bind(person.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected())
    }

    async fn create_saved_search(
        &self,
        person: &PersonId,
        title: &str,
        request: &SearchRequest,
        now: OffsetDateTime,
    ) -> Result<SavedSearch, DomainError> {
        let id = SavedSearchId::parse(new_id(SavedSearchId::PREFIX))?;
        sqlx::query(
            "INSERT INTO saved_searches (id, person_id, title, request_json, paused, created_at, updated_at) VALUES (?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(id.as_str())
        .bind(person.as_str())
        .bind(title)
        .bind(to_json(request)?)
        .bind(to_rfc(now))
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(SavedSearch {
            id,
            person_id: person.clone(),
            title: title.to_owned(),
            request: request.clone(),
            paused: false,
            created_at: now,
            updated_at: now,
        })
    }

    async fn list_saved_searches(
        &self,
        person: &PersonId,
    ) -> Result<Vec<SavedSearch>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM saved_searches WHERE person_id = ? ORDER BY created_at DESC",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(saved_search_from_row).collect()
    }

    async fn get_saved_search(
        &self,
        person: &PersonId,
        id: &SavedSearchId,
    ) -> Result<Option<SavedSearch>, DomainError> {
        let row = sqlx::query("SELECT * FROM saved_searches WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(saved_search_from_row).transpose()
    }

    async fn update_saved_search(&self, saved: &SavedSearch) -> Result<(), DomainError> {
        let result = sqlx::query(
            "UPDATE saved_searches SET title = ?, request_json = ?, paused = ?, updated_at = ? WHERE id = ? AND person_id = ?",
        )
        .bind(&saved.title)
        .bind(to_json(&saved.request)?)
        .bind(i64::from(saved.paused))
        .bind(to_rfc(saved.updated_at))
        .bind(saved.id.as_str())
        .bind(saved.person_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() == 0 {
            return Err(DomainError::NotFound);
        }
        Ok(())
    }

    async fn delete_saved_search(
        &self,
        person: &PersonId,
        id: &SavedSearchId,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query("DELETE FROM saved_searches WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn add_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
        note: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<Favorite, DomainError> {
        if let Some(existing) = self.get_favorite(person, listing_id).await? {
            return Ok(existing);
        }
        let exists = sqlx::query("SELECT 1 FROM listings WHERE id = ?")
            .bind(listing_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        if exists.is_none() {
            return Err(DomainError::NotFound);
        }
        let id = FavoriteId::parse(new_id(FavoriteId::PREFIX))?;
        let result = sqlx::query(
            "INSERT OR IGNORE INTO favorites (id, person_id, listing_id, note, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id.as_str())
        .bind(person.as_str())
        .bind(listing_id.as_str())
        .bind(note)
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() == 0 {
            return self
                .get_favorite(person, listing_id)
                .await?
                .ok_or_else(|| storage("favorite disappeared after insert"));
        }
        Ok(Favorite {
            id,
            person_id: person.clone(),
            listing_id: listing_id.clone(),
            note: note.map(str::to_owned),
            created_at: now,
        })
    }

    async fn remove_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query("DELETE FROM favorites WHERE person_id = ? AND listing_id = ?")
            .bind(person.as_str())
            .bind(listing_id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn get_favorite(
        &self,
        person: &PersonId,
        listing_id: &ListingId,
    ) -> Result<Option<Favorite>, DomainError> {
        let row = sqlx::query("SELECT * FROM favorites WHERE person_id = ? AND listing_id = ?")
            .bind(person.as_str())
            .bind(listing_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(Favorite {
            id: FavoriteId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
            person_id: person.clone(),
            listing_id: listing_id.clone(),
            note: row.try_get::<Option<String>, _>("note").map_err(db)?,
            created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        }))
    }

    async fn list_favorites(&self, person: &PersonId) -> Result<Vec<FavoriteView>, DomainError> {
        let sql = format!(
            "{CARD_COLUMNS}, fav.id AS fav_id, fav.note AS fav_note, fav.created_at AS fav_created_at
             {CARD_FROM} JOIN favorites fav ON fav.listing_id = l.id
             WHERE fav.person_id = ? ORDER BY fav.created_at DESC, fav.rowid DESC"
        );
        let rows = sqlx::query(&sql)
            .bind(person.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut views = Vec::with_capacity(rows.len());
        for row in &rows {
            let favorite = Favorite {
                id: FavoriteId::parse(row.try_get::<String, _>("fav_id").map_err(db)?)?,
                person_id: person.clone(),
                listing_id: ListingId::parse(row.try_get::<String, _>("listing_id").map_err(db)?)?,
                note: row.try_get::<Option<String>, _>("fav_note").map_err(db)?,
                created_at: from_rfc(&row.try_get::<String, _>("fav_created_at").map_err(db)?)?,
            };
            views.push(FavoriteView {
                favorite,
                card: Some(row_to_card(row)?),
            });
        }
        Ok(views)
    }

    async fn create_collection(
        &self,
        person: &PersonId,
        title: &str,
        now: OffsetDateTime,
    ) -> Result<Collection, DomainError> {
        let id = CollectionId::parse(new_id(CollectionId::PREFIX))?;
        sqlx::query("INSERT INTO collections (id, person_id, title, created_at, updated_at) VALUES (?, ?, ?, ?, ?)")
            .bind(id.as_str())
            .bind(person.as_str())
            .bind(title)
            .bind(to_rfc(now))
            .bind(to_rfc(now))
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(Collection {
            id,
            person_id: person.clone(),
            title: title.to_owned(),
            created_at: now,
            updated_at: now,
        })
    }

    async fn list_collections(&self, person: &PersonId) -> Result<Vec<Collection>, DomainError> {
        let rows =
            sqlx::query("SELECT * FROM collections WHERE person_id = ? ORDER BY created_at DESC")
                .bind(person.as_str())
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        rows.iter().map(collection_from_row).collect()
    }

    async fn get_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
    ) -> Result<Option<Collection>, DomainError> {
        let row = sqlx::query("SELECT * FROM collections WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(collection_from_row).transpose()
    }

    async fn rename_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
        title: &str,
        now: OffsetDateTime,
    ) -> Result<Option<Collection>, DomainError> {
        let result = sqlx::query(
            "UPDATE collections SET title = ?, updated_at = ? WHERE id = ? AND person_id = ?",
        )
        .bind(title)
        .bind(to_rfc(now))
        .bind(id.as_str())
        .bind(person.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_collection(person, id).await
    }

    async fn delete_collection(
        &self,
        person: &PersonId,
        id: &CollectionId,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query("DELETE FROM collections WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn add_collection_item(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
        listing_id: &ListingId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        if self.get_collection(person, collection_id).await?.is_none() {
            return Err(DomainError::NotFound);
        }
        let listing_exists = sqlx::query("SELECT 1 FROM listings WHERE id = ?")
            .bind(listing_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        if listing_exists.is_none() {
            return Err(DomainError::NotFound);
        }
        let result = sqlx::query(
            "INSERT OR IGNORE INTO collection_items (collection_id, person_id, listing_id, added_at) VALUES (?, ?, ?, ?)",
        )
        .bind(collection_id.as_str())
        .bind(person.as_str())
        .bind(listing_id.as_str())
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn remove_collection_item(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
        listing_id: &ListingId,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query(
            "DELETE FROM collection_items WHERE collection_id = ? AND person_id = ? AND listing_id = ?",
        )
        .bind(collection_id.as_str())
        .bind(person.as_str())
        .bind(listing_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn list_collection_cards(
        &self,
        person: &PersonId,
        collection_id: &CollectionId,
    ) -> Result<Option<Vec<ListingCard>>, DomainError> {
        if self.get_collection(person, collection_id).await?.is_none() {
            return Ok(None);
        }
        let sql = format!(
            "{CARD_COLUMNS} {CARD_FROM} JOIN collection_items ci ON ci.listing_id = l.id
             WHERE ci.collection_id = ? AND ci.person_id = ? ORDER BY ci.added_at DESC, ci.rowid DESC"
        );
        let rows = sqlx::query(&sql)
            .bind(collection_id.as_str())
            .bind(person.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut cards = Vec::with_capacity(rows.len());
        for row in &rows {
            cards.push(row_to_card(row)?);
        }
        Ok(Some(cards))
    }

    async fn create_watch(&self, watch: &Watch) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO watches (id, person_id, kind, listing_id, query_json, rule_json, rule_version,
                interval_seconds, state, next_run_at, last_run_at, last_success_at, baseline_at,
                created_at, updated_at, lease_until, state_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, '{}')",
        )
        .bind(watch.id.as_str())
        .bind(watch.person_id.as_str())
        .bind(enum_to_str(&watch.kind)?)
        .bind(watch.listing_id.as_ref().map(|id| id.as_str()))
        .bind(watch.query.as_ref().map(to_json).transpose()?)
        .bind(to_json(&watch.rule)?)
        .bind(i64::from(watch.rule_version))
        .bind(i64::from(watch.interval_seconds))
        .bind(enum_to_str(&watch.state)?)
        .bind(to_rfc(watch.next_run_at))
        .bind(to_rfc_opt(watch.last_run_at))
        .bind(to_rfc_opt(watch.last_success_at))
        .bind(to_rfc_opt(watch.baseline_at))
        .bind(to_rfc(watch.created_at))
        .bind(to_rfc(watch.updated_at))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn get_watch(
        &self,
        person: &PersonId,
        id: &WatchId,
    ) -> Result<Option<Watch>, DomainError> {
        let row = sqlx::query("SELECT * FROM watches WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(watch_from_row).transpose()
    }

    async fn list_watches(&self, person: &PersonId) -> Result<Vec<Watch>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM watches WHERE person_id = ? ORDER BY created_at DESC, rowid DESC",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(watch_from_row).collect()
    }

    async fn update_watch(&self, watch: &Watch) -> Result<(), DomainError> {
        let result = sqlx::query(
            "UPDATE watches SET rule_json = ?, rule_version = ?, interval_seconds = ?, state = ?,
                next_run_at = ?, last_run_at = ?, last_success_at = ?, baseline_at = ?, updated_at = ?
             WHERE id = ? AND person_id = ?",
        )
        .bind(to_json(&watch.rule)?)
        .bind(i64::from(watch.rule_version))
        .bind(i64::from(watch.interval_seconds))
        .bind(enum_to_str(&watch.state)?)
        .bind(to_rfc(watch.next_run_at))
        .bind(to_rfc_opt(watch.last_run_at))
        .bind(to_rfc_opt(watch.last_success_at))
        .bind(to_rfc_opt(watch.baseline_at))
        .bind(to_rfc(watch.updated_at))
        .bind(watch.id.as_str())
        .bind(watch.person_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() == 0 {
            return Err(DomainError::NotFound);
        }
        Ok(())
    }

    async fn delete_watch(&self, person: &PersonId, id: &WatchId) -> Result<bool, DomainError> {
        let result = sqlx::query("DELETE FROM watches WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn lease_due_watches(
        &self,
        now: OffsetDateTime,
        lease_seconds: u64,
        limit: u32,
    ) -> Result<Vec<Watch>, DomainError> {
        let mut tx = self.begin().await?;
        let now_text = to_rfc(now);
        let lease_until = to_rfc(now + time::Duration::seconds(lease_seconds as i64));
        let ids: Vec<String> = sqlx::query(
            "SELECT id FROM watches WHERE state = 'active' AND next_run_at <= ?
             AND (lease_until IS NULL OR lease_until < ?) ORDER BY next_run_at ASC, rowid ASC LIMIT ?",
        )
        .bind(&now_text)
        .bind(&now_text)
        .bind(i64::from(limit))
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?
        .iter()
        .map(|row| row.try_get::<String, _>("id").map_err(db))
        .collect::<Result<_, _>>()?;
        let mut leased = Vec::new();
        for id in ids {
            let result = sqlx::query(
                "UPDATE watches SET lease_until = ? WHERE id = ? AND state = 'active'
                 AND (lease_until IS NULL OR lease_until < ?)",
            )
            .bind(&lease_until)
            .bind(&id)
            .bind(&now_text)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if result.rows_affected() == 1 {
                let row = sqlx::query("SELECT * FROM watches WHERE id = ?")
                    .bind(&id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                leased.push(watch_from_row(&row)?);
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(leased)
    }

    async fn watch_state(&self, watch_id: &WatchId) -> Result<Option<String>, DomainError> {
        let row = sqlx::query("SELECT state_json FROM watches WHERE id = ?")
            .bind(watch_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        match row {
            None => Ok(None),
            Some(row) => Ok(Some(row.try_get::<String, _>("state_json").map_err(db)?)),
        }
    }

    async fn commit_listing_watch(
        &self,
        commit: &WatchCommit,
    ) -> Result<Vec<Occurrence>, DomainError> {
        let mut tx = self.begin().await?;
        let rule_version: Option<i64> =
            sqlx::query("SELECT rule_version FROM watches WHERE id = ?")
                .bind(commit.watch_id.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?
                .map(|row| row.try_get::<i64, _>("rule_version").map_err(db))
                .transpose()?;
        let Some(rule_version) = rule_version else {
            return Err(DomainError::NotFound);
        };
        let rule_version = rule_version as u16;
        let now = to_rfc(commit.now);
        let mut inserted = Vec::new();
        for item in &commit.occurrences {
            let id = OccurrenceId::parse(new_id(OccurrenceId::PREFIX))?;
            let payload = to_json(&item.payload)?;
            let result = sqlx::query(
                "INSERT OR IGNORE INTO watch_occurrences (id, watch_id, person_id, fingerprint, event_kind,
                    listing_id, payload_json, rule_version, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(id.as_str())
            .bind(commit.watch_id.as_str())
            .bind(commit.person_id.as_str())
            .bind(&item.fingerprint)
            .bind(&item.event_kind)
            .bind(item.listing_id.as_str())
            .bind(&payload)
            .bind(i64::from(rule_version))
            .bind(&now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if result.rows_affected() == 1 {
                sqlx::query(
                    "INSERT INTO outbox (occurrence_id, owner_person_id, channel, delivery_state, attempts, next_attempt_at, created_at)
                     VALUES (?, ?, 'inapp', 'pending', 0, ?, ?)",
                )
                .bind(id.as_str())
                .bind(commit.person_id.as_str())
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                inserted.push(Occurrence {
                    id,
                    watch_id: commit.watch_id.clone(),
                    person_id: commit.person_id.clone(),
                    fingerprint: item.fingerprint.clone(),
                    event_kind: item.event_kind.clone(),
                    listing_id: item.listing_id.clone(),
                    payload: item.payload.clone(),
                    rule_version,
                    created_at: commit.now,
                    read_at: None,
                });
            }
        }
        sqlx::query(
            "UPDATE watches SET state_json = ?, next_run_at = ?, last_run_at = ?, updated_at = ?,
                last_success_at = CASE WHEN ? != 0 THEN ? ELSE last_success_at END,
                lease_until = NULL
             WHERE id = ?",
        )
        .bind(&commit.state_json)
        .bind(to_rfc(commit.next_run_at))
        .bind(&now)
        .bind(&now)
        .bind(i64::from(commit.success))
        .bind(&now)
        .bind(commit.watch_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(inserted)
    }

    async fn commit_query_watch(
        &self,
        commit: &QueryWatchCommit,
    ) -> Result<Vec<Occurrence>, DomainError> {
        let mut tx = self.begin().await?;
        let now = to_rfc(commit.now);
        let seen: BTreeSet<String> =
            sqlx::query("SELECT listing_id FROM watch_seen WHERE watch_id = ?")
                .bind(commit.watch_id.as_str())
                .fetch_all(&mut *tx)
                .await
                .map_err(db)?
                .iter()
                .map(|row| row.try_get::<String, _>("listing_id").map_err(db))
                .collect::<Result<_, _>>()?;
        let already_there = |id: &ListingId| commit.baseline || commit.first_answers.contains(id);
        let mut inserted = Vec::new();
        for listing_id in &commit.listing_ids {
            let is_new = !seen.contains(listing_id.as_str());
            if is_new {
                sqlx::query(
                    "INSERT OR IGNORE INTO watch_seen (watch_id, listing_id, first_seen_at, baseline) VALUES (?, ?, ?, ?)",
                )
                .bind(commit.watch_id.as_str())
                .bind(listing_id.as_str())
                .bind(&now)
                .bind(i64::from(already_there(listing_id)))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            let emit = if already_there(listing_id) {
                commit.notify_existing
            } else {
                is_new
            };
            if !emit {
                continue;
            }
            let fingerprint = query_fingerprint(&commit.watch_id, listing_id, commit.rule_version);
            let id = OccurrenceId::parse(new_id(OccurrenceId::PREFIX))?;
            let payload =
                serde_json::json!({ "kind": "new_result", "listing_id": listing_id.as_str() })
                    .to_string();
            let result = sqlx::query(
                "INSERT OR IGNORE INTO watch_occurrences (id, watch_id, person_id, fingerprint, event_kind,
                    listing_id, payload_json, rule_version, created_at)
                 VALUES (?, ?, ?, ?, 'new_result', ?, ?, ?, ?)",
            )
            .bind(id.as_str())
            .bind(commit.watch_id.as_str())
            .bind(commit.person_id.as_str())
            .bind(&fingerprint)
            .bind(listing_id.as_str())
            .bind(&payload)
            .bind(i64::from(commit.rule_version))
            .bind(&now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if result.rows_affected() == 1 {
                sqlx::query(
                    "INSERT INTO outbox (occurrence_id, owner_person_id, channel, delivery_state, attempts, next_attempt_at, created_at)
                     VALUES (?, ?, 'inapp', 'pending', 0, ?, ?)",
                )
                .bind(id.as_str())
                .bind(commit.person_id.as_str())
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                inserted.push(Occurrence {
                    id,
                    watch_id: commit.watch_id.clone(),
                    person_id: commit.person_id.clone(),
                    fingerprint,
                    event_kind: "new_result".into(),
                    listing_id: listing_id.clone(),
                    payload: serde_json::json!({ "kind": "new_result", "listing_id": listing_id.as_str() }),
                    rule_version: commit.rule_version,
                    created_at: commit.now,
                    read_at: None,
                });
            }
        }
        for source_id in &commit.answered {
            sqlx::query(
                "INSERT OR IGNORE INTO watch_sources (watch_id, source_id, first_answer_at) VALUES (?, ?, ?)",
            )
            .bind(commit.watch_id.as_str())
            .bind(source_id.as_str())
            .bind(&now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        sqlx::query(
            "UPDATE watches SET next_run_at = ?, last_run_at = ?, last_success_at = ?, updated_at = ?,
                baseline_at = COALESCE(baseline_at, ?), lease_until = NULL WHERE id = ?",
        )
        .bind(to_rfc(commit.next_run_at))
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .bind(if commit.baseline { Some(now.as_str()) } else { None })
        .bind(commit.watch_id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(inserted)
    }

    async fn list_alerts(
        &self,
        person: &PersonId,
        unread_only: bool,
        limit: u16,
    ) -> Result<Vec<AlertView>, DomainError> {
        let sql = if unread_only {
            "SELECT * FROM watch_occurrences WHERE person_id = ? AND read_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT ?"
        } else {
            "SELECT * FROM watch_occurrences WHERE person_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?"
        };
        let rows = sqlx::query(sql)
            .bind(person.as_str())
            .bind(i64::from(limit.clamp(1, 500)))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        let mut alerts = Vec::with_capacity(rows.len());
        for row in &rows {
            let occurrence = occurrence_from_row(row)?;
            let card = self.get_listing_card(&occurrence.listing_id).await?;
            alerts.push(AlertView { occurrence, card });
        }
        Ok(alerts)
    }

    async fn mark_alert_read(
        &self,
        person: &PersonId,
        occurrence: &OccurrenceId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query(
            "UPDATE watch_occurrences SET read_at = ? WHERE id = ? AND person_id = ? AND read_at IS NULL",
        )
        .bind(to_rfc(now))
        .bind(occurrence.as_str())
        .bind(person.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() > 0 {
            return Ok(true);
        }
        let exists = sqlx::query("SELECT 1 FROM watch_occurrences WHERE id = ? AND person_id = ?")
            .bind(occurrence.as_str())
            .bind(person.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        Ok(exists.is_some())
    }

    async fn unread_alert_count(&self, person: &PersonId) -> Result<u64, DomainError> {
        let count: i64 = sqlx::query(
            "SELECT COUNT(*) AS c FROM watch_occurrences WHERE person_id = ? AND read_at IS NULL",
        )
        .bind(person.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(db)?
        .try_get("c")
        .map_err(db)?;
        Ok(count as u64)
    }

    async fn claim_outbox(
        &self,
        now: OffsetDateTime,
        limit: u32,
    ) -> Result<Vec<OutboxRow>, DomainError> {
        let now_text = to_rfc(now);
        let rows = sqlx::query(
            "SELECT id, occurrence_id, owner_person_id, channel, delivery_state, attempts, created_at
             FROM outbox WHERE delivery_state IN ('pending', 'failed')
             AND (next_attempt_at IS NULL OR next_attempt_at <= ?) ORDER BY id ASC LIMIT ?",
        )
        .bind(&now_text)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(OutboxRow {
                id: row.try_get::<i64, _>("id").map_err(db)?,
                occurrence_id: OccurrenceId::parse(
                    row.try_get::<String, _>("occurrence_id").map_err(db)?,
                )?,
                owner: PersonId::parse(row.try_get::<String, _>("owner_person_id").map_err(db)?)?,
                channel: row.try_get::<String, _>("channel").map_err(db)?,
                delivery_state: row.try_get::<String, _>("delivery_state").map_err(db)?,
                attempts: row.try_get::<i64, _>("attempts").map_err(db)? as u32,
                created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
            });
        }
        Ok(out)
    }

    async fn mark_outbox_delivered(&self, id: i64, now: OffsetDateTime) -> Result<(), DomainError> {
        sqlx::query("UPDATE outbox SET delivery_state = 'delivered', delivered_at = ?, attempts = attempts + 1 WHERE id = ?")
            .bind(to_rfc(now))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn fail_outbox(
        &self,
        id: i64,
        next_attempt_at: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query("UPDATE outbox SET delivery_state = 'failed', attempts = attempts + 1, next_attempt_at = ? WHERE id = ?")
            .bind(to_rfc(next_attempt_at))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn create_account(&self, account: &SourceAccount) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO source_accounts (id, person_id, source_id, account_id, identity_hint, state,
                last_validated_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(account.id.as_str())
        .bind(account.person_id.as_str())
        .bind(account.source_id.as_str())
        .bind(&account.account_id)
        .bind(&account.identity_hint)
        .bind(enum_to_str(&account.state)?)
        .bind(to_rfc_opt(account.last_validated_at))
        .bind(to_rfc(account.created_at))
        .bind(to_rfc(account.updated_at))
        .execute(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db_err) if db_err.is_unique_violation() => {
                DomainError::Conflict("an account with this identity already exists for the source".into())
            }
            other => db(other),
        })?;
        Ok(())
    }

    async fn create_account_with_secret(
        &self,
        account: &SourceAccount,
        secret: &EncryptedAccountSecret,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "INSERT INTO source_accounts (id, person_id, source_id, account_id, identity_hint, state,
                last_validated_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(account.id.as_str())
        .bind(account.person_id.as_str())
        .bind(account.source_id.as_str())
        .bind(&account.account_id)
        .bind(&account.identity_hint)
        .bind(enum_to_str(&account.state)?)
        .bind(to_rfc_opt(account.last_validated_at))
        .bind(to_rfc(account.created_at))
        .bind(to_rfc(account.updated_at))
        .execute(&mut *tx)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db_err) if db_err.is_unique_violation() => {
                DomainError::Conflict("an account with this identity already exists for the source".into())
            }
            other => db(other),
        })?;
        sqlx::query(
            "INSERT INTO account_secrets (account_id, ciphertext, nonce, key_version, updated_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(account.id.as_str())
        .bind(&secret.ciphertext)
        .bind(&secret.nonce)
        .bind(&secret.key_version)
        .bind(to_rfc(account.updated_at))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn get_account_secret(
        &self,
        person: &PersonId,
        id: &AccountId,
    ) -> Result<Option<EncryptedAccountSecret>, DomainError> {
        let row = sqlx::query(
            "SELECT s.ciphertext, s.nonce, s.key_version
             FROM account_secrets s
             JOIN source_accounts a ON a.id = s.account_id
             WHERE s.account_id = ? AND a.person_id = ?",
        )
        .bind(id.as_str())
        .bind(person.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(EncryptedAccountSecret {
            ciphertext: row.try_get("ciphertext").map_err(db)?,
            nonce: row.try_get("nonce").map_err(db)?,
            key_version: row.try_get("key_version").map_err(db)?,
        }))
    }

    async fn replace_account_secret(
        &self,
        person: &PersonId,
        id: &AccountId,
        secret: &EncryptedAccountSecret,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query(
            "UPDATE account_secrets SET ciphertext = ?, nonce = ?, key_version = ?, updated_at = ?
             WHERE account_id = ?
               AND account_id IN (SELECT id FROM source_accounts WHERE person_id = ?)",
        )
        .bind(&secret.ciphertext)
        .bind(&secret.nonce)
        .bind(&secret.key_version)
        .bind(to_rfc(now))
        .bind(id.as_str())
        .bind(person.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() == 1)
    }

    async fn get_source_app(&self, source_id: &SourceId) -> Result<Option<SourceApp>, DomainError> {
        let row = sqlx::query("SELECT * FROM source_apps WHERE source_id = ?")
            .bind(source_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        let ciphertext: Option<Vec<u8>> = row.try_get("secret_ciphertext").map_err(db)?;
        let nonce: Option<Vec<u8>> = row.try_get("secret_nonce").map_err(db)?;
        let key_version: Option<String> = row.try_get("secret_key_version").map_err(db)?;
        let reference: Option<String> = row.try_get("permission_reference").map_err(db)?;
        let granted_on: Option<String> = row.try_get("permission_granted_on").map_err(db)?;
        Ok(Some(SourceApp {
            source_id: source_id.clone(),
            client_id: row.try_get("client_id").map_err(db)?,
            client_secret: match (ciphertext, nonce, key_version) {
                (Some(ciphertext), Some(nonce), Some(key_version)) => {
                    Some(EncryptedAccountSecret {
                        ciphertext,
                        nonce,
                        key_version,
                    })
                }
                _ => None,
            },
            permission: match (reference, granted_on) {
                (Some(reference), Some(day)) => Some(WrittenPermission {
                    reference,
                    granted_on: time::Date::parse(&day, &Iso8601::DATE)
                        .map_err(|e| storage(format!("invalid permission date: {e}")))?,
                }),
                _ => None,
            },
        }))
    }

    async fn put_source_app(
        &self,
        app: &SourceApp,
        actor: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        let granted_on = app
            .permission
            .as_ref()
            .map(|permission| permission.granted_on.format(&Iso8601::DATE))
            .transpose()
            .map_err(|e| storage(format!("invalid permission date: {e}")))?;
        sqlx::query(
            "INSERT OR REPLACE INTO source_apps (source_id, client_id, secret_ciphertext,
                secret_nonce, secret_key_version, permission_reference, permission_granted_on,
                updated_by, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(app.source_id.as_str())
        .bind(&app.client_id)
        .bind(app.client_secret.as_ref().map(|s| &s.ciphertext))
        .bind(app.client_secret.as_ref().map(|s| &s.nonce))
        .bind(app.client_secret.as_ref().map(|s| &s.key_version))
        .bind(app.permission.as_ref().map(|p| &p.reference))
        .bind(granted_on)
        .bind(actor.as_str())
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn list_accounts(&self, person: &PersonId) -> Result<Vec<SourceAccount>, DomainError> {
        let rows = sqlx::query(
            "SELECT * FROM source_accounts WHERE person_id = ? ORDER BY created_at DESC",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.iter().map(account_from_row).collect()
    }

    async fn get_account(
        &self,
        person: &PersonId,
        id: &AccountId,
    ) -> Result<Option<SourceAccount>, DomainError> {
        let row = sqlx::query("SELECT * FROM source_accounts WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(account_from_row).transpose()
    }

    async fn update_account(&self, account: &SourceAccount) -> Result<(), DomainError> {
        let result = sqlx::query(
            "UPDATE source_accounts SET identity_hint = ?, state = ?, last_validated_at = ?, updated_at = ?
             WHERE id = ? AND person_id = ?",
        )
        .bind(&account.identity_hint)
        .bind(enum_to_str(&account.state)?)
        .bind(to_rfc_opt(account.last_validated_at))
        .bind(to_rfc(account.updated_at))
        .bind(account.id.as_str())
        .bind(account.person_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if result.rows_affected() == 0 {
            return Err(DomainError::NotFound);
        }
        Ok(())
    }

    async fn revoke_account(
        &self,
        person: &PersonId,
        id: &AccountId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let mut tx = self.begin().await?;
        let exists = sqlx::query("SELECT 1 FROM source_accounts WHERE id = ? AND person_id = ?")
            .bind(id.as_str())
            .bind(person.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        if exists.is_none() {
            return Ok(false);
        }
        sqlx::query("UPDATE source_accounts SET state = 'revoked', updated_at = ? WHERE id = ? AND person_id = ?")
            .bind(to_rfc(now))
            .bind(id.as_str())
            .bind(person.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query("DELETE FROM account_secrets WHERE account_id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        // Private account-scoped cache is removed with the account; public
        // observations and the person's favorites are kept.
        sqlx::query("DELETE FROM listings WHERE scope_id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }

    async fn paapeos_person(&self, name: &str) -> Result<Option<PersonId>, DomainError> {
        sqlx::query("SELECT person_id FROM paapeos_people WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .map(|row| PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?))
            .transpose()
    }

    async fn link_paapeos_person(
        &self,
        name: &str,
        person: &PersonId,
        provisional: &PersonId,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "INSERT INTO paapeos_people (name, person_id, linked_at) VALUES (?, ?, ?)
             ON CONFLICT (name) DO UPDATE SET person_id = excluded.person_id, linked_at = excluded.linked_at",
        )
        .bind(name)
        .bind(person.as_str())
        .bind(to_rfc(now))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        // Accounts stay: their secrets are sealed for the profile that made
        // them. A favorite the profile already has is not written twice.
        for sql in [
            "UPDATE OR IGNORE favorites SET person_id = ? WHERE person_id = ?",
            "UPDATE collections SET person_id = ? WHERE person_id = ?",
            "UPDATE collection_items SET person_id = ? WHERE person_id = ?",
            "UPDATE watches SET person_id = ? WHERE person_id = ?",
            "UPDATE watch_occurrences SET person_id = ? WHERE person_id = ?",
            "UPDATE outbox SET owner_person_id = ? WHERE owner_person_id = ?",
            "UPDATE search_runs SET person_id = ? WHERE person_id = ?",
            "UPDATE search_history SET person_id = ? WHERE person_id = ?",
            "UPDATE saved_searches SET person_id = ? WHERE person_id = ?",
        ] {
            sqlx::query(sql)
                .bind(person.as_str())
                .bind(provisional.as_str())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        sqlx::query("DELETE FROM favorites WHERE person_id = ?")
            .bind(provisional.as_str())
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        crate::devices::move_devices(&mut tx, person, provisional).await?;
        crate::requests::move_requests(&mut tx, person, provisional).await?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    async fn create_token(&self, record: &TokenRecord) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO tokens (id, person_id, label, token_hash, scopes_json, created_at, last_used_at, revoked_at, kind, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?)",
        )
        .bind(record.id.as_str())
        .bind(record.person_id.as_str())
        .bind(&record.label)
        .bind(&record.token_hash)
        .bind(to_json(&record.scopes)?)
        .bind(to_rfc(record.created_at))
        .bind(enum_to_str(&record.kind)?)
        .bind(to_rfc_opt(record.expires_at))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn find_token_by_hash(&self, hash: &str) -> Result<Option<TokenRecord>, DomainError> {
        let row = sqlx::query("SELECT * FROM tokens WHERE token_hash = ?")
            .bind(hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        row.as_ref().map(token_from_row).transpose()
    }

    async fn list_tokens(&self, person: &PersonId) -> Result<Vec<TokenRecord>, DomainError> {
        let rows = sqlx::query("SELECT * FROM tokens WHERE person_id = ? ORDER BY created_at DESC")
            .bind(person.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter().map(token_from_row).collect()
    }

    async fn revoke_token(
        &self,
        person: &PersonId,
        id: &TokenId,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let result = sqlx::query(
            "UPDATE tokens SET revoked_at = ? WHERE id = ? AND person_id = ? AND revoked_at IS NULL",
        )
        .bind(to_rfc(now))
        .bind(id.as_str())
        .bind(person.as_str())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() > 0)
    }

    async fn touch_token(&self, id: &TokenId, now: OffsetDateTime) -> Result<(), DomainError> {
        sqlx::query("UPDATE tokens SET last_used_at = ? WHERE id = ?")
            .bind(to_rfc(now))
            .bind(id.as_str())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn get_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
    ) -> Result<Option<IdempotencyRecord>, DomainError> {
        let row = sqlx::query(
            "SELECT * FROM idempotency WHERE person_id = ? AND operation = ? AND key = ?",
        )
        .bind(person.as_str())
        .bind(operation)
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(IdempotencyRecord {
            request_hash: row.try_get::<String, _>("request_hash").map_err(db)?,
            status_code: row.try_get::<i64, _>("status_code").map_err(db)? as u16,
            response_json: row.try_get::<String, _>("response_json").map_err(db)?,
        }))
    }

    async fn claim_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
        request_hash: &str,
        now: OffsetDateTime,
    ) -> Result<bool, DomainError> {
        let written = sqlx::query(
            "INSERT OR IGNORE INTO idempotency (person_id, operation, key, request_hash, status_code, response_json, created_at)
             VALUES (?, ?, ?, ?, 0, '', ?)",
        )
        .bind(person.as_str())
        .bind(operation)
        .bind(key)
        .bind(request_hash)
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(written.rows_affected() > 0)
    }

    async fn release_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "DELETE FROM idempotency
             WHERE person_id = ? AND operation = ? AND key = ? AND status_code = 0",
        )
        .bind(person.as_str())
        .bind(operation)
        .bind(key)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn put_idempotency(
        &self,
        person: &PersonId,
        operation: &str,
        key: &str,
        record: &IdempotencyRecord,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO idempotency (person_id, operation, key, request_hash, status_code, response_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (person_id, operation, key) DO UPDATE SET
                status_code = excluded.status_code, response_json = excluded.response_json
             WHERE idempotency.status_code = 0",
        )
        .bind(person.as_str())
        .bind(operation)
        .bind(key)
        .bind(&record.request_hash)
        .bind(i64::from(record.status_code))
        .bind(&record.response_json)
        .bind(to_rfc(now))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn append_audit(&self, entry: &AuditEntry) -> Result<(), DomainError> {
        sqlx::query(
            "INSERT INTO audit_log (id, actor, operation, target, result, correlation_id, created_at,
                person_id, agent, source_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(entry.id.as_str())
        .bind(&entry.actor)
        .bind(&entry.operation)
        .bind(&entry.target)
        .bind(&entry.result)
        .bind(&entry.correlation_id)
        .bind(to_rfc(entry.created_at))
        .bind(entry.person_id.as_ref().map(PersonId::as_str))
        .bind(&entry.agent)
        .bind(entry.source_id.as_ref().map(SourceId::as_str))
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn list_audit(&self, limit: u16) -> Result<Vec<AuditEntry>, DomainError> {
        let rows =
            sqlx::query("SELECT * FROM audit_log ORDER BY created_at DESC, rowid DESC LIMIT ?")
                .bind(i64::from(limit.clamp(1, 1000)))
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        rows.iter().map(audit_from_row).collect()
    }

    async fn export_person(&self, person: &PersonId) -> Result<serde_json::Value, DomainError> {
        let favorites: Vec<Favorite> = {
            let rows =
                sqlx::query("SELECT * FROM favorites WHERE person_id = ? ORDER BY created_at ASC")
                    .bind(person.as_str())
                    .fetch_all(&self.pool)
                    .await
                    .map_err(db)?;
            let mut out = Vec::new();
            for row in &rows {
                out.push(Favorite {
                    id: FavoriteId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
                    person_id: person.clone(),
                    listing_id: ListingId::parse(
                        row.try_get::<String, _>("listing_id").map_err(db)?,
                    )?,
                    note: row.try_get::<Option<String>, _>("note").map_err(db)?,
                    created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
                });
            }
            out
        };
        let collections: Vec<Collection> = {
            let rows = sqlx::query(
                "SELECT * FROM collections WHERE person_id = ? ORDER BY created_at ASC",
            )
            .bind(person.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
            rows.iter()
                .map(collection_from_row)
                .collect::<Result<_, _>>()?
        };
        let collection_items: Vec<serde_json::Value> = sqlx::query(
            "SELECT collection_id, listing_id, added_at FROM collection_items WHERE person_id = ? ORDER BY added_at ASC",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|row| {
            Ok(serde_json::json!({
                "collection_id": row.try_get::<String, _>("collection_id").map_err(db)?,
                "listing_id": row.try_get::<String, _>("listing_id").map_err(db)?,
                "added_at": row.try_get::<String, _>("added_at").map_err(db)?,
            }))
        })
        .collect::<Result<_, DomainError>>()?;
        let watches = self.list_watches(person).await?;
        // What is of somebody else is not the person's to take away.
        let mut alerts = self.list_alerts(person, false, 500).await?;
        for card in alerts.iter_mut().filter_map(|alert| alert.card.as_mut()) {
            card.seller = None;
        }
        let mut requests = Vec::new();
        for request in self.requests(person, &[], 500).await? {
            let content = request.body.map(|body| RequestContent {
                seller: None,
                ..body.content
            });
            requests.push(serde_json::json!({
                "id": request.id,
                "kind": request.kind,
                "state": request.state,
                "source_id": request.source_id,
                "listing_id": request.listing_id,
                "total": request.total,
                "asked_by": request.agent_name,
                "created_at": to_rfc(request.created_at),
                "decided_at": to_rfc_opt(request.decided_at),
                "content": content,
            }));
        }
        let rules = self.request_rules(person).await?;
        let limits = rules.limits_at(OffsetDateTime::now_utc());
        let activity = self
            .list_activity(
                person,
                &ActivityQuery {
                    limit: 1000,
                    ..ActivityQuery::default()
                },
            )
            .await?;
        let search_history = self.list_search_history(person, 500).await?;
        let saved_rows =
            sqlx::query("SELECT * FROM saved_searches WHERE person_id = ? ORDER BY created_at ASC")
                .bind(person.as_str())
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        let saved_searches = saved_rows
            .iter()
            .map(saved_search_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        let runs = sqlx::query(
            "SELECT id, request_json, state, created_at, finished_at FROM search_runs WHERE person_id = ? ORDER BY created_at DESC LIMIT 500",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|row| {
            Ok(serde_json::json!({
                "id": row.try_get::<String, _>("id").map_err(db)?,
                "request": from_json::<SearchRequest>(&row.try_get::<String, _>("request_json").map_err(db)?)?,
                "state": row.try_get::<String, _>("state").map_err(db)?,
                "created_at": row.try_get::<String, _>("created_at").map_err(db)?,
                "finished_at": row.try_get::<Option<String>, _>("finished_at").map_err(db)?,
            }))
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
        let accounts = sqlx::query(
            "SELECT id, source_id, account_id, identity_hint, state, last_validated_at, created_at, updated_at
             FROM source_accounts WHERE person_id = ? ORDER BY created_at ASC",
        )
        .bind(person.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|row| {
            Ok(serde_json::json!({
                "id": row.try_get::<String, _>("id").map_err(db)?,
                "source_id": row.try_get::<String, _>("source_id").map_err(db)?,
                "account_id": row.try_get::<String, _>("account_id").map_err(db)?,
                "identity_hint": row.try_get::<Option<String>, _>("identity_hint").map_err(db)?,
                "state": row.try_get::<String, _>("state").map_err(db)?,
                "last_validated_at": row.try_get::<Option<String>, _>("last_validated_at").map_err(db)?,
                "created_at": row.try_get::<String, _>("created_at").map_err(db)?,
                "updated_at": row.try_get::<String, _>("updated_at").map_err(db)?,
            }))
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
        let drafts: Vec<_> = self
            .drafts(person)
            .await?
            .into_iter()
            .map(|draft| {
                serde_json::json!({
                    "id": draft.id,
                    "begun_by": draft.agent_name,
                    "created_at": to_rfc(draft.created_at),
                    "updated_at": to_rfc(draft.updated_at),
                    "photos": draft.photos,
                    "content": draft.body,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "schema_version": 1,
            "person_id": person.as_str(),
            "exported_at": to_rfc(OffsetDateTime::now_utc()),
            "favorites": favorites,
            "collections": collections,
            "collection_items": collection_items,
            "watches": watches,
            "alerts": alerts,
            "search_history": search_history,
            "saved_searches": saved_searches,
            "search_runs": runs,
            "accounts": accounts,
            "requests": requests,
            "sale_drafts": drafts,
            "limits": limits,
            "activity": activity,
        }))
    }
}

// The store may not depend on shopper-sources, so the circuit threshold the
// domain policy uses is repeated here as a constant from ADR 0005.
fn shopper_sources_circuit_open(consecutive_failures: u32) -> bool {
    consecutive_failures >= 3
}

async fn upsert_source_status(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    search_id: &SearchId,
    status: &SourceStatus,
) -> Result<(), DomainError> {
    sqlx::query(
        "INSERT INTO source_run_status (search_id, source_id, status, count, error_code, message,
            latency_ms, started_at, finished_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(search_id, source_id) DO UPDATE SET
            status = excluded.status, count = excluded.count, error_code = excluded.error_code,
            message = excluded.message, latency_ms = excluded.latency_ms,
            started_at = excluded.started_at, finished_at = excluded.finished_at",
    )
    .bind(search_id.as_str())
    .bind(status.source_id.as_str())
    .bind(enum_to_str(&status.status)?)
    .bind(i64::from(status.count))
    .bind(status.error_code.map(|c| c.as_str().to_owned()))
    .bind(&status.message)
    .bind(status.latency_ms.map(|v| v as i64))
    .bind(to_rfc_opt(status.started_at))
    .bind(to_rfc_opt(status.finished_at))
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

fn health_from_row(row: &SqliteRow) -> Result<SourceHealth, DomainError> {
    let error_code = row
        .try_get::<Option<String>, _>("last_error_code")
        .map_err(db)?
        .map(|text| enum_from_str::<ErrorCode>(&text))
        .transpose()?;
    Ok(SourceHealth {
        source_id: SourceId::parse(row.try_get::<String, _>("source_id").map_err(db)?)?,
        operation: enum_from_str(&row.try_get::<String, _>("operation").map_err(db)?)?,
        state: enum_from_str(&row.try_get::<String, _>("state").map_err(db)?)?,
        last_success_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_success_at")
                .map_err(db)?,
        )?,
        last_attempt_at: from_rfc_opt(
            row.try_get::<Option<String>, _>("last_attempt_at")
                .map_err(db)?,
        )?,
        consecutive_failures: row.try_get::<i64, _>("consecutive_failures").map_err(db)? as u32,
        circuit_open_until: from_rfc_opt(
            row.try_get::<Option<String>, _>("circuit_open_until")
                .map_err(db)?,
        )?,
        last_error_code: error_code,
        message: row.try_get::<Option<String>, _>("message").map_err(db)?,
    })
}

fn saved_search_from_row(row: &SqliteRow) -> Result<SavedSearch, DomainError> {
    Ok(SavedSearch {
        id: SavedSearchId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        title: row.try_get::<String, _>("title").map_err(db)?,
        request: from_json(&row.try_get::<String, _>("request_json").map_err(db)?)?,
        paused: row.try_get::<i64, _>("paused").map_err(db)? != 0,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        updated_at: from_rfc(&row.try_get::<String, _>("updated_at").map_err(db)?)?,
    })
}

fn collection_from_row(row: &SqliteRow) -> Result<Collection, DomainError> {
    Ok(Collection {
        id: CollectionId::parse(row.try_get::<String, _>("id").map_err(db)?)?,
        person_id: PersonId::parse(row.try_get::<String, _>("person_id").map_err(db)?)?,
        title: row.try_get::<String, _>("title").map_err(db)?,
        created_at: from_rfc(&row.try_get::<String, _>("created_at").map_err(db)?)?,
        updated_at: from_rfc(&row.try_get::<String, _>("updated_at").map_err(db)?)?,
    })
}

// Keep these imports used when compiling feature-light builds.
#[allow(dead_code)]
fn _type_anchors(
    _: AccountState,
    _: Availability,
    _: Condition,
    _: SourceRunState,
    _: PriceKind,
    _: Scope,
) {
}
