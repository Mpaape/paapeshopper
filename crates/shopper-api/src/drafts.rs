//! Where an agent sends the photos of a draft: the bytes of the file, which
//! no tool of MCP carries well.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use shopper_domain::auth::Scope;
use shopper_domain::drafts::DraftPhoto;
use shopper_domain::DraftId;

use crate::{ApiError, Auth, EngineState};

pub async fn add_photo(
    State(engine): State<EngineState>,
    auth: Auth,
    Path(id): Path<String>,
    file: Bytes,
) -> Result<(StatusCode, Json<DraftPhoto>), ApiError> {
    auth.require(Scope::DraftsWrite)?;
    let id = DraftId::parse(&id).map_err(|_| ApiError::not_found("draft"))?;
    let photo = engine
        .add_draft_photo(&auth.0, &id, file.into(), None)
        .await?;
    Ok((StatusCode::CREATED, Json(photo)))
}
