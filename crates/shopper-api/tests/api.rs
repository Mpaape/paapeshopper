use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use shopper_api::api_router;
use shopper_domain::auth::{Scope, TokenRecord};
use shopper_domain::PersonId;
use shopper_engine::{Engine, EngineConfig, FixedClock};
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
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let fetcher = Arc::new(FixtureFetcher::load(&fixtures_root()).unwrap());
    let mut registry = Registry::new();
    registry
        .load_dir(&fixtures_root().join("sources"), fetcher, true)
        .unwrap();
    let clock = Arc::new(FixedClock::new(datetime!(2026-12-27 15:00 UTC)));
    let engine = Engine::new(
        repo.clone(),
        Arc::new(registry),
        clock,
        EngineConfig {
            admin_token: Some(ADMIN.to_owned()),
            search_deadline_seconds: 5,
            person_confirms: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let router = api_router().with_state(engine.clone());
    Harness {
        engine,
        router,
        _dir: dir,
    }
}

async fn call(
    router: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
    extra_header: Option<(&str, &str)>,
) -> (StatusCode, Value, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some((name, value)) = extra_header {
        builder = builder.header(name, value);
    }
    let request = match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&value).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value, content_type)
}

async fn run_search(router: &Router, body: Value) -> Value {
    let (status, search, _) = call(
        router,
        Method::POST,
        "/api/v1/searches",
        Some(ADMIN),
        Some(body),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "create search failed: {search}"
    );
    let id = search["id"].as_str().unwrap().to_owned();
    for _ in 0..200 {
        let (_, page, _) = call(
            router,
            Method::GET,
            &format!("/api/v1/searches/{id}"),
            Some(ADMIN),
            None,
            None,
        )
        .await;
        if page["status"].is_string() && page["status"] != "queued" && page["status"] != "running" {
            return page;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    panic!("search did not finish");
}

#[tokio::test]
async fn health_endpoints_are_public_and_ready_reports_the_store() {
    let h = harness().await;
    let (status, body, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/health/live",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    let (status, body, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/health/ready",
        None,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ready");
}

#[tokio::test]
async fn missing_or_invalid_token_is_401_with_the_error_envelope() {
    let h = harness().await;
    for token in [None, Some("not-a-real-token")] {
        let (status, body, _) =
            call(&h.router, Method::GET, "/api/v1/sources", token, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "unauthorized");
        assert_eq!(body["retryable"], false);
        assert!(body["correlation_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty()));
    }
}

#[tokio::test]
async fn search_over_http_is_progressive_paged_and_streamed() {
    let h = harness().await;
    let body = json!({
        "query": "snes original",
        "sources": ["loja-exemplo", "classificados-exemplo"],
        "filters": {
            "max_price": { "currency": "BRL", "minor_units": 25000 },
            "conditions": ["used"]
        },
        "order": "relevance",
        "limit": 25
    });
    let (status, run, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/searches",
        Some(ADMIN),
        Some(body),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let id = run["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("srch_"));

    let mut terminal = None;
    for _ in 0..200 {
        let (status, page, _) = call(
            &h.router,
            Method::GET,
            &format!("/api/v1/searches/{id}"),
            Some(ADMIN),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        if page["status"] == "complete" || page["status"] == "partial" || page["status"] == "failed"
        {
            terminal = Some(page);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let page = terminal.expect("search finished");
    assert_eq!(page["status"], "complete");
    assert_eq!(page["partial"], false);
    assert_eq!(page["sources"].as_array().unwrap().len(), 2);
    assert!(page["unsupported_filters"]
        .as_array()
        .unwrap()
        .contains(&json!("price_max")));

    // Results with pagination.
    let (status, results, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/searches/{id}/results?limit=2"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(results["total"], 3);
    assert_eq!(results["items"].as_array().unwrap().len(), 2);
    let cursor = results["next_cursor"].as_str().unwrap().to_owned();
    let (status, second, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/searches/{id}/results?limit=2&cursor={cursor}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert!(second["next_cursor"].is_null());
    assert_eq!(second["excluded"]["excluded_unknown_price"], 2);

    // Tampered cursor -> 400 invalid_cursor in the envelope.
    let (status, error, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/searches/{id}/results?cursor={cursor}x"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["code"], "invalid_cursor");

    // SSE stream for a finished search emits the terminal status and closes.
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/searches/{id}/events"))
        .header("authorization", format!("Bearer {ADMIN}"))
        .body(Body::empty())
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("event: status"), "sse body: {text}");
    assert!(text.contains("\"status\":\"complete\""), "sse body: {text}");

    // History recorded the query.
    let (_, history, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/history",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(history["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn scopes_are_enforced_per_route() {
    let h = harness().await;
    let (record, plaintext) = h
        .engine
        .create_token(
            PersonId::parse("rui").unwrap(),
            "read-only".into(),
            vec![Scope::ListingsRead],
        )
        .await
        .unwrap();
    assert!(record.token_hash.len() == 64);

    // Allowed by listings:read.
    let (status, _, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/sources",
        Some(&plaintext),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/favorites",
        Some(&plaintext),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");

    // AC-18: a write without watchers/favorites scope is refused and creates nothing.
    let (status, body, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/watches",
        Some(&plaintext),
        Some(json!({
            "kind": "query",
            "query": { "query": "snes" },
            "rule": { "type": "new_results", "notify_existing": false }
        })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");
    let (_, watches, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/watches",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert!(watches["watches"].as_array().unwrap().is_empty());

    // Admin-only routes refuse a listings token.
    let (status, _, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/sources/loja-exemplo/disable",
        Some(&plaintext),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/admin/audit",
        Some(&plaintext),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The search route works with listings:read.
    let body = json!({ "query": "snes", "sources": ["loja-exemplo"] });
    let (status, run, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/searches",
        Some(&plaintext),
        Some(body),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(run["person_id"], "rui");
    // Another person (admin = operator) cannot read rui's search.
    let id = run["id"].as_str().unwrap();
    let (status, _, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/searches/{id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn favorites_and_collections_are_idempotent_over_http() {
    let h = harness().await;
    let page = run_search(
        &h.router,
        json!({ "query": "snes", "sources": ["loja-exemplo"] }),
    )
    .await;
    let (_, results, _) = call(
        &h.router,
        Method::GET,
        &format!(
            "/api/v1/searches/{}/results",
            page["search_id"].as_str().unwrap()
        ),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    let listing_id = results["items"][0]["listing_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // AC-19 over HTTP: same key + same body replays; different body conflicts.
    let body = json!({ "listing_id": listing_id, "note": "guardar" });
    let (status, first, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/favorites",
        Some(ADMIN),
        Some(body.clone()),
        Some(("idempotency-key", "fav-key-1")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, replay, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/favorites",
        Some(ADMIN),
        Some(body),
        Some(("idempotency-key", "fav-key-1")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(first["id"], replay["id"]);
    let (status, conflict, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/favorites",
        Some(ADMIN),
        Some(json!({ "listing_id": listing_id, "note": "outra nota" })),
        Some(("idempotency-key", "fav-key-1")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["code"], "idempotency_conflict");

    let (status, favorites, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/favorites",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(favorites["items"].as_array().unwrap().len(), 1);
    assert_eq!(favorites["items"][0]["favorite"]["note"], "guardar");
    assert!(favorites["items"][0]["card"]["title"].is_string());

    // Collections CRUD.
    let (status, col, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/collections",
        Some(ADMIN),
        Some(json!({ "title": "RetroGaming 2027" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let col_id = col["id"].as_str().unwrap().to_owned();
    let (status, added, _) = call(
        &h.router,
        Method::POST,
        &format!("/api/v1/collections/{col_id}/items"),
        Some(ADMIN),
        Some(json!({ "listing_id": listing_id })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(added["added"], true);
    let (_, added_again, _) = call(
        &h.router,
        Method::POST,
        &format!("/api/v1/collections/{col_id}/items"),
        Some(ADMIN),
        Some(json!({ "listing_id": listing_id })),
        None,
    )
    .await;
    assert_eq!(added_again["added"], false);
    let (status, detail, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/collections/{col_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["items"].as_array().unwrap().len(), 1);
    let (status, renamed, _) = call(
        &h.router,
        Method::PATCH,
        &format!("/api/v1/collections/{col_id}"),
        Some(ADMIN),
        Some(json!({ "title": "Homelab" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["title"], "Homelab");
    let (status, _, _) = call(
        &h.router,
        Method::DELETE,
        &format!("/api/v1/collections/{col_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, missing, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/collections/{col_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["code"], "not_found");

    // Removing a favorite is idempotent.
    for _ in 0..2 {
        let (status, _, _) = call(
            &h.router,
            Method::DELETE,
            &format!("/api/v1/favorites/{listing_id}"),
            Some(ADMIN),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}

#[tokio::test]
async fn watches_and_alerts_flow_over_http() {
    let h = harness().await;
    let (status, detail, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/listings/resolve",
        Some(ADMIN),
        Some(json!({ "url": "https://loja-exemplo.example.invalid/item/snes-2" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "resolve failed: {detail}");
    let listing_id = detail["card"]["listing_id"].as_str().unwrap().to_owned();

    let body = json!({
        "kind": "listing",
        "listing_id": listing_id,
        "rule": {
            "type": "price_below",
            "target": { "currency": "BRL", "minor_units": 25000 },
            "notify_first_below": true,
            "rearm_hysteresis_bps": 0
        },
        "interval_seconds": 3600
    });
    let (status, watch, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/watches",
        Some(ADMIN),
        Some(body),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "watch create failed: {watch}");
    let watch_id = watch["id"].as_str().unwrap().to_owned();
    assert_eq!(watch["state"], "active");

    let (status, ran, _) = call(
        &h.router,
        Method::POST,
        &format!("/api/v1/watches/{watch_id}/run"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "watch run failed: {ran}");
    assert_eq!(ran["occurrences"].as_array().unwrap().len(), 1);
    let alert_id = ran["occurrences"][0]["id"].as_str().unwrap().to_owned();

    let (status, alerts, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/alerts?unread=true",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(alerts["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(alerts["unread"], 1);
    assert_eq!(
        alerts["alerts"][0]["card"]["title"],
        "SNES usado com dois controles"
    );
    let (status, _, _) = call(
        &h.router,
        Method::POST,
        &format!("/api/v1/alerts/{alert_id}/read"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, alerts, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/alerts?unread=true",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(alerts["alerts"].as_array().unwrap().len(), 0);
    assert_eq!(alerts["unread"], 0);

    // Pausing and deleting a watch.
    let (status, paused, _) = call(
        &h.router,
        Method::PATCH,
        &format!("/api/v1/watches/{watch_id}"),
        Some(ADMIN),
        Some(json!({ "state": "paused" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused["state"], "paused");
    let (status, _, _) = call(
        &h.router,
        Method::DELETE,
        &format!("/api/v1/watches/{watch_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = call(
        &h.router,
        Method::DELETE,
        &format!("/api/v1/watches/{watch_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Listing detail and history endpoints.
    let (status, detail, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/listings/{listing_id}"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["card"]["price"]["minor_units"], 22_000);
    let (status, prices, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/listings/{listing_id}/prices"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!prices["points"].as_array().unwrap().is_empty());
    let (status, questions, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/listings/{listing_id}/questions"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    // The fixture store has no official questions API: honest refusal, not empty.
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(questions["code"], "unsupported_operation");
    let (status, questions, _) = call(
        &h.router,
        Method::GET,
        &format!("/api/v1/listings/{listing_id}/questions?limit=51"),
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(questions["code"], "invalid_request");
}

#[tokio::test]
async fn invalid_input_and_unknown_routes_use_the_error_envelope() {
    let h = harness().await;
    // Domain validation error.
    let (status, body, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/searches",
        Some(ADMIN),
        Some(json!({ "query": "   " })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_request");
    assert!(body["message"].as_str().unwrap().contains("query"));

    // Malformed JSON is wrapped too.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/searches")
        .header("authorization", format!("Bearer {ADMIN}"))
        .header("content-type", "application/json")
        .body(Body::from("{not json"))
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["code"], "invalid_request");

    // Bad identifiers.
    let (status, body, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/listings/lst_BAD",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_request");

    // Unknown route.
    let (status, body, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/does-not-exist",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");

    // AC-17 through HTTP: private/foreign URLs are refused before fetching.
    let (status, body, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/listings/resolve",
        Some(ADMIN),
        Some(json!({ "url": "http://127.0.0.1/secret" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "policy_blocked");
    let (status, _, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/listings/resolve",
        Some(ADMIN),
        Some(json!({ "url": "https://unknown.invalid/item/1" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn catalog_reports_honest_coverage_and_admin_routes_work() {
    let h = harness().await;
    let (status, catalog, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/catalog",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The 112 of the first list and the ones added since. The counters say
    // what the entries say, whatever their number.
    let entries = catalog["candidates"].as_array().unwrap();
    assert!(entries.len() >= 112);
    assert_eq!(catalog["count"], entries.len());
    assert_eq!(catalog["coverage"]["candidates"], entries.len());
    let with = |operation: &str| {
        entries
            .iter()
            .filter(|entry| {
                let operations = entry["certified_operations"].as_array().unwrap();
                operations.iter().any(|known| known == operation)
            })
            .count()
    };
    assert_eq!(catalog["coverage"]["certified_search"], with("search"));
    assert_eq!(catalog["coverage"]["certified_detail"], with("get_listing"));
    assert!(with("search") >= 3);
    // A store that is not searched says why to whoever reads the page.
    assert!(entries
        .iter()
        .filter(|entry| entry["status"] == "blocked")
        .all(|entry| !entry["reason"].as_str().unwrap().is_empty()));

    let (status, sources, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/sources",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sources = sources["sources"].as_array().unwrap().clone();
    assert!(sources
        .iter()
        .any(|s| s["id"] == "loja-exemplo" && s["fixture"] == true && s["enabled"] == true));
    let (_, catalog_source, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/sources/loja-exemplo",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(catalog_source["version"], "0.1.0");

    // Disable / enable are audited.
    let (status, disabled, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/sources/loja-exemplo/disable",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disabled["enabled"], false);
    let (status, enabled, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/sources/loja-exemplo/enable",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(enabled["enabled"], true);
    let (status, audit, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/admin/audit",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entries = audit["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["operation"] == "source.disable"));
    assert!(entries.iter().any(|e| e["operation"] == "source.enable"));

    // Probe works on an enabled fixture source and records health.
    let (status, probe, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/sources/loja-exemplo/probe",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "probe failed: {probe}");
    assert_eq!(probe["health"]["state"], "healthy");

    // Export carries personal data without secrets or token hashes.
    let (status, export, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/export",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(export["person_id"], "operator");
    assert!(export["favorites"].is_array());
    assert!(!export.to_string().contains(ADMIN));

    // Accounts connect answers honestly that interactive flows are not in this build.
    let (status, body, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/accounts/connect",
        Some(ADMIN),
        Some(json!({ "source_id": "loja-exemplo" })),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "invalid_request");
    let (status, accounts, _) = call(
        &h.router,
        Method::GET,
        "/api/v1/accounts",
        Some(ADMIN),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(accounts["accounts"].as_array().unwrap().is_empty());
    let _ = TokenRecord {
        kind: Default::default(),
        id: shopper_domain::TokenId::parse("tok_01j0000000000000000000000a").unwrap(),
        person_id: PersonId::parse("ana").unwrap(),
        label: "x".into(),
        token_hash: "y".into(),
        scopes: vec![],
        created_at: datetime!(2026-12-27 15:00 UTC),
        last_used_at: None,
        revoked_at: None,
        expires_at: None,
    };
}

#[tokio::test]
async fn an_agent_reads_no_contact_and_finds_no_way_to_confirm() {
    let h = harness().await;
    let draft: shopper_domain::ListingDraft = serde_json::from_value(json!({
        "native_id": "snes-2",
        "title": "SNES, zap 21 99999-0000",
        "description": "Fale em loja@example.org",
        "url": "https://loja-exemplo.example.invalid/item/snes-2",
        "price": { "currency": "BRL", "minor_units": 9000 },
        "price_kind": "fixed",
    }))
    .unwrap();
    let recorded = h
        .engine
        .repository()
        .record_listing(
            &shopper_domain::SourceId::parse("loja-exemplo").unwrap(),
            "public",
            &draft,
            h.engine.now(),
            "test",
        )
        .await
        .unwrap();
    let uri = format!("/api/v1/listings/{}", recorded.listing_id);
    let ana = PersonId::parse("ana").unwrap();
    let (_, agent) = h
        .engine
        .create_agent_token(
            ana.clone(),
            "assistente".into(),
            vec![Scope::ListingsRead, Scope::RequestsRead, Scope::BuyRequest],
        )
        .await
        .unwrap();
    let (_, person) = h
        .engine
        .create_token(ana, "navegador".into(), vec![Scope::ListingsRead])
        .await
        .unwrap();
    for (token, covered) in [(&agent, true), (&person, false)] {
        let (status, body, _) = call(&h.router, Method::GET, &uri, Some(token), None, None).await;
        assert_eq!(status, StatusCode::OK);
        let text = body.to_string();
        assert_eq!(text.contains("99999-0000"), !covered);
        assert_eq!(text.contains("loja@example.org"), !covered);
    }
    // Nor does it take everything of the person at once; the person does, and
    // what was asked of them is read on their page.
    let uri = "/api/v1/export";
    let (status, _, _) = call(&h.router, Method::GET, uri, Some(&agent), None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, all, _) = call(&h.router, Method::GET, uri, Some(&person), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(all["favorites"].is_array());
    assert!(all.get("limits").is_none() && all.get("requests").is_none());
    for path in ["requests", "requests/req_1/confirm", "limits", "agents"] {
        for method in [Method::GET, Method::POST] {
            let uri = format!("/api/v1/{path}");
            let (status, _, _) =
                call(&h.router, method, &uri, Some(&agent), Some(json!({})), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
    }
}

#[tokio::test]
async fn an_agent_sends_the_photo_of_a_draft_as_the_bytes_of_the_file() {
    use shopper_domain::drafts::DraftPatch;
    let h = harness().await;
    let mut tokens = Vec::new();
    for scope in [Scope::DraftsWrite, Scope::ListingsRead] {
        let person = PersonId::parse("ana").unwrap();
        let made = h
            .engine
            .create_agent_token(person, "assistente".into(), vec![scope])
            .await
            .unwrap();
        tokens.push(made.1);
    }
    let agent = h.engine.authenticate(&tokens[0]).await.unwrap().unwrap();
    let draft = h
        .engine
        .create_sale_draft(&agent, DraftPatch::default())
        .await
        .unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(8, 6)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let send = |token: &str, file: Vec<u8>| {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/drafts/{}/photos", draft.id))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(file))
            .unwrap();
        let router = h.router.clone();
        async move { router.oneshot(request).await.unwrap() }
    };
    let refused = send(&tokens[1], png.get_ref().clone()).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let refused = send(&tokens[0], b"<html>".to_vec()).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let kept = send(&tokens[0], png.into_inner()).await;
    assert_eq!(kept.status(), StatusCode::CREATED);
    let bytes = kept.into_body().collect().await.unwrap().to_bytes();
    let photo: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!((&photo["width"], &photo["height"]), (&json!(8), &json!(6)));
    // The person has not looked at it.
    assert_eq!(photo["origin"], Value::Null);
}

#[tokio::test]
async fn an_agent_erases_no_history_and_what_it_opened_here_is_shown_beside_its_request() {
    use shopper_domain::auth::Principal;
    use shopper_domain::requests::{Limits, ReadBefore, RequestRules};
    use shopper_domain::{Currency, Money, SourceId};
    use shopper_engine::requests::PurchaseAsk;
    let h = harness().await;
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };
    let brl = |cents| Money::new(Currency::parse("BRL").unwrap(), cents).unwrap();
    let rules = RequestRules {
        limits: Some(Limits {
            per_purchase: brl(30_000),
            per_month: brl(60_000),
            stores: [SourceId::parse("loja-exemplo").unwrap()].into(),
            from_hour: 0,
            to_hour: 24,
            utc_offset_hours: -3,
            refused_sellers: Default::default(),
        }),
        ..RequestRules::default()
    };
    let repo = h.engine.repository();
    repo.put_request_rules(&ana.person_id, &rules)
        .await
        .unwrap();
    // What the page of an agent gives to the one that also asks.
    let (_, token) = h
        .engine
        .create_agent_token(
            ana.person_id.clone(),
            "assistente".into(),
            vec![
                Scope::ListingsRead,
                Scope::FavoritesRead,
                Scope::HistoryRead,
                Scope::BuyRequest,
            ],
        )
        .await
        .unwrap();
    let get = |uri: String| {
        let (router, token) = (h.router.clone(), token.clone());
        async move {
            let (status, body, _) =
                call(&router, Method::GET, &uri, Some(&token), None, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            body
        }
    };

    let search = json!({ "query": "snes", "sources": ["loja-exemplo"] });
    let (status, run, _) = call(
        &h.router,
        Method::POST,
        "/api/v1/searches",
        Some(&token),
        Some(search),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let search_id = shopper_domain::SearchId::parse(run["id"].as_str().unwrap()).unwrap();
    h.engine
        .wait_for_search(&search_id, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let results = get(format!("/api/v1/searches/{search_id}/results?limit=2")).await;
    let found = results["total"].as_u64().unwrap();
    assert!(found > 0);

    // It reads the history of the person and does not take a line of it away.
    let history = get("/api/v1/history".into()).await;
    let line = history["items"][0]["id"].as_str().unwrap().to_owned();
    for uri in [
        "/api/v1/history".to_owned(),
        format!("/api/v1/history/{line}"),
    ] {
        let (status, _, _) = call(&h.router, Method::DELETE, &uri, Some(&token), None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(h.engine.list_history(&ana, 10).await.unwrap().len(), 1);

    // The words of a seller are covered in a collection too.
    let draft: shopper_domain::ListingDraft = serde_json::from_value(json!({
        "native_id": "snes-ana",
        "title": "SNES, zap 21 99\u{200b}999-0000",
        "url": "https://loja-exemplo.example.invalid/item/snes-ana",
        "price": { "currency": "BRL", "minor_units": 22_000 },
        "price_kind": "fixed",
        "condition": "used",
    }))
    .unwrap();
    let listing = repo
        .record_listing(
            &SourceId::parse("loja-exemplo").unwrap(),
            "public",
            &draft,
            h.engine.now(),
            "test",
        )
        .await
        .unwrap()
        .listing_id;
    let collection = h.engine.create_collection(&ana, "Jogos").await.unwrap().id;
    h.engine.add_favorite(&ana, &listing, None).await.unwrap();
    h.engine
        .add_collection_item(&ana, &collection, &listing)
        .await
        .unwrap();
    let kept = get(format!("/api/v1/collections/{collection}")).await;
    assert_eq!(kept["items"][0]["title"], "SNES, zap [contato oculto]");

    // What it opened here is beside what it asks for, as with the tools.
    get(format!("/api/v1/listings/{listing}")).await;
    let agent = h.engine.authenticate(&token).await.unwrap().unwrap();
    let ask = PurchaseAsk {
        listing_id: listing.clone(),
        quantity: 1,
        variant: None,
        reason: None,
    };
    let asked = h.engine.request_purchase(&agent, ask).await.unwrap();
    let read = asked.request().body.clone().unwrap().read_before;
    assert_eq!(read.len(), 2, "{read:?}");
    assert!(matches!(&read[0], ReadBefore::Listing { id, .. } if *id == listing));
    assert_eq!(
        read[1],
        ReadBefore::Search {
            query: "snes".into(),
            offers: found as u32
        }
    );
}
