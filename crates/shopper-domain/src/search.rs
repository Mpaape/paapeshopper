//! Search requests, filters, states and result shapes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::{DomainError, ErrorCode, SourceError};
use crate::ids::{ListingId, PersonId, SearchId, SourceId};
use crate::listing::{
    Availability, Condition, FieldProvenance, Location, PriceKind, Seller, Shipping,
};
use crate::money::{Currency, Installments, Money};
use crate::normalize::matching_key;
use crate::validated_url::ValidatedUrl;

pub const MAX_QUERY_CHARS: usize = 256;
pub const DEFAULT_LIMIT: u16 = 25;
pub const MAX_LIMIT: u16 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocationFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_km: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
}

impl LocationFilter {
    pub fn is_empty(&self) -> bool {
        self.city.is_none()
            && self.state.is_none()
            && self.radius_km.is_none()
            && self.postal_code.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<LocationFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sellers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
}

impl SearchFilters {
    pub fn is_empty(&self) -> bool {
        self.min_price.is_none()
            && self.max_price.is_none()
            && self.conditions.is_empty()
            && self.categories.is_empty()
            && self.location.as_ref().is_none_or(LocationFilter::is_empty)
            && self.sellers.is_empty()
            && self.currency.is_none()
    }

    pub fn normalised(mut self) -> Self {
        if let Some(location) = self.location.take() {
            self.location = (!location.is_empty()).then_some(location);
        }
        let mut conditions = Vec::new();
        for condition in self.conditions {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
        self.conditions = conditions;
        let mut categories = Vec::new();
        for category in self.categories {
            let clean = category.trim().to_owned();
            if !clean.is_empty() && !categories.contains(&clean) {
                categories.push(clean);
            }
        }
        self.categories = categories;
        let mut sellers = Vec::new();
        for seller in self.sellers {
            let clean = seller.trim().to_owned();
            if !clean.is_empty() && !sellers.contains(&clean) {
                sellers.push(clean);
            }
        }
        self.sellers = sellers;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Relevance,
    PriceAsc,
    PriceDesc,
    Newest,
    DistanceAsc,
}

impl SortOrder {
    pub fn parse(value: &str) -> Result<Self, DomainError> {
        match value {
            "relevance" => Ok(Self::Relevance),
            "price_asc" => Ok(Self::PriceAsc),
            "price_desc" => Ok(Self::PriceDesc),
            "newest" => Ok(Self::Newest),
            "distance_asc" => Ok(Self::DistanceAsc),
            other => Err(DomainError::invalid(format!("unknown order '{other}'"))),
        }
    }
}

/// The request as the person wrote it, validated and canonicalised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchRequest {
    pub query: String,
    #[serde(default)]
    pub sources: Vec<SourceId>,
    #[serde(default)]
    pub filters: SearchFilters,
    #[serde(default)]
    pub order: SortOrder,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

impl SearchRequest {
    pub fn validated(mut self) -> Result<Self, DomainError> {
        self.query = self.query.split_whitespace().collect::<Vec<_>>().join(" ");
        let query_chars = self.query.chars().count();
        if query_chars == 0 {
            return Err(DomainError::invalid("query must not be empty"));
        }
        if query_chars > MAX_QUERY_CHARS {
            return Err(DomainError::invalid(format!(
                "query must have at most {MAX_QUERY_CHARS} characters"
            )));
        }
        let mut seen = Vec::new();
        for source in std::mem::take(&mut self.sources) {
            if !seen.contains(&source) {
                seen.push(source);
            }
        }
        self.sources = seen;
        self.filters = self.filters.normalised();
        if let Some(limit) = self.limit {
            if !(1..=MAX_LIMIT).contains(&limit) {
                return Err(DomainError::invalid(format!(
                    "limit must be between 1 and {MAX_LIMIT}"
                )));
            }
        }
        if let (Some(min), Some(max)) = (&self.filters.min_price, &self.filters.max_price) {
            if min.currency() != max.currency() {
                return Err(DomainError::invalid(
                    "min_price and max_price must use the same currency",
                ));
            }
            if min.minor_units() > max.minor_units() {
                return Err(DomainError::invalid(
                    "min_price cannot be greater than max_price",
                ));
            }
        }
        if let Some(currency) = &self.filters.currency {
            for bound in [&self.filters.min_price, &self.filters.max_price]
                .into_iter()
                .flatten()
            {
                if bound.currency() != currency {
                    return Err(DomainError::invalid(
                        "price bounds must use the reference currency",
                    ));
                }
            }
        }
        if let Some(location) = &self.filters.location {
            if let Some(radius) = location.radius_km {
                if !(1..=1000).contains(&radius) {
                    return Err(DomainError::invalid("radius_km must be between 1 and 1000"));
                }
            }
        }
        for category in &self.filters.categories {
            if category.chars().count() > 120 {
                return Err(DomainError::invalid("category is too long"));
            }
        }
        for seller in &self.filters.sellers {
            if seller.chars().count() > 120 {
                return Err(DomainError::invalid("seller filter is too long"));
            }
        }
        Ok(self)
    }

    pub fn effective_limit(&self) -> u16 {
        self.limit.unwrap_or(DEFAULT_LIMIT)
    }

    /// Stable key of this ask, used for cache lookup and watch baselines.
    pub fn canonical_key(&self) -> String {
        let mut clone = self.clone();
        clone.query = matching_key(&clone.query);
        serde_json::to_string(&clone).unwrap_or_else(|_| clone.query.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchState {
    Queued,
    Running,
    Partial,
    Complete,
    Failed,
    Cancelled,
}

impl SearchState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Partial | Self::Complete | Self::Failed | Self::Cancelled
        )
    }
}

/// Per-source status shown during and after a search. Failures carry the
/// PRD error code; they are never collapsed into "zero results".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRunState {
    Pending,
    Running,
    Ok,
    UnsupportedOperation,
    UnsupportedFilter,
    AuthRequired,
    AuthExpired,
    ChallengeRequired,
    PolicyBlocked,
    RateLimited,
    UpstreamTimeout,
    UpstreamUnavailable,
    SelectorDrift,
    InvalidPayload,
    InvalidListing,
    NotFoundConfirmed,
    Cancelled,
    InternalError,
}

impl SourceRunState {
    pub fn from_error_code(code: ErrorCode) -> Self {
        match code {
            ErrorCode::UnsupportedOperation => Self::UnsupportedOperation,
            ErrorCode::UnsupportedFilter => Self::UnsupportedFilter,
            ErrorCode::AuthRequired => Self::AuthRequired,
            ErrorCode::AuthExpired => Self::AuthExpired,
            ErrorCode::ChallengeRequired => Self::ChallengeRequired,
            ErrorCode::PolicyBlocked => Self::PolicyBlocked,
            ErrorCode::RateLimited | ErrorCode::TooManyRequests => Self::RateLimited,
            ErrorCode::UpstreamTimeout => Self::UpstreamTimeout,
            ErrorCode::UpstreamUnavailable => Self::UpstreamUnavailable,
            ErrorCode::SelectorDrift => Self::SelectorDrift,
            ErrorCode::InvalidPayload => Self::InvalidPayload,
            ErrorCode::InvalidListing => Self::InvalidListing,
            ErrorCode::NotFoundConfirmed | ErrorCode::NotFound => Self::NotFoundConfirmed,
            ErrorCode::Cancelled => Self::Cancelled,
            _ => Self::InternalError,
        }
    }

    /// True for states that mean the source answered structurally (including
    /// a confirmed empty answer).
    pub fn is_ok(self) -> bool {
        self == Self::Ok
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStatus {
    pub source_id: SourceId,
    pub status: SourceRunState,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<OffsetDateTime>,
}

impl SourceStatus {
    /// How the message begins when a store that failed several times was not
    /// asked in this search.
    pub const LEFT_ALONE: &str = "circuit open";

    /// It was not asked: nothing is known of how it is now.
    pub fn was_left_alone(&self) -> bool {
        self.message
            .as_deref()
            .is_some_and(|message| message.starts_with(Self::LEFT_ALONE))
    }

    pub fn pending(source_id: SourceId) -> Self {
        Self {
            source_id,
            status: SourceRunState::Pending,
            count: 0,
            error_code: None,
            message: None,
            latency_ms: None,
            started_at: None,
            finished_at: None,
        }
    }

    pub fn from_error(source_id: SourceId, error: &SourceError) -> Self {
        Self {
            source_id,
            status: SourceRunState::from_error_code(error.code),
            count: 0,
            error_code: Some(error.code),
            message: Some(error.message.clone()),
            latency_ms: None,
            started_at: None,
            finished_at: None,
        }
    }
}

/// A listing as shown in search results and lists, built from its latest
/// observation and current offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingCard {
    pub listing_id: ListingId,
    pub source_id: SourceId,
    pub native_id: String,
    pub title: String,
    pub url: ValidatedUrl,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Money>,
    pub price_kind: PriceKind,
    /// The price before a reduction, only when the origin prints one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_price: Option<Money>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping: Option<Shipping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installments: Option<Installments>,
    pub condition: Condition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_raw: Option<String>,
    pub availability: Availability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<ValidatedUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seller: Option<Seller>,
    /// The code printed on the product; the same in every store that sells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<OffsetDateTime>,
    pub observed_at: OffsetDateTime,
    pub first_seen_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime,
    pub stale: bool,
    /// Rating, sales, official store and advertisement, as the origin prints
    /// them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stated: BTreeMap<String, String>,
}

impl ListingCard {
    /// Whole percentage of the reduction the origin states, rounded down.
    /// `None` without a stated previous price above the current one.
    pub fn discount_percent(&self) -> Option<u8> {
        let (price, previous) = (self.price.as_ref()?, self.previous_price.as_ref()?);
        if price.currency() != previous.currency() || previous.minor_units() <= price.minor_units()
        {
            return None;
        }
        let saved = i128::from(previous.minor_units() - price.minor_units());
        let percent = saved * 100 / i128::from(previous.minor_units());
        (percent >= 1).then(|| u8::try_from(percent).unwrap_or(100))
    }
}

/// Everything the detail view and `get_listing` need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingDetail {
    pub card: ListingCard,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gallery: Vec<ValidatedUrl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<FieldProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extractor_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<OffsetDateTime>,
}

/// What a stored search run knows about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRun {
    pub id: SearchId,
    pub person_id: PersonId,
    pub request: SearchRequest,
    pub state: SearchState,
    pub created_at: OffsetDateTime,
    pub deadline_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub excluded: BTreeMap<String, u32>,
    #[serde(default)]
    pub applied_filters: Vec<String>,
    #[serde(default)]
    pub unsupported_filters: Vec<String>,
}

/// One page of a search run, with per-source progress and filter honesty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub search_id: SearchId,
    pub status: SearchState,
    pub items: Vec<ListingCard>,
    pub sources: Vec<SourceStatus>,
    #[serde(default)]
    pub applied_filters: Vec<String>,
    #[serde(default)]
    pub unsupported_filters: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub excluded: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub total: u32,
    #[serde(default)]
    pub partial: bool,
}

/// Reason counters for items excluded by local filters.
pub mod exclusion {
    pub const UNKNOWN_PRICE: &str = "excluded_unknown_price";
    pub const PRICE_OUT_OF_RANGE: &str = "excluded_price_out_of_range";
    pub const UNKNOWN_CONDITION: &str = "excluded_unknown_condition";
    pub const CONDITION_MISMATCH: &str = "excluded_condition_mismatch";
    pub const UNCONFIRMED_LOCATION: &str = "excluded_unconfirmed_location";
    pub const LOCATION_MISMATCH: &str = "excluded_location_mismatch";
    pub const UNCONFIRMED_CATEGORY: &str = "excluded_unconfirmed_category";
    pub const CATEGORY_MISMATCH: &str = "excluded_category_mismatch";
    pub const UNCONFIRMED_SELLER: &str = "excluded_unconfirmed_seller";
    pub const SELLER_MISMATCH: &str = "excluded_seller_mismatch";
    /// None of the words of the search is in the listing.
    pub const OTHER_WORDS: &str = "excluded_other_words";
    pub const INVALID_LISTING: &str = "excluded_invalid_listing";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brl(cents: i64) -> Money {
        Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
    }

    #[test]
    fn request_validation_normalises_and_checks_bounds() {
        let request = SearchRequest {
            query: "  snes   original ".into(),
            sources: vec![
                SourceId::parse("loja-exemplo").unwrap(),
                SourceId::parse("loja-exemplo").unwrap(),
            ],
            filters: SearchFilters {
                min_price: Some(brl(100)),
                max_price: Some(brl(25000)),
                conditions: vec![Condition::Used, Condition::Used],
                ..Default::default()
            },
            order: SortOrder::Relevance,
            limit: Some(25),
        }
        .validated()
        .unwrap();
        assert_eq!(request.query, "snes original");
        assert_eq!(request.sources.len(), 1);
        assert_eq!(request.filters.conditions, vec![Condition::Used]);

        assert!(SearchRequest {
            query: "   ".into(),
            ..Default::default()
        }
        .validated()
        .is_err());

        let mut bad = request.clone();
        bad.filters.min_price = Some(brl(30000));
        assert!(bad.validated().is_err());

        let mut bad = request.clone();
        bad.limit = Some(0);
        assert!(bad.validated().is_err());

        let mut usd = request.clone();
        usd.filters.min_price = Some(Money::new(Currency::parse("USD").unwrap(), 100).unwrap());
        usd.filters.max_price = Some(brl(25000));
        assert!(usd.validated().is_err());
    }

    #[test]
    fn limits_default_and_maximum() {
        let request = SearchRequest {
            query: "snes".into(),
            ..Default::default()
        }
        .validated()
        .unwrap();
        assert_eq!(request.effective_limit(), DEFAULT_LIMIT);
        let mut too_many = request;
        too_many.limit = Some(MAX_LIMIT + 1);
        assert!(too_many.validated().is_err());
    }
}
