use super::*;
use shopper_domain::search::SearchRequest;
use shopper_domain::watch::{NewWatch, WatchKind, WatchPatch, WatchRule, WatchState};
use shopper_domain::ErrorCode;
use shopper_domain::{ListingId, WatchId};

pub(super) fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: "list_watches",
            title: "List watches",
            description: "List the caller's watches with rule, state, interval, next run and last success, optionally filtered by state.",
            scope: Scope::WatchesRead, read_only: true, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "state": { "type": "string", "enum": ["active", "paused"] },
                    "cursor": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "additionalProperties": false
            }),
        },
        Spec {
            name: "create_watch",
            title: "Create watch",
            description: "Create a listing watch (price_below, price_dropped, lowest_price, back_in_stock, availability_changed) or a query watch (new_results). Rules are structured data, never free text.",
            scope: Scope::WatchesWrite, read_only: false, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["listing", "query"] },
                    "listing_id": { "type": "string" },
                    "query": search_request_schema(),
                    "rule": { "type": "object", "description": "Tagged rule: {type: price_below, target: {currency, minor_units}, notify_first_below?, rearm_hysteresis_bps?} | {type: price_dropped, percent: 1 to 90, from the highest price since it last told} | {type: lowest_price, below every price seen here} | {type: back_in_stock} | {type: availability_changed} | {type: new_results, notify_existing?}" },
                    "interval_seconds": { "type": "integer", "enum": [900, 1800, 3600, 21600, 86400], "description": "Allowed interval; default 3600" },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["kind", "rule", "idempotency_key"],
                "additionalProperties": false
            }),
        },
        Spec {
            name: "update_watch",
            title: "Update watch",
            description: "Change a watch's rule, interval or state (active/paused). A changed rule gets a new rule version so old occurrences never collide.",
            scope: Scope::WatchesWrite, read_only: false, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "watch_id": { "type": "string" },
                    "patch": {
                        "type": "object",
                        "properties": {
                            "rule": { "type": "object" },
                            "interval_seconds": { "type": "integer", "enum": [900, 1800, 3600, 21600, 86400] },
                            "state": { "type": "string", "enum": ["active", "paused"] }
                        }
                    },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["watch_id", "patch", "idempotency_key"],
                "additionalProperties": false
            }),
        },
        Spec {
            name: "pause_watch",
            title: "Pause watch",
            description: "Pause a watch so the scheduler stops evaluating it; observations and alerts are kept.",
            scope: Scope::WatchesWrite, read_only: false, destructive: false, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "watch_id": { "type": "string" },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["watch_id", "idempotency_key"],
                "additionalProperties": false
            }),
        },
        Spec {
            name: "delete_watch",
            title: "Delete watch",
            description: "Delete one of the caller's watches and its alert history. This is destructive and cannot be undone.",
            scope: Scope::WatchesWrite, read_only: false, destructive: true, idempotent: true, open_world: false,
            input: json!({
                "type": "object",
                "properties": {
                    "watch_id": { "type": "string" },
                    "idempotency_key": idempotency_prop()
                },
                "required": ["watch_id", "idempotency_key"],
                "additionalProperties": false
            }),
        },
    ]
}

#[derive(Deserialize)]
struct ListWatchesArgs {
    #[serde(default)]
    state: Option<WatchState>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u16>,
}

#[derive(Deserialize)]
struct CreateWatchArgs {
    kind: WatchKind,
    #[serde(default)]
    listing_id: Option<ListingId>,
    #[serde(default)]
    query: Option<SearchRequest>,
    rule: WatchRule,
    #[serde(default)]
    interval_seconds: Option<u32>,
    idempotency_key: String,
}

#[derive(Deserialize)]
struct UpdateWatchArgs {
    watch_id: WatchId,
    patch: WatchPatch,
    idempotency_key: String,
}

#[derive(Deserialize)]
struct WatchIdArgs {
    watch_id: WatchId,
    idempotency_key: String,
}

// ---------------------------------------------------------------------------
pub(super) async fn list_watches(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let args: ListWatchesArgs = parse_args(arguments)?;
    let watches = engine.list_watches(principal).await?;
    let items: Vec<Value> = watches
        .into_iter()
        .filter(|w| args.state.is_none_or(|s| w.state == s))
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    let page = paginate(items, args.cursor.as_deref(), args.limit)?;
    let count = page["items"].as_array().map_or(0, Vec::len);
    Ok(ok(page, format!("{count} watch(es)")))
}

pub(super) async fn create_watch(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: CreateWatchArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let spec = NewWatch {
        kind: args.kind,
        listing_id: args.listing_id,
        query: args.query,
        rule: args.rule,
        interval_seconds: args.interval_seconds,
    };
    let (_, watch) = engine
        .idempotent::<shopper_domain::watch::Watch, _, _>(
            &principal.person_id,
            "mcp_create_watch",
            Some(&key),
            &body,
            || async {
                let watch = engine.create_watch(principal, spec.clone()).await?;
                Ok((201, watch))
            },
        )
        .await?;
    let value = serde_json::to_value(&watch)?;
    Ok(ok(value, "watch created"))
}

pub(super) async fn update_watch(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: UpdateWatchArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let watch_id = args.watch_id;
    let patch = args.patch;
    let (_, watch) = engine
        .idempotent::<shopper_domain::watch::Watch, _, _>(
            &principal.person_id,
            "mcp_update_watch",
            Some(&key),
            &body,
            || async {
                let watch = engine
                    .update_watch(principal, &watch_id, patch.clone())
                    .await?;
                Ok((200, watch))
            },
        )
        .await?;
    let value = serde_json::to_value(&watch)?;
    Ok(ok(value, "watch updated"))
}

pub(super) async fn pause_watch(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: WatchIdArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let watch_id = args.watch_id;
    let (_, watch) = engine
        .idempotent::<shopper_domain::watch::Watch, _, _>(
            &principal.person_id,
            "mcp_pause_watch",
            Some(&key),
            &body,
            || async {
                let watch = engine
                    .update_watch(
                        principal,
                        &watch_id,
                        WatchPatch {
                            state: Some(WatchState::Paused),
                            ..Default::default()
                        },
                    )
                    .await?;
                Ok((200, watch))
            },
        )
        .await?;
    let value = serde_json::to_value(&watch)?;
    Ok(ok(value, "watch paused"))
}

pub(super) async fn delete_watch(
    engine: &Arc<Engine>,
    principal: &Principal,
    arguments: Value,
) -> Result<Value, ToolError> {
    let body = arguments.clone();
    let args: WatchIdArgs = parse_args(arguments)?;
    let key = args.idempotency_key.clone();
    let watch_id = args.watch_id;
    let (_, deleted) = engine
        .idempotent::<bool, _, _>(
            &principal.person_id,
            "mcp_delete_watch",
            Some(&key),
            &body,
            || async {
                let deleted = engine.delete_watch(principal, &watch_id).await?;
                if !deleted {
                    return Err(EngineError::coded(ErrorCode::NotFound, "watch not found"));
                }
                Ok((200, deleted))
            },
        )
        .await?;
    Ok(ok(
        json!({ "watch_id": watch_id, "deleted": deleted }),
        "watch deleted",
    ))
}
