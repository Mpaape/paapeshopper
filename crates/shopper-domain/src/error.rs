use serde::{Deserialize, Serialize};

/// Stable machine-readable codes. The source typology follows section 13.3 of
/// the PRD; API and MCP add their own codes without inventing synonyms for the
/// source ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // Source and extraction typology (PRD 13.3)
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
    // Request, authorization and API codes
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    IdempotencyConflict,
    InvalidCursor,
    InvalidManifest,
    UnsupportedLocale,
    UnsupportedCurrency,
    PayloadTooLarge,
    TooManyRequests,
    // What an agent asks of a person (ADR 0013)
    DuplicateRequest,
    LimitExceeded,
    OutsideHours,
    PersonalDataInText,
    NotAllowedByStore,
    RequestsStopped,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedOperation => "unsupported_operation",
            Self::UnsupportedFilter => "unsupported_filter",
            Self::AuthRequired => "auth_required",
            Self::AuthExpired => "auth_expired",
            Self::ChallengeRequired => "challenge_required",
            Self::PolicyBlocked => "policy_blocked",
            Self::RateLimited => "rate_limited",
            Self::UpstreamTimeout => "upstream_timeout",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::SelectorDrift => "selector_drift",
            Self::InvalidPayload => "invalid_payload",
            Self::InvalidListing => "invalid_listing",
            Self::NotFoundConfirmed => "not_found_confirmed",
            Self::Cancelled => "cancelled",
            Self::InternalError => "internal_error",
            Self::InvalidRequest => "invalid_request",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::IdempotencyConflict => "idempotency_conflict",
            Self::InvalidCursor => "invalid_cursor",
            Self::InvalidManifest => "invalid_manifest",
            Self::UnsupportedLocale => "unsupported_locale",
            Self::UnsupportedCurrency => "unsupported_currency",
            Self::PayloadTooLarge => "payload_too_large",
            Self::TooManyRequests => "too_many_requests",
            Self::DuplicateRequest => "duplicate_request",
            Self::LimitExceeded => "limit_exceeded",
            Self::OutsideHours => "outside_hours",
            Self::PersonalDataInText => "personal_data_in_text",
            Self::NotAllowedByStore => "not_allowed_by_store",
            Self::RequestsStopped => "requests_stopped",
        }
    }

    /// Only transient failures may be retried automatically.
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::UpstreamTimeout | Self::UpstreamUnavailable
        )
    }

    /// Errors that pause the operation and ask for a person instead of retrying.
    pub fn requires_intervention(self) -> bool {
        matches!(
            self,
            Self::AuthRequired | Self::AuthExpired | Self::ChallengeRequired | Self::PolicyBlocked
        )
    }

    /// HTTP status used by the REST API for this code when it is returned at
    /// the top level of a request.
    pub fn http_status(self) -> u16 {
        match self {
            Self::InvalidRequest
            | Self::InvalidCursor
            | Self::UnsupportedFilter
            | Self::UnsupportedLocale
            | Self::UnsupportedCurrency
            | Self::InvalidManifest => 400,
            Self::Unauthorized | Self::AuthRequired | Self::AuthExpired => 401,
            Self::Forbidden
            | Self::PolicyBlocked
            | Self::LimitExceeded
            | Self::OutsideHours
            | Self::NotAllowedByStore
            | Self::RequestsStopped => 403,
            Self::NotFound | Self::NotFoundConfirmed => 404,
            Self::Conflict | Self::IdempotencyConflict | Self::DuplicateRequest => 409,
            Self::RateLimited | Self::TooManyRequests => 429,
            Self::PayloadTooLarge => 413,
            Self::UnsupportedOperation | Self::PersonalDataInText => 422,
            Self::UpstreamTimeout => 504,
            Self::UpstreamUnavailable => 503,
            Self::ChallengeRequired => 409,
            Self::SelectorDrift | Self::InvalidPayload | Self::InvalidListing | Self::Cancelled => {
                422
            }
            Self::InternalError => 500,
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A typed source error. Messages are safe to show: no secrets, no raw
/// upstream bodies, no query strings with credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct SourceError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

impl SourceError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after_seconds: None,
        }
    }

    pub fn transient(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::new(code, message)
    }

    pub fn retry_after(mut self, seconds: u64) -> Self {
        self.retry_after_seconds = Some(seconds);
        self
    }

    pub fn is_transient(&self) -> bool {
        self.code.is_transient()
    }
}

/// Validation and rule errors that do not belong to an upstream source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("{code}: {message}")]
    Invalid { code: ErrorCode, message: String },
    #[error("not found")]
    NotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("storage error: {0}")]
    Storage(String),
}

impl DomainError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            code: ErrorCode::InvalidRequest,
            message: message.into(),
        }
    }

    pub fn with_code(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Invalid { code, .. } => *code,
            Self::NotFound => ErrorCode::NotFound,
            Self::Forbidden => ErrorCode::Forbidden,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::Storage(_) => ErrorCode::InternalError,
        }
    }
}
