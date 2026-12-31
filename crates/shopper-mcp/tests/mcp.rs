use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::PersonId;
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_mcp::router;
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tempfile::tempdir;
use time::macros::datetime;
use tower::ServiceExt;

const ADMIN: &str = "test-admin-token-0123456789-abcdef";

struct Harness {
    engine: Arc<Engine>,
    router: Router,
    _dir: tempfile::TempDir,
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

async fn harness() -> Harness {
    harness_with(&fixtures_root(), EngineConfig::default()).await
}

async fn harness_with(fixtures: &Path, config: EngineConfig) -> Harness {
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let fetcher = Arc::new(FixtureFetcher::load(fixtures).unwrap());
    let mut registry = Registry::new();
    registry
        .load_dir(&fixtures.join("sources"), fetcher, true)
        .unwrap();
    let clock = Arc::new(FixedClock::new(datetime!(2026-12-27 15:00 UTC)));
    let engine = Engine::new(
        repo,
        Arc::new(registry),
        clock,
        EngineConfig {
            admin_token: Some(ADMIN.to_owned()),
            search_deadline_seconds: 5,
            ..config
        },
    )
    .await
    .unwrap();
    let router = router().with_state(engine.clone());
    Harness {
        engine,
        router,
        _dir: dir,
    }
}

async fn post_raw(
    router: &Router,
    token: Option<&str>,
    body: &str,
    origin: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    let request = builder.body(Body::from(body.to_owned())).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

async fn rpc(router: &Router, token: &str, body: Value) -> (StatusCode, Value) {
    post_raw(router, Some(token), &body.to_string(), None).await
}

async fn call_tool(router: &Router, token: &str, name: &str, arguments: Value) -> Value {
    let (status, body) = rpc(
        router,
        token,
        json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unexpected HTTP status: {body}");
    body
}

fn ok_result(body: &Value) -> &Value {
    assert!(body.get("error").is_none(), "unexpected rpc error: {body}");
    let result = &body["result"];
    assert_eq!(result["isError"], false, "tool failed: {result}");
    result
}

#[tokio::test]
async fn handshake_lists_scoped_tools_with_truthful_annotations() {
    let h = harness().await;
    // Authentication is required before any MCP message.
    let (status, body) = post_raw(
        &h.router,
        None,
        &json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], -32001);
    let (status, _) = post_raw(
        &h.router,
        Some("wrong-token"),
        &json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Initialize echoes a supported protocol revision and offers another one otherwise.
    let (_, init) = rpc(&h.router, ADMIN, json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }
    })).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], "paapeshopper");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let (_, init_new) = rpc(&h.router, ADMIN, json!({
        "jsonrpc":"2.0","id":2,"method":"initialize",
        "params": { "protocolVersion": "2099-01-01", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }
    })).await;
    assert_eq!(init_new["result"]["protocolVersion"], "2025-06-18");

    // Notifications are accepted with 202 and no body.
    let (status, body) = rpc(
        &h.router,
        ADMIN,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(body.is_null());

    let (_, ping) = rpc(
        &h.router,
        ADMIN,
        json!({"jsonrpc":"2.0","id":3,"method":"ping"}),
    )
    .await;
    assert_eq!(ping["result"], json!({}));

    // tools/list: every tool with truthful annotations.
    let (_, list) = rpc(
        &h.router,
        ADMIN,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}),
    )
    .await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let expected = [
        "list_sources",
        "marketplace_status",
        "get_store_capabilities",
        "search_listings",
        "get_search_results",
        "get_listing",
        "get_price_history",
        "list_favorites",
        "list_watches",
        "list_alerts",
        "add_favorite",
        "remove_favorite",
        "create_watch",
        "update_watch",
        "pause_watch",
        "delete_watch",
    ];
    assert_eq!(names.len(), expected.len());
    for name in expected {
        assert!(names.contains(&name), "missing tool {name}");
    }
    let tool = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    assert_eq!(tool("list_sources")["annotations"]["readOnlyHint"], true);
    assert_eq!(tool("list_sources")["annotations"]["openWorldHint"], false);
    assert_eq!(tool("search_listings")["annotations"]["readOnlyHint"], true);
    assert_eq!(
        tool("search_listings")["annotations"]["openWorldHint"],
        true
    );
    assert_eq!(tool("add_favorite")["annotations"]["readOnlyHint"], false);
    assert_eq!(tool("add_favorite")["annotations"]["idempotentHint"], true);
    assert_eq!(tool("add_favorite")["annotations"]["openWorldHint"], false);
    assert_eq!(
        tool("remove_favorite")["annotations"]["destructiveHint"],
        true
    );
    assert_eq!(tool("delete_watch")["annotations"]["destructiveHint"], true);
    assert_eq!(tool("pause_watch")["annotations"]["destructiveHint"], false);
    for t in tools {
        assert!(t["inputSchema"].is_object(), "{} has no schema", t["name"]);
    }
    // AC-26: no purchase, checkout, contact, cookie, browser or free-fetch tool exists.
    for forbidden in [
        "buy", "purchase", "checkout", "pay", "contact", "cookie", "fetch", "execute", "browser",
        "open_url",
    ] {
        assert!(
            !names.iter().any(|n| n.contains(forbidden)),
            "forbidden capability exposed: {forbidden}"
        );
    }
}

#[tokio::test]
async fn search_listing_price_and_source_tools_work_through_mcp() {
    let h = harness().await;

    let body = call_tool(&h.router, ADMIN, "search_listings", json!({
        "query": "snes original",
        "sources": ["loja-exemplo", "classificados-exemplo"],
        "filters": { "max_price": { "currency": "BRL", "minor_units": 25000 }, "conditions": ["used"] },
        "order": "relevance",
        "limit": 10,
        "wait_ms": 3000
    }))
    .await;
    let result = ok_result(&body);
    let search = &result["structuredContent"];
    assert_eq!(search["status"], "complete");
    assert_eq!(search["total"], 3);
    assert_eq!(search["items"].as_array().unwrap().len(), 3);
    assert!(search["unsupported_filters"]
        .as_array()
        .unwrap()
        .contains(&json!("price_max")));
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("untrusted"));
    let search_id = search["search_id"].as_str().unwrap().to_owned();
    let first_listing = search["items"][0]["listing_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Poll page by id.
    let page = call_tool(
        &h.router,
        ADMIN,
        "get_search_results",
        json!({ "search_id": search_id, "limit": 2 }),
    )
    .await;
    let page = ok_result(&page);
    assert_eq!(
        page["structuredContent"]["items"].as_array().unwrap().len(),
        2
    );
    assert!(page["structuredContent"]["next_cursor"].is_string());

    // Listing detail and price history.
    let listing = call_tool(
        &h.router,
        ADMIN,
        "get_listing",
        json!({ "listing_id": first_listing }),
    )
    .await;
    let listing = ok_result(&listing);
    assert_eq!(
        listing["structuredContent"]["card"]["listing_id"],
        first_listing
    );
    let text = listing["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("Untrusted") || text.contains("untrusted"),
        "text: {text}"
    );
    let prices = call_tool(
        &h.router,
        ADMIN,
        "get_price_history",
        json!({ "listing_id": first_listing }),
    )
    .await;
    let prices = ok_result(&prices);
    assert_eq!(
        prices["structuredContent"]["points"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Resolve by URL goes only through an authorized source.
    let resolved = call_tool(
        &h.router,
        ADMIN,
        "get_listing",
        json!({ "url": "https://loja-exemplo.example.invalid/item/snes-2" }),
    )
    .await;
    let resolved = ok_result(&resolved);
    assert_eq!(
        resolved["structuredContent"]["card"]["title"],
        "SNES usado com dois controles"
    );
    let refused = call_tool(
        &h.router,
        ADMIN,
        "get_listing",
        json!({ "url": "https://evil.invalid/item/1" }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);

    let absent = call_tool(
        &h.router,
        ADMIN,
        "marketplace_status",
        json!({"source":"olx"}),
    )
    .await;
    assert_eq!(
        ok_result(&absent)["structuredContent"]["state"],
        "not_registered"
    );
    let present = call_tool(
        &h.router,
        ADMIN,
        "marketplace_status",
        json!({"source":"loja-exemplo"}),
    )
    .await;
    assert_eq!(ok_result(&present)["structuredContent"]["state"], "enabled");

    // Sources list with filters.
    let sources = call_tool(&h.router, ADMIN, "list_sources", json!({})).await;
    let sources = ok_result(&sources);
    let list = sources["structuredContent"]["sources"].as_array().unwrap();
    assert_eq!(list.len(), 4);
    assert!(list
        .iter()
        .any(|s| s["id"] == "loja-exemplo" && s["fixture"] == true));
    let retail = call_tool(
        &h.router,
        ADMIN,
        "list_sources",
        json!({ "group": "retail" }),
    )
    .await;
    let retail = ok_result(&retail);
    let retail_list = retail["structuredContent"]["sources"].as_array().unwrap();
    assert_eq!(retail_list.len(), 1);
    assert_eq!(retail_list[0]["id"], "loja-exemplo");
    let with_search = call_tool(
        &h.router,
        ADMIN,
        "list_sources",
        json!({ "capability": "search" }),
    )
    .await;
    assert_eq!(
        ok_result(&with_search)["structuredContent"]["sources"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn write_without_scope_is_refused_and_creates_nothing() {
    // AC-18 through MCP: read-only token cannot write, nothing is created.
    let h = harness().await;
    let (_, read_only) = h
        .engine
        .create_token(
            PersonId::parse("rui").unwrap(),
            "mcp-read".into(),
            vec![
                Scope::SourcesRead,
                Scope::ListingsRead,
                Scope::FavoritesRead,
                Scope::WatchesRead,
            ],
        )
        .await
        .unwrap();

    let sources = call_tool(&h.router, &read_only, "list_sources", json!({})).await;
    assert_eq!(
        ok_result(&sources)["structuredContent"]["sources"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    let search = call_tool(
        &h.router,
        &read_only,
        "search_listings",
        json!({ "query": "snes", "sources": ["loja-exemplo"], "wait_ms": 3000 }),
    )
    .await;
    let search = ok_result(&search);
    let listing_id = search["structuredContent"]["items"][0]["listing_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let name = search["structuredContent"]["items"][0]["title"]
        .as_str()
        .unwrap()
        .to_owned();

    let refused = call_tool(
        &h.router,
        &read_only,
        "add_favorite",
        json!({
            "listing_id": listing_id, "idempotency_key": "rui-fav-1"
        }),
    )
    .await;
    assert_eq!(
        refused["result"]["isError"], true,
        "write must be refused: {refused}"
    );
    assert!(refused["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("forbidden"));
    assert!(refused["result"].get("structuredContent").is_none());

    let refused_watch = call_tool(&h.router, &read_only, "create_watch", json!({
        "kind": "listing",
        "listing_id": listing_id,
        "rule": { "type": "price_below", "target": { "currency": "BRL", "minor_units": 500000 } },
        "idempotency_key": "rui-watch-1"
    }))
    .await;
    assert_eq!(refused_watch["result"]["isError"], true);
    assert!(refused_watch["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("forbidden"));

    // Verify nothing was created for rui.
    let rui = Principal {
        person_id: PersonId::parse("rui").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };
    assert!(h.engine.list_favorites(&rui).await.unwrap().is_empty());
    assert!(h.engine.list_watches(&rui).await.unwrap().is_empty());
    let _ = name;
}

#[tokio::test]
async fn favorite_and_watch_write_tools_are_idempotent_and_scoped() {
    let h = harness().await;
    let (_, ana_token) = h
        .engine
        .create_token(
            PersonId::parse("ana").unwrap(),
            "mcp-write".into(),
            vec![
                Scope::SourcesRead,
                Scope::ListingsRead,
                Scope::FavoritesRead,
                Scope::FavoritesWrite,
                Scope::WatchesRead,
                Scope::WatchesWrite,
            ],
        )
        .await
        .unwrap();
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };

    let search = call_tool(
        &h.router,
        &ana_token,
        "search_listings",
        json!({ "query": "snes", "sources": ["loja-exemplo"], "wait_ms": 3000 }),
    )
    .await;
    let search = ok_result(&search);
    let items = search["structuredContent"]["items"].as_array().unwrap();
    let snes2 = items
        .iter()
        .find(|i| i["title"] == "SNES usado com dois controles")
        .unwrap();
    let listing_id = snes2["listing_id"].as_str().unwrap().to_owned();
    assert_eq!(snes2["price"]["minor_units"], 22_000);

    // add_favorite idempotency: same key + same body replays; different body conflicts.
    let add_args =
        json!({ "listing_id": listing_id, "note": "guardar", "idempotency_key": "ana-fav-1" });
    let first = call_tool(&h.router, &ana_token, "add_favorite", add_args.clone()).await;
    let first = ok_result(&first);
    let favorite_id = first["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let replay = call_tool(&h.router, &ana_token, "add_favorite", add_args).await;
    let replay = ok_result(&replay);
    assert_eq!(replay["structuredContent"]["id"], favorite_id);
    let conflict = call_tool(
        &h.router,
        &ana_token,
        "add_favorite",
        json!({
            "listing_id": listing_id, "note": "outra nota", "idempotency_key": "ana-fav-1"
        }),
    )
    .await;
    assert_eq!(conflict["result"]["isError"], true);
    assert!(conflict["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("idempotency"));

    let favorites = call_tool(&h.router, &ana_token, "list_favorites", json!({})).await;
    let favorites = ok_result(&favorites);
    assert_eq!(
        favorites["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        favorites["structuredContent"]["items"][0]["favorite"]["id"],
        favorite_id
    );

    let remove = call_tool(
        &h.router,
        &ana_token,
        "remove_favorite",
        json!({ "listing_id": listing_id, "idempotency_key": "ana-rm-1" }),
    )
    .await;
    assert_eq!(ok_result(&remove)["structuredContent"]["removed"], true);

    // create_watch -> run (through the engine) -> list_alerts -> pause -> update -> delete.
    let created = call_tool(&h.router, &ana_token, "create_watch", json!({
        "kind": "listing",
        "listing_id": listing_id,
        "rule": { "type": "price_below", "target": { "currency": "BRL", "minor_units": 25000 }, "notify_first_below": true, "rearm_hysteresis_bps": 0 },
        "interval_seconds": 3600,
        "idempotency_key": "ana-watch-1"
    }))
    .await;
    let created = ok_result(&created);
    let watch_id = created["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(created["structuredContent"]["rule_version"], 1);
    let replay = call_tool(&h.router, &ana_token, "create_watch", json!({
        "kind": "listing",
        "listing_id": listing_id,
        "rule": { "type": "price_below", "target": { "currency": "BRL", "minor_units": 25000 }, "notify_first_below": true, "rearm_hysteresis_bps": 0 },
        "interval_seconds": 3600,
        "idempotency_key": "ana-watch-1"
    }))
    .await;
    assert_eq!(ok_result(&replay)["structuredContent"]["id"], watch_id);

    let watch_id_typed = shopper_domain::WatchId::parse(&watch_id).unwrap();
    let occurrences = h.engine.run_watch_now(&ana, &watch_id_typed).await.unwrap();
    assert_eq!(occurrences.len(), 1);

    let alerts = call_tool(
        &h.router,
        &ana_token,
        "list_alerts",
        json!({ "unread": true }),
    )
    .await;
    let alerts = ok_result(&alerts);
    assert_eq!(
        alerts["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(alerts["structuredContent"]["unread"], 1);
    assert_eq!(
        alerts["structuredContent"]["items"][0]["card"]["title"],
        "SNES usado com dois controles"
    );

    let paused = call_tool(
        &h.router,
        &ana_token,
        "pause_watch",
        json!({ "watch_id": watch_id, "idempotency_key": "ana-pause-1" }),
    )
    .await;
    assert_eq!(ok_result(&paused)["structuredContent"]["state"], "paused");

    let updated = call_tool(&h.router, &ana_token, "update_watch", json!({
        "watch_id": watch_id,
        "patch": {
            "rule": { "type": "price_below", "target": { "currency": "BRL", "minor_units": 20000 }, "notify_first_below": true, "rearm_hysteresis_bps": 0 },
            "interval_seconds": 1800
        },
        "idempotency_key": "ana-update-1"
    }))
    .await;
    let updated = ok_result(&updated);
    assert_eq!(updated["structuredContent"]["rule_version"], 2);
    assert_eq!(updated["structuredContent"]["interval_seconds"], 1800);

    let watches = call_tool(
        &h.router,
        &ana_token,
        "list_watches",
        json!({ "state": "paused" }),
    )
    .await;
    assert_eq!(
        ok_result(&watches)["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let deleted = call_tool(
        &h.router,
        &ana_token,
        "delete_watch",
        json!({ "watch_id": watch_id, "idempotency_key": "ana-del-1" }),
    )
    .await;
    assert_eq!(ok_result(&deleted)["structuredContent"]["deleted"], true);
    // Replaying the same key returns the original result, not "not found".
    let replay = call_tool(
        &h.router,
        &ana_token,
        "delete_watch",
        json!({ "watch_id": watch_id, "idempotency_key": "ana-del-1" }),
    )
    .await;
    assert_eq!(ok_result(&replay)["structuredContent"]["deleted"], true);
    let watches = call_tool(&h.router, &ana_token, "list_watches", json!({})).await;
    assert!(ok_result(&watches)["structuredContent"]["items"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn protocol_errors_and_origin_checks_are_typed() {
    let h = harness().await;

    // Unknown tool -> JSON-RPC invalid params.
    let (_, unknown) = rpc(&h.router, ADMIN, json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{ "name":"buy_now","arguments":{} }
    })).await;
    assert_eq!(unknown["error"]["code"], -32602);
    assert!(unknown["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown tool"));

    // Missing required arguments -> invalid params.
    let (_, invalid) = rpc(&h.router, ADMIN, json!({
        "jsonrpc":"2.0","id":2,"method":"tools/call","params":{ "name":"search_listings","arguments":{} }
    })).await;
    assert_eq!(invalid["error"]["code"], -32602);

    let (_, invalid) = rpc(&h.router, ADMIN, json!({
        "jsonrpc":"2.0","id":3,"method":"tools/call","params":{ "name":"get_listing","arguments":{} }
    })).await;
    assert_eq!(invalid["error"]["code"], -32602);

    // Unknown method.
    let (_, method) = rpc(
        &h.router,
        ADMIN,
        json!({"jsonrpc":"2.0","id":4,"method":"resources/list"}),
    )
    .await;
    assert_eq!(method["error"]["code"], -32601);

    // Malformed JSON.
    let (status, parse) = post_raw(&h.router, Some(ADMIN), "{not json", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(parse["error"]["code"], -32700);

    // Foreign browser origins are refused.
    let (status, body) = post_raw(
        &h.router,
        Some(ADMIN),
        &json!({"jsonrpc":"2.0","id":5,"method":"ping"}).to_string(),
        Some("https://evil.invalid"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], -32600);
    // Loopback same-origin pages are accepted.
    let (status, _) = post_raw(
        &h.router,
        Some(ADMIN),
        &json!({"jsonrpc":"2.0","id":6,"method":"ping"}).to_string(),
        Some("http://127.0.0.1:8787"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Batch: one request plus one notification -> single response element.
    let (status, batch) = post_raw(
        &h.router,
        Some(ADMIN),
        &json!([
            {"jsonrpc":"2.0","id":8,"method":"ping"},
            {"jsonrpc":"2.0","method":"notifications/initialized"}
        ])
        .to_string(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let responses = batch.as_array().unwrap();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["id"], 8);
}

#[tokio::test]
async fn a_tool_says_what_each_store_allows_and_what_nobody_checked() {
    let h = harness().await;
    let ask = |source: &'static str| {
        let router = h.router.clone();
        async move {
            call_tool(
                &router,
                ADMIN,
                "get_store_capabilities",
                json!({ "source": source }),
            )
            .await
        }
    };
    let ways = |body: &Value| ok_result(body)["structuredContent"]["actions"].clone();

    let store = ask("mercado-livre").await;
    let actions = ways(&store);
    assert_eq!(actions.as_object().unwrap().len(), 11);
    assert_eq!(actions["search"]["way"], "official_api");
    assert!(actions["search"]["terms"].as_str().unwrap().contains("7.6"));
    assert_eq!(actions["buy"]["way"], "by_hand");
    assert_eq!(
        ok_result(&store)["structuredContent"]["checked_on"],
        "2026-12-30"
    );
    assert_eq!(
        ok_result(&store)["structuredContent"]["answers_tools"],
        false
    );

    let actions = ways(&ask("olx").await);
    assert_eq!(actions["search"]["way"], "forbidden");
    assert_eq!(actions["advertise"]["way"], "by_hand");
    assert_eq!(actions["purchases"]["way"], "unverified");
    let actions = ways(&ask("aliexpress").await);
    assert_eq!(actions["search"]["way"], "public_page");
    assert_eq!(actions["purchases"]["way"], "forbidden");

    // A store without a file promises nothing it was not asked about.
    let open = ask("loja-exemplo").await;
    let actions = ways(&open);
    assert_eq!(actions["search"]["way"], "public_page");
    assert_eq!(actions["advertise"]["way"], "unverified");
    assert!(ok_result(&open)["structuredContent"]["checked_on"].is_null());
    let nowhere = ask("loja-que-nao-existe").await;
    assert_eq!(nowhere["result"]["isError"], true);
}

#[tokio::test]
async fn a_store_read_by_a_device_is_said_to_answer_only_on_the_page() {
    use shopper_domain::devices::{AppState, PairRequest, Turn, PROTOCOL};
    use shopper_domain::SourceId;
    const TERMS: &[shopper_domain::device_terms::StoreTerms] =
        &[shopper_domain::device_terms::StoreTerms {
            app: "loja-exemplo",
            read_on: "2026-12-01",
            says: &["Nada de leitura automática."],
            not_read: None,
            risk: "Perder a conta.",
            address: "https://loja-exemplo.example.invalid/termos",
        }];
    // The store is, as Mercado Livre, off for everybody who has no device.
    let pages = tempdir().unwrap();
    std::fs::create_dir_all(pages.path().join("sources")).unwrap();
    let manifest =
        std::fs::read_to_string(fixtures_root().join("sources/loja-exemplo.yaml")).unwrap();
    assert!(manifest.contains("  enabled: true"));
    std::fs::write(
        pages.path().join("sources/loja-exemplo.yaml"),
        manifest.replace("  enabled: true", "  enabled: false"),
    )
    .unwrap();
    std::fs::write(pages.path().join("routes.json"), "[]").unwrap();
    let h = harness_with(
        pages.path(),
        EngineConfig {
            device_terms: TERMS,
            ..Default::default()
        },
    )
    .await;
    let store = SourceId::parse("loja-exemplo").unwrap();
    let said = |body: &Value| {
        ok_result(body)["structuredContent"]["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["id"] == "loja-exemplo")
            .unwrap()
            .clone()
    };
    let before = said(&call_tool(&h.router, ADMIN, "list_sources", json!({})).await);
    assert_eq!(before["only_on_page"], false);
    assert_eq!(before["answers_tools"], false);

    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };
    let code = h.engine.new_pairing_code(&ana).unwrap().code;
    let device = h
        .engine
        .pair_device(&PairRequest {
            protocol: PROTOCOL,
            code,
            name: "Sala".into(),
        })
        .await
        .unwrap();
    let turn = Turn {
        protocol: PROTOCOL,
        need: None,
        apps: vec![AppState {
            app: store.clone(),
            name: "Loja Exemplo".into(),
            proven: true,
            need: None,
        }],
    };
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(60),
        h.engine.device_turn(&device.token, turn),
    )
    .await;
    h.engine
        .allow_store(&ana, &store, "2026-12-01")
        .await
        .unwrap();
    let (_, token) = h
        .engine
        .create_agent_token(
            ana.person_id.clone(),
            "leitor".into(),
            vec![Scope::SourcesRead, Scope::ListingsRead],
        )
        .await
        .unwrap();
    let body = call_tool(&h.router, &token, "list_sources", json!({})).await;
    let mine = said(&body);
    assert_eq!(mine["only_on_page"], true, "{mine}");
    assert_eq!(mine["answers_tools"], false);
    assert!(ok_result(&body)["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("only when the person searches on the page, never through a tool: Loja Exemplo"));
    let body = call_tool(
        &h.router,
        &token,
        "marketplace_status",
        json!({ "source": "loja-exemplo" }),
    )
    .await;
    assert_eq!(ok_result(&body)["structuredContent"]["only_on_page"], true);
    assert_eq!(
        ok_result(&body)["structuredContent"]["answers_tools"],
        false
    );
    // What the list says is what happens.
    let search = call_tool(
        &h.router,
        &token,
        "search_listings",
        json!({ "query": "snes", "sources": ["loja-exemplo"], "wait_ms": 3000 }),
    )
    .await;
    let found = &search["result"]["structuredContent"]["items"];
    assert!(
        found.is_null() || found.as_array().unwrap().is_empty(),
        "{search}"
    );
}
