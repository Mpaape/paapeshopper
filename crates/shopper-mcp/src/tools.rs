//! Tool catalog and dispatch. Tools follow the PRD table; each checks its
//! scope, enforces limits and returns structuredContent plus a text summary.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::search::ListingCard;
use shopper_engine::error::EngineError;
use shopper_engine::Engine;
use time::format_description::well_known::Rfc3339;

pub const MAX_TOOL_ITEMS: usize = 50;
pub const MAX_DESCRIPTION_CHARS: usize = 4000;
pub const DEFAULT_WAIT_MS: u64 = 20_000;
pub const MAX_WAIT_MS: u64 = 30_000;

#[derive(Debug)]
pub enum ToolError {
    UnknownTool(String),
    InvalidParams(String),
    Forbidden(Scope),
    Engine(EngineError),
}

impl From<EngineError> for ToolError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(error: serde_json::Error) -> Self {
        Self::InvalidParams(error.to_string())
    }
}

fn status_text(state: shopper_domain::search::SearchState) -> &'static str {
    use shopper_domain::search::SearchState::*;
    match state {
        Queued => "queued",
        Running => "running",
        Partial => "partial",
        Complete => "complete",
        Failed => "failed",
        Cancelled => "cancelled",
    }
}

fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|e| ToolError::InvalidParams(e.to_string()))
}

fn ok(structured: Value, summary: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": summary.into() }],
        "structuredContent": structured,
        "isError": false,
    })
}

// ---------------------------------------------------------------------------
// Catalog of tools with schemas and truthful annotations
// ---------------------------------------------------------------------------

fn money_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "currency": { "type": "string", "description": "ISO 4217 code, e.g. BRL" },
            "minor_units": { "type": "integer", "minimum": 0, "description": "amount in minor units (centavos)" }
        },
        "required": ["currency", "minor_units"],
        "additionalProperties": false
    })
}

fn search_request_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "maxLength": 256, "description": "Search text as the person wrote it" },
            "sources": { "type": "array", "items": { "type": "string" }, "description": "Explicit source ids; absent means enabled eligible sources" }
        },
        "required": ["query"]
    })
}

fn filters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "min_price": money_schema(),
            "max_price": money_schema(),
            "conditions": { "type": "array", "items": { "type": "string", "enum": ["new", "used", "refurbished", "for_parts", "unknown"] } },
            "categories": { "type": "array", "items": { "type": "string" } },
            "location": {
                "type": "object",
                "properties": {
                    "city": { "type": "string" }, "state": { "type": "string" },
                    "radius_km": { "type": "integer", "minimum": 1, "maximum": 1000 },
                    "postal_code": { "type": "string" }
                }
            },
            "sellers": { "type": "array", "items": { "type": "string" } },
            "currency": { "type": "string" }
        }
    })
}

fn idempotency_prop() -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": 128, "description": "Idempotency key: same key and body replays the original result; same key and another body conflicts" })
}

struct Spec {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    scope: Scope,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
    input: Value,
}

mod alerts;
mod drafts;
mod favorites;
mod listings;
mod requests;
mod search;
mod sources;
mod watches;

fn specs() -> Vec<Spec> {
    let mut tools = Vec::new();
    tools.extend(sources::specs());
    tools.extend(search::specs());
    tools.extend(listings::specs());
    tools.extend(favorites::specs());
    tools.extend(alerts::specs());
    tools.extend(watches::specs());
    tools.extend(requests::specs());
    tools.extend(drafts::specs());
    tools
}

pub fn tool_specs_json() -> Vec<Value> {
    specs()
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "title": spec.title,
                "description": spec.description,
                "inputSchema": spec.input,
                "annotations": {
                    "title": spec.title,
                    "readOnlyHint": spec.read_only,
                    "destructiveHint": spec.destructive,
                    "idempotentHint": spec.idempotent,
                    "openWorldHint": spec.open_world,
                }
            })
        })
        .collect()
}

pub fn tool_names() -> Vec<&'static str> {
    specs().into_iter().map(|s| s.name).collect()
}

fn scope_of(name: &str) -> Option<Scope> {
    specs()
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.scope)
}

// ---------------------------------------------------------------------------
// Pagination helper for personal lists
// ---------------------------------------------------------------------------

fn parse_cursor(cursor: Option<&str>) -> Result<usize, ToolError> {
    match cursor {
        None => Ok(0),
        Some(text) => text
            .parse::<usize>()
            .map_err(|_| ToolError::InvalidParams("cursor is not valid for this list".into())),
    }
}

fn paginate(
    items: Vec<Value>,
    cursor: Option<&str>,
    limit: Option<u16>,
) -> Result<Value, ToolError> {
    let offset = parse_cursor(cursor)?;
    let limit = usize::from(limit.unwrap_or(50).clamp(1, MAX_TOOL_ITEMS as u16));
    let total = items.len();
    let start = offset.min(total);
    let end = (start + limit).min(total);
    let page: Vec<Value> = items[start..end].to_vec();
    let next_cursor = (end < total).then(|| end.to_string());
    Ok(json!({ "items": page, "total": total, "next_cursor": next_cursor }))
}

/// An offer in a list beside something else: what it is, how much, where, and
/// the moment it was seen.
fn offer_line(card: &ListingCard) -> Value {
    json!({
        "listing_id": card.listing_id,
        "title": card.title,
        "price": card.price,
        "price_kind": card.price_kind,
        "condition": card.condition,
        "source_id": card.source_id,
        "url": card.url,
        "seen_at": card.observed_at.format(&Rfc3339).unwrap_or_default(),
    })
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

pub async fn call_tool(
    engine: &Arc<Engine>,
    principal: &Principal,
    name: &str,
    arguments: Value,
) -> Result<Value, ToolError> {
    let scope = scope_of(name).ok_or_else(|| ToolError::UnknownTool(name.to_owned()))?;
    if !principal.has(scope) {
        return Err(ToolError::Forbidden(scope));
    }
    let mut answer = match name {
        "list_sources" => sources::list_sources(engine, principal, arguments).await,
        "marketplace_status" => sources::marketplace_status(engine, principal, arguments).await,
        "get_store_capabilities" => {
            sources::get_store_capabilities(engine, principal, arguments).await
        }
        "search_listings" => search::search_listings(engine, principal, arguments).await,
        "get_search_results" => search::get_search_results(engine, principal, arguments).await,
        "get_listing" => listings::get_listing(engine, principal, arguments).await,
        "get_price_history" => listings::get_price_history(engine, principal, arguments).await,
        "get_seller" => listings::get_seller(engine, principal, arguments).await,
        "get_delivery" => listings::get_delivery(engine, principal, arguments).await,
        "list_listing_questions" => {
            listings::list_listing_questions(engine, principal, arguments).await
        }
        "list_favorites" => favorites::list_favorites(engine, principal, arguments).await,
        "list_watches" => watches::list_watches(engine, principal, arguments).await,
        "list_alerts" => alerts::list_alerts(engine, principal, arguments).await,
        "add_favorite" => favorites::add_favorite(engine, principal, arguments).await,
        "remove_favorite" => favorites::remove_favorite(engine, principal, arguments).await,
        "create_watch" => watches::create_watch(engine, principal, arguments).await,
        "update_watch" => watches::update_watch(engine, principal, arguments).await,
        "pause_watch" => watches::pause_watch(engine, principal, arguments).await,
        "delete_watch" => watches::delete_watch(engine, principal, arguments).await,
        "request_purchase" => requests::request_purchase(engine, principal, arguments).await,
        "request_ask_question" => {
            requests::request_ask_question(engine, principal, arguments).await
        }
        "cancel_request" => requests::cancel_request(engine, principal, arguments).await,
        "list_requests" => requests::list_requests(engine, principal, arguments).await,
        "get_request" => requests::get_request(engine, principal, arguments).await,
        "get_limits" => requests::get_limits(engine, principal, arguments).await,
        "list_activity" => requests::list_activity(engine, principal, arguments).await,
        "suggest_price" => drafts::suggest_price(engine, principal, arguments).await,
        "create_listing_draft" => drafts::create(engine, principal, arguments).await,
        "update_listing_draft" => drafts::update(engine, principal, arguments).await,
        "get_listing_draft" => drafts::get(engine, principal, arguments).await,
        "list_listing_drafts" => drafts::list(engine, principal, arguments).await,
        "delete_listing_draft" => drafts::delete(engine, principal, arguments).await,
        other => Err(ToolError::UnknownTool(other.to_owned())),
    }?;
    // Whatever a tool gives, no contact inside the words of a seller passes.
    if let Some(structured) = answer.get_mut("structuredContent") {
        shopper_domain::contacts::cover_answer(structured);
    }
    Ok(answer)
}
