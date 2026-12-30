//! The page that connects Mercado Livre, and what the shop says without it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use shopper_domain::auth::Scope;
use shopper_domain::PersonId;
use shopper_engine::{AccountVault, Engine, EngineConfig, FixedClock, MasterKey};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::mercado_livre::RecordedApi;
use shopper_sources::{MercadoLivre, Registry};
use shopper_store::SqliteStore;
use tempfile::{tempdir, TempDir};
use time::macros::datetime;
use tower::ServiceExt;

const ADMIN: &str = "test-admin-token-0123456789-abcdef";
const PAGE: &str = "/connect/mercado-livre";
const SECRET: &str = "invented-secret-0123456789";
/// Base64 of 32 bytes that protect nothing.
const KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn recorded(name: &str) -> String {
    std::fs::read_to_string(fixtures().join("mercado-livre").join(name)).unwrap()
}

struct Shop {
    engine: Arc<Engine>,
    router: Router,
    api: Arc<RecordedApi>,
    _dir: TempDir,
}

async fn shop() -> Shop {
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let fetcher = Arc::new(FixtureFetcher::load(&fixtures()).unwrap());
    let mut registry = Registry::new();
    registry
        .load_dir(&fixtures().join("sources"), fetcher.clone(), true)
        .unwrap();
    let real = dir.path().join("sources");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::copy(
        fixtures().join("../sources/mercado-livre.yaml"),
        real.join("mercado-livre.yaml"),
    )
    .unwrap();
    registry.load_dir(&real, fetcher, false).unwrap();
    let api = Arc::new(RecordedApi::default());
    api.answer("POST /oauth/token", 200, recorded("token.json"));
    api.answer(
        "GET /products/search?status=active&site_id=MLB&q=snes&limit=10",
        200,
        recorded("products-search.json"),
    );
    for id in ["MLB90000001", "MLB90000002", "MLB90000003"] {
        let page = recorded(&format!("product-{id}.json"));
        api.answer(&format!("GET /products/{id}"), 200, page);
    }
    api.answer(
        "GET /users/bulk?ids=2000001,2000002&attributes=body.id,body.nickname",
        200,
        recorded("users-bulk.json"),
    );
    let vault = AccountVault::new(
        repo.clone(),
        Some(MasterKey::from_base64("v1", KEY).unwrap()),
    );
    let engine = Engine::with_vault(
        repo,
        Arc::new(registry),
        Arc::new(FixedClock::new(datetime!(2026-12-30 12:00 UTC))),
        EngineConfig {
            admin_token: Some(ADMIN.to_owned()),
            search_deadline_seconds: 5,
            official_api: Some(Arc::new(MercadoLivre::recorded(api.clone()))),
            public_url: Some("https://shopper.example.org/".into()),
            ..Default::default()
        },
        Arc::new(vault),
    )
    .await
    .unwrap();
    Shop {
        router: shopper_web::router().with_state(engine.clone()),
        engine,
        api,
        _dir: dir,
    }
}

impl Shop {
    async fn ask(&self, uri: &str, token: Option<&str>, form: Option<String>) -> Answer {
        let mut request = Request::builder().uri(uri);
        if let Some(token) = token {
            request = request.header("cookie", format!("shopper_session={token}"));
        }
        let request = match form {
            Some(form) => request
                .method("POST")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form)),
            None => request.body(Body::empty()),
        };
        let response = self.router.clone().oneshot(request.unwrap()).await.unwrap();
        let status = response.status();
        let to = response
            .headers()
            .get("location")
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        Answer {
            status,
            to,
            html: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    async fn get(&self, uri: &str) -> String {
        let answer = self.ask(uri, Some(ADMIN), None).await;
        assert_eq!(answer.status, StatusCode::OK, "{uri}");
        answer.html
    }

    async fn post(&self, uri: &str, csrf: &str, fields: &str) -> Answer {
        self.ask(uri, Some(ADMIN), Some(format!("_csrf={csrf}&{fields}")))
            .await
    }

    async fn results(&self) -> String {
        for _ in 0..200 {
            let html = self.get("/search?q=snes").await;
            if html.contains("data-running=\"false\"") {
                return html;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the search never finished");
    }
}

struct Answer {
    status: StatusCode,
    to: String,
    html: String,
}

fn between<'a>(html: &'a str, start: &str, end: &str) -> &'a str {
    let at = html.find(start).unwrap_or_else(|| panic!("no {start}")) + start.len();
    &html[at..at + html[at..].find(end).unwrap()]
}

#[tokio::test]
async fn without_a_connection_the_shop_says_so_with_the_way_to_make_it() {
    let shop = shop().await;
    let way = "href=\"/connect/mercado-livre\"";
    let home = shop.get("/").await;
    assert!(home.contains("Mercado Livre não entra nas buscas"));
    assert!(home.contains("falta a autorização por escrito da loja"));
    assert!(home.contains(way) && home.contains("Conectar Mercado Livre"));

    let results = shop.results().await;
    let line = between(&results, "<div class=\"who\"><p>", "</p>");
    assert!(line.contains("Responderam: "));
    assert!(line.contains("Loja Exemplo"));
    assert!(
        line.contains("Não consultadas: Mercado Livre (falta a autorização por escrito da loja).")
    );
    assert!(results.contains(way));
    // The person's own browser opens the store; this server reads nothing.
    assert!(results.contains("href=\"https://lista.mercadolivre.com.br/snes\""));
    assert!(shop.get("/sources").await.contains(way));
    assert!(shop.api.calls().is_empty());
}

#[tokio::test]
async fn from_the_first_step_to_offers_of_the_store_among_the_others() {
    let shop = shop().await;
    let page = shop.get(PAGE).await;
    let csrf = between(&page, "name=\"_csrf\" value=\"", "\"").to_owned();
    // Everything to paste is there, each with a button of its own.
    for id in [
        "app-name",
        "app-purpose",
        "app-return",
        "app-scopes",
        "request",
    ] {
        assert!(page.contains(&format!("id=\"{id}\"")), "{id}");
        assert!(page.contains(&format!("data-copy=\"{id}\"")), "{id}");
    }
    assert!(page.contains("value=\"https://shopper.example.org/connect/mercado-livre/callback\""));
    assert!(page.contains("value=\"offline_access read\""));
    assert!(!page.contains("Conectar minha conta"));

    // Without the confirmation, or without the form's own key, nothing is kept.
    let permission = "/ui/connect/mercado-livre/permission";
    let dated = "reference=chamado+0001&granted_on=2026-12-29";
    let answer = shop.post(permission, &csrf, dated).await;
    assert!(answer.to.ends_with("?said=dados"));
    let answer = shop.post(permission, "forged", dated).await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    let answer = shop
        .post(permission, &csrf, &format!("{dated}&confirm=yes"))
        .await;
    assert!(answer.to.ends_with("?said=autorizacao"));
    let app = format!("client_id=1234567890&client_secret={SECRET}");
    let answer = shop
        .post("/ui/connect/mercado-livre/app", &csrf, &app)
        .await;
    assert!(answer.to.ends_with("?said=aplicativo"));

    let page = shop.get(PAGE).await;
    assert!(page.contains("chamado 0001") && page.contains("29/12/2026"));
    assert!(page.contains("1234567890") && !page.contains(SECRET));
    assert!(page.contains("Conectar minha conta"));
    assert!(shop.get("/").await.contains("falta conectar a sua conta"));

    // The way to the store is a link: a form may not leave this server.
    let leaving = shop
        .post("/ui/connect/mercado-livre/start", &csrf, "")
        .await;
    assert_eq!(leaving.status, StatusCode::OK);
    let address = between(
        &leaving.html,
        "href=\"https://auth.mercadolivre.com.br",
        "\"",
    );
    assert!(address.contains("code_challenge_method=S256"));
    assert!(!address.contains(SECRET));
    let state = between(address, "&amp;state=", "&amp;");

    // Coming from another site the browser leaves the session behind: one
    // touch here brings it, and the store's code is not used before that.
    let back = format!("{PAGE}/callback?code=TG-code&state={state}");
    let stranger = shop.ask(&back, None, None).await;
    assert_eq!(stranger.status, StatusCode::OK);
    assert!(stranger.html.contains("Concluir"));
    assert!(shop.api.calls().is_empty());
    let here = between(&stranger.html, "class=\"main-button\" href=\"", "\"").replace("&amp;", "&");
    let done = shop.ask(&here, Some(ADMIN), None).await;
    assert_eq!(done.to, format!("{PAGE}?said=conectada"));
    let without = shop.ask(&here, None, None).await;
    assert_eq!(without.to, "/login");

    let results = shop.results().await;
    assert!(results.contains("Console Super Nintendo Exemplo SNES"));
    assert!(results.contains("1.299,90"));
    assert!(results.contains("LOJA_INVENTADA"));
    // What a store writes is text, never markup.
    assert!(!results.contains("<b>Controle</b>"));
    assert!(!results.contains("Não consultadas"));
    assert!(!shop.get("/").await.contains("não entra nas buscas"));
    let accounts = shop.get("/accounts").await;
    assert!(accounts.contains("ver conexão"));
    assert!(!accounts.contains("APP_USR"));
}

#[tokio::test]
async fn a_refusal_at_the_store_and_a_plain_member_are_told_what_they_can_do() {
    let shop = shop().await;
    let refused = format!("{PAGE}/callback?error=access_denied&state=x");
    let answer = shop.ask(&refused, Some(ADMIN), None).await;
    assert_eq!(answer.to, format!("{PAGE}?said=recusada"));
    assert!(shop.get(&answer.to).await.contains("Nada foi conectado"));

    let scopes = vec![Scope::ListingsRead, Scope::AccountsManage];
    let (_, member) = shop
        .engine
        .create_token(PersonId::parse("bia").unwrap(), "bia".into(), scopes)
        .await
        .unwrap();
    let page = shop.ask(PAGE, Some(&member), None).await.html;
    assert!(page.contains("Quem administra o servidor faz esta parte"));
    assert!(!page.contains("Registrar autorização"));
    let csrf = between(&page, "name=\"_csrf\" value=\"", "\"");
    let form = format!("_csrf={csrf}&client_id=1234567890&client_secret={SECRET}");
    let answer = shop
        .ask("/ui/connect/mercado-livre/app", Some(&member), Some(form))
        .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);

    let other = shop.ask("/connect/loja-exemplo", Some(ADMIN), None).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
}
