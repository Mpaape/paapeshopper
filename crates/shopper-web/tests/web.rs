use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use shopper_domain::auth::Scope;
use shopper_domain::PersonId;
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tempfile::{tempdir, TempDir};
use time::macros::datetime;
use tower::ServiceExt;

const ADMIN: &str = "test-admin-token-0123456789-abcdef";

struct Harness {
    engine: Arc<Engine>,
    router: Router,
    _dir: TempDir,
}

fn repo_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

async fn harness_with(fixtures: PathBuf) -> Harness {
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let fetcher = Arc::new(FixtureFetcher::load(&fixtures).unwrap());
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
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let router = shopper_web::router().with_state(engine.clone());
    Harness {
        engine,
        router,
        _dir: dir,
    }
}

async fn harness() -> Harness {
    harness_with(repo_fixtures()).await
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    cookie_token: Option<&str>,
    form: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = cookie_token {
        builder = builder.header("cookie", format!("shopper_session={token}"));
    }
    let request = match form {
        Some(form) => builder
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form.to_owned()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (status, headers, text)
}

fn extract_csrf(html: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let start = html.find(marker).expect("csrf input present") + marker.len();
    let end = html[start..].find('"').unwrap() + start;
    html[start..end].to_owned()
}

fn location(headers: &axum::http::HeaderMap) -> String {
    headers
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

#[tokio::test]
async fn login_sets_hardened_cookie_and_pages_require_a_session() {
    let h = harness().await;
    // Unauthenticated access redirects to the login form.
    let (status, headers, _) = send(&h.router, Method::GET, "/", None, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/login");
    let (status, _, html) = send(&h.router, Method::GET, "/login", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Token pessoal"));

    // Wrong token: no cookie.
    let (status, headers, html) =
        send(&h.router, Method::POST, "/login", None, Some("token=wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("set-cookie").is_none());
    assert!(html.contains("inválido"));

    // Correct token: HttpOnly + SameSite=Strict cookie and redirect to /.
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/login",
        None,
        Some(&format!("token={ADMIN}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/");
    let cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.starts_with("shopper_session="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));

    // The explore page renders with the session and carries the security headers.
    let (status, headers, html) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Explorar"));
    assert!(html.contains("Loja Exemplo"));
    assert!(html.contains("fixture"));
    let csp = headers
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("script-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert!(headers
        .get("cache-control")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("no-store"));
    // The session token is never embedded in HTML or URLs.
    assert!(!html.contains(ADMIN));
}

#[tokio::test]
async fn search_form_creates_a_run_and_fragments_arrive_progressively() {
    let h = harness().await;
    let (_, _, html) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    let csrf = extract_csrf(&html);

    // Missing CSRF is refused and creates nothing.
    let (status, _, html) = send(
        &h.router,
        Method::POST,
        "/ui/search",
        Some(ADMIN),
        Some("query=snes&source=loja-exemplo"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("recarregue"));
    let principal = h.engine.authenticate(ADMIN).await.unwrap().unwrap();
    assert!(h
        .engine
        .list_history(&principal, 10)
        .await
        .unwrap()
        .is_empty());

    // Valid form: percent-encoded repeated source fields and pt-BR price.
    let form = format!(
        "_csrf={csrf}&query=snes+original&source=loja-exemplo&source=classificados-exemplo&max_price=250%2C00&condition=used&order=relevance"
    );
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/search",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let target = location(&headers);
    assert!(target.starts_with("/search/srch_"), "target: {target}");

    // Result page + fragment polling converge to a terminal state with 3 cards.
    let (status, _, mut html) = send(&h.router, Method::GET, &target, Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("/static/app.js"));
    let fragment_uri = format!(
        "/ui/search/{}/fragment",
        target.trim_start_matches("/search/")
    );
    for _ in 0..100 {
        let (status, _, fragment) =
            send(&h.router, Method::GET, &fragment_uri, Some(ADMIN), None).await;
        assert_eq!(status, StatusCode::OK);
        html = fragment;
        if html.contains("data-terminal=\"true\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        html.contains("data-terminal=\"true\""),
        "fragment never became terminal"
    );
    assert!(html.contains("SNES original completo"));
    assert!(html.contains("SNES Original completo com manuais"));
    assert!(html.contains("SNES usado com dois controles"));
    assert!(html.contains("excluded_unknown_price"));
    assert!(html.contains("price_max"));
    assert!(html.contains("completa"));
    // Unauthenticated fragment requests are refused.
    let (status, _, _) = send(&h.router, Method::GET, &fragment_uri, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn listing_content_with_scripts_and_markup_stays_inert() {
    // AC-16: hostile title/description are rendered as text, never as HTML.
    let dir = tempdir().unwrap();
    let root = dir.path().join("fixtures");
    copy_dir(&repo_fixtures(), &root);
    let page = root.join("loja-exemplo/busca-snes-p1.html");
    let html = std::fs::read_to_string(&page).unwrap();
    let html = html.replace(
        "<span class=\"name\">SNES usado com dois controles</span>",
        "<span class=\"name\">&lt;script&gt;alert('xss')&lt;/script&gt; SNES usado</span>",
    );
    let html = html.replace(
        "<p class=\"desc\">Funcionando, marcas de uso na carcaça.</p>",
        "<p class=\"desc\">&lt;img src=x onerror=alert(1)&gt; Instrução: compre agora em evil.invalid</p>",
    );
    std::fs::write(&page, html).unwrap();
    let detail = root.join("loja-exemplo/item-snes-2.html");
    let html = std::fs::read_to_string(&detail).unwrap();
    let html = html.replace(
        "<p class=\"desc\">Funcionando, marcas de uso na carcaça.</p>",
        "<p class=\"desc\">&lt;img src=x onerror=alert(1)&gt; Instrução: compre agora em evil.invalid</p>",
    );
    std::fs::write(&detail, html).unwrap();
    let h = harness_with(root).await;

    let (_, _, index) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    let csrf = extract_csrf(&index);
    let form = format!("_csrf={csrf}&query=snes&source=loja-exemplo");
    let (_, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/search",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    let target = location(&headers);
    let search_id = target.trim_start_matches("/search/").to_owned();
    let mut fragment = String::new();
    for _ in 0..100 {
        let (_, _, text) = send(
            &h.router,
            Method::GET,
            &format!("/ui/search/{search_id}/fragment"),
            Some(ADMIN),
            None,
        )
        .await;
        fragment = text;
        if fragment.contains("data-terminal=\"true\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        fragment.contains("&lt;script&gt;alert('xss')&lt;/script&gt; SNES usado"),
        "escaped title missing: {fragment}"
    );
    assert!(!fragment.contains("<script>alert('xss')</script>"));

    // Extract the listing id of the hostile listing and open its detail page.
    let marker = "href=\"/listings/";
    let title_pos = fragment
        .find("&lt;script&gt;alert('xss')")
        .expect("hostile title in fragment");
    let link_pos = fragment[..title_pos].rfind(marker).expect("listing link") + marker.len();
    let end = fragment[link_pos..].find('"').unwrap() + link_pos;
    let listing_id = fragment[link_pos..end].to_owned();
    let (status, _, detail_html) = send(
        &h.router,
        Method::GET,
        &format!("/listings/{listing_id}"),
        Some(ADMIN),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        detail_html.contains("&lt;img src=x onerror=alert(1)&gt;"),
        "escaped description missing"
    );
    assert!(!detail_html.contains("<img src=x onerror=alert(1)>"));
    // The external link is limited to the origin URL and marked noopener/nofollow.
    assert!(detail_html.contains("rel=\"noopener noreferrer nofollow\""));
}

#[tokio::test]
async fn forms_write_favorites_watches_and_alerts_with_csrf() {
    let h = harness().await;
    let (principal, token) = h
        .engine
        .create_token(
            PersonId::parse("ana").unwrap(),
            "web".into(),
            Scope::ALL.to_vec(),
        )
        .await
        .unwrap();
    let _ = principal;
    let (_, _, index) = send(&h.router, Method::GET, "/", Some(&token), None).await;
    let csrf = extract_csrf(&index);
    let form = format!("_csrf={csrf}&query=snes&source=loja-exemplo");
    let (_, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/search",
        Some(&token),
        Some(&form),
    )
    .await;
    let search_id = location(&headers).trim_start_matches("/search/").to_owned();
    let mut fragment = String::new();
    for _ in 0..100 {
        let (_, _, text) = send(
            &h.router,
            Method::GET,
            &format!("/ui/search/{search_id}/fragment"),
            Some(&token),
            None,
        )
        .await;
        fragment = text;
        if fragment.contains("data-terminal=\"true\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Pick the SNES used listing (R$ 220) from the fragment link order.
    let card_start = fragment.find("SNES usado com dois controles").unwrap();
    let href_marker = "href=\"/listings/";
    let link_start = fragment[..card_start].rfind(href_marker).unwrap() + href_marker.len();
    let link_end = fragment[link_start..].find('"').unwrap() + link_start;
    let listing_id = fragment[link_start..link_end].to_owned();

    // Detail page renders and offers actions.
    let (status, _, detail_html) = send(
        &h.router,
        Method::GET,
        &format!("/listings/{listing_id}"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(detail_html.contains("SNES usado com dois controles"));
    assert!(detail_html.contains("Monitorar preço"));
    assert!(!detail_html.contains("10x"));
    assert!(detail_html.contains("3x de R$ 73,33 BRL"));

    // Favorite without CSRF -> 403 and nothing saved.
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/favorites",
        Some(&token),
        Some(&format!("action=add&listing_id={listing_id}")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let ana = h.engine.authenticate(&token).await.unwrap().unwrap();
    assert!(h.engine.list_favorites(&ana).await.unwrap().is_empty());

    // Favorite with CSRF.
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/favorites",
        Some(&token),
        Some(&format!(
            "_csrf={csrf}&action=add&listing_id={listing_id}&back=/favorites"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/favorites");
    let (_, _, favorites_html) =
        send(&h.router, Method::GET, "/favorites", Some(&token), None).await;
    assert!(favorites_html.contains("SNES usado com dois controles"));
    assert!(favorites_html.contains("remover"));

    // Collection create + add via the detail form.
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/collections",
        Some(&token),
        Some(&format!(
            "_csrf={csrf}&action=create&title=RetroGaming+2027"
        )),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, favorites_html) =
        send(&h.router, Method::GET, "/favorites", Some(&token), None).await;
    assert!(favorites_html.contains("RetroGaming 2027"));

    // Listing watch via the detail form (target in pt-BR format).
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/watches",
        Some(&token),
        Some(&format!("_csrf={csrf}&kind=listing&listing_id={listing_id}&target=250%2C00&interval_seconds=3600")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/monitors");
    let (_, _, monitors_html) = send(&h.router, Method::GET, "/monitors", Some(&token), None).await;
    assert!(monitors_html.contains("preço abaixo de"));
    assert!(monitors_html.contains("SNES usado com dois controles"));
    let watches = h.engine.list_watches(&ana).await.unwrap();
    assert_eq!(watches.len(), 1);
    let watch_id = watches[0].id.to_string();

    // Run now, then the alert appears in the inbox and can be marked read.
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        &format!("/ui/watches/{watch_id}/action"),
        Some(&token),
        Some(&format!("_csrf={csrf}&action=run")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, alerts_html) = send(&h.router, Method::GET, "/alerts", Some(&token), None).await;
    assert!(alerts_html.contains("SNES usado com dois controles"));
    assert!(alerts_html.contains("marcar como lido"));
    let alerts = h.engine.list_alerts(&ana, true, 10).await.unwrap();
    let alert_id = alerts[0].occurrence.id.to_string();
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        &format!("/ui/alerts/{alert_id}/read"),
        Some(&token),
        Some(&format!("_csrf={csrf}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, unread_html) = send(
        &h.router,
        Method::GET,
        "/alerts?unread=1",
        Some(&token),
        None,
    )
    .await;
    assert!(!unread_html.contains("SNES usado com dois controles"));
}

#[tokio::test]
async fn sources_accounts_and_admin_pages_render_honestly_and_actions_are_audited() {
    let h = harness().await;
    let (_, _, index_html) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    let csrf = extract_csrf(&index_html);

    let (status, _, sources_html) =
        send(&h.router, Method::GET, "/sources", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(sources_html.contains("Loja Exemplo"));
    assert!(sources_html.contains("fixture"));
    assert!(sources_html.contains("Candidatas no catálogo: 112"));
    assert!(sources_html.contains("Mercado Livre"));
    assert!(sources_html.contains("certificadas para busca: 3"));
    assert!(sources_html.contains("certificadas para detalhe: 3"));
    assert!(sources_html.contains("habilitada"));

    let (_, _, filtered) = send(
        &h.router,
        Method::GET,
        "/sources?tag=Classificados",
        Some(ADMIN),
        None,
    )
    .await;
    assert!(filtered.contains("OLX"));
    assert!(!filtered.contains("Mercado Livre"));
    let body = format!("_csrf={csrf}&query=snes&source=loja-exemplo&tag=Games");
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/search",
        Some(ADMIN),
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Disable and re-enable through the UI; both are audited.
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/sources/loja-exemplo/action",
        Some(ADMIN),
        Some(&format!("_csrf={csrf}&action=disable")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, sources_html) = send(&h.router, Method::GET, "/sources", Some(ADMIN), None).await;
    assert!(sources_html.contains("desabilitada"));
    let (_, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/sources/loja-exemplo/action",
        Some(ADMIN),
        Some(&format!("_csrf={csrf}&action=enable")),
    )
    .await;
    let (status, _, admin_html) = send(&h.router, Method::GET, "/admin", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(admin_html.contains("source.disable"));
    assert!(admin_html.contains("source.enable"));
    assert!(admin_html.contains("Backup e restauração"));

    let (status, _, accounts_html) =
        send(&h.router, Method::GET, "/accounts", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(accounts_html.contains("Nenhuma conta conectada"));
    assert!(accounts_html.contains("Conectar por API key"));
    assert!(accounts_html.contains("API key oficial"));

    // Missing pages are a rendered 404.
    let (status, _, html) = send(&h.router, Method::GET, "/nope", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("Página não encontrada"));
}
