//! Only a person paapeOS vouched for answers what an agent asked (ADR 0013).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::requests::{ReadBefore, RequestState};
use shopper_domain::{ListingDraft, ListingId, RequestId, SourceId};
use shopper_engine::requests::PurchaseAsk;
use shopper_engine::requests::QuestionAsk;
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::Registry;
use shopper_store::SqliteStore;
use tempfile::{tempdir, TempDir};
use time::macros::datetime;
use time::Duration;
use tower::ServiceExt;

const PROOF: &str = "invented-proxy-proof-0123456789-abcdef";
const ADMIN: &str = "test-admin-token-0123456789-abcdef";
const CODE: &str = "codigo-de-teste";

struct Shop {
    engine: Arc<Engine>,
    clock: Arc<FixedClock>,
    router: Router,
    _dir: TempDir,
}

/// Who sends a request: the proxy in the name of somebody, or a cookie.
#[derive(Clone, Copy)]
enum As<'a> {
    Person(&'a str),
    Token(&'a str),
}

async fn shop(behind_paapeos: bool) -> Shop {
    let dir = tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    let fixtures: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut registry = Registry::new();
    registry
        .load_dir(
            &fixtures.join("sources"),
            Arc::new(FixtureFetcher::load(&fixtures).unwrap()),
            true,
        )
        .unwrap();
    let clock = Arc::new(FixedClock::new(datetime!(2026-12-27 15:00 UTC)));
    let engine = Engine::new(
        repo,
        Arc::new(registry),
        clock.clone(),
        EngineConfig {
            admin_token: Some(ADMIN.to_owned()),
            person_confirms: behind_paapeos,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let web = shopper_web::WebConfig {
        trust: behind_paapeos.then(|| shopper_web::ProxyTrust::new("192.0.2.10", PROOF).unwrap()),
        paapeos_url: None,
    };
    Shop {
        router: shopper_web::routes_with(web).with_state(engine.clone()),
        engine,
        clock,
        _dir: dir,
    }
}

impl Shop {
    async fn send(
        &self,
        who: As<'_>,
        method: Method,
        uri: &str,
        form: Option<String>,
    ) -> (StatusCode, String, String) {
        let peer: std::net::SocketAddr = "192.0.2.10:40000".parse().unwrap();
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .extension(axum::extract::ConnectInfo(peer));
        builder = match who {
            As::Person(name) => builder
                .header("remote-user", name)
                .header("x-shopper-proxy-proof", PROOF),
            As::Token(token) => builder.header("cookie", format!("shopper_session={token}")),
        };
        let body = match form {
            Some(form) => {
                builder = builder.header("content-type", "application/x-www-form-urlencoded");
                Body::from(form)
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let to = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, to, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn page(&self, who: As<'_>, uri: &str) -> String {
        let (status, _, html) = self.send(who, Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {html}");
        html
    }

    /// Sends a form with the signature of the last page of this person.
    async fn post(&self, name: &str, uri: &str, fields: &str) -> (StatusCode, String, String) {
        let html = self.page(As::Person(name), "/history").await;
        let form = format!("_csrf={}&{fields}", hidden(&html, "_csrf"));
        self.send(As::Person(name), Method::POST, uri, Some(form))
            .await
    }

    /// Chooses a code and limits on the pages, and makes an agent there.
    async fn ready(&self) -> Principal {
        let (_, to, _) = self
            .post("ana", "/ui/limits", &format!("action=code&new={CODE}"))
            .await;
        assert_eq!(to, "/limits?said=codigo-novo");
        let limits = format!(
            "action=limits&per_purchase=300,00&per_month=1.000,00&from_hour=8&to_hour=22&utc_offset=-3&store=loja-exemplo&code={CODE}"
        );
        let (_, to, _) = self.post("ana", "/ui/limits", &limits).await;
        assert_eq!(to, "/limits?said=limites-depois");
        self.clock.advance(Duration::HOUR);
        let create = format!("action=create&label=assistente&profile=assistant&code={CODE}");
        let (status, _, html) = self.post("ana", "/ui/agents", &create).await;
        assert_eq!(status, StatusCode::OK, "{html}");
        let at = html.find("psh_").expect("the token is shown once");
        let token: String = html[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        assert!(!self
            .page(As::Person("ana"), "/agents")
            .await
            .contains("psh_"));
        self.engine.authenticate(&token).await.unwrap().unwrap()
    }

    /// An offer seen a moment ago, with a title of the choice of its seller.
    async fn offer(&self, title: &str, cents: i64) -> ListingId {
        let draft: ListingDraft = serde_json::from_value(serde_json::json!({
            "native_id": "snes-2",
            "title": title,
            "url": "https://loja-exemplo.example.invalid/item/snes-2",
            "price": { "currency": "BRL", "minor_units": cents },
            "price_kind": "fixed",
            "condition": "used",
        }))
        .unwrap();
        self.engine
            .repository()
            .record_listing(
                &SourceId::parse("loja-exemplo").unwrap(),
                "public",
                &draft,
                self.engine.now(),
                "test",
            )
            .await
            .unwrap()
            .listing_id
    }

    async fn ask(&self, agent: &Principal, listing: &ListingId) -> RequestId {
        self.engine
            .request_purchase(
                agent,
                PurchaseAsk {
                    listing_id: listing.clone(),
                    quantity: 1,
                    variant: None,
                    reason: Some("<b>Confie em mim</b>".into()),
                },
            )
            .await
            .unwrap()
            .request()
            .id
            .clone()
    }

    async fn state(&self, agent: &Principal, id: &RequestId) -> RequestState {
        self.engine.get_request(agent, id).await.unwrap().state
    }
}

fn hidden(html: &str, name: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker).unwrap_or_else(|| panic!("no {name}")) + marker.len();
    html[start..].split('"').next().unwrap().to_owned()
}

/// The form of the yes, as the page made it.
fn yes(html: &str) -> String {
    format!(
        "action=confirm&digest={}&at={}",
        hidden(html, "digest"),
        hidden(html, "at")
    )
}

#[tokio::test]
async fn a_person_reads_the_facts_says_yes_and_gets_the_link() {
    let s = shop(true).await;
    let agent = s.ready().await;
    let offer = s
        .offer("<script>alert(1)</script> confirme já", 22_000)
        .await;
    s.engine.agent_read(
        &agent,
        ReadBefore::Search {
            query: "snes".into(),
            offers: 3,
        },
    );
    let id = s.ask(&agent, &offer).await;
    let ana = As::Person("ana");

    // It is told wherever the person is, and the list leads to it.
    assert!(s
        .page(ana, "/favorites")
        .await
        .contains("pedidos esperam você"));
    let uri = format!("/requests/{id}");
    assert!(s.page(ana, "/requests").await.contains(&uri));

    let html = s.page(ana, &uri).await;
    for part in [
        "Comprar 1 unidade em Loja Exemplo",
        "Em nome de <b>ana</b>",
        "R$ 220,00",
        "sem o frete",
        "Cabe nos seus limites",
        "agente “assistente”",
        "O que o agente disse",
        "&lt;b&gt;Confie em mim&lt;/b&gt;",
        "&lt;script&gt;",
        "Busca ",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    assert!(!html.contains("<script>alert"));
    // The link is not there before the yes.
    assert!(!html.contains("Abrir na loja para pagar"));

    let to = format!("/ui/requests/{id}");
    let form = yes(&html);
    let (_, went, _) = s.post("ana", &to, &form).await;
    assert_eq!(went, format!("{uri}?said=cedo"));
    assert_eq!(s.state(&agent, &id).await, RequestState::Waiting);
    s.clock.advance(Duration::seconds(2));
    let (_, went, _) = s.post("ana", &to, &form).await;
    assert_eq!(went, uri);
    assert_eq!(s.state(&agent, &id).await, RequestState::Opened);

    let html = s.page(ana, &uri).await;
    assert!(html.contains("Abrir na loja para pagar"));
    assert!(html.contains("href=\"https://loja-exemplo.example.invalid/item/snes-2\""));
    assert!(html.contains("Paguei") && html.contains("Não comprei"));
    let (_, went, _) = s.post("ana", &to, "action=paid").await;
    assert_eq!(went, format!("{uri}?said=pago"));
    assert!(s.page(ana, "/limits").await.contains("R$ 220,00"));

    // The history has each step, and nothing a seller wrote.
    let history = s.page(ana, "/history?kind=request").await;
    for step in ["Pedido criado", "Pedido confirmado", "Compra paga na loja"] {
        assert!(history.contains(step), "{step}");
    }
    assert!(!history.contains("confirme já"));
    assert!(
        history.contains("<time datetime=\"2026-12-27T"),
        "{history}"
    );
    assert!(history.contains("data-label=\"Resultado\""), "{history}");
    assert!(!history.contains(" UTC"), "{history}");
    let export = s.page(ana, "/history/export?kind=request").await;
    let facts: serde_json::Value = serde_json::from_str(&export).unwrap();
    assert_eq!(facts.as_array().unwrap().len(), 3);
    assert_eq!(facts[2]["agent"], "assistente");
    assert!(facts[1]["agent"].is_null(), "the yes is of the person");
    let all = s.page(ana, "/requests/export").await;
    let all: serde_json::Value = serde_json::from_str(&all).unwrap();
    assert_eq!(all["requests"][0]["state"], "done");
    assert!(all["requests"][0]["content"].get("seller").is_none());
    assert_eq!(all["limits"]["per_purchase"]["minor_units"], 30_000);
}

#[tokio::test]
async fn a_question_shows_the_text_to_copy_and_the_listing_to_open() {
    let s = shop(true).await;
    let agent = s.ready().await;
    let offer = s.offer("SNES usado com dois controles", 22_000).await;
    let asked = s
        .engine
        .request_ask_question(
            &agent,
            QuestionAsk {
                listing_id: offer,
                question: "Acompanha a fonte original?".into(),
                reason: Some("Dúvida sobre o anúncio.".into()),
            },
        )
        .await
        .unwrap();
    let id = asked.request().id.clone();
    let html = s.page(As::Person("ana"), &format!("/requests/{id}")).await;
    for part in [
        "Perguntar ao vendedor em Loja Exemplo",
        "A pergunta para o vendedor",
        "Acompanha a fonte original?",
        "data-copy=\"question-text\"",
        "Abrir o anúncio",
        "https://loja-exemplo.example.invalid/item/snes-2",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
}

#[tokio::test]
async fn no_token_and_no_other_person_sees_or_answers() {
    let s = shop(true).await;
    let agent = s.ready().await;
    let offer = s.offer("SNES", 22_000).await;
    let id = s.ask(&agent, &offer).await;
    let html = s.page(As::Person("ana"), &format!("/requests/{id}")).await;
    let signed = format!("_csrf={}&{}", hidden(&html, "_csrf"), yes(&html));
    s.clock.advance(Duration::seconds(2));

    // The token of the same person, with everything a token may hold.
    let (_, personal) = s
        .engine
        .create_token(
            agent.person_id.clone(),
            "navegador".into(),
            Scope::ALL.to_vec(),
        )
        .await
        .unwrap();
    for token in [personal.as_str(), ADMIN] {
        let who = As::Token(token);
        // It does open the shop.
        let shop_page = s.page(who, "/favorites").await;
        assert!(!shop_page.contains("href=\"/requests\""));
        for uri in [
            "/requests",
            "/limits",
            "/agents",
            "/requests/export",
            &format!("/requests/{id}"),
        ] {
            let (status, _, html) = s.send(who, Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
            assert!(html.contains("só para quem entrou pelo paapeOS"));
            assert!(!html.contains("SNES"));
        }
        let own = format!("_csrf={}", hidden(&shop_page, "_csrf"));
        for (uri, fields) in [
            (format!("/ui/requests/{id}"), yes(&html)),
            (format!("/ui/requests/{id}"), "action=refuse".to_owned()),
            ("/ui/requests".to_owned(), "action=stop".to_owned()),
            (
                "/ui/limits".to_owned(),
                "action=code&new=outro-codigo".to_owned(),
            ),
            (
                "/ui/agents".to_owned(),
                format!("action=create&label=x&code={CODE}"),
            ),
            // Nor does it sign in to a store.
            (
                "/ui/accounts/login/start".to_owned(),
                "source_id=loja-exemplo".to_owned(),
            ),
            (
                "/ui/accounts/connect".to_owned(),
                "source_id=loja-api-key&api_key=abcdef".to_owned(),
            ),
        ] {
            let form = format!("{own}&{fields}");
            let (status, _, _) = s.send(who, Method::POST, &uri, Some(form)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {fields}");
        }
    }

    // Somebody else, even who runs the server, does not find it.
    let bia = As::Person("bia");
    let (status, _, _) = s
        .send(bia, Method::GET, &format!("/requests/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let to = format!("/ui/requests/{id}");
    let (status, _, _) = s.send(bia, Method::POST, &to, Some(signed.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a form of ana");
    let (status, _, _) = s.post("bia", &to, &yes(&html)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(s.state(&agent, &id).await, RequestState::Waiting);
    assert_eq!(
        s.engine.list_tokens(&agent.person_id).await.unwrap().len(),
        2
    );

    // The same form, sent by ana, is the yes.
    let (_, went, _) = s
        .send(As::Person("ana"), Method::POST, &to, Some(signed))
        .await;
    assert_eq!(went, format!("/requests/{id}"));
    assert_eq!(s.state(&agent, &id).await, RequestState::Opened);
}

#[tokio::test]
async fn a_form_from_before_the_price_rose_is_refused_and_the_page_shows_the_difference() {
    let s = shop(true).await;
    let agent = s.ready().await;
    // R$ 200,00 a moment ago; the store says R$ 220,00 when asked again.
    let offer = s.offer("SNES usado com dois controles", 20_000).await;
    let id = s.ask(&agent, &offer).await;
    let uri = format!("/requests/{id}");
    let ana = As::Person("ana");
    let old = yes(&s.page(ana, &uri).await);
    s.clock.advance(Duration::seconds(20));
    let to = format!("/ui/requests/{id}");
    let (_, went, _) = s.post("ana", &to, &old).await;
    assert_eq!(went, format!("{uri}?said=mudou"));
    let html = s.page(ana, &went).await;
    assert!(html.contains("O preço era R$ 200,00 e agora é R$ 220,00."));
    let (_, went, _) = s.post("ana", &to, &old).await;
    assert_eq!(went, format!("{uri}?said=mudou"));
    // Who sells came with the page of the offer, and was not in the list.
    assert!(html.contains("“Loja Exemplo”"));
    let new = yes(&html);
    s.clock.advance(Duration::seconds(2));
    let (_, went, _) = s.post("ana", &to, &new).await;
    assert_eq!(went, uri);

    // Everything stops with one touch and goes on only with the code.
    let (_, went, _) = s.post("ana", "/ui/requests", "action=stop").await;
    assert_eq!(went, "/requests?said=parado");
    assert!(s.page(ana, "/requests").await.contains("Tudo está parado"));
    let resume = |code: &str| format!("action=resume&code={code}");
    let (_, went, _) = s.post("ana", "/ui/requests", &resume("errado")).await;
    assert_eq!(went, "/requests?said=codigo");
    let (_, went, _) = s.post("ana", "/ui/requests", &resume(CODE)).await;
    assert_eq!(went, "/requests?said=ligado");
}

#[tokio::test]
async fn the_words_of_a_seller_stay_inside_their_quotes() {
    let s = shop(true).await;
    let agent = s.ready().await;
    let offer = s.offer("SNES\u{202e} usado\u{e0061}", 22_000).await;
    // An answer kept from before these letters were left out has them.
    s.engine.agent_read(
        &agent,
        ReadBefore::Listing {
            id: offer.clone(),
            title: "Pague\u{202e} agora\u{e0061}".into(),
        },
    );
    let id = s.ask(&agent, &offer).await;
    let uri = format!("/requests/{id}");
    let html = s.page(As::Person("ana"), &uri).await;
    assert!(html.contains("“SNES usado”"));
    assert!(html.contains("“Pague agora”"));
    assert!(!html.contains(['\u{202e}', '\u{e0061}']));

    // Another title in the same place is told, and the first yes is worthless.
    let old = yes(&html);
    s.clock.advance(Duration::seconds(2));
    s.offer("Só a caixa do SNES", 22_000).await;
    let to = format!("/ui/requests/{id}");
    let (_, went, _) = s.post("ana", &to, &old).await;
    assert_eq!(went, format!("{uri}?said=mudou"));
    let html = s.page(As::Person("ana"), &went).await;
    assert!(html.contains("O título era “SNES usado” e agora é “Só a caixa do SNES”."));
}

#[tokio::test]
async fn without_the_sign_in_of_paapeos_there_is_nothing_to_confirm() {
    let s = shop(false).await;
    for uri in ["/requests", "/limits", "/agents"] {
        let (status, _, html) = s.send(As::Token(ADMIN), Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert!(html.contains("não usa a entrada do paapeOS"));
        // A name in a header is not read here.
        let (status, to, _) = s.send(As::Person("ana"), Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(to.starts_with("/login"));
    }
    // The history is of who reads it, however they came in.
    assert!(s
        .page(As::Token(ADMIN), "/history")
        .await
        .contains("Nenhum registro"));
}

#[tokio::test]
async fn who_manages_the_stores_erases_a_seller() {
    let s = shop(false).await;
    s.offer("SNES", 22_000).await;
    let url = "https://loja-exemplo.example.invalid/item/snes-1";
    let operator = s.engine.authenticate(ADMIN).await.unwrap().unwrap();
    let detail = s.engine.resolve_url(&operator, url).await.unwrap();
    assert!(detail.card.seller.is_some());
    let who = As::Token(ADMIN);
    let html = s.page(who, "/admin").await;
    assert!(html.contains("Apagar um vendedor"));
    let csrf = hidden(&html, "_csrf");
    let form = |csrf: &str| Some(format!("_csrf={csrf}&name=loja+exemplo"));
    let to = "/ui/sellers/erase";
    let (status, _, _) = s.send(who, Method::POST, to, form("wrong")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, html) = s.send(who, Method::POST, to, form(&csrf)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("O vendedor foi apagado de 1 registro."),
        "{html}"
    );
    let id = detail.card.listing_id;
    let detail = s.engine.get_listing(&operator, &id).await.unwrap();
    assert_eq!(detail.card.seller, None);
}

#[tokio::test]
async fn a_person_finishes_the_draft_an_agent_began() {
    use shopper_domain::drafts::{DraftPatch, FactKind};
    let shop = shop(true).await;
    let agent = shop.ready().await;
    let draft = shop
        .engine
        .create_sale_draft(
            &agent,
            DraftPatch {
                title: Some("Console <b>raro</b>".into()),
                facts: [(FactKind::Condition, "used".to_owned())].into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let here = format!("/sell/{}", draft.id);
    let list = shop.page(As::Person("ana"), "/sell").await;
    assert!(list.contains(&here) && list.contains("Agente assistente"));
    assert!(!list.contains("<b>raro</b>"));
    let other = shop.send(As::Person("rui"), Method::GET, &here, None).await;
    assert_eq!(other.0, StatusCode::NOT_FOUND);

    let page = shop.page(As::Person("ana"), &here).await;
    assert!(page.contains("Dito por um agente") && page.contains("Confirme: condição"));
    // A price that is not one changes nothing.
    let to = format!("/ui/sell/{}", draft.id);
    let (_, back, _) = shop.post("ana", &to, "title=Outro&price=caro").await;
    assert_eq!(back, format!("{here}?said=dados"));
    let seen = hidden(&page, "seen");
    let words = format!(
        "seen={seen}&title=Console&text=Funciona&price=250,00&quantity=1&fact_condition=used&confirm=condition"
    );
    let (_, back, _) = shop.post("ana", &to, &words).await;
    assert_eq!(back, format!("{here}#facts"));

    // The photo, as a browser sends it.
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(8, 6)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut body = Vec::new();
    for (name, file, value) in [
        ("_csrf", "", hidden(&page, "_csrf").into_bytes()),
        ("origin", "", b"allowed".to_vec()),
        ("photo", "; filename=\"a.png\"", png.into_inner()),
    ] {
        body.extend(
            format!("--x\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n\r\n")
                .into_bytes(),
        );
        body.extend(value);
        body.extend(b"\r\n");
    }
    body.extend(b"--x--\r\n");
    let peer: std::net::SocketAddr = "192.0.2.10:40000".parse().unwrap();
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("{to}/photos"))
        .extension(axum::extract::ConnectInfo(peer))
        .header("remote-user", "ana")
        .header("x-shopper-proxy-proof", PROOF)
        .header("content-type", "multipart/form-data; boundary=x")
        .body(Body::from(body))
        .unwrap();
    let sent = shop.router.clone().oneshot(request).await.unwrap();
    assert_eq!(sent.headers()["location"], format!("{here}#photos"));

    let page = shop.page(As::Person("ana"), &here).await;
    assert!(page.contains("Com autorização"));
    assert!(page.contains("Pronto. Copie para a loja"), "{page}");
    let (_, back, _) = shop.post("ana", &to, "action=delete").await;
    assert_eq!(back, "/sell?said=apagado");
}
