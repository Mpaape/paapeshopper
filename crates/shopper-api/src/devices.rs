//! What the program beside an Android device calls. Its token is not one of a
//! person: it opens nothing here but its own work.

use axum::extract::{FromRequestParts, Path, State};
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use axum::Json;
use shopper_domain::devices::{PairRequest, Paired, Report, ReportReply, Turn, TurnReply};
use shopper_domain::JobId;

use crate::{ApiError, ApiJson, EngineState};

pub struct DeviceToken(String);

impl<S: Send + Sync> FromRequestParts<S> for DeviceToken {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|token| token.starts_with("dvt_") && token.len() <= 256)
            .map(|token| Self(token.to_owned()))
            .ok_or_else(ApiError::unauthorized)
    }
}

pub async fn pair(
    State(engine): State<EngineState>,
    ApiJson(request): ApiJson<PairRequest>,
) -> Result<Json<Paired>, ApiError> {
    Ok(Json(engine.pair_device(&request).await?))
}

pub async fn turn(
    State(engine): State<EngineState>,
    DeviceToken(token): DeviceToken,
    ApiJson(turn): ApiJson<Turn>,
) -> Result<Json<TurnReply>, ApiError> {
    Ok(Json(engine.device_turn(&token, turn).await?))
}

pub async fn report(
    State(engine): State<EngineState>,
    DeviceToken(token): DeviceToken,
    Path(id): Path<String>,
    ApiJson(report): ApiJson<Report>,
) -> Result<Json<ReportReply>, ApiError> {
    let id = JobId::parse(&id).map_err(|_| ApiError::not_found("work"))?;
    Ok(Json(engine.device_report(&token, &id, report).await?))
}
