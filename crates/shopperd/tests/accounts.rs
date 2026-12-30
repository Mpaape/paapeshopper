use std::path::{Path, PathBuf};

use paapeos_app_sdk::Secret;
use reqwest::redirect::Policy;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use shopper_domain::accounts::AccountState;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::{
    Availability, Condition, Currency, ListingDraft, Money, PersonId, PriceKind, SourceId,
    ValidatedUrl,
};
use shopper_engine::MasterKey;
use shopperd::{Running, ServeConfig};
use tempfile::tempdir;
use time::macros::datetime;

const APP_SECRET: &str = "accounts-test-app-secret-0123456789";
const FIXTURE_KEY: &str = "chave-fixture-api-key-0123456789";
// Standard base64 of 32 bytes (0x07 repeated) and another 32 bytes (0x09 repeated).
const KEY_V1: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const KEY_OTHER: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn master_key(encoded: &str) -> MasterKey {
    MasterKey::from_base64("v1", encoded).unwrap()
}

async fn start_running(
    db: PathBuf,
    key: Option<MasterKey>,
    web_base_url: &str,
) -> (String, tokio::task::JoinHandle<()>, Running) {
    let config = ServeConfig {
        db,
        bind: "127.0.0.1:0".into(),
        sources_dir: None,
        fixtures_dir: Some(fixtures_root()),
        web_base_url: web_base_url.into(),
        admin_token: None,
        worker_interval_ms: 60_000,
        paapeos_secret: Some(Secret::Value(APP_SECRET.into())),
        master_key: key,
        browser_url: None,
        web: Default::default(),
    };
    let running = shopperd::build(&config).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = running.app.clone();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle, running)
}

async fn send_json(
    client: &Client,
    method: Method,
    url: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut request = client.request(method, url);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value, text)
}

fn private_draft(native_id: &str) -> ListingDraft {
    ListingDraft {
        native_id: native_id.into(),
        title: "Privado".into(),
        url: ValidatedUrl::parse(&format!("https://example.invalid/item/{native_id}")).unwrap(),
        price: Some(Money::new(Currency::parse("BRL").unwrap(), 1_000).unwrap()),
        price_kind: PriceKind::Fixed,
        installments: None,
        condition: Condition::Used,
        condition_raw: None,
        availability: Availability::Available,
        availability_raw: None,
        description: Some("cache privado".into()),
        image_url: None,
        gallery: Vec::new(),
        previous_price: None,
        shipping: None,
        seller: None,
        location: None,
        category: None,
        published_at: None,
        attributes: Default::default(),
        variant_key: None,
        gtin: None,
        provenance: Vec::new(),
    }
}

fn extract_csrf(html: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let start = html.find(marker).expect("csrf input present") + marker.len();
    let rest = &html[start..];
    let end = rest.find('"').expect("csrf value closes");
    rest[..end].to_owned()
}

fn extract_action_id(html: &str, suffix: &str) -> String {
    let marker = "/ui/accounts/";
    let end = html.find(suffix).expect("action suffix present");
    let start = html[..end].rfind(marker).expect("account action present") + marker.len();
    html[start..end].to_owned()
}

#[tokio::test]
async fn two_people_isolation_revocation_and_private_cache_cleanup() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("shopper.db");
    let (base, server, running) =
        start_running(db, Some(master_key(KEY_V1)), "https://shopper.example.org").await;
    let client = Client::builder().redirect(Policy::none()).build().unwrap();

    let (_, ana_token) = running
        .engine
        .create_token(
            PersonId::parse("ana").unwrap(),
            "api".into(),
            Scope::ALL.to_vec(),
        )
        .await
        .unwrap();
    let (_, bia_token) = running
        .engine
        .create_token(
            PersonId::parse("bia").unwrap(),
            "api".into(),
            Scope::ALL.to_vec(),
        )
        .await
        .unwrap();
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };
    let bia = Principal {
        person_id: PersonId::parse("bia").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };

    let (status, account, text) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/connect"),
        Some(&ana_token),
        Some(json!({
            "source_id": "loja-api-key",
            "api_key": FIXTURE_KEY,
            "label": "Conta da Ana"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    assert!(!text.contains(FIXTURE_KEY), "secret leaked: {text}");
    assert!(!text.contains("Conta da Ana"), "raw label leaked: {text}");
    assert_eq!(account["state"], "active");
    assert_eq!(account["person_id"], "ana");
    assert!(account["account_id"]
        .as_str()
        .unwrap()
        .starts_with("origin_"));
    let hint = account["identity_hint"].as_str().unwrap();
    assert!(hint.contains("•••") && hint.starts_with("Co") && hint.ends_with("na"));
    let account_id = account["id"].as_str().unwrap().to_owned();
    let account_uuid = shopper_domain::AccountId::parse(&account_id).unwrap();

    // Listing and masked output.
    let (status, listed, text) = send_json(
        &client,
        Method::GET,
        &format!("{base}/api/v1/accounts"),
        Some(&ana_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["accounts"].as_array().unwrap().len(), 1);
    assert!(!text.contains(FIXTURE_KEY));

    // Bia sees nothing from Ana and cannot verify or revoke Ana's account.
    let (_, bia_list, _) = send_json(
        &client,
        Method::GET,
        &format!("{base}/api/v1/accounts"),
        Some(&bia_token),
        None,
    )
    .await;
    assert!(bia_list["accounts"].as_array().unwrap().is_empty());
    let (status, body, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/{account_id}/verify"),
        Some(&bia_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _, _) = send_json(
        &client,
        Method::DELETE,
        &format!("{base}/api/v1/accounts/{account_id}"),
        Some(&bia_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        running
            .engine
            .repository()
            .get_account(&bia.person_id, &account_uuid)
            .await
            .unwrap()
            .map(|a| a.state),
        None
    );

    // Ana's account works against the authorized fixture operation (the route
    // requires the X-API-Key header, so success proves header injection).
    let (status, verified, text) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/{account_id}/verify"),
        Some(&ana_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(verified["state"], "active");
    assert_eq!(verified["operation"], "search");
    assert!(!text.contains(FIXTURE_KEY));

    // Bia can connect her own account but the wrong key fails at the store.
    let (status, bia_account, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/connect"),
        Some(&bia_token),
        Some(json!({
            "source_id": "loja-api-key",
            "api_key": "outra-chave-errada-123456",
            "label": "Conta da Bia"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let bia_account_id = bia_account["id"].as_str().unwrap().to_owned();
    let (status, err_body, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/{bia_account_id}/verify"),
        Some(&bia_token),
        None,
    )
    .await;
    assert!(
        !status.is_success(),
        "wrong key must not authenticate: {err_body}"
    );
    assert_eq!(err_body["code"], "auth_required");

    // Public search still works without any account credential.
    let (status, run, text) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/searches"),
        Some(&ana_token),
        Some(json!({ "query": "snes", "sources": ["loja-exemplo"] })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    let run_id = run["id"].as_str().unwrap().to_owned();
    let mut complete = false;
    for _ in 0..100 {
        let (_, state, _) = send_json(
            &client,
            Method::GET,
            &format!("{base}/api/v1/searches/{run_id}"),
            Some(&ana_token),
            None,
        )
        .await;
        if state["status"] == "complete" || state["status"] == "partial" {
            complete = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(complete, "public search did not finish");
    let (_, results, _) = send_json(
        &client,
        Method::GET,
        &format!("{base}/api/v1/searches/{run_id}/results?limit=10"),
        Some(&ana_token),
        None,
    )
    .await;
    assert!(!results["items"].as_array().unwrap().is_empty());

    // A private account-scoped cache exists before revocation.
    let repo = running.engine.repository();
    let private_scope = account_id.clone();
    repo.record_listing(
        &SourceId::parse("loja-exemplo").unwrap(),
        &private_scope,
        &private_draft("priv-1"),
        datetime!(2026-12-27 15:00 UTC),
        "test@0.1.0",
    )
    .await
    .unwrap();
    assert!(repo
        .find_listing(
            &SourceId::parse("loja-exemplo").unwrap(),
            &private_scope,
            "priv-1"
        )
        .await
        .unwrap()
        .is_some());

    // Revocation stops access, deletes the secret row and the private cache.
    let (status, _, _) = send_json(
        &client,
        Method::DELETE,
        &format!("{base}/api/v1/accounts/{account_id}"),
        Some(&ana_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(repo
        .get_account_secret(&ana.person_id, &account_uuid)
        .await
        .unwrap()
        .is_none());
    assert!(repo
        .find_listing(
            &SourceId::parse("loja-exemplo").unwrap(),
            &private_scope,
            "priv-1"
        )
        .await
        .unwrap()
        .is_none());
    let (status, body, _) = send_json(
        &client,
        Method::POST,
        &format!("{base}/api/v1/accounts/{account_id}/verify"),
        Some(&ana_token),
        None,
    )
    .await;
    assert!(!status.is_success());
    assert_eq!(body["code"], "policy_blocked");
    let accounts = running.engine.list_accounts(&ana).await.unwrap();
    assert_eq!(accounts[0].state, AccountState::Revoked);
    assert_eq!(accounts[0].identity_hint.as_deref(), Some(hint));

    server.abort();
}

#[tokio::test]
async fn mobile_portal_from_paapeos_ticket_connects_verifies_and_revokes() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("shopper.db");
    let (base, server, running) =
        start_running(db, Some(master_key(KEY_V1)), "https://shopper.example.org").await;
    let client = Client::builder().redirect(Policy::none()).build().unwrap();

    // paapeOS identifies the person and emits a one-time mobile link only for
    // API-key sources; the marketplace secret is never in that URL.
    let response = client
        .get(format!("{base}/paapeos/v1/screens/sources"))
        .header("authorization", format!("Bearer {APP_SECRET}"))
        .header("x-paapeos-person", "ana")
        .header("x-paapeos-role", "member")
        .header("x-paapeos-version", "0.18.1")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    let blocks = body["blocks"].as_array().unwrap();
    let cards = blocks
        .iter()
        .find(|block| block["type"] == "cards")
        .expect("account management card");
    let url = cards["cards"][0]["url"].as_str().unwrap();
    assert!(
        url.starts_with("https://shopper.example.org/accounts/connect?ticket="),
        "{url}"
    );
    assert!(!url.contains("127.0.0.1") && !url.contains(FIXTURE_KEY));
    let ticket = url.split("ticket=").nth(1).unwrap().to_owned();

    // Phone opens the dedicated HTTPS page; ticket is consumed and exchanged
    // for an HttpOnly portal cookie, then removed from the address bar.
    let response = client
        .get(format!("{base}/accounts/connect?ticket={ticket}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(location, "/accounts");
    let set_cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(set_cookie.contains("shopper_portal=") && set_cookie.contains("HttpOnly"));
    let portal_cookie = set_cookie.split(';').next().unwrap().to_owned();
    assert!(!portal_cookie.contains(FIXTURE_KEY));
    let response = client
        .get(format!("{base}/accounts/connect?ticket={ticket}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let page = client
        .get(format!("{base}/accounts"))
        .header("cookie", &portal_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await.unwrap();
    assert!(html.contains("Conectar por API key"));
    assert!(html.contains("Loja API Key (fixture)"));
    let csrf = extract_csrf(&html);

    let form =
        format!("_csrf={csrf}&source_id=loja-api-key&label=Conta+celular&api_key={FIXTURE_KEY}");
    let response = client
        .post(format!("{base}/ui/accounts/connect"))
        .header("cookie", &portal_cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let connect_body = response.text().await.unwrap();
    assert!(!connect_body.contains(FIXTURE_KEY));

    let page = client
        .get(format!("{base}/accounts"))
        .header("cookie", &portal_cookie)
        .send()
        .await
        .unwrap();
    let html = page.text().await.unwrap();
    assert!(!html.contains(FIXTURE_KEY));
    assert!(!html.contains("Conta celular"));
    assert!(html.contains("Co•••ar"), "masked hint missing: {html}");
    let csrf = extract_csrf(&html);
    let account_id = extract_action_id(&html, "/verify");
    let account_uuid = shopper_domain::AccountId::parse(&account_id).unwrap();
    let ana = PersonId::parse("ana").unwrap();

    // Testing the account on the phone calls the authorized fixture operation.
    let response = client
        .post(format!("{base}/ui/accounts/{account_id}/verify"))
        .header("cookie", &portal_cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("_csrf={csrf}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let account = running
        .engine
        .repository()
        .get_account(&ana, &account_uuid)
        .await
        .unwrap()
        .unwrap();
    assert!(account.last_validated_at.is_some());

    // Revoke from the phone; page no longer offers actions and secret is gone.
    let response = client
        .post(format!("{base}/ui/accounts/{account_id}/revoke"))
        .header("cookie", &portal_cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("_csrf={csrf}"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let html = client
        .get(format!("{base}/accounts"))
        .header("cookie", &portal_cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!html.contains(&format!("/ui/accounts/{account_id}/verify")));
    assert!(running
        .engine
        .repository()
        .get_account_secret(&ana, &account_uuid)
        .await
        .unwrap()
        .is_none());

    server.abort();

    // A loopback web base URL produces no mobile link.
    let dir2 = tempdir().unwrap();
    let (base2, server2, _running2) = start_running(
        dir2.path().join("shopper.db"),
        Some(master_key(KEY_V1)),
        "http://127.0.0.1:8787",
    )
    .await;
    let response = client
        .get(format!("{base2}/paapeos/v1/screens/sources"))
        .header("authorization", format!("Bearer {APP_SECRET}"))
        .header("x-paapeos-person", "ana")
        .header("x-paapeos-role", "member")
        .header("x-paapeos-version", "0.18.1")
        .send()
        .await
        .unwrap();
    let text = response.text().await.unwrap();
    assert!(!text.contains("127.0.0.1"));
    assert!(!text.contains("/accounts/connect"));
    server2.abort();
}

#[tokio::test]
async fn restart_and_backup_restore_require_the_matching_master_key() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("shopper.db");
    let backup = dir.path().join("backup.db");
    let backup_wrong = dir.path().join("backup-wrong.db");
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };

    let account_id = {
        let running = shopperd::build(&ServeConfig {
            db: db.clone(),
            bind: "127.0.0.1:0".into(),
            sources_dir: None,
            fixtures_dir: Some(fixtures_root()),
            web_base_url: "https://shopper.example.org".into(),
            admin_token: None,
            worker_interval_ms: 60_000,
            paapeos_secret: None,
            master_key: Some(master_key(KEY_V1)),
            browser_url: None,
            web: Default::default(),
        })
        .await
        .unwrap();
        let account = running
            .engine
            .connect_account(
                &ana,
                shopper_engine::accounts::ConnectAccountInput {
                    source_id: SourceId::parse("loja-api-key").unwrap(),
                    api_key: FIXTURE_KEY.into(),
                    label: Some("Conta persistente".into()),
                },
            )
            .await
            .unwrap();
        running
            .engine
            .verify_account(&ana, &account.id)
            .await
            .unwrap();
        account.id
    };

    // Process restart: same database and same key still decrypts and verifies.
    {
        let running = shopperd::build(&ServeConfig {
            db: db.clone(),
            bind: "127.0.0.1:0".into(),
            sources_dir: None,
            fixtures_dir: Some(fixtures_root()),
            web_base_url: "https://shopper.example.org".into(),
            admin_token: None,
            worker_interval_ms: 60_000,
            paapeos_secret: None,
            master_key: Some(master_key(KEY_V1)),
            browser_url: None,
            web: Default::default(),
        })
        .await
        .unwrap();
        let accounts = running.engine.list_accounts(&ana).await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].identity_hint.as_deref(), Some("Co•••te"));
        assert!(!format!("{accounts:?}").contains(FIXTURE_KEY));
        running
            .engine
            .verify_account(&ana, &account_id)
            .await
            .unwrap();
    }

    shopperd::backup(&db, &backup).await.unwrap();
    std::fs::copy(&backup, &backup_wrong).unwrap();

    // Restore with the corresponding key works, without the key body ever
    // entering the backup.
    let running = shopperd::build(&ServeConfig {
        db: backup.clone(),
        bind: "127.0.0.1:0".into(),
        sources_dir: None,
        fixtures_dir: Some(fixtures_root()),
        web_base_url: "https://shopper.example.org".into(),
        admin_token: None,
        worker_interval_ms: 60_000,
        paapeos_secret: None,
        master_key: Some(master_key(KEY_V1)),
        browser_url: None,
        web: Default::default(),
    })
    .await
    .unwrap();
    running
        .engine
        .verify_account(&ana, &account_id)
        .await
        .unwrap();

    // Same restored database with another key fails closed; no credential is
    // sent to the store.
    let wrong = shopperd::build(&ServeConfig {
        db: backup_wrong,
        bind: "127.0.0.1:0".into(),
        sources_dir: None,
        fixtures_dir: Some(fixtures_root()),
        web_base_url: "https://shopper.example.org".into(),
        admin_token: None,
        worker_interval_ms: 60_000,
        paapeos_secret: None,
        master_key: Some(master_key(KEY_OTHER)),
        browser_url: None,
        web: Default::default(),
    })
    .await
    .unwrap();
    let err = wrong
        .engine
        .verify_account(&ana, &account_id)
        .await
        .unwrap_err();
    assert!(!err.message().contains(FIXTURE_KEY));
    assert_eq!(err.code(), shopper_domain::ErrorCode::InternalError);
}

#[tokio::test]
async fn missing_master_key_fails_connect_closed_but_public_sources_still_work() {
    let dir = tempdir().unwrap();
    let running = shopperd::build(&ServeConfig {
        db: dir.path().join("shopper.db"),
        bind: "127.0.0.1:0".into(),
        sources_dir: None,
        fixtures_dir: Some(fixtures_root()),
        web_base_url: "https://shopper.example.org".into(),
        admin_token: None,
        worker_interval_ms: 60_000,
        paapeos_secret: None,
        master_key: None,
        browser_url: None,
        web: Default::default(),
    })
    .await
    .unwrap();
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: Scope::ALL.to_vec(),
        token_id: None,
    };
    let err = running
        .engine
        .connect_account(
            &ana,
            shopper_engine::accounts::ConnectAccountInput {
                source_id: SourceId::parse("loja-api-key").unwrap(),
                api_key: FIXTURE_KEY.into(),
                label: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), shopper_domain::ErrorCode::UnsupportedOperation);
    let sources = running.engine.list_sources().await.unwrap();
    assert!(sources
        .iter()
        .any(|s| s.descriptor.id.as_str() == "loja-exemplo"));
}
