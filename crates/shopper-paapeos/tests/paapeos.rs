use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use paapeos_app_sdk::{Manifest, Secret};
use serde_json::{json, Value};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::watch::{NewWatch, WatchKind, WatchRule};
use shopper_domain::{Currency, Money, PersonId, SourceId};
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_paapeos::PaapeosApp;
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tempfile::tempdir;
use time::macros::datetime;
use tower::ServiceExt;

const SECRET_VALUE: &str = "paapeos-app-secret-for-tests-0123456789";
const WEB_BASE: &str = "http://127.0.0.1:8787";

struct Harness {
    engine: Arc<Engine>,
    router: Router,
    _dir: tempfile::TempDir,
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn ana() -> Principal {
    Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    }
}

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

async fn harness() -> Harness {
    harness_at(WEB_BASE).await
}

async fn harness_at(web_base: &str) -> Harness {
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
        repo,
        Arc::new(registry),
        clock,
        EngineConfig {
            search_deadline_seconds: 5,
            person_confirms: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let app = PaapeosApp::new(engine.clone(), web_base).unwrap();
    let router = shopper_paapeos::router(Arc::new(app), Secret::Value(SECRET_VALUE.to_owned()));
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
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

fn auth() -> (&'static str, String) {
    ("authorization", format!("Bearer {SECRET_VALUE}"))
}

#[test]
fn manifest_is_valid_and_declares_the_documented_contract() {
    let manifest = Manifest::from_toml(shopper_paapeos::MANIFEST_TOML).unwrap();
    assert!(shopper_paapeos::MANIFEST_TOML.contains("determinística"));
    assert!(shopper_paapeos::MANIFEST_TOML.contains("preço"));
    for word in ["(s)", "(es)", "(fixture)", "example.invalid", "candidat"] {
        assert!(!shopper_paapeos::MANIFEST_TOML.contains(word), "{word}");
    }
    assert_eq!(manifest.app.id.as_str(), "paapeshopper");
    assert_eq!(manifest.app.section.as_str(), "shopping");
    assert_eq!(manifest.app.places.len(), 4);
    assert_eq!(manifest.widgets.len(), 4);
    assert_eq!(manifest.actions.len(), 5);
    let events: Vec<&str> = manifest.events.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        events,
        [
            "alert_created",
            "request_waiting",
            "limits_widened",
            "store_stopped"
        ]
    );
    let search = manifest.search.as_ref().unwrap();
    assert_eq!(search.kinds.len(), 1);
    assert_eq!(search.kinds[0].as_str(), "listing");
    let names: Vec<&str> = manifest.widgets.iter().map(|w| w.screen.as_str()).collect();
    for screen in ["explore", "favorites", "monitors", "sources"] {
        assert!(names.contains(&screen), "missing widget {screen}");
    }
    // Personal member actions with undo or explicit confirmation.
    for action in &manifest.actions {
        assert_eq!(action.role, "member");
        assert!(action.personal);
        assert!(action.params.len() == 1);
    }
}

#[tokio::test]
async fn manifest_and_health_are_served_and_everything_else_needs_the_install_secret() {
    let h = harness().await;
    let (status, manifest) = call(
        &h.router,
        Method::GET,
        "/.well-known/paapeos/manifest",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manifest["app"]["id"], "paapeshopper");
    assert_eq!(manifest["manifest_version"], 1);
    assert_eq!(manifest["search"]["kinds"][0], "listing");

    let (status, health) = call(&h.router, Method::GET, "/paapeos/v1/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health, Value::String("ok".into()));

    // Without the secret, every protocol route refuses.
    for uri in [
        "/paapeos/v1/screens/explore",
        "/paapeos/v1/events",
        "/paapeos/v1/search?q=snes",
    ] {
        let (status, body) = call(&h.router, Method::GET, uri, &[], None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {body}");
    }
    let (status, _) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_add",
        &[],
        Some(json!({"request_id":"x","params":{}})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn screens_show_no_personal_data_without_a_person_and_real_data_with_one() {
    let h = harness().await;
    let bearer = auth();

    // No person header: no personal data, only a neutral notice.
    for screen in ["explore", "favorites", "monitors"] {
        let (status, body) = call(
            &h.router,
            Method::GET,
            &format!("/paapeos/v1/screens/{screen}"),
            &[("authorization", bearer.1.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let blocks = body["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "screen {screen}: {body}");
        assert_eq!(blocks[0]["type"], "notice");
        assert_eq!(blocks[0]["tone"], "not_configured");
        assert!(!body.to_string().contains("ana"));
    }

    // Sources are not personal and are visible with the secret alone.
    let (status, sources) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/sources",
        &[("authorization", bearer.1.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let blocks = sources["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "hero");
    assert_eq!(blocks[1]["type"], "table");
    // One line for a group, however many stores it has.
    let rows = blocks[1]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].to_string().contains("4 de 4 ligadas"));
    for word in ["(fixture)", "example.invalid", "sintétic", "candidat"] {
        assert!(!sources.to_string().contains(word), "{word}");
    }

    // With a person: empty explore/favorites/monitors render hero + notice.
    let person_headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    for screen in ["favorites", "monitors"] {
        let (status, body) = call(
            &h.router,
            Method::GET,
            &format!("/paapeos/v1/screens/{screen}"),
            &person_headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let blocks = body["blocks"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "hero", "screen {screen}: {body}");
        assert_eq!(blocks.last().unwrap()["type"], "notice");
        assert_eq!(blocks.last().unwrap()["tone"], "empty");
    }
    // The portal is usable even when the standalone interface is private.
    let (status, explore_empty) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/explore",
        &person_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let blocks = explore_empty["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "form");
    assert!(!explore_empty.to_string().contains(WEB_BASE));
    assert!(blocks
        .iter()
        .any(|b| b["type"] == "notice" && b["tone"] == "empty"));

    // Create a favorite and a watch for ana through the engine, then read the screens.
    let detail = h
        .engine
        .resolve_url(&ana(), "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let listing_id = detail.card.listing_id.clone();
    h.engine
        .add_favorite(&ana(), &listing_id, Some("para a coleção".into()))
        .await
        .unwrap();
    let watch = h
        .engine
        .create_watch(
            &ana(),
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(listing_id.clone()),
                query: None,
                rule: WatchRule::PriceBelow {
                    target: brl(25_000),
                    notify_first_below: true,
                    rearm_hysteresis_bps: 0,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    h.engine.run_watch_now(&ana(), &watch.id).await.unwrap();

    let (_, favorites) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/favorites",
        &person_headers,
        None,
    )
    .await;
    let blocks = favorites["blocks"].as_array().unwrap();
    assert_eq!(blocks[1]["type"], "cards");
    assert_eq!(
        blocks[1]["cards"][0]["title"],
        "SNES usado com dois controles"
    );
    assert_eq!(blocks[1]["cards"][0]["url"], detail.card.url.as_str());
    let text = favorites.to_string();
    assert!(text.contains("R$ 220,00"), "{text}");

    let (_, monitors) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/monitors",
        &person_headers,
        None,
    )
    .await;
    let blocks = monitors["blocks"].as_array().unwrap();
    assert_eq!(blocks[1]["type"], "table");
    let row = blocks[1]["rows"][0].as_array().unwrap();
    assert_eq!(row[2]["label"], "ativo");
    assert!(monitors.to_string().contains("preço abaixo de"));
    // The row offers the declared personal action as a button of the app's own action.
    assert_eq!(row[4]["type"], "command", "row: {row:?}");
    assert_eq!(row[4]["command"]["action"], "call");
    assert_eq!(row[4]["command"]["id"], "app.paapeshopper.watch_pause");

    let (_, explore) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/explore",
        &person_headers,
        None,
    )
    .await;
    let blocks = explore["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "form");
    assert!(!explore.to_string().contains(WEB_BASE));
}

#[tokio::test]
async fn an_empty_monitors_screen_leads_to_creating_one() {
    let h = harness_at("https://shopper.example.org").await;
    let bearer = auth();
    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    for screen in ["favorites", "monitors"] {
        let (status, body) = call(
            &h.router,
            Method::GET,
            &format!("/paapeos/v1/screens/{screen}"),
            &headers,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let text = body.to_string();
        for word in ["(s)", "(es)", "(fixture)", "example.invalid", "candidat"] {
            assert!(!text.contains(word), "{screen}: {word} in {text}");
        }
    }
    let (_, monitors) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/screens/monitors",
        &headers,
        None,
    )
    .await;
    let text = monitors.to_string();
    assert!(!text.contains("interface do PaapeShopper"), "{text}");
    let card = monitors["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "cards" && block["cards"][0]["url"].is_string())
        .expect("link to create a monitor");
    assert_eq!(
        card["cards"][0]["url"],
        "https://shopper.example.org/monitors#novo"
    );
}

#[tokio::test]
async fn actions_are_personal_idempotent_and_typed() {
    let h = harness().await;
    let bearer = auth();
    let detail = h
        .engine
        .resolve_url(&ana(), "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let listing_id = detail.card.listing_id.to_string();
    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];

    // favorite_add succeeds; a retry with the same request_id answers the same without repeating.
    let body = json!({ "request_id": "req-1", "params": { "listing_id": listing_id } });
    let (status, first) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_add",
        &headers,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["outcome"], "succeeded");
    let (_, replay) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_add",
        &headers,
        Some(body),
    )
    .await;
    assert_eq!(replay, first);
    assert_eq!(h.engine.list_favorites(&ana()).await.unwrap().len(), 1);

    // Without the person header nothing changes.
    let (status, refused) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_remove",
        &[
            ("authorization", bearer.1.as_str()),
            ("x-paapeos-version", "0.18.1"),
        ],
        Some(json!({ "request_id": "req-2", "params": { "listing_id": listing_id } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(refused["outcome"], "failed");
    assert_eq!(h.engine.list_favorites(&ana()).await.unwrap().len(), 1);

    // Invalid identifier is a failed outcome, not a server error.
    let (_, invalid) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_add",
        &headers,
        Some(json!({ "request_id": "req-3", "params": { "listing_id": "not-an-id" } })),
    )
    .await;
    assert_eq!(invalid["outcome"], "failed");

    // favorite_remove works and is idempotent in effect.
    let (_, removed) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_remove",
        &headers,
        Some(json!({ "request_id": "req-4", "params": { "listing_id": listing_id } })),
    )
    .await;
    assert_eq!(removed["outcome"], "succeeded");
    assert!(h.engine.list_favorites(&ana()).await.unwrap().is_empty());
    let (_, removed_again) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/favorite_remove",
        &headers,
        Some(json!({ "request_id": "req-5", "params": { "listing_id": listing_id } })),
    )
    .await;
    assert_eq!(removed_again["outcome"], "succeeded");

    // watch_pause and watch_resume change the watch state.
    let watch = h
        .engine
        .create_watch(
            &ana(),
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(detail.card.listing_id.clone()),
                query: None,
                rule: WatchRule::PriceBelow {
                    target: brl(25_000),
                    notify_first_below: true,
                    rearm_hysteresis_bps: 0,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let watch_id = watch.id.to_string();
    let (_, paused) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/watch_pause",
        &headers,
        Some(json!({ "request_id": "req-6", "params": { "watch_id": watch_id } })),
    )
    .await;
    assert_eq!(paused["outcome"], "succeeded");
    let reloaded = h.engine.get_watch(&ana(), &watch.id).await.unwrap();
    assert_eq!(reloaded.state, shopper_domain::watch::WatchState::Paused);
    let (_, resumed) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/watch_resume",
        &headers,
        Some(json!({ "request_id": "req-7", "params": { "watch_id": watch_id } })),
    )
    .await;
    assert_eq!(resumed["outcome"], "succeeded");
    assert_eq!(
        h.engine.get_watch(&ana(), &watch.id).await.unwrap().state,
        shopper_domain::watch::WatchState::Active
    );

    // Unknown action is 404 from the SDK router.
    let (status, _) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/does_not_exist",
        &headers,
        Some(json!({ "request_id": "req-8", "params": {} })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn events_are_personal_cursor_paged_and_require_a_compatible_core() {
    // AC-23 + personal events: a core < 0.17.0 receives no personal event; the
    // internal alert inbox keeps everything; a compatible core gets each
    // occurrence once, in cursor order.
    let h = harness().await;
    let bearer = auth();
    let detail = h
        .engine
        .resolve_url(&ana(), "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    let watch = h
        .engine
        .create_watch(
            &ana(),
            NewWatch {
                kind: WatchKind::Listing,
                listing_id: Some(detail.card.listing_id.clone()),
                query: None,
                rule: WatchRule::PriceBelow {
                    target: brl(25_000),
                    notify_first_below: true,
                    rearm_hysteresis_bps: 0,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let occurrences = h.engine.run_watch_now(&ana(), &watch.id).await.unwrap();
    assert_eq!(occurrences.len(), 1);
    let occurrence_id = occurrences[0].id.to_string();

    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (status, events) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/events?after=",
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list = events["events"].as_array().unwrap();
    assert_eq!(list.len(), 1, "events: {events}");
    assert_eq!(list[0]["id"], "alert_created");
    assert_eq!(list[0]["key"], occurrence_id);
    assert!(list[0]["text"].as_str().unwrap().contains("Alerta:"));
    assert!(list[0]["text"]
        .as_str()
        .unwrap()
        .contains("SNES usado com dois controles"));
    assert_eq!(list[0]["url"], detail.card.url.as_str());
    assert_eq!(events["next"], occurrence_id);

    // Cursor paging: after the last event there is nothing new.
    let (_, after) = call(
        &h.router,
        Method::GET,
        &format!("/paapeos/v1/events?after={occurrence_id}"),
        &headers,
        None,
    )
    .await;
    assert!(after["events"].as_array().unwrap().is_empty());
    assert_eq!(after["next"], occurrence_id);

    // Another person has no events and sees no cursor movement.
    let other = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "rui"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (_, other_events) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/events?after=",
        &other,
        None,
    )
    .await;
    assert!(other_events["events"].as_array().unwrap().is_empty());

    // No person -> nothing personal.
    let (_, anonymous) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/events?after=",
        &[("authorization", bearer.1.as_str())],
        None,
    )
    .await;
    assert!(anonymous["events"].as_array().unwrap().is_empty());

    // Older core that does not know personal events: nothing sent, inbox intact.
    let old_core = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-version", "0.16.0"),
    ];
    let (status, old_events) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/events?after=cursor-1",
        &old_core,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(old_events["events"].as_array().unwrap().is_empty());
    assert_eq!(old_events["next"], "cursor-1");
    // The internal inbox still holds the alert.
    assert_eq!(
        h.engine.list_alerts(&ana(), true, 10).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn private_picture_of_another_person_is_not_found() {
    // AC-22: this build stores no private pictures and serves none; the route
    // answers 404 to every person, so no gallery can leak across people.
    let h = harness().await;
    let bearer = auth();
    for person in ["ana", "rui"] {
        for id in [
            "med_01j0000000000000000000000a",
            "lst_01j0000000000000000000000a",
        ] {
            let (status, body) = call(
                &h.router,
                Method::GET,
                &format!("/paapeos/v1/pictures/{id}"),
                &[
                    ("authorization", bearer.1.as_str()),
                    ("x-paapeos-person", person),
                    ("x-paapeos-version", "0.18.1"),
                ],
                None,
            )
            .await;
            assert_ne!(
                status,
                StatusCode::OK,
                "picture route must not serve content"
            );
            assert!(
                status == StatusCode::NOT_FOUND || status == StatusCode::UNAUTHORIZED,
                "status: {status}, body: {body}"
            );
        }
    }
    // Without the install secret even the route is refused.
    let (status, _) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/pictures/med_01j0000000000000000000000a",
        &[("x-paapeos-person", "rui")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn search_finds_personal_favorites_only_and_respects_limits() {
    let h = harness().await;
    let bearer = auth();
    let detail = h
        .engine
        .resolve_url(&ana(), "https://loja-exemplo.example.invalid/item/snes-2")
        .await
        .unwrap();
    h.engine
        .add_favorite(&ana(), &detail.card.listing_id, None)
        .await
        .unwrap();
    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (status, found) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/search?q=snes&limit=5",
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["kind"], "listing");
    assert_eq!(results[0]["title"], "SNES usado com dois controles");
    assert_eq!(results[0]["url"], detail.card.url.as_str());

    // Query too short, no match, another person and no person: no results, never an error.
    let (_, short) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/search?q=s&limit=5",
        &headers,
        None,
    )
    .await;
    assert!(short["results"].as_array().unwrap().is_empty());
    let (_, none) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/search?q=geladeira&limit=5",
        &headers,
        None,
    )
    .await;
    assert!(none["results"].as_array().unwrap().is_empty());
    let other = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "rui"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (_, other_found) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/search?q=snes",
        &other,
        None,
    )
    .await;
    assert!(other_found["results"].as_array().unwrap().is_empty());
    let (_, anonymous) = call(
        &h.router,
        Method::GET,
        "/paapeos/v1/search?q=snes",
        &[("authorization", bearer.1.as_str())],
        None,
    )
    .await;
    assert!(anonymous["results"].as_array().unwrap().is_empty());
    let _ = SourceId::parse("loja-exemplo").unwrap();
}

#[tokio::test]
async fn portal_search_opens_store_results_and_keeps_people_separate() {
    let h = harness().await;
    let bearer = auth();
    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (_, action) = call(
        &h.router,
        Method::POST,
        "/paapeos/v1/actions/search_products",
        &headers,
        Some(json!({"request_id":"search-1","params":{"query":"snes"}})),
    )
    .await;
    assert_eq!(action["outcome"], "succeeded", "{action}");
    let path = "/paapeos/v1/screens/explore";
    let (_, view) = call(&h.router, Method::GET, path, &headers, None).await;
    let table = view["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "table")
        .expect("products");
    let row = &table["rows"][0];
    assert_eq!(row[0]["type"], "link");
    assert!(row[0]["url"].as_str().unwrap().starts_with("https://"));
    assert_eq!(row[3]["command"]["id"], "app.paapeshopper.favorite_add");
    assert!(!view.to_string().contains(WEB_BASE));
    let mut other = headers;
    other[1].1 = "rui";
    let (_, view) = call(&h.router, Method::GET, path, &other, None).await;
    assert!(!view.to_string().contains("snes"));
    assert!(!view.to_string().contains("Produtos"));
}

#[tokio::test]
async fn the_first_place_is_a_short_way_into_the_storefront() {
    let h = harness_at("https://shopper.example.org").await;
    let bearer = auth();
    let headers = [
        ("authorization", bearer.1.as_str()),
        ("x-paapeos-person", "ana"),
        ("x-paapeos-actor", "ana.souza"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let run = h.engine.open_search(&ana(), "snes original").await.unwrap();
    h.engine
        .wait_for_search(&run.id, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let uri = "/paapeos/v1/screens/explore";
    let (status, body) = call(&h.router, Method::GET, uri, &headers, None).await;
    assert_eq!(status, StatusCode::OK);
    let blocks = body["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "cards");
    assert_eq!(blocks[0]["cards"][0]["url"], "https://shopper.example.org/");
    assert_eq!(blocks[1]["cards"][0]["title"], "snes original");
    assert_eq!(
        blocks[1]["cards"][0]["url"],
        "https://shopper.example.org/search?q=snes+original"
    );
    assert_eq!(blocks.last().unwrap()["tone"], "empty");
    // Every block is one the manifest declares for this place.
    let manifest = Manifest::from_toml(shopper_paapeos::MANIFEST_TOML).unwrap();
    let declared = serde_json::to_string(&manifest.widgets[0].blocks).unwrap();
    for block in blocks {
        assert!(declared.contains(block["type"].as_str().unwrap()));
    }

    // The name they sign in with now opens this same profile behind the proxy.
    assert_eq!(
        h.engine.paapeos_profile("ana.souza").await.unwrap(),
        ana().person_id
    );
    assert_ne!(
        h.engine.paapeos_profile("ana").await.unwrap(),
        ana().person_id
    );
}

#[tokio::test]
async fn a_program_and_a_call_without_a_person_join_no_name() {
    let h = harness().await;
    let bearer = auth();
    for headers in [
        vec![
            ("x-paapeos-person", "ana"),
            ("x-paapeos-actor", "rui/phone"),
        ],
        vec![("x-paapeos-actor", "rui")],
    ] {
        let mut all = vec![("authorization", bearer.1.as_str())];
        all.extend(headers);
        let uri = "/paapeos/v1/screens/explore";
        let (status, _) = call(&h.router, Method::GET, uri, &all, None).await;
        assert_eq!(status, StatusCode::OK);
    }
    for name in ["rui", "rui/phone"] {
        assert!(h
            .engine
            .paapeos_profile(name)
            .await
            .unwrap()
            .as_str()
            .starts_with("paapeos:"));
    }
}

#[tokio::test]
async fn a_request_that_waits_is_a_notice_that_says_nothing_of_it() {
    use shopper_domain::requests::{Limits, RequestRules};
    use shopper_engine::requests::person::PersonAtPage;
    use shopper_engine::requests::PurchaseAsk;
    let h = harness_at("https://shopper.example.org").await;
    let limits = Limits {
        per_purchase: brl(30_000),
        per_month: brl(60_000),
        stores: [SourceId::parse("loja-exemplo").unwrap()].into(),
        from_hour: 0,
        to_hour: 24,
        utc_offset_hours: -3,
        refused_sellers: Default::default(),
    };
    let me = PersonAtPage::vouched(ana(), "ana".into());
    assert_eq!(h.engine.set_code(&me, "", "codigo").await.unwrap(), None);
    h.engine
        .set_limits(&me, limits.clone(), "codigo")
        .await
        .unwrap();
    // As if the hour were over.
    let rules = RequestRules {
        limits: Some(limits),
        ..RequestRules::default()
    };
    let repo = h.engine.repository();
    repo.put_request_rules(&ana().person_id, &rules)
        .await
        .unwrap();
    let (_, token) = h
        .engine
        .create_agent_token(
            ana().person_id,
            "assistente".into(),
            vec![Scope::ListingsRead, Scope::BuyRequest],
        )
        .await
        .unwrap();
    let agent = h.engine.authenticate(&token).await.unwrap().unwrap();
    let url = "https://loja-exemplo.example.invalid/item/snes-2";
    let listing = h.engine.resolve_url(&agent, url).await.unwrap().card;
    let ask = PurchaseAsk {
        listing_id: listing.listing_id,
        quantity: 1,
        variant: None,
        reason: Some("O mais barato.".into()),
    };
    let asked = h.engine.request_purchase(&agent, ask).await.unwrap();
    let id = asked.request().id.to_string();

    let auth = auth();
    let events = |person: &'static str, after: String| {
        let router = h.router.clone();
        let auth = auth.1.clone();
        async move {
            let headers = [
                ("authorization", auth.as_str()),
                ("x-paapeos-person", person),
                ("x-paapeos-role", "member"),
                ("x-paapeos-version", "0.18.1"),
            ];
            let uri = format!("/paapeos/v1/events?after={after}");
            call(&router, Method::GET, &uri, &headers, None).await.1
        }
    };
    let answer = events("ana", String::new()).await;
    let list = answer["events"].as_array().unwrap();
    let kinds: Vec<&str> = list.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["limits_widened", "request_waiting"], "{answer}");
    assert_eq!(
        list[1]["url"],
        format!("https://shopper.example.org/requests/{id}")
    );
    let said: Vec<&str> = list.iter().map(|e| e["text"].as_str().unwrap()).collect();
    let said = said.join(" ");
    for secret in ["SNES", "220", "assistente", "mais barato"] {
        assert!(!said.contains(secret), "{secret}");
    }
    assert_eq!(answer["next"], id);
    let after = events("ana", id).await;
    assert!(after["events"].as_array().unwrap().is_empty());
    let other = events("rui", String::new()).await;
    assert!(other["events"].as_array().unwrap().is_empty());
}
