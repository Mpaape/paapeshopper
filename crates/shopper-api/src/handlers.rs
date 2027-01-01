//! HTTP handlers. Each one authenticates, checks its scope and delegates to
//! one engine use case; no rule lives here.

use std::convert::Infallible;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::Stream;
use serde_json::json;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::search::{SearchRequest, SearchState};
use shopper_domain::watch::{NewWatch, WatchPatch};
use shopper_domain::ErrorCode;
use shopper_domain::{
    AccountId, CollectionId, HistoryId, ListingId, OccurrenceId, SavedSearchId, SearchId, SourceId,
    WatchId,
};
use shopper_engine::sources::SourceView;
use shopper_engine::Engine;

use crate::dto::*;
use crate::{idempotency_key, ApiError, ApiJson, Auth, EngineState};

// ---------------------------------------------------------------------------
// Health and catalog
// ---------------------------------------------------------------------------

pub async fn health_live() -> Json<HealthEnvelope> {
    Json(HealthEnvelope {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

pub async fn health_ready(
    State(engine): State<EngineState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    engine.list_sources().await.map_err(|_| {
        ApiError::new(
            shopper_domain::ErrorCode::UpstreamUnavailable,
            "store is not ready",
        )
    })?;
    Ok(Json(
        json!({ "status": "ready", "version": env!("CARGO_PKG_VERSION") }),
    ))
}

/// Catalog of candidates with honest coverage counters computed from the
/// certified operations recorded in the catalog.
pub async fn catalog(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _ = &engine;
    auth.require(Scope::SourcesRead)?;
    let mut catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../../catalog/candidates.json")).map_err(|_| {
            ApiError::new(
                shopper_domain::ErrorCode::InternalError,
                "catalog is unavailable",
            )
        })?;
    let candidates = catalog["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let certified_search = candidates
        .iter()
        .filter(|c| {
            c["certified_operations"]
                .as_array()
                .is_some_and(|ops| ops.iter().any(|o| o == "search"))
        })
        .count();
    let certified_detail = candidates
        .iter()
        .filter(|c| {
            c["certified_operations"]
                .as_array()
                .is_some_and(|ops| ops.iter().any(|o| o == "get_listing"))
        })
        .count();
    catalog["coverage"] = json!({
        "candidates": candidates.len(),
        "certified_search": certified_search,
        "certified_detail": certified_detail,
        "certified_watch": 0,
        "degraded": candidates.iter().filter(|c| c["status"] == "degraded").count(),
        "blocked": candidates.iter().filter(|c| c["status"] == "blocked").count(),
    });
    Ok(Json(catalog))
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

pub async fn list_sources(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<SourcesEnvelope>, ApiError> {
    auth.require(Scope::SourcesRead)?;
    let sources = engine.list_sources().await?;
    Ok(Json(SourcesEnvelope { sources }))
}

fn parse_source(id: &str) -> Result<SourceId, ApiError> {
    SourceId::parse(id).map_err(|e| ApiError::invalid(e.to_string()))
}

pub async fn get_source(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<SourceView>, ApiError> {
    auth.require(Scope::SourcesRead)?;
    let id = parse_source(&id)?;
    Ok(Json(engine.get_source(&id).await?))
}

pub async fn enable_source(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<SourceView>, ApiError> {
    auth.require(Scope::AdminSources)?;
    let id = parse_source(&id)?;
    Ok(Json(engine.set_source_enabled(&auth, &id, true).await?))
}

pub async fn disable_source(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<SourceView>, ApiError> {
    auth.require(Scope::AdminSources)?;
    let id = parse_source(&id)?;
    Ok(Json(engine.set_source_enabled(&auth, &id, false).await?))
}

pub async fn probe_source(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::AdminSources)?;
    let id = parse_source(&id)?;
    let health = engine.probe_source(&auth, &id).await?;
    Ok(Json(json!({ "health": health })))
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

pub async fn list_accounts(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<AccountsEnvelope>, ApiError> {
    auth.require(Scope::AccountsManage)?;
    let accounts = engine.list_accounts(&auth).await?;
    Ok(Json(AccountsEnvelope { accounts }))
}

pub async fn connect_account(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    ApiJson(body): ApiJson<ConnectAccountBody>,
) -> Result<Response, ApiError> {
    auth.require(Scope::AccountsManage)?;
    let account = engine
        .connect_account(
            &auth,
            shopper_engine::accounts::ConnectAccountInput {
                source_id: body.source_id,
                api_key: body.api_key,
                label: body.label,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(account)).into_response())
}

pub async fn verify_account(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::AccountsManage)?;
    let id = AccountId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    let result = engine.verify_account(&auth, &id).await?;
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::new(ErrorCode::InternalError, "result could not be serialized")
    })?))
}

pub async fn revoke_account(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::AccountsManage)?;
    let id = AccountId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    engine.revoke_account(&auth, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Searches
// ---------------------------------------------------------------------------

pub async fn create_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<SearchRequest>,
) -> Result<Response, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let key = idempotency_key(&headers);
    let body_value = serde_json::to_value(&body).unwrap_or(serde_json::Value::Null);
    let (status, run) = engine
        .idempotent::<shopper_domain::search::SearchRun, _, _>(
            &auth.person_id,
            "create_search",
            key.as_deref(),
            &body_value,
            || async {
                let run = engine.start_search(&auth, body.clone()).await?;
                Ok((StatusCode::ACCEPTED.as_u16(), run))
            },
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::ACCEPTED);
    Ok((status, Json(run)).into_response())
}

fn parse_search(id: &str) -> Result<SearchId, ApiError> {
    SearchId::parse(id).map_err(|e| ApiError::invalid(e.to_string()))
}

pub async fn get_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_search(&id)?;
    let page = engine.search_status(&auth, &id).await?;
    for_reader(&engine, &auth, &page).await
}

pub async fn search_results(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_search(&id)?;
    let page = engine
        .search_page(&auth, &id, query.cursor.as_deref(), query.limit)
        .await?;
    engine.agent_read_search(&auth, &page).await;
    for_reader(&engine, &auth, &page).await
}

pub async fn cancel_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_search(&id)?;
    engine.cancel_search(&auth, &id).await?;
    let page = engine.search_status(&auth, &id).await?;
    for_reader(&engine, &auth, &page).await
}

/// SSE progress: first the current status, then one event per source change
/// and the final state, after which the stream ends.
pub async fn search_events(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_search(&id)?;
    // Subscribe before the first read so no transition between the two is lost.
    let receiver = engine.subscribe();
    let initial = engine.search_status(&auth, &id).await?;
    if initial.status.is_terminal() {
        let data = serde_json::to_string(&initial).unwrap_or_else(|_| "{}".into());
        let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
            Box::pin(futures_util::stream::iter(vec![Ok(Event::default()
                .event("status")
                .data(data))]));
        return Ok(Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response());
    }
    let state = (Some(initial), receiver, id, false);
    let stream =
        futures_util::stream::unfold(state, |(mut pending, mut rx, id, done)| async move {
            if done {
                return None;
            }
            if let Some(page) = pending.take() {
                let terminal = page.status.is_terminal();
                let data = serde_json::to_string(&page).unwrap_or_else(|_| "{}".into());
                let event = Event::default().event("status").data(data);
                return Some((Ok::<Event, Infallible>(event), (None, rx, id, terminal)));
            }
            loop {
                match rx.recv().await {
                    Ok(update) if update.search_id == id => {
                        let terminal = update.state.is_terminal();
                        let data = serde_json::to_string(&update).unwrap_or_else(|_| "{}".into());
                        let event = Event::default().event("status").data(data);
                        return Some((Ok(event), (None, rx, id, terminal)));
                    }
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

// ---------------------------------------------------------------------------
// Listings
// ---------------------------------------------------------------------------

fn parse_listing(id: &str) -> Result<ListingId, ApiError> {
    ListingId::parse(id).map_err(|e| ApiError::invalid(e.to_string()))
}

/// An answer about listings. An agent gets it with the contacts a seller
/// wrote covered, as in the tools of the MCP server.
async fn for_reader(
    engine: &EngineState,
    auth: &Principal,
    answer: &impl serde::Serialize,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut value = serde_json::to_value(answer).map_err(internal)?;
    if engine.agent_of(auth).await?.is_some() {
        shopper_domain::contacts::cover_answer(&mut value);
    }
    Ok(Json(value))
}

pub async fn resolve_listing(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    ApiJson(body): ApiJson<ResolveListingBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let detail = engine.resolve_url(&auth, &body.url).await?;
    engine.agent_read_listing(&auth, &detail.card);
    for_reader(&engine, &auth, &detail).await
}

pub async fn get_listing(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_listing(&id)?;
    let detail = engine.get_listing(&auth, &id).await?;
    engine.agent_read_listing(&auth, &detail.card);
    for_reader(&engine, &auth, &detail).await
}

pub async fn refresh_listing(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_listing(&id)?;
    let detail = engine.refresh_listing(&auth, &id).await?;
    engine.agent_read_listing(&auth, &detail.card);
    for_reader(&engine, &auth, &detail).await
}

pub async fn listing_prices(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<PricesEnvelope>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_listing(&id)?;
    let points = engine.listing_prices(&auth, &id).await?;
    Ok(Json(PricesEnvelope {
        listing_id: id,
        points,
    }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListingQuestionsQuery {
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u16>,
}

pub async fn listing_questions(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    Query(query): Query<ListingQuestionsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::ListingsRead)?;
    let id = parse_listing(&id)?;
    let offset = match query.cursor.as_deref() {
        None => 0u32,
        Some(text) => text.parse::<u32>().map_err(|_| {
            ApiError::new(
                ErrorCode::InvalidCursor,
                "cursor is not valid for this list",
            )
        })?,
    };
    let limit = match query.limit.unwrap_or(20) {
        limit if (1..=50).contains(&limit) => u8::try_from(limit).unwrap_or(20),
        _ => return Err(ApiError::invalid("limit must be between 1 and 50")),
    };
    let page = engine
        .list_listing_questions(&auth, &id, offset, limit)
        .await?;
    for_reader(&engine, &auth, &page).await
}

// ---------------------------------------------------------------------------
// Favorites and collections
// ---------------------------------------------------------------------------

pub async fn list_favorites(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::FavoritesRead)?;
    let items = engine.list_favorites(&auth).await?;
    for_reader(&engine, &auth, &FavoritesEnvelope { items }).await
}

pub async fn add_favorite(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<AddFavoriteBody>,
) -> Result<Response, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let key = idempotency_key(&headers);
    let body_value = json!({
        "listing_id": body.listing_id,
        "note": body.note,
        "collection_id": body.collection_id,
    });
    let (status, favorite) = engine
        .idempotent::<shopper_domain::ports::Favorite, _, _>(
            &auth.person_id,
            "add_favorite",
            key.as_deref(),
            &body_value,
            || async {
                let favorite = engine
                    .add_favorite(&auth, &body.listing_id, body.note.clone())
                    .await?;
                if let Some(collection_id) = &body.collection_id {
                    engine
                        .add_collection_item(&auth, collection_id, &body.listing_id)
                        .await?;
                }
                Ok((StatusCode::CREATED.as_u16(), favorite))
            },
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(favorite)).into_response())
}

pub async fn remove_favorite(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(listing_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let listing_id = parse_listing(&listing_id)?;
    engine.remove_favorite(&auth, &listing_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn parse_collection(id: &str) -> Result<CollectionId, ApiError> {
    CollectionId::parse(id).map_err(|e| ApiError::invalid(e.to_string()))
}

pub async fn list_collections(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<CollectionsEnvelope>, ApiError> {
    auth.require(Scope::FavoritesRead)?;
    let collections = engine.list_collections(&auth).await?;
    Ok(Json(CollectionsEnvelope { collections }))
}

pub async fn create_collection(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<CreateCollectionBody>,
) -> Result<Response, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let key = idempotency_key(&headers);
    let body_value = json!({ "title": body.title });
    let (status, collection) = engine
        .idempotent::<shopper_domain::ports::Collection, _, _>(
            &auth.person_id,
            "create_collection",
            key.as_deref(),
            &body_value,
            || async {
                let collection = engine.create_collection(&auth, &body.title).await?;
                Ok((StatusCode::CREATED.as_u16(), collection))
            },
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(collection)).into_response())
}

pub async fn get_collection(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::FavoritesRead)?;
    let id = parse_collection(&id)?;
    let collection = engine.get_collection(&auth, &id).await?;
    let items = engine.list_collection_cards(&auth, &id).await?;
    for_reader(&engine, &auth, &CollectionDetail { collection, items }).await
}

pub async fn update_collection(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateCollectionBody>,
) -> Result<Json<shopper_domain::ports::Collection>, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = parse_collection(&id)?;
    Ok(Json(
        engine.rename_collection(&auth, &id, &body.title).await?,
    ))
}

pub async fn delete_collection(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = parse_collection(&id)?;
    if engine.delete_collection(&auth, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("collection"))
    }
}

pub async fn add_collection_item(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<CollectionItemBody>,
) -> Result<Json<AddedEnvelope>, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = parse_collection(&id)?;
    let added = engine
        .add_collection_item(&auth, &id, &body.listing_id)
        .await?;
    Ok(Json(AddedEnvelope { added }))
}

pub async fn remove_collection_item(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path((id, listing_id)): Path<(String, String)>,
) -> Result<Json<AddedEnvelope>, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = parse_collection(&id)?;
    let listing_id = parse_listing(&listing_id)?;
    let removed = engine
        .remove_collection_item(&auth, &id, &listing_id)
        .await?;
    Ok(Json(AddedEnvelope { added: removed }))
}

// ---------------------------------------------------------------------------
// History and saved searches
// ---------------------------------------------------------------------------

pub async fn list_history(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<HistoryEnvelope>, ApiError> {
    auth.require(Scope::HistoryRead)?;
    let items = engine.list_history(&auth, 200).await?;
    Ok(Json(HistoryEnvelope { items }))
}

pub async fn delete_history_entry(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::HistoryRead)?;
    let id = HistoryId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    if engine.delete_history_entry(&auth, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("history entry"))
    }
}

pub async fn clear_history(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<ClearedEnvelope>, ApiError> {
    auth.require(Scope::HistoryRead)?;
    let cleared = engine.clear_history(&auth).await?;
    Ok(Json(ClearedEnvelope { cleared }))
}

pub async fn list_saved_searches(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<SavedSearchesEnvelope>, ApiError> {
    auth.require(Scope::HistoryRead)?;
    let items = engine.list_saved_searches(&auth).await?;
    Ok(Json(SavedSearchesEnvelope { items }))
}

pub async fn create_saved_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<CreateSavedSearchBody>,
) -> Result<Response, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let key = idempotency_key(&headers);
    let body_value = serde_json::to_value(&body).unwrap_or(serde_json::Value::Null);
    let (status, saved) = engine
        .idempotent::<shopper_domain::ports::SavedSearch, _, _>(
            &auth.person_id,
            "create_saved_search",
            key.as_deref(),
            &body_value,
            || async {
                let saved = engine
                    .create_saved_search(&auth, body.title.clone(), body.request.clone())
                    .await?;
                Ok((StatusCode::CREATED.as_u16(), saved))
            },
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(saved)).into_response())
}

pub async fn update_saved_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateSavedSearchBody>,
) -> Result<Json<shopper_domain::ports::SavedSearch>, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = SavedSearchId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    let saved = engine
        .update_saved_search(&auth, &id, body.title, body.request, body.paused)
        .await?;
    Ok(Json(saved))
}

pub async fn delete_saved_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::FavoritesWrite)?;
    let id = SavedSearchId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    if engine.delete_saved_search(&auth, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("saved search"))
    }
}

pub async fn run_saved_search(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth.require(Scope::HistoryRead)?;
    let id = SavedSearchId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    let run = engine.run_saved_search(&auth, &id).await?;
    Ok((StatusCode::ACCEPTED, Json(run)).into_response())
}

// ---------------------------------------------------------------------------
// Watches and alerts
// ---------------------------------------------------------------------------

fn parse_watch(id: &str) -> Result<WatchId, ApiError> {
    WatchId::parse(id).map_err(|e| ApiError::invalid(e.to_string()))
}

pub async fn list_watches(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<WatchesEnvelope>, ApiError> {
    auth.require(Scope::WatchesRead)?;
    let watches = engine.list_watches(&auth).await?;
    Ok(Json(WatchesEnvelope { watches }))
}

pub async fn create_watch(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    headers: HeaderMap,
    ApiJson(body): ApiJson<CreateWatchBody>,
) -> Result<Response, ApiError> {
    auth.require(Scope::WatchesWrite)?;
    let key = idempotency_key(&headers);
    let body_value = serde_json::to_value(&body.0).unwrap_or(serde_json::Value::Null);
    let spec: NewWatch = body.0;
    let (status, watch) = engine
        .idempotent::<shopper_domain::watch::Watch, _, _>(
            &auth.person_id,
            "create_watch",
            key.as_deref(),
            &body_value,
            || async {
                let watch = engine.create_watch(&auth, spec.clone()).await?;
                Ok((StatusCode::CREATED.as_u16(), watch))
            },
        )
        .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(watch)).into_response())
}

pub async fn get_watch(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<shopper_domain::watch::Watch>, ApiError> {
    auth.require(Scope::WatchesRead)?;
    let id = parse_watch(&id)?;
    Ok(Json(engine.get_watch(&auth, &id).await?))
}

pub async fn update_watch(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
    ApiJson(body): ApiJson<UpdateWatchBody>,
) -> Result<Json<shopper_domain::watch::Watch>, ApiError> {
    auth.require(Scope::WatchesWrite)?;
    let id = parse_watch(&id)?;
    let patch: WatchPatch = body.0;
    Ok(Json(engine.update_watch(&auth, &id, patch).await?))
}

pub async fn delete_watch(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::WatchesWrite)?;
    let id = parse_watch(&id)?;
    if engine.delete_watch(&auth, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("watch"))
    }
}

pub async fn run_watch(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<Json<OccurrencesEnvelope>, ApiError> {
    auth.require(Scope::WatchesWrite)?;
    let id = parse_watch(&id)?;
    let occurrences = engine.run_watch_now(&auth, &id).await?;
    Ok(Json(OccurrencesEnvelope { occurrences }))
}

pub async fn list_alerts(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    auth.require(Scope::WatchesRead)?;
    let unread = query.unread.unwrap_or(false);
    let limit = query.limit.unwrap_or(50);
    let alerts = engine.list_alerts(&auth, unread, limit).await?;
    let unread_count = engine.unread_alert_count(&auth).await?;
    let answer = AlertsEnvelope {
        alerts,
        unread: unread_count,
    };
    for_reader(&engine, &auth, &answer).await
}

pub async fn mark_alert_read(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.require(Scope::WatchesWrite)?;
    let id = OccurrenceId::parse(&id).map_err(|e| ApiError::invalid(e.to_string()))?;
    engine.mark_alert_read(&auth, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Export, audit, fallback
// ---------------------------------------------------------------------------

pub async fn export_person(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(engine.export_person(&auth).await?))
}

pub async fn list_audit(
    Auth(auth): Auth,
    State(engine): State<EngineState>,
) -> Result<Json<AuditEnvelope>, ApiError> {
    auth.require(Scope::AdminSources)?;
    let entries = engine.list_audit(&auth, 200).await?;
    Ok(Json(AuditEnvelope { entries }))
}

pub async fn not_found() -> ApiError {
    ApiError::not_found("route")
}

fn internal<E: std::fmt::Display>(_error: E) -> ApiError {
    ApiError::new(shopper_domain::ErrorCode::InternalError, "internal error")
}

// A search that is still queued has no items yet; keeping this helper makes
// the SSE state machine explicit in tests.
#[allow(dead_code)]
pub(crate) fn is_terminal(state: SearchState) -> bool {
    state.is_terminal()
}

#[allow(dead_code)]
pub(crate) fn engine_version(_: &Engine) -> &'static str {
    env!("CARGO_PKG_VERSION")
}
