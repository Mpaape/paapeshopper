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

    // The home page renders with the session and carries the security headers.
    let (status, headers, html) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("O que você procura?"));
    assert!(html.contains("Loja Exemplo"));
    assert!(html.contains("anúncios inventados"));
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

/// Asks for the results of an address until the stores have all answered.
async fn finished_results(router: &Router, uri: &str, token: &str) -> String {
    for _ in 0..200 {
        let (status, _, html) = send(router, Method::GET, uri, Some(token), None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        if html.contains("data-running=\"false\"") {
            return html;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the search never finished");
}

/// How many listings the counter of a filter promises.
fn promised(html: &str, key: &str) -> usize {
    let at = html
        .find(&format!("data-key=\"{key}\""))
        .unwrap_or_else(|| panic!("no filter {key}"));
    let start = html[at..].find("<b>").unwrap() + at + 3;
    let end = html[start..].find("</b>").unwrap() + start;
    html[start..end].parse().unwrap()
}

fn offers(html: &str) -> usize {
    html.matches("<article class=\"offer\"").count()
}

#[tokio::test]
async fn a_search_is_its_address_and_filters_count_what_they_leave() {
    let h = harness().await;
    let all = finished_results(&h.router, "/search?q=snes", ADMIN).await;
    assert!(all.contains("SNES original completo"));
    assert!(all.contains("SNES usado com dois controles"));

    // Every counter keeps its promise, in the page the filter opens.
    for key in [
        "store:loja-exemplo",
        "store:classificados-exemplo",
        "condition:used",
        "condition:new",
        "condition:for_parts",
        "place:RJ",
        "tag:Games",
        "payment:fixed",
        "payment:unknown",
    ] {
        let (facet, value) = key.split_once(':').unwrap();
        let html =
            finished_results(&h.router, &format!("/search?q=snes&{facet}={value}"), ADMIN).await;
        assert_eq!(offers(&html), promised(&all, key), "{key}");
        // The active filter comes off with one link, back to the same search.
        assert!(
            html.contains("class=\"chip\" href=\"/search?q=snes\""),
            "{key}"
        );
    }

    // A group whose every choice would leave the same offers is not offered;
    // the one in use stays, to be taken off.
    let one_store = finished_results(&h.router, "/search?q=snes&store=loja-exemplo", ADMIN).await;
    assert!(!one_store.contains("data-key=\"tag:Games\""));
    assert!(one_store.contains("data-key=\"condition:used\""));
    let tagged = finished_results(&h.router, "/search?q=snes&tag=Games", ADMIN).await;
    assert!(tagged.contains("data-key=\"tag:Games\""));

    // Two filters narrow each other; what has no price is named, not dropped
    // in silence nor taken for zero.
    let narrowed = finished_results(
        &h.router,
        "/search?q=snes&condition=used&condition=for_parts&max=250,00",
        ADMIN,
    )
    .await;
    assert!(narrowed.contains("SNES usado com dois controles"));
    assert!(!narrowed.contains("SNES novo lacrado"));
    assert!(narrowed.contains("sem preço"));
    assert!(narrowed.contains("fora da faixa"));

    // The whole evening of filters was one search: the stores were asked once.
    let principal = h.engine.authenticate(ADMIN).await.unwrap().unwrap();
    assert_eq!(
        h.engine.list_history(&principal, 10).await.unwrap().len(),
        1
    );

    // A script is given only the part that changes; nobody else gets it.
    let request = Request::builder()
        .uri("/search?q=snes&condition=new")
        .header("cookie", format!("shopper_session={ADMIN}"))
        .header("x-part", "results")
        .body(Body::empty())
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers().get("vary").unwrap(), "x-part");
    let part = response.into_body().collect().await.unwrap().to_bytes();
    let part = String::from_utf8_lossy(&part);
    assert!(part.starts_with("<div class=\"shop\" id=\"results\""));
    // Asked again by a page that already shows every answer, there is nothing
    // to draw; for any other page there is.
    let seen = part.split("data-seen=\"").nth(1).unwrap();
    let seen = seen.split('"').next().unwrap();
    for (seen, status) in [(seen, StatusCode::NO_CONTENT), ("another", StatusCode::OK)] {
        let request = Request::builder()
            .uri("/search?q=snes&condition=new")
            .header("cookie", format!("shopper_session={ADMIN}"))
            .header("x-part", "results")
            .header("x-seen", seen)
            .body(Body::empty())
            .unwrap();
        let response = h.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
    }
    let request = Request::builder()
        .uri("/search?q=snes")
        .header("x-part", "results")
        .body(Body::empty())
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn asking_the_stores_again_needs_the_form_and_other_peoples_searches_stay_theirs() {
    let h = harness().await;
    let html = finished_results(&h.router, "/search?q=snes", ADMIN).await;
    let csrf = extract_csrf(&html);
    let operator = h.engine.authenticate(ADMIN).await.unwrap().unwrap();

    let (status, _, html) = send(
        &h.router,
        Method::POST,
        "/ui/search/renew",
        Some(ADMIN),
        Some("q=snes"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(html.contains("Recarregue"));
    assert_eq!(h.engine.list_history(&operator, 10).await.unwrap().len(), 1);

    let form = format!("_csrf={csrf}&q=snes&back=https://example.org/");
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/search/renew",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Never to another site.
    assert_eq!(location(&headers), "/search?q=snes");
    assert_eq!(h.engine.list_history(&operator, 10).await.unwrap().len(), 2);

    // An address by number leads to the one by words, only for its owner.
    let run = h.engine.open_search(&operator, "snes").await.unwrap();
    let old = format!("/search/{}", run.id);
    let (status, headers, _) = send(&h.router, Method::GET, &old, Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/search?q=snes");
    let (_, theirs) = h
        .engine
        .create_token(
            PersonId::parse("bia").unwrap(),
            "web".into(),
            Scope::ALL.to_vec(),
        )
        .await
        .unwrap();
    let (status, _, _) = send(&h.router, Method::GET, &old, Some(&theirs), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, home) = send(&h.router, Method::GET, "/", Some(&theirs), None).await;
    assert!(!home.contains("snes"), "another person's search is shown");
}

#[tokio::test]
async fn a_search_is_kept_and_watched_with_the_filters_it_can_hold() {
    let h = harness().await;
    let address = "/search?q=snes&condition=used&max=300&shipping=unknown";
    let html = finished_results(&h.router, address, ADMIN).await;
    assert!(html.contains("não guardam: frete"));
    let csrf = extract_csrf(&html);
    let back: String = url_encode(address);
    let form = format!("_csrf={csrf}&action=add&back={back}");
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/saved",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, home) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    assert!(home.contains("/search?q=snes&amp;condition=used&amp;max=300"));

    let ask = url_encode("/search?q=snes&condition=used&max=300");
    let form = format!("_csrf={csrf}&kind=query&interval_seconds=3600&ask={ask}");
    send(
        &h.router,
        Method::POST,
        "/ui/watches",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    let operator = h.engine.authenticate(ADMIN).await.unwrap().unwrap();
    let watches = h.engine.list_watches(&operator).await.unwrap();
    let filters = &watches[0].query.as_ref().unwrap().filters;
    assert_eq!(filters.max_price.as_ref().unwrap().minor_units(), 30_000);
    assert_eq!(filters.conditions, vec![shopper_domain::Condition::Used]);

    let form = format!("_csrf={csrf}&action=remove&back={ask}");
    send(
        &h.router,
        Method::POST,
        "/ui/saved",
        Some(ADMIN),
        Some(&form),
    )
    .await;
    assert!(h
        .engine
        .list_saved_searches(&operator)
        .await
        .unwrap()
        .is_empty());
}

fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[tokio::test]
async fn a_theme_is_one_of_the_known_ones_and_stays_in_the_browser() {
    let h = harness().await;
    let (_, _, html) = send(&h.router, Method::GET, "/", Some(ADMIN), None).await;
    assert!(html.contains("data-theme=\"cyberpunk\""));
    let csrf = extract_csrf(&html);
    let pick = |theme: &str| format!("_csrf={csrf}&theme={theme}");
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/theme",
        Some(ADMIN),
        Some(&pick("claro")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(cookie.starts_with("shopper_theme=claro;"));
    let (_, headers, _) = send(
        &h.router,
        Method::POST,
        "/ui/theme",
        Some(ADMIN),
        Some(&pick("other")),
    )
    .await;
    assert!(headers.get("set-cookie").is_none());

    // A script that already changed the page is given the cookie and no page.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/ui/theme")
        .header("cookie", format!("shopper_session={ADMIN}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-part", "theme")
        .body(Body::from(pick("meianoite")))
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers().get("set-cookie").unwrap();
    assert!(cookie
        .to_str()
        .unwrap()
        .starts_with("shopper_theme=meianoite;"));

    // The page wears it, and every theme offered exists in the style sheet.
    let request = Request::builder()
        .uri("/")
        .header(
            "cookie",
            format!("shopper_session={ADMIN}; shopper_theme=claro"),
        )
        .body(Body::empty())
        .unwrap();
    let response = h.router.clone().oneshot(request).await.unwrap();
    let html = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&html).into_owned();
    assert!(html.contains("<html lang=\"pt-BR\" data-theme=\"claro\""));
    let (_, _, css) = send(&h.router, Method::GET, "/static/theme.css", None, None).await;
    let mut offered = 0;
    for part in html.split("name=\"theme\" value=\"").skip(1) {
        let key = part.split('"').next().unwrap();
        assert!(css.contains(&format!("[data-theme=\"{key}\"]")), "{key}");
        offered += 1;
    }
    // And every theme the style sheet has is offered: none is left unreachable.
    assert_eq!(offered, themes(&css).len());
    assert!(offered >= 12);

    // A light theme tells the browser so, for the parts it draws itself.
    for (theme, scheme) in [("gelo", "light"), ("areia", "light"), ("poente", "dark")] {
        let request = Request::builder()
            .uri("/")
            .header(
                "cookie",
                format!("shopper_session={ADMIN}; shopper_theme={theme}"),
            )
            .body(Body::empty())
            .unwrap();
        let response = h.router.clone().oneshot(request).await.unwrap();
        let html = response.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8_lossy(&html).into_owned();
        assert!(html.contains(&format!("data-theme=\"{theme}\"")), "{theme}");
        assert!(
            html.contains(&format!("name=\"color-scheme\" content=\"{scheme}\"")),
            "{theme}"
        );
        assert!(
            css.contains(&format!(
                "[data-theme=\"{theme}\"] {{\n  color-scheme: {scheme};"
            )),
            "{theme}"
        );
    }
}

/// The themes of the style sheet: the key and its variables.
fn themes(css: &str) -> Vec<(String, std::collections::BTreeMap<String, String>)> {
    css.split("[data-theme=\"")
        .skip(1)
        .filter_map(|part| {
            let (key, rest) = part.split_once("\"] {")?;
            let block = rest.split("\n}").next()?;
            let variables = block
                .lines()
                .filter_map(|line| line.trim().strip_prefix("--")?.split_once(": "))
                .map(|(name, value)| (name.to_owned(), value.trim_end_matches(';').to_owned()))
                .collect();
            Some((key.to_owned(), variables))
        })
        .collect()
}

/// Relative luminance of `#rrggbb`, by the WCAG 2 formula.
fn luminance(color: &str) -> f64 {
    let channel = |at: usize| {
        let value = f64::from(u8::from_str_radix(&color[at..at + 2], 16).unwrap()) / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
}

fn contrast(a: &str, b: &str) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[tokio::test]
async fn every_theme_keeps_its_text_readable_on_its_own_surfaces() {
    let h = harness().await;
    let (_, _, css) = send(&h.router, Method::GET, "/static/theme.css", None, None).await;
    let themes = themes(&css);
    assert!(themes.len() >= 12);
    for (key, variables) in &themes {
        let color = |name: &str| {
            let value = variables
                .get(name)
                .unwrap_or_else(|| panic!("{key} has no --{name}"));
            assert!(
                value.len() == 7 && value.starts_with('#'),
                "{key} --{name}: {value}"
            );
            value.clone()
        };
        // The body of the glass, were nothing behind it.
        let tint: Vec<u8> = variables["tint"]
            .split(' ')
            .map(|part| part.parse().unwrap())
            .collect();
        let tint = format!("#{:02x}{:02x}{:02x}", tint[0], tint[1], tint[2]);
        let grounds = [
            color("card"),
            color("ground"),
            color("ground-2"),
            color("solid"),
            tint,
        ];
        for ink in ["ink", "ink-2", "ink-3", "line", "good", "warn", "bad"] {
            for ground in &grounds {
                let ratio = contrast(&color(ink), ground);
                assert!(ratio >= 4.5, "{key}: --{ink} on {ground} is {ratio:.2}");
            }
        }
        for (ink, ground) in [("on-main", "main"), ("on-good", "good")] {
            let ratio = contrast(&color(ink), &color(ground));
            assert!(ratio >= 4.5, "{key}: --{ink} on --{ground} is {ratio:.2}");
        }
        // Every part of the material is said, so no theme borrows another's.
        for name in [
            "glow-a",
            "glow-b",
            "glow-c",
            "tint-alpha",
            "edge-hi",
            "edge-lo",
            "sheen",
            "shadow",
            "card-edge",
            "field",
            "hover",
        ] {
            assert!(variables.contains_key(name), "{key} has no --{name}");
        }
    }
}

#[tokio::test]
async fn signing_in_goes_back_to_the_page_asked_for_and_never_elsewhere() {
    let h = harness().await;
    let (status, headers, _) = send(
        &h.router,
        Method::GET,
        "/search?q=snes&condition=used",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let login = location(&headers);
    assert_eq!(login, "/login?next=%2Fsearch%3Fq%3Dsnes%26condition%3Dused");
    let (_, _, html) = send(&h.router, Method::GET, &login, None, None).await;
    assert!(html.contains("name=\"next\" value=\"/search?q=snes&amp;condition=used\""));
    for (next, goes) in [
        ("%2Fsearch%3Fq%3Dsnes", "/search?q=snes"),
        ("%2F%2Fexample.org", "/"),
        ("%2F%5Cexample.org", "/"),
        ("https%3A%2F%2Fexample.org", "/"),
    ] {
        let form = format!("token={ADMIN}&next={next}");
        let (_, headers, _) = send(&h.router, Method::POST, "/login", None, Some(&form)).await;
        assert_eq!(location(&headers), goes);
    }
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

    let fragment = finished_results(&h.router, "/search?q=snes&store=loja-exemplo", ADMIN).await;
    assert!(
        fragment.contains("&lt;script&gt;alert('xss')&lt;/script&gt; SNES usado"),
        "escaped title missing: {fragment}"
    );
    assert!(!fragment.contains("<script>alert('xss')</script>"));

    // Extract the listing id of the hostile listing and open its detail page.
    let marker = "href=\"/listings/";
    let title_pos = fragment
        .find(">&lt;script&gt;alert('xss')")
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
async fn a_search_with_no_offer_shows_no_control_that_would_do_nothing() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("fixtures");
    copy_dir(&repo_fixtures(), &root);
    // Both stores answer that they have nothing for this word.
    let routes = root.join("routes.json");
    let json = std::fs::read_to_string(&routes).unwrap();
    let nothing = r#"[
    { "host": "loja-exemplo.example.invalid", "path": "/busca", "q_contains": "tapete", "file": "loja-exemplo/busca-vazia.html" },
    { "host": "classificados-exemplo.example.invalid", "path": "/api/search", "q_contains": "tapete", "file": "classificados-exemplo/busca-p2.json" },"#;
    std::fs::write(&routes, json.replacen('[', nothing, 1)).unwrap();
    let h = harness_with(root).await;

    let html = finished_results(&h.router, "/search?q=tapete", ADMIN).await;
    assert!(html.contains("Nenhum anúncio encontrado"), "{html}");
    assert!(html.contains("<b>0</b> anúncios"));
    for control in [
        "id=\"filters\"",
        "id=\"sort\"",
        "class=\"phone-bar",
        "aria-label=\"Ordem dos resultados\"",
        "aria-label=\"Apresentação\"",
        "name=\"min\"",
    ] {
        assert!(!html.contains(control), "{control}");
    }
    // What still means something stays: being told when an offer appears, and
    // what each store answered.
    assert!(html.contains("Avisar novidades"));
    assert!(html.contains("Buscar de novo nas lojas"));

    // A search that found offers which the filters hide keeps every control:
    // there the way out is to take a filter off.
    let hidden = finished_results(&h.router, "/search?q=snes&max=1,00", ADMIN).await;
    assert!(hidden.contains("Nenhum anúncio com estes filtros"));
    assert!(hidden.contains("id=\"filters\"") && hidden.contains("class=\"phone-bar"));
    assert!(hidden.contains("Limpar filtros"));
}

/// The address of the offer page of a title, in a page of results.
fn listing_of(html: &str, title: &str) -> String {
    let at = html
        .find(&format!("\">{title}</a>"))
        .unwrap_or_else(|| panic!("no offer {title}"));
    let start = html[..at].rfind("/listings/").unwrap();
    html[start..at].to_owned()
}

#[tokio::test]
async fn the_same_title_in_another_store_is_compared_by_price_and_called_what_it_is() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("fixtures");
    copy_dir(&repo_fixtures(), &root);
    // The classifieds now have two titles the shop has too: one with a price
    // on both sides, one whose price the shop does not state.
    let page = root.join("classificados-exemplo/busca-snes-p1.json");
    let json = std::fs::read_to_string(&page).unwrap();
    assert!(json.contains("\"price\": \"R$ 230,00\""));
    let json = json
        .replace("SNES original completo", "SNES usado com dois controles")
        .replace("Super Nintendo com 5 jogos", "Console SNES para peças");
    std::fs::write(&page, json).unwrap();
    let h = harness_with(root).await;

    finished_results(&h.router, "/search?q=snes", ADMIN).await;
    let shop = finished_results(&h.router, "/search?q=snes&store=loja-exemplo", ADMIN).await;
    let classifieds = finished_results(
        &h.router,
        "/search?q=snes&store=classificados-exemplo",
        ADMIN,
    )
    .await;

    // R$ 220,00 in the shop, R$ 230,00 in the classifieds.
    let cheaper = listing_of(&shop, "SNES usado com dois controles");
    let (status, _, html) = send(&h.router, Method::GET, &cheaper, Some(ADMIN), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("O mesmo título em outras lojas"));
    assert!(html.contains("Título igual não garante produto igual"));
    assert!(!html.contains("O mesmo produto"));
    assert!(html.contains("R$ 10,00 a mais que este"), "{html}");
    let dearer = listing_of(&classifieds, "SNES usado com dois controles");
    assert_ne!(cheaper, dearer);
    let (_, _, html) = send(&h.router, Method::GET, &dearer, Some(ADMIN), None).await;
    assert!(html.contains("R$ 10,00 a menos que este"));
    assert!(html.contains(&cheaper));

    // A price that is not stated is not taken for zero, nor for a bargain.
    let unpriced = listing_of(&shop, "Console SNES para peças");
    let (_, _, html) = send(&h.router, Method::GET, &unpriced, Some(ADMIN), None).await;
    assert!(html.contains("Preço não comparável"));
    assert!(!html.contains("a menos que este") && !html.contains("a mais que este"));

    // A title nobody else has says so, and offers the search for it.
    let alone = listing_of(&shop, "SNES novo lacrado");
    let (_, _, html) = send(&h.router, Method::GET, &alone, Some(ADMIN), None).await;
    assert!(html.contains("Nenhum anúncio com este mesmo título nas suas buscas recentes."));
    assert!(html.contains("Buscar este título em todas as lojas"));
    // One price so far: the page says it is one, and when it was seen.
    assert!(html.contains("Um preço registrado, visto agora."));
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
    let fragment = finished_results(&h.router, "/search?q=snes&store=loja-exemplo", &token).await;
    // Pick the SNES used listing (R$ 220) from the fragment link order.
    let card_start = fragment.find(">SNES usado com dois controles<").unwrap();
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
    assert!(detail_html.contains("3x de R$ 73,33"));
    // The source prints no previous price, so there is no discount.
    assert!(!detail_html.contains("class=\"off\""));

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
    assert!(favorites_html.contains("name=\"action\" value=\"remove\""));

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
    assert!(monitors_html.contains("Preço abaixo de"));
    assert!(monitors_html.contains("SNES usado com dois controles"));
    // The wait is said, not an hour of a clock the reader does not live by.
    assert!(monitors_html.contains("Próxima conferência em instantes"));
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
    assert!(alerts_html.contains("Marcar como lido"));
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

/// How many switches of the page are on, and how many there are.
fn common_searchable(html: &str) -> (usize, usize) {
    (
        html.matches("role=\"switch\" aria-checked=\"true\"")
            .count(),
        html.matches("role=\"switch\"").count(),
    )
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
    // A store that is not searched is there too, and says why.
    assert!(sources_html.contains("Mercado Livre"));
    assert!(sources_html.contains("O robots.txt da loja proíbe os endereços de busca."));
    let searched = common_searchable(&sources_html);
    assert!(searched.0 > 0 && searched.0 == searched.1);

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
    assert!(sources_html.contains("Desligada"));
    assert_eq!(common_searchable(&sources_html).0, searched.0 - 1);
    let (_, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/sources/loja-exemplo/action",
        Some(ADMIN),
        Some(&format!("_csrf={csrf}&action=enable")),
    )
    .await;
    // A whole group goes off and on with one button; a store that must not be
    // read, or that needs a sign-in, is not turned on with it.
    let group = |action: &str, csrf: &str| format!("_csrf={csrf}&group=Outras&action={action}");
    for (action, on) in [("disable", 0), ("enable", searched.0 - 1)] {
        let (status, _, _) = send(
            &h.router,
            Method::POST,
            "/ui/sources",
            Some(ADMIN),
            Some(&group(action, &csrf)),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let (_, _, html) = send(&h.router, Method::GET, "/sources", Some(ADMIN), None).await;
        assert_eq!(common_searchable(&html).0, on, "{action}");
    }
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/sources",
        Some(ADMIN),
        Some(&group("disable", "wrong")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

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

// ---------------------------------------------------------------------------
// The sign-in of paapeOS
// ---------------------------------------------------------------------------

const PROOF: &str = "invented-proxy-proof-0123456789-abcdef";
const PROXY: &str = "192.0.2.10:40000";

struct Behind {
    harness: Harness,
    router: Router,
}

/// The same server, told to believe one proxy.
async fn behind_a_proxy() -> Behind {
    let harness = harness().await;
    let router = shopper_web::routes_with(shopper_web::WebConfig {
        trust: Some(shopper_web::ProxyTrust::new("192.0.2.10", PROOF).unwrap()),
        paapeos_url: Some("https://paapeos.example.org".into()),
    })
    .with_state(harness.engine.clone());
    Behind { harness, router }
}

async fn from(
    router: &Router,
    peer: &str,
    headers: &[(&str, &str)],
    method: Method,
    uri: &str,
    form: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder =
        Request::builder()
            .method(method)
            .uri(uri)
            .extension(axum::extract::ConnectInfo(
                peer.parse::<std::net::SocketAddr>().unwrap(),
            ));
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = match form {
        Some(form) => {
            builder = builder.header("content-type", "application/x-www-form-urlencoded");
            Body::from(form.to_owned())
        }
        None => Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn a_name_from_anywhere_but_the_proxy_is_ignored() {
    let b = behind_a_proxy().await;
    // Another machine knows even the proof: its word is not read at all.
    for (peer, headers) in [
        (
            "192.0.2.11:40000",
            vec![("remote-user", "ana"), ("x-shopper-proxy-proof", PROOF)],
        ),
        (PROXY, vec![("x-shopper-proxy-proof", PROOF)]),
        (PROXY, vec![]),
    ] {
        let (status, answer, _) = from(&b.router, peer, &headers, Method::GET, "/", None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location(&answer), "/login");
    }
    // A connection whose address is not known is nobody's either.
    let request = Request::builder()
        .uri("/")
        .header("remote-user", "ana")
        .header("x-shopper-proxy-proof", PROOF)
        .body(Body::empty())
        .unwrap();
    let response = b.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    // Off by default: the same words of the same proxy mean nothing.
    let (status, answer, _) = from(
        &b.harness.router,
        PROXY,
        &[("remote-user", "ana"), ("x-shopper-proxy-proof", PROOF)],
        Method::GET,
        "/",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&answer), "/login");

    // The own sign-in still works beside it.
    let cookie = format!("shopper_session={ADMIN}");
    let (status, _, html) = from(
        &b.router,
        "192.0.2.11:40000",
        &[("cookie", &cookie), ("remote-user", "ana")],
        Method::GET,
        "/",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("operator"));
}

#[tokio::test]
async fn only_the_exact_headers_of_the_connection_itself_are_read() {
    let b = behind_a_proxy().await;
    // Another spelling of the header is not a name, and an address somebody
    // wrote in a header is not the address of the connection.
    for (peer, headers) in [
        (
            PROXY,
            vec![("remote_user", "ana"), ("x-shopper-proxy-proof", PROOF)],
        ),
        (
            PROXY,
            vec![("x-remote-user", "ana"), ("x-shopper-proxy-proof", PROOF)],
        ),
        (
            "192.0.2.11:40000",
            vec![
                ("remote-user", "ana"),
                ("x-shopper-proxy-proof", PROOF),
                ("x-forwarded-for", "192.0.2.10"),
                ("x-real-ip", "192.0.2.10"),
                ("forwarded", "for=192.0.2.10"),
            ],
        ),
    ] {
        let (status, answer, _) =
            from(&b.router, peer, &headers, Method::GET, "/favorites", None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{headers:?}");
        assert_eq!(location(&answer), "/login?next=%2Ffavorites");
    }
    // A name that is empty or longer than any name is refused, not guessed.
    let long = "a".repeat(257);
    for name in ["", "   ", long.as_str()] {
        let headers = [("remote-user", name), ("x-shopper-proxy-proof", PROOF)];
        let (status, _, _) = from(&b.router, PROXY, &headers, Method::GET, "/", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name:?}");
    }
    // Managing the stores takes the role said once and whole.
    for (groups, manages) in [
        (vec!["operator"], true),
        (vec!["viewer, operator"], true),
        (vec!["operators"], false),
        (vec!["member"], false),
        (vec!["operator", "viewer"], false),
        (vec![], false),
    ] {
        let mut headers = vec![("remote-user", "caio"), ("x-shopper-proxy-proof", PROOF)];
        headers.extend(groups.iter().map(|group| ("remote-groups", *group)));
        let (status, _, html) =
            from(&b.router, PROXY, &headers, Method::GET, "/sources", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(html.contains("role=\"switch\""), manages, "{groups:?}");
    }
}

#[tokio::test]
async fn a_forged_or_missing_proof_is_refused_even_with_a_good_cookie() {
    let b = behind_a_proxy().await;
    let cookie = format!("shopper_session={ADMIN}");
    for proof in [
        None,
        Some(""),
        Some("invented-proxy-proof-0123456789-abcdeX"),
        Some("invented-proxy-proof"),
    ] {
        let mut headers = vec![("remote-user", "ana"), ("cookie", cookie.as_str())];
        if let Some(proof) = proof {
            headers.push(("x-shopper-proxy-proof", proof));
        }
        for path in ["/", "/favorites", "/search?q=snes"] {
            let (status, _, html) = from(&b.router, PROXY, &headers, Method::GET, path, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{proof:?} {path}");
            assert!(!html.contains(PROOF));
        }
    }
}

#[tokio::test]
async fn two_people_of_paapeos_have_two_profiles_and_leave_through_paapeos() {
    let b = behind_a_proxy().await;
    let ana = [("remote-user", "ana"), ("x-shopper-proxy-proof", PROOF)];
    let bia = [
        ("remote-user", "bia"),
        ("remote-groups", "operator"),
        ("x-shopper-proxy-proof", PROOF),
    ];
    let operator = [
        ("remote-user", "operator"),
        ("x-shopper-proxy-proof", PROOF),
    ];
    let mut html = String::new();
    for _ in 0..200 {
        let (status, _, page) =
            from(&b.router, PROXY, &ana, Method::GET, "/search?q=snes", None).await;
        assert_eq!(status, StatusCode::OK);
        html = page;
        if html.contains("data-running=\"false\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(html.contains("Entrou pelo paapeOS"));
    assert!(!html.contains(PROOF));
    let csrf = extract_csrf(&html);
    let at = html.find("name=\"listing_id\" value=\"").unwrap() + 25;
    let id = html[at..].split('"').next().unwrap().to_owned();
    let form = format!("_csrf={csrf}&action=add&listing_id={id}");

    // The form of one person is worth nothing in the hands of another.
    let (status, _, _) = from(
        &b.router,
        PROXY,
        &bia,
        Method::POST,
        "/ui/favorites",
        Some(&form),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = from(
        &b.router,
        PROXY,
        &ana,
        Method::POST,
        "/ui/favorites",
        Some(&form),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    let mine = format!("/listings/{id}");
    for (who, sees) in [(&ana[..], true), (&bia[..], false), (&operator[..], false)] {
        let (_, _, html) = from(&b.router, PROXY, who, Method::GET, "/favorites", None).await;
        assert_eq!(html.contains(&mine), sees, "{who:?}");
        let (_, _, html) = from(&b.router, PROXY, who, Method::GET, "/", None).await;
        assert_eq!(html.contains("Continue procurando"), sees, "{who:?}");
    }
    // Neither does the operator token, although one of them has its name.
    let token = b.harness.engine.authenticate(ADMIN).await.unwrap().unwrap();
    assert!(b
        .harness
        .engine
        .list_favorites(&token)
        .await
        .unwrap()
        .is_empty());

    // The role of paapeOS decides who manages the stores.
    let (_, _, html) = from(&b.router, PROXY, &ana, Method::GET, "/sources", None).await;
    assert!(!html.contains("role=\"switch\""));
    let (_, _, html) = from(&b.router, PROXY, &bia, Method::GET, "/sources", None).await;
    assert!(html.contains("role=\"switch\""));

    // Signing out ends the own cookie and says where the door is.
    let (status, headers, html) =
        from(&b.router, PROXY, &ana, Method::POST, "/logout", Some("")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Sair pelo paapeOS"));
    assert!(html.contains("https://paapeos.example.org"));
    assert!(headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("Max-Age=0"));
    // Out of paapeOS the proxy sends no name, and the shop is closed.
    let (status, answer, _) = from(&b.router, PROXY, &[], Method::GET, "/favorites", None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&answer), "/login?next=%2Ffavorites");
}

#[tokio::test]
async fn signing_out_of_the_own_sign_in_closes_the_session() {
    let h = harness().await;
    let (status, headers, _) =
        send(&h.router, Method::POST, "/logout", Some(ADMIN), Some("")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&headers), "/login");
    let cookies: Vec<_> = headers
        .get_all("set-cookie")
        .iter()
        .map(|c| c.to_str().unwrap().to_owned())
        .collect();
    assert!(cookies
        .iter()
        .any(|c| c.starts_with("shopper_session=;") && c.contains("Max-Age=0")));
}

#[tokio::test]
async fn what_has_only_part_of_the_words_is_one_touch_away_and_never_mixed_in() {
    let h = harness().await;
    let page = finished_results(&h.router, "/search?q=snes+original", ADMIN).await;
    assert!(page.contains("SNES original completo"));
    assert!(!page.contains("SNES usado com dois controles"));
    let way = "href=\"/search?q=snes+original&amp;words=part\"";
    assert!(page.contains(way));
    assert!(page.contains("com parte das palavras"));

    let more = finished_results(&h.router, "/search?q=snes+original&words=part", ADMIN).await;
    assert!(offers(&more) > offers(&page));
    let place = |title: &str| more.find(title).unwrap_or_else(|| panic!("no {title}"));
    assert!(place("SNES original completo") < place("SNES usado com dois controles"));
    assert!(more.contains("Ocultar "));
}

#[tokio::test]
async fn the_token_of_an_agent_opens_no_page() {
    let h = harness().await;
    let ana = PersonId::parse("ana").unwrap();
    let (record, agent) = h
        .engine
        .create_agent_token(
            ana.clone(),
            "leitor".into(),
            vec![Scope::SourcesRead, Scope::ListingsRead],
        )
        .await
        .unwrap();
    // It works where programs work.
    let principal = h.engine.authenticate(&agent).await.unwrap().unwrap();
    assert_eq!(principal.person_id, ana);
    assert_eq!(
        h.engine.agent_of(&principal).await.unwrap().unwrap().id,
        record.id
    );

    // The sign-in refuses it and leaves no cookie.
    let (status, headers, html) = send(
        &h.router,
        Method::POST,
        "/login",
        None,
        Some(&format!("token={agent}")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("set-cookie").is_none());
    assert!(html.contains("O token de um agente não abre esta página"));
    assert!(!html.contains(&agent));

    // Put in the cookie by hand it is nobody, on every page and form.
    for uri in ["/", "/search?q=snes", "/favorites", "/sources", "/accounts"] {
        let (status, headers, _) = send(&h.router, Method::GET, uri, Some(&agent), None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
        assert!(location(&headers).starts_with("/login"), "{uri}");
    }
    let form = "kind=query&query=snes&interval_seconds=3600";
    let (status, _, _) = send(
        &h.router,
        Method::POST,
        "/ui/watches",
        Some(&agent),
        Some(form),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(h.engine.list_watches(&principal).await.unwrap().is_empty());

    // The token of a person still opens the shop.
    let (_, personal) = h
        .engine
        .create_token(ana, "navegador".into(), vec![Scope::ListingsRead])
        .await
        .unwrap();
    let (status, headers, _) = send(
        &h.router,
        Method::POST,
        "/login",
        None,
        Some(&format!("token={personal}")),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(headers.get("set-cookie").is_some());
}
