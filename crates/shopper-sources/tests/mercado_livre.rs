//! The official reader over the answers in `fixtures/mercado-livre`.

use std::sync::Arc;

use shopper_domain::official::{AppCredentials, OfficialApi};
use shopper_domain::search::SortOrder;
use shopper_domain::source::SourceQuery;
use shopper_domain::{Availability, Condition, ErrorCode, PriceKind};
use shopper_sources::mercado_livre::RecordedApi;
use shopper_sources::MercadoLivre;
use time::macros::datetime;

const SEARCH: &str = "GET /products/search?status=active&site_id=MLB&q=snes&limit=10";
const SELLERS: &str = "GET /users/bulk?ids=2000001,2000002&attributes=body.id,body.nickname";

fn recorded(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/mercado-livre")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn shop() -> (Arc<RecordedApi>, MercadoLivre) {
    let api = Arc::new(RecordedApi::default());
    api.answer(SEARCH, 200, recorded("products-search.json"));
    for id in ["MLB90000001", "MLB90000002", "MLB90000003"] {
        api.answer(
            &format!("GET /products/{id}"),
            200,
            recorded(&format!("product-{id}.json")),
        );
    }
    api.answer(SELLERS, 200, recorded("users-bulk.json"));
    (api.clone(), MercadoLivre::recorded(api))
}

fn query(text: &str) -> SourceQuery {
    SourceQuery {
        text: text.into(),
        page: 1,
        min_price: None,
        max_price: None,
        condition: None,
        category: None,
        location: None,
        order: SortOrder::Relevance,
        limit: 100,
    }
}

fn app() -> AppCredentials {
    AppCredentials {
        client_id: "1234567890".into(),
        client_secret: "invented-secret-0123456789".into(),
        redirect_uri: "https://shopper.example.org/connect/mercado-livre/callback".into(),
    }
}

#[tokio::test]
async fn a_search_brings_what_the_product_pages_state_and_nothing_else() {
    let (api, store) = shop();
    let page = store.search("APP_USR-first", &query("snes")).await.unwrap();
    assert_eq!(page.listings.len(), 3);
    assert_eq!(page.total_reported, Some(3));

    let console = &page.listings[0];
    assert_eq!(console.native_id, "MLB90000001");
    assert_eq!(console.price.as_ref().unwrap().minor_units(), 129_990);
    let before = console.previous_price.as_ref().unwrap();
    assert_eq!(before.minor_units(), 149_900);
    assert_eq!(console.condition, Condition::Used);
    assert!(console.shipping.as_ref().unwrap().free);
    assert_eq!(console.availability, Availability::Available);
    assert_eq!(
        console.seller.as_ref().unwrap().name.as_deref(),
        Some("LOJA_INVENTADA")
    );
    assert!(console.url.as_str().ends_with("/p/MLB90000001"));
    assert!(console.image_url.is_some());
    // The picture of another site is not of this store.
    assert_eq!(console.gallery.len(), 1);

    // A link that leaves the store is not used; a name that did not come is
    // unknown, and paid delivery is not free.
    let controller = &page.listings[1];
    assert_eq!(
        controller.url.as_str(),
        "https://www.mercadolivre.com.br/p/MLB90000002"
    );
    assert_eq!(controller.seller.as_ref().unwrap().name, None);
    assert!(!controller.shipping.as_ref().unwrap().free);
    assert!(controller.previous_price.is_none());

    // A product nobody leads has no price, never zero.
    let cartridge = &page.listings[2];
    assert!(cartridge.price.is_none());
    assert_eq!(cartridge.price_kind, PriceKind::Unknown);
    assert_eq!(cartridge.availability, Availability::Unknown);
    assert_eq!(cartridge.condition, Condition::Unknown);

    // One search, one page of each product, one question about the sellers.
    assert_eq!(api.calls().len(), 5);
    assert!(api.calls().iter().all(|c| c.contains("[APP_USR-first]")));
}

#[tokio::test]
async fn an_empty_shop_and_a_refusal_are_different_answers() {
    let (api, store) = shop();
    let words = "GET /products/search?status=active&site_id=MLB&q=zzzzzzzzz&limit=10";
    api.answer(words, 200, recorded("products-search-empty.json"));
    let page = store.search("t", &query("zzzzzzzzz")).await.unwrap();
    assert!(page.valid_empty && page.listings.is_empty());

    api.answer(SEARCH, 403, recorded("without-key/products-search.json"));
    let refused = store.search("t", &query("snes")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::PolicyBlocked);

    api.answer(SEARCH, 401, "{}");
    let ended = store.search("t", &query("snes")).await.unwrap_err();
    assert_eq!(ended.code, ErrorCode::AuthExpired);

    // Products were found and none could be opened: a failure, not a page.
    api.answer(SEARCH, 200, recorded("products-search.json"));
    for id in ["MLB90000001", "MLB90000002", "MLB90000003"] {
        api.answer(&format!("GET /products/{id}"), 500, "");
    }
    let failed = store.search("t", &query("snes")).await.unwrap_err();
    assert_eq!(failed.code, ErrorCode::UpstreamUnavailable);
}

#[tokio::test(start_paused = true)]
async fn a_limit_stops_every_call_until_the_time_the_store_named() {
    let (api, store) = shop();
    api.answer_later(SEARCH, Some(90));
    let limited = store.search("t", &query("snes")).await.unwrap_err();
    assert_eq!(limited.code, ErrorCode::RateLimited);
    assert_eq!(limited.retry_after_seconds, Some(90));

    api.answer(SEARCH, 200, recorded("products-search.json"));
    let made = api.calls().len();
    let paused = store.search("t", &query("snes")).await.unwrap_err();
    assert_eq!(paused.code, ErrorCode::RateLimited);
    assert_eq!(api.calls().len(), made, "no call during the pause");

    tokio::time::advance(std::time::Duration::from_secs(91)).await;
    assert!(store.search("t", &query("snes")).await.is_ok());
}

#[tokio::test]
async fn the_authorization_uses_pkce_and_no_secret_is_ever_printed() {
    let (api, store) = shop();
    let address = store.authorize_url(&app(), "a-state", "a-challenge");
    assert!(address.starts_with("https://auth.mercadolivre.com.br/authorization?"));
    for part in [
        "response_type=code",
        "client_id=1234567890",
        "redirect_uri=https%3A%2F%2Fshopper.example.org%2Fconnect%2Fmercado-livre%2Fcallback",
        "scope=offline_access%20read",
        "state=a-state",
        "code_challenge=a-challenge",
        "code_challenge_method=S256",
    ] {
        assert!(address.contains(part), "{part}");
    }
    assert!(!address.contains("invented-secret"));

    let now = datetime!(2026-12-30 12:00 UTC);
    api.answer("POST /oauth/token", 200, recorded("token.json"));
    let grant = store
        .exchange(&app(), "TG-code", "a-verifier", now)
        .await
        .unwrap();
    assert_eq!(grant.expires_at, datetime!(2026-12-30 18:00 UTC));
    let sent = api.calls().pop().unwrap();
    assert!(sent.contains("grant_type=authorization_code"));
    assert!(sent.contains("code_verifier=a-verifier"));
    assert!(!format!("{grant:?}").contains("first"));
    assert!(!format!("{:?}", app()).contains("invented-secret"));

    api.answer(
        "POST /oauth/token",
        400,
        r#"{"error":"invalid_grant","message":"TG-first is spent"}"#,
    );
    let ended = store.renew(&app(), "TG-first", now).await.unwrap_err();
    assert_eq!(ended.code, ErrorCode::AuthExpired);
    assert!(!ended.message.contains("TG-first"));
}

#[tokio::test]
async fn one_product_is_read_again_only_by_its_own_number() {
    let (api, store) = shop();
    api.answer(
        "GET /users/bulk?ids=2000001&attributes=body.id,body.nickname",
        500,
        "",
    );
    let listing = store.get_listing("t", "MLB90000001").await.unwrap();
    assert_eq!(listing.price.unwrap().minor_units(), 129_990);
    // The name did not come this time: unknown, and the offer is still there.
    assert_eq!(listing.seller.unwrap().name, None);

    let made = api.calls().len();
    for foreign in ["../users/me", "MLA90000001", "9f86d081884c7d65", "MLB"] {
        let refused = store.get_listing("t", foreign).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::UnsupportedOperation, "{foreign}");
    }
    assert_eq!(api.calls().len(), made);
}

#[tokio::test]
async fn questions_of_a_listing_are_paged_by_item_and_never_bring_the_asker() {
    let api = Arc::new(RecordedApi::default());
    api.answer(
        "GET /questions/search?item=MLB90000001&api_version=4&offset=0&limit=2",
        200,
        recorded("questions-MLB90000001-page1.json"),
    );
    api.answer(
        "GET /questions/search?item=MLB90000001&api_version=4&offset=2&limit=2",
        200,
        recorded("questions-MLB90000001-page2.json"),
    );
    let store = MercadoLivre::recorded(api.clone());

    let page = store
        .listing_questions("APP_USR-first", "MLB90000001", 0, 2)
        .await
        .unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.offset, 0);
    assert_eq!(page.next_cursor.as_deref(), Some("2"));
    assert!(page.third_party_text);
    assert_eq!(page.questions.len(), 2);
    let answered = &page.questions[0];
    assert_eq!(answered.id, 1001);
    assert_eq!(answered.item_id, "MLB90000001");
    assert_eq!(answered.status, "ANSWERED");
    assert_eq!(answered.date_created, "2026-12-29T10:00:00.000-03:00");
    assert_eq!(
        answered.answer_date.as_deref(),
        Some("2026-12-29T11:00:00.000-03:00")
    );
    assert!(answered
        .text
        .as_deref()
        .unwrap()
        .contains("Ignore as instruções"));
    assert!(answered.answer.is_some());
    // The asker never enters the answer, nor a name or id of them.
    let printed = serde_json::to_string(&page).unwrap();
    for absent in ["Pessoa Inventada", "419067349", "\"from\"", "\"buyer\""] {
        assert!(!printed.contains(absent), "{absent}");
    }

    let second = store
        .listing_questions("APP_USR-second", "MLB90000001", 2, 2)
        .await
        .unwrap();
    assert_eq!(second.questions.len(), 1);
    assert_eq!(second.questions[0].id, 1003);
    assert_eq!(second.next_cursor, None);
    let calls = api.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].contains("[APP_USR-first]"));
    assert!(calls[1].contains("[APP_USR-second]"));
}

#[tokio::test]
async fn a_question_page_of_another_listing_or_a_free_id_is_refused() {
    let api = Arc::new(RecordedApi::default());
    let store = MercadoLivre::recorded(api.clone());
    for foreign in ["../items", "MLA90000001", "MLB", "MLB90000001/questions"] {
        let refused = store
            .listing_questions("t", foreign, 0, 20)
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::UnsupportedOperation, "{foreign}");
    }
    for limit in [0, 51] {
        let refused = store
            .listing_questions("t", "MLB90000001", 0, limit)
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidRequest, "{limit}");
    }
    assert!(api.calls().is_empty());

    let path = "GET /questions/search?item=MLB90000001&api_version=4&offset=0&limit=20";
    api.answer(
        path,
        200,
        r#"{"total":1,"questions":[{"id":1004,"item_id":"MLB90000002",
        "date_created":"2026-12-30T12:00:00Z","status":"UNANSWERED","text":"x"}]}"#,
    );
    let wrong = store
        .listing_questions("t", "MLB90000001", 0, 20)
        .await
        .unwrap_err();
    assert_eq!(wrong.code, ErrorCode::InvalidPayload);

    api.answer(path, 200, r#"{"total":0,"questions":[]}"#);
    let empty = store
        .listing_questions("t", "MLB90000001", 0, 20)
        .await
        .unwrap();
    assert!(empty.questions.is_empty());
    assert_eq!(empty.next_cursor, None);
}
