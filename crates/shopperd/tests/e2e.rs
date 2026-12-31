use std::path::{Path, PathBuf};
use std::time::Duration;

use paapeos_app_sdk::Secret;
use reqwest::redirect::Policy;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use shopperd::{Running, ServeConfig};
use tempfile::tempdir;

const ADMIN: &str = "e2e-admin-token-0123456789-abcdef";
const APP_SECRET: &str = "e2e-paapeos-app-secret-0123456789";

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

async fn start() -> (
    String,
    tempfile::TempDir,
    tokio::task::JoinHandle<()>,
    Running,
) {
    start_with(Default::default()).await
}

async fn start_with(
    web: shopper_web::WebConfig,
) -> (
    String,
    tempfile::TempDir,
    tokio::task::JoinHandle<()>,
    Running,
) {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .try_init();
    let dir = tempdir().unwrap();
    let config = ServeConfig {
        db: dir.path().join("shopper.db"),
        bind: "127.0.0.1:0".into(),
        sources_dir: None,
        fixtures_dir: Some(fixtures_root()),
        web_base_url: "http://127.0.0.1:8787".into(),
        admin_token: Some(ADMIN.into()),
        worker_interval_ms: 100,
        paapeos_secret: Some(Secret::Value(APP_SECRET.into())),
        master_key: None,
        browser_url: None,
        web,
    };
    let running = shopperd::build(&config).await.unwrap();
    // Start the scheduler tick like `serve` does; keep the shutdown sender alive.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let _ = Box::leak(Box::new(shutdown_tx));
    shopperd::spawn_worker(
        running.engine.clone(),
        config.worker_interval_ms,
        shutdown_rx,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = running.app.clone();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, shopperd::service(app)).await;
    });
    (format!("http://{addr}"), dir, handle, running)
}

async fn send(
    client: &Client,
    method: Method,
    url: &str,
    bearer: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut request = client.request(method, url);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let text = response.text().await.unwrap();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value, location)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_serves_all_four_surfaces_and_the_worker_creates_alerts() {
    let (base, _dir, server, running) = start().await;
    let client = Client::builder().redirect(Policy::none()).build().unwrap();

    // --- REST API and health ---
    let (status, live, _) = send(
        &client,
        Method::GET,
        &format!("{base}/api/v1/health/live"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["status"], "ok");
    let (status, body, _) = send(
        &client,
        Method::GET,
        &format!("{base}/api/v1/sources"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "unauthorized");
    let (status, sources, _) = send(
        &client,
        Method::GET,
        &format!("{base}/api/v1/sources"),
        Some(ADMIN),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sources["sources"].as_array().unwrap().len(), 4);

    // Search through the REST API, progressively until complete.
    let (status, run, _) = send(
        &client,
        Method::POST,
        &format!("{base}/api/v1/searches"),
        Some(ADMIN),
        &[],
        Some(json!({
            "query": "snes original",
            "sources": ["loja-exemplo", "classificados-exemplo"],
            "filters": { "max_price": { "currency": "BRL", "minor_units": 25000 }, "conditions": ["used"] },
            "order": "relevance"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let search_id = run["id"].as_str().unwrap().to_owned();
    let mut results = Value::Null;
    for _ in 0..200 {
        let (_, page, _) = send(
            &client,
            Method::GET,
            &format!("{base}/api/v1/searches/{search_id}"),
            Some(ADMIN),
            &[],
            None,
        )
        .await;
        if page["status"] == "complete" {
            let (_, found, _) = send(
                &client,
                Method::GET,
                &format!("{base}/api/v1/searches/{search_id}/results?limit=10"),
                Some(ADMIN),
                &[],
                None,
            )
            .await;
            results = found;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(results["total"], 3, "results: {results}");
    let items = results["items"].as_array().unwrap();
    assert_eq!(items[0]["title"], "SNES Original completo com manuais");
    let snes2_id = items
        .iter()
        .find(|item| item["title"] == "SNES usado com dois controles")
        .expect("snes-2 in results")["listing_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // --- MCP over the same process and token ---
    let (status, mcp, _) = send(
        &client,
        Method::POST,
        &format!("{base}/mcp"),
        Some(ADMIN),
        &[],
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mcp["result"]["serverInfo"]["name"], "paapeshopper");
    let (_, tools, _) = send(
        &client,
        Method::POST,
        &format!("{base}/mcp"),
        Some(ADMIN),
        &[],
        Some(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})),
    )
    .await;
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 22);

    // --- Web interface ---
    let (status, _, location) =
        send(&client, Method::GET, &format!("{base}/"), None, &[], None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location, "/login");
    let (status, _, _) = send(
        &client,
        Method::GET,
        &format!("{base}/login"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // --- paapeOS app adapter ---
    let (status, manifest, _) = send(
        &client,
        Method::GET,
        &format!("{base}/.well-known/paapeos/manifest"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(manifest["app"]["id"], "paapeshopper");
    let (status, _, _) = send(
        &client,
        Method::GET,
        &format!("{base}/paapeos/v1/screens/explore"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let paapeos_headers = [
        ("x-paapeos-person", "ana"),
        ("x-paapeos-role", "member"),
        ("x-paapeos-version", "0.18.1"),
    ];
    let (status, screen, _) = send(
        &client,
        Method::GET,
        &format!("{base}/paapeos/v1/screens/explore"),
        Some(APP_SECRET),
        &paapeos_headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "paapeos screen: {screen}");
    assert_eq!(screen["blocks"][0]["type"], "form");
    let (status, action, _) = send(
        &client,
        Method::POST,
        &format!("{base}/paapeos/v1/actions/favorite_add"),
        Some(APP_SECRET),
        &paapeos_headers,
        Some(json!({"request_id":"e2e-fav-1","params":{"listing_id": snes2_id}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "paapeos action: {action}");
    assert_eq!(action["outcome"], "succeeded");

    // --- Worker loop: create a watch through the API; the worker creates the alert ---
    let (status, watch, _) = send(
        &client,
        Method::POST,
        &format!("{base}/api/v1/watches"),
        Some(ADMIN),
        &[],
        Some(json!({
            "kind": "listing",
            "listing_id": snes2_id,
            "rule": { "type": "price_below", "target": { "currency": "BRL", "minor_units": 25000 }, "notify_first_below": true, "rearm_hysteresis_bps": 0 },
            "interval_seconds": 3600
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "watch: {watch}");
    let mut alert_seen = false;
    for _ in 0..100 {
        let (_, alerts, _) = send(
            &client,
            Method::GET,
            &format!("{base}/api/v1/alerts?unread=true"),
            Some(ADMIN),
            &[],
            None,
        )
        .await;
        if alerts["unread"] == 1 {
            assert_eq!(
                alerts["alerts"][0]["card"]["title"],
                "SNES usado com dois controles"
            );
            alert_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        alert_seen,
        "the worker loop did not create the alert in time"
    );

    // The alert also reaches paapeOS as a personal event for the same person
    // key when the action above was made for that person.
    let (_, events, _) = send(
        &client,
        Method::GET,
        &format!("{base}/paapeos/v1/events?after="),
        Some(APP_SECRET),
        &[("x-paapeos-person", "ana"), ("x-paapeos-version", "0.18.1")],
        None,
    )
    .await;
    assert!(
        events["events"].as_array().unwrap().is_empty(),
        "operator's alert is not ana's"
    );

    // --- Fallbacks: API unknown route is JSON, web unknown route is HTML ---
    let (status, unknown_api, _) = send(
        &client,
        Method::GET,
        &format!("{base}/api/v1/does-not-exist"),
        Some(ADMIN),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(unknown_api["code"], "not_found");
    let request = client
        .get(format!("{base}/does-not-exist"))
        .send()
        .await
        .unwrap();
    assert_eq!(request.status(), StatusCode::NOT_FOUND);
    assert!(request
        .text()
        .await
        .unwrap()
        .contains("Página não encontrada"));

    let _ = running.engine.now();
    server.abort();
}

#[tokio::test]
async fn migrate_backup_and_source_check_work_on_a_real_database() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("data/shopper.db");
    shopperd::migrate(&db).await.unwrap();
    assert!(db.exists());
    let backup = dir.path().join("backup.db");
    shopperd::backup(&db, &backup).await.unwrap();
    assert!(backup.exists());
    // Backing up again to the same destination is refused instead of overwriting.
    assert!(shopperd::backup(&db, &backup).await.is_err());

    let lines = shopperd::check_sources(None, Some(&fixtures_root())).unwrap();
    assert_eq!(lines.len(), 4);
    let joined = lines.join("\n");
    assert!(joined.contains("loja-exemplo 0.1.0"));
    assert!(joined.contains("fixture=true"));
    assert!(
        joined.contains("operations=search,get_listing")
            || joined.contains("operations=get_listing,search"),
        "{joined}"
    );
    assert!(joined.contains("classificados-exemplo"));
    assert!(joined.contains("fonte-expirada"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_connection_from_the_proxy_opens_the_shop_and_no_other_does() {
    const PROOF: &str = "invented-proxy-proof-0123456789-abcdef";
    let client = Client::builder().redirect(Policy::none()).build().unwrap();
    // The tests connect from this machine: here it is the proxy, and there it
    // is somebody else.
    for (proxy, proof, expected) in [
        ("127.0.0.1", PROOF, StatusCode::OK),
        (
            "127.0.0.1",
            "a-forged-proof-0123456789-0123456789",
            StatusCode::FORBIDDEN,
        ),
        ("192.0.2.10", PROOF, StatusCode::SEE_OTHER),
    ] {
        let (base, _dir, server, _running) = start_with(shopper_web::WebConfig {
            trust: Some(shopper_web::ProxyTrust::new(proxy, PROOF).unwrap()),
            paapeos_url: None,
        })
        .await;
        let headers = [("remote-user", "ana"), ("x-shopper-proxy-proof", proof)];
        let url = format!("{base}/favorites");
        let (status, _, _) = send(&client, Method::GET, &url, None, &headers, None).await;
        assert_eq!(status, expected, "{proxy}");
        // The other surfaces never read a name: they ask for their own token.
        let url = format!("{base}/api/v1/favorites");
        let (status, _, _) = send(&client, Method::GET, &url, None, &headers, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        server.abort();
    }
}
