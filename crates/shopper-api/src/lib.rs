//! Versioned REST API under `/api/v1`: bearer authentication with scopes,
//! uniform error envelope, idempotent writes, cursor pagination, SSE search
//! progress, health endpoints and the candidate catalog.

mod devices;
mod drafts;
pub mod dto;
mod handlers;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, FromRequestParts};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde_json::json;
use shopper_domain::auth::Principal;
use shopper_domain::ErrorCode;
use shopper_engine::error::EngineError;
use shopper_engine::photos::MAX_PHOTO_BYTES;
use shopper_engine::Engine;

/// Shared router state: the engine is the only dependency of every surface.
pub type EngineState = Arc<Engine>;

/// Uniform error envelope: `{ code, message, retryable, retry_after_seconds?,
/// correlation_id }`. Internal errors never leak storage details.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub retry_after_seconds: Option<u64>,
    pub correlation_id: String,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(code.http_status())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            code: code.as_str().to_owned(),
            message: message.into(),
            retryable: code.is_transient(),
            retry_after_seconds: None,
            correlation_id: new_correlation_id(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(ErrorCode::Unauthorized, "a valid bearer token is required")
    }

    pub fn not_found(what: &str) -> Self {
        Self::new(ErrorCode::NotFound, format!("{what} not found"))
    }

    pub fn forbidden(scope: shopper_domain::auth::Scope) -> Self {
        Self::new(
            ErrorCode::Forbidden,
            format!("this token lacks the scope {scope}"),
        )
    }
}

fn new_correlation_id() -> String {
    format!("cor_{}", ulid_like())
}

fn ulid_like() -> String {
    // Time + randomness from the standard library is enough for a log
    // correlation id; secrets never use this.
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let low = (nanos & 0xffff_ffff_ffff) as u64;
    format!("{low:012x}")
}

impl From<EngineError> for ApiError {
    fn from(error: EngineError) -> Self {
        let code = error.code();
        Self {
            status: StatusCode::from_u16(error.http_status())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            code: code.as_str().to_owned(),
            message: error.message(),
            retryable: error.retryable(),
            retry_after_seconds: error.retry_after_seconds(),
            correlation_id: new_correlation_id(),
        }
    }
}

impl From<shopper_domain::DomainError> for ApiError {
    fn from(error: shopper_domain::DomainError) -> Self {
        EngineError::from(error).into()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
            "retry_after_seconds": self.retry_after_seconds,
            "correlation_id": self.correlation_id,
        });
        let mut response = (self.status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after_seconds {
            if let Ok(value) = axum::http::HeaderValue::from_str(&seconds.to_string()) {
                response
                    .headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, value);
            }
        }
        response
    }
}

/// Authenticated caller. Extraction fails with `401 unauthorized` for a
/// missing, malformed, unknown or revoked token.
#[derive(Debug, Clone)]
pub struct Auth(pub Principal);

impl Auth {
    pub fn require(&self, scope: shopper_domain::auth::Scope) -> Result<(), ApiError> {
        self.0
            .require(scope)
            .map_err(|_| ApiError::forbidden(scope))
    }
}

impl FromRequestParts<EngineState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &EngineState,
    ) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let Some(token) = header
            .strip_prefix("Bearer ")
            .or_else(|| header.strip_prefix("bearer "))
        else {
            return Err(ApiError::unauthorized());
        };
        match state.authenticate(token.trim()).await {
            Ok(Some(principal)) => Ok(Auth(principal)),
            Ok(None) => Err(ApiError::unauthorized()),
            Err(error) => Err(error.into()),
        }
    }
}

/// JSON body extractor with the API error envelope on malformed input.
pub struct ApiJson<T>(pub T);

impl<T, S> axum::extract::FromRequest<S> for ApiJson<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::invalid(format!(
                "invalid JSON body: {}",
                rejection.body_text()
            ))),
        }
    }
}

/// Optional `Idempotency-Key` header.
pub fn idempotency_key(headers: &HeaderMap) -> Option<String> {
    headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Builds the `/api/v1` router with its JSON 404 fallback (standalone use and
/// tests). The daemon composes `api_routes` and supplies the final fallback.
pub fn api_router() -> Router<EngineState> {
    api_routes().fallback(handlers::not_found)
}

/// The `/api/v1` routes without a fallback, for merging into the daemon.
pub fn api_routes() -> Router<EngineState> {
    Router::new()
        .route("/api/v1/health/live", get(handlers::health_live))
        .route("/api/v1/health/ready", get(handlers::health_ready))
        .route("/api/v1/catalog", get(handlers::catalog))
        .route("/api/v1/sources", get(handlers::list_sources))
        .route("/api/v1/sources/{id}", get(handlers::get_source))
        .route("/api/v1/sources/{id}/enable", post(handlers::enable_source))
        .route(
            "/api/v1/sources/{id}/disable",
            post(handlers::disable_source),
        )
        .route("/api/v1/sources/{id}/probe", post(handlers::probe_source))
        .route("/api/v1/accounts", get(handlers::list_accounts))
        .route("/api/v1/accounts/connect", post(handlers::connect_account))
        .route("/api/v1/accounts/{id}", delete(handlers::revoke_account))
        .route(
            "/api/v1/accounts/{id}/verify",
            post(handlers::verify_account),
        )
        .route("/api/v1/searches", post(handlers::create_search))
        .route("/api/v1/searches/{id}", get(handlers::get_search))
        .route(
            "/api/v1/searches/{id}/results",
            get(handlers::search_results),
        )
        .route("/api/v1/searches/{id}/events", get(handlers::search_events))
        .route(
            "/api/v1/searches/{id}/cancel",
            post(handlers::cancel_search),
        )
        .route("/api/v1/listings/resolve", post(handlers::resolve_listing))
        .route("/api/v1/listings/{id}", get(handlers::get_listing))
        .route(
            "/api/v1/listings/{id}/refresh",
            post(handlers::refresh_listing),
        )
        .route(
            "/api/v1/listings/{id}/prices",
            get(handlers::listing_prices),
        )
        .route(
            "/api/v1/listings/{id}/questions",
            get(handlers::listing_questions),
        )
        .route(
            "/api/v1/favorites",
            get(handlers::list_favorites).post(handlers::add_favorite),
        )
        .route(
            "/api/v1/favorites/{listing_id}",
            delete(handlers::remove_favorite),
        )
        .route(
            "/api/v1/collections",
            get(handlers::list_collections).post(handlers::create_collection),
        )
        .route(
            "/api/v1/collections/{id}",
            get(handlers::get_collection)
                .patch(handlers::update_collection)
                .delete(handlers::delete_collection),
        )
        .route(
            "/api/v1/collections/{id}/items",
            post(handlers::add_collection_item),
        )
        .route(
            "/api/v1/collections/{id}/items/{listing_id}",
            delete(handlers::remove_collection_item),
        )
        .route(
            "/api/v1/history",
            get(handlers::list_history).delete(handlers::clear_history),
        )
        .route(
            "/api/v1/history/{id}",
            delete(handlers::delete_history_entry),
        )
        .route(
            "/api/v1/saved-searches",
            get(handlers::list_saved_searches).post(handlers::create_saved_search),
        )
        .route(
            "/api/v1/saved-searches/{id}",
            patch(handlers::update_saved_search).delete(handlers::delete_saved_search),
        )
        .route(
            "/api/v1/saved-searches/{id}/run",
            post(handlers::run_saved_search),
        )
        .route(
            "/api/v1/watches",
            get(handlers::list_watches).post(handlers::create_watch),
        )
        .route(
            "/api/v1/watches/{id}",
            get(handlers::get_watch)
                .patch(handlers::update_watch)
                .delete(handlers::delete_watch),
        )
        .route("/api/v1/watches/{id}/run", post(handlers::run_watch))
        .route("/api/v1/alerts", get(handlers::list_alerts))
        .route("/api/v1/alerts/{id}/read", post(handlers::mark_alert_read))
        .route("/api/v1/export", get(handlers::export_person))
        .route("/api/v1/admin/audit", get(handlers::list_audit))
        .route(
            "/api/v1/drafts/{id}/photos",
            post(drafts::add_photo).layer(DefaultBodyLimit::max(MAX_PHOTO_BYTES)),
        )
        .route("/api/v1/devices/pair", post(devices::pair))
        .route("/api/v1/devices/turn", post(devices::turn))
        .route("/api/v1/devices/work/{id}", post(devices::report))
}
