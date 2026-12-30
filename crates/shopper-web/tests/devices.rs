//! The page of the devices: pairing by a code, their state, their pictures,
//! and the offer they read.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use shopper_domain::auth::Scope;
use shopper_domain::device_terms::StoreTerms;
use shopper_domain::devices::{
    AppState, Need, PairRequest, Paired, ReadLink, ReadOffer, Report, Stage, Turn, Work, PROTOCOL,
};
use shopper_domain::{Currency, Money, PersonId, PriceKind, SourceId};
use shopper_engine::{Engine, EngineConfig, SystemClock};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tower::ServiceExt;

const TERMS: &[StoreTerms] = &[StoreTerms {
    app: "loja-exemplo",
    read_on: "2026-12-01",
    says: &["Nada de leitura automática (item 7)."],
    not_read: Some("O anexo dois."),
    risk: "Perder a conta e a reputação.",
    address: "https://loja-exemplo.example.invalid/termos",
}];

struct Shop {
    engine: Arc<Engine>,
    router: Router,
    ana: String,
    bia: String,
    _dir: tempfile::TempDir,
}

async fn shop() -> Shop {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let fetcher = Arc::new(FixtureFetcher::load(&fixtures).unwrap());
    let mut registry = Registry::new();
    registry
        .load_dir(&fixtures.join("sources"), fetcher, true)
        .unwrap();
    let store = SqliteStore::open(&dir.path().join("shopper.db"))
        .await
        .unwrap();
    let engine = Engine::new(
        Arc::new(store),
        Arc::new(registry),
        Arc::new(SystemClock),
        EngineConfig {
            public_url: Some("https://shopper.example.org".into()),
            device_terms: TERMS,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut tokens = Vec::new();
    for person in ["ana", "bia"] {
        let person = PersonId::parse(person).unwrap();
        let (_, token) = engine
            .create_token(person, "teste".into(), Scope::ALL.to_vec())
            .await
            .unwrap();
        tokens.push(token);
    }
    let bia = tokens.pop().unwrap();
    Shop {
        router: shopper_web::router().with_state(engine.clone()),
        engine,
        ana: tokens.pop().unwrap(),
        bia,
        _dir: dir,
    }
}

impl Shop {
    async fn ask(
        &self,
        token: &str,
        method: Method,
        path: &str,
        form: Option<String>,
    ) -> (StatusCode, String, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("cookie", format!("shopper_session={token}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form.map_or_else(Body::empty, Body::from))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let to = response
            .headers()
            .get("location")
            .map(|to| to.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, to, body.to_vec())
    }

    async fn page(&self, token: &str, path: &str) -> String {
        let (status, _, body) = self.ask(token, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        String::from_utf8(body).unwrap()
    }

    async fn post(&self, token: &str, path: &str, fields: &str) -> String {
        let csrf = between(
            &self.page(token, "/sources").await,
            "name=\"_csrf\" value=\"",
        );
        let form = format!("_csrf={csrf}&{fields}");
        let (status, to, _) = self.ask(token, Method::POST, path, Some(form)).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{path}");
        to
    }

    /// Pairs with the code the page shows.
    async fn pair(&self) -> Paired {
        self.post(&self.ana, "/ui/devices", "action=code").await;
        let code = between(
            &self.page(&self.ana, "/sources").await,
            "<p class=\"code\">",
        );
        self.engine
            .pair_device(&PairRequest {
                protocol: PROTOCOL,
                code,
                name: "Sala <1>".into(),
            })
            .await
            .unwrap()
    }

    /// The yes given on the page.
    async fn allow(&self) {
        let fields = "action=allow&app=loja-exemplo&terms=2026-12-01&owner=yes";
        let to = self.post(&self.ana, "/ui/devices", fields).await;
        assert_eq!(to, "/sources#aparelhos");
    }

    async fn turn(&self, device: &Paired, need: Option<Need>, wait: u64) -> Option<Work> {
        let app = |id: &str, name: &str, proven| AppState {
            app: SourceId::parse(id).unwrap(),
            name: name.into(),
            proven,
            need: None,
        };
        let turn = Turn {
            protocol: PROTOCOL,
            need,
            apps: vec![
                app("loja-exemplo", "Loja Exemplo", true),
                app("outra", "Outra", false),
            ],
        };
        tokio::time::timeout(
            Duration::from_millis(wait),
            self.engine.device_turn(&device.token, turn),
        )
        .await
        .ok()?
        .unwrap()
        .work
    }
}

fn between(html: &str, before: &str) -> String {
    let start = html.find(before).expect("on the page") + before.len();
    let rest = &html[start..];
    rest[..rest.find(['"', '<']).unwrap()].to_owned()
}

#[tokio::test]
async fn a_device_is_added_by_its_code_shown_with_its_state_and_taken_away() {
    let shop = shop().await;
    assert!(!shop
        .page(&shop.ana, "/sources")
        .await
        .contains("class=\"code\""));
    let device = shop.pair().await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(!page.contains("class=\"code\""), "the code was spent");
    assert!(page.contains("Sala &lt;1&gt;"));
    assert!(page.contains("Não procura em nenhuma loja"));

    shop.turn(&device, None, 60).await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Ligado e livre"));
    assert!(page.contains("Não procura em nenhuma loja"));
    assert!(page.contains("Em prova: o leitor desta loja"));
    shop.allow().await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Procura em Loja Exemplo"));
    shop.turn(&device, Some(Need::Locked), 60).await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Precisa de você") && page.contains("A tela está bloqueada"));

    assert!(!shop.page(&shop.bia, "/sources").await.contains("Sala"));
    let fields = format!("action=remove&id={}", device.device_id);
    shop.post(&shop.bia, "/ui/devices", &fields).await;
    assert!(shop.page(&shop.ana, "/sources").await.contains("Sala"));
    shop.post(&shop.ana, "/ui/devices", &fields).await;
    assert!(!shop.page(&shop.ana, "/sources").await.contains("Sala"));
}

#[tokio::test]
async fn an_offer_of_a_device_has_its_picture_and_owns_up_to_a_link_not_read() {
    let shop = shop().await;
    let device = shop.pair().await;
    shop.turn(&device, None, 60).await;
    shop.allow().await;
    let results = "/search?q=cafeteira";
    shop.page(&shop.ana, results).await;
    let work = shop.turn(&device, None, 3_000).await.unwrap();
    let money = |units| Money::new(Currency::parse("BRL").unwrap(), units).unwrap();
    let offer = ReadOffer {
        key: 0,
        title: "Cafeteira de teste".into(),
        price: Some(money(71_910)),
        price_kind: PriceKind::Pix,
        price_note: Some("no Pix ou Saldo".into()),
        before: Some(money(79_900)),
        installments: None,
        plan: None,
        other_price: None,
        rating: Some("4.8".into()),
        sold: Some("+5mil".into()),
        official_store: None,
        free_delivery: true,
        delivery: None,
        sponsored: true,
        search_url: "https://loja-exemplo.example.invalid/busca/cafeteira".into(),
        picture: Some("/9j/4AAQSkZJRg==".into()),
    };
    let report = |report| shop.engine.device_report(&device.token, &work.id, report);
    report(Report {
        stage: Stage::Listed,
        offers: vec![offer],
        ..Report::default()
    })
    .await
    .unwrap();
    let mut html = String::new();
    for _ in 0..100 {
        html = shop.page(&shop.ana, results).await;
        if html.contains("Cafeteira de teste") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for part in [
        "719",
        "no Pix ou Saldo",
        "Patrocinado",
        "Nota 4.8",
        "+5mil vendidos",
    ] {
        assert!(html.contains(part), "{part}");
    }
    let picture = format!("/pictures/{}", between(&html, "src=\"/pictures/"));
    let (status, _, jpeg) = shop.ask(&shop.ana, Method::GET, &picture, None).await;
    assert_eq!((status, &jpeg[..2]), (StatusCode::OK, &[0xff, 0xd8][..]));
    let (status, ..) = shop.ask(&shop.bia, Method::GET, &picture, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let page = html
        .match_indices("/listings/lst_")
        .map(|(at, _)| html[at..].split('"').next().unwrap().to_owned())
        .find(|path| !path.contains("ui") && !path.contains('?'))
        .unwrap();
    let html = shop.page(&shop.ana, &page).await;
    assert!(html.contains("Procurar em Loja Exemplo"));
    assert!(html.contains("Ler o link no aparelho"));
    assert!(!html.contains("Monitorar preço") && !html.contains("Conferir na loja agora"));
    let (status, ..) = shop.ask(&shop.bia, Method::GET, &page, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    report(Report {
        stage: Stage::Done,
        links: vec![ReadLink {
            key: 0,
            url: "https://loja-exemplo.example.invalid/p/1".into(),
        }],
        ..Report::default()
    })
    .await
    .unwrap();
    let html = shop.page(&shop.ana, &page).await;
    assert!(html.contains("Ver em Loja Exemplo"));
    assert!(html.contains("https://loja-exemplo.example.invalid/p/1"));
    assert!(!html.contains("Ler o link no aparelho"));
    let to = shop.post(&shop.ana, &format!("/ui{page}/link"), "").await;
    assert_eq!(to, page, "known: the device is not asked");
}

#[tokio::test]
async fn a_store_is_turned_on_only_by_its_owner_who_saw_the_terms() {
    let shop = shop().await;
    let device = shop.pair().await;
    shop.turn(&device, None, 60).await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Loja Exemplo</b> · Desligada"));
    let path = "/devices/stores/loja-exemplo";
    assert!(page.contains(path));
    let terms = shop.page(&shop.ana, path).await;
    for part in [
        "Nada de leitura automática (item 7).",
        "O anexo dois.",
        "Lidos em 01/12/2026",
        "Perder a conta e a reputação.",
        "nem para um monitor, nem para um agente de IA",
        "https://loja-exemplo.example.invalid/termos",
        "Ligar Loja Exemplo",
    ] {
        assert!(terms.contains(part), "{part}");
    }
    let (status, ..) = shop.ask(&shop.bia, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Without the word that the account is hers, or over other terms: no.
    for (fields, to) in [
        ("terms=2026-12-01", "conta"),
        ("terms=2025-01-01&owner=yes", "termos"),
    ] {
        let fields = format!("action=allow&app=loja-exemplo&{fields}");
        let went = shop.post(&shop.ana, "/ui/devices", &fields).await;
        assert_eq!(went, format!("{path}?falta={to}"));
        assert!(shop.page(&shop.ana, &went).await.contains("role=\"alert\""));
    }
    assert!(shop.page(&shop.ana, "/sources").await.contains("Desligada"));

    shop.allow().await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Loja Exemplo</b> · Ligada") && page.contains("Você ligou em"));

    // A verification stops it; the person says when it is solved.
    shop.page(&shop.ana, "/search?q=cafeteira").await;
    let work = shop.turn(&device, None, 3_000).await.unwrap();
    shop.engine
        .device_report(
            &device.token,
            &work.id,
            Report {
                stage: Stage::Done,
                problem: Some(Need::Challenge),
                ..Report::default()
            },
        )
        .await
        .unwrap();
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Parada, espera você"));
    assert!(page.contains("não passa por ela") && page.contains("Veja em: Sala"));
    let fields = "action=resume&app=loja-exemplo";
    shop.post(&shop.ana, "/ui/devices", fields).await;
    assert!(!shop.page(&shop.ana, "/sources").await.contains("Parada"));
    let fields = "action=withdraw&app=loja-exemplo";
    shop.post(&shop.ana, "/ui/devices", fields).await;
    assert!(shop.page(&shop.ana, "/sources").await.contains("Desligada"));
}

/// Where paapeOS says who is there, whoever only holds a token may be a
/// program: it neither says yes nor puts a device to work.
#[tokio::test]
async fn behind_paapeos_a_token_alone_does_not_speak_for_the_person() {
    let mut shop = shop().await;
    let device = shop.pair().await;
    shop.turn(&device, None, 60).await;
    let person = shop.router.clone();
    let proof = "invented-proxy-proof-0123456789-abcdef";
    let behind = shopper_web::routes_with(shopper_web::WebConfig {
        trust: Some(shopper_web::ProxyTrust::new("192.0.2.10", proof).unwrap()),
        paapeos_url: None,
    })
    .with_state(shop.engine.clone());

    shop.router = behind.clone();
    let page = shop.page(&shop.ana, "/devices/stores/loja-exemplo").await;
    assert!(!page.contains("Ligar Loja Exemplo"));
    let csrf = between(
        &shop.page(&shop.ana, "/sources").await,
        "name=\"_csrf\" value=\"",
    );
    let form = format!("_csrf={csrf}&action=allow&app=loja-exemplo&terms=2026-12-01&owner=yes");
    let (status, ..) = shop
        .ask(&shop.ana, Method::POST, "/ui/devices", Some(form))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    shop.router = person;
    shop.allow().await;
    shop.router = behind;
    shop.page(&shop.ana, "/search?q=cafeteira").await;
    assert_eq!(shop.turn(&device, None, 300).await, None);
}

/// Only a person starts a search: neither a page that refreshes itself, hours
/// later, nor a browser that prepares a page nobody opened.
#[tokio::test]
async fn a_page_that_refreshes_itself_does_not_start_a_search() {
    let shop = shop().await;
    let device = shop.pair().await;
    shop.turn(&device, None, 60).await;
    shop.allow().await;
    let get = |header: &'static str, value: &'static str| {
        let request = Request::builder()
            .uri("/search?q=cafeteira")
            .header("cookie", format!("shopper_session={}", shop.ana))
            .header("x-part", "results")
            .header(header, value)
            .body(Body::empty())
            .unwrap();
        shop.router.clone().oneshot(request)
    };
    let ahead = get("sec-purpose", "prefetch;prerender").await.unwrap();
    assert_eq!(ahead.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(shop.turn(&device, None, 200).await, None);

    shop.page(&shop.ana, "/search?q=cafeteira").await;
    let work = shop.turn(&device, None, 3_000).await.unwrap();
    let failed = Report {
        stage: Stage::Done,
        problem: Some(Need::Locked),
        ..Report::default()
    };
    shop.engine
        .device_report(&device.token, &work.id, failed)
        .await
        .unwrap();
    let count = || async {
        let ana = shop.engine.authenticate(&shop.ana).await.unwrap().unwrap();
        shop.engine
            .last_search(&ana, "cafeteira")
            .await
            .unwrap()
            .unwrap()
            .id
    };
    let before = count().await;
    let refreshed = get("x-refresh", "1").await.unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    assert_eq!(count().await, before);
}

/// From a telephone in a drawer to its first search, by the page alone.
#[tokio::test]
async fn the_page_says_each_step_until_the_first_search() {
    let shop = shop().await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Adicionar aparelho"));
    shop.post(&shop.ana, "/ui/devices", "action=code").await;
    let page = shop.page(&shop.ana, "/sources").await;
    for step in [
        "entre na sua conta",
        "Depuração USB",
        "tela de bloqueio",
        "Sempre permitir",
        "deploy/device-host/GUIA.md",
        "parear --loja https://shopper.example.org --codigo ",
        "paapeshopper-aparelho rodar",
        "leia os termos da loja",
    ] {
        assert!(page.contains(step), "{step}");
    }

    // The telephone has no application of a store yet.
    let device = shop.pair().await;
    let turn = Turn {
        protocol: PROTOCOL,
        need: None,
        apps: vec![AppState {
            app: SourceId::parse("loja-exemplo").unwrap(),
            name: "Loja Exemplo".into(),
            proven: true,
            need: Some(Need::AppMissing),
        }],
    };
    let waited = shop.engine.device_turn(&device.token, turn);
    let _ = tokio::time::timeout(Duration::from_millis(60), waited).await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Instale neste aparelho: Loja Exemplo"));

    shop.turn(&device, None, 60).await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(!page.contains("Instale neste aparelho"));
    assert!(page.contains("Falta você decidir"));
    shop.allow().await;
    let page = shop.page(&shop.ana, "/sources").await;
    assert!(page.contains("Procura em Loja Exemplo") && !page.contains("Falta você decidir"));
}
