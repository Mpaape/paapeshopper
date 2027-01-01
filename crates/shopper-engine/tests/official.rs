//! A store with an official API, from nothing set up to offers in a search.

mod common;

use std::sync::Arc;

use base64::Engine as _;
use shopper_domain::accounts::AccountState;
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::search::{SearchState, SourceRunState};
use shopper_domain::{ErrorCode, ListingDraft, ListingId, SourceId};
use shopper_engine::devices::Asker;
use shopper_engine::official::Connection;
use shopper_engine::storefront::AbsentWhy;
use shopper_engine::{AccountVault, Engine, EngineConfig, FixedClock, MasterKey};
use shopper_sources::fixture::FixtureFetcher;
use shopper_sources::mercado_livre::RecordedApi;
use shopper_sources::MercadoLivre;
use shopper_store::SqliteStore;
use tempfile::{tempdir, TempDir};
use time::macros::{date, datetime};

const SEARCH: &str = "GET /products/search?status=active&site_id=MLB&q=snes&limit=10";
const TOKEN: &str = "POST /oauth/token";
const SECRET: &str = "invented-secret-0123456789";

struct Shop {
    engine: Arc<Engine>,
    clock: Arc<FixedClock>,
    api: Arc<RecordedApi>,
    store: SourceId,
    db: std::path::PathBuf,
    _dir: TempDir,
}

fn recorded(name: &str) -> String {
    std::fs::read_to_string(common::repo_fixtures().join("mercado-livre").join(name)).unwrap()
}

async fn shop() -> Shop {
    let dir = tempdir().unwrap();
    let db = dir.path().join("shopper.db");
    let repo = Arc::new(SqliteStore::open(&db).await.unwrap());
    let fixtures = common::repo_fixtures();
    let mut registry = common::build_registry(&fixtures);
    // Only the manifest of this store: the others would go to the network.
    let real = dir.path().join("sources");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::copy(
        fixtures.join("../sources/mercado-livre.yaml"),
        real.join("mercado-livre.yaml"),
    )
    .unwrap();
    let nowhere = Arc::new(FixtureFetcher::load(&fixtures).unwrap());
    registry.load_dir(&real, nowhere, false).unwrap();

    let api = Arc::new(RecordedApi::default());
    api.answer(TOKEN, 200, recorded("token.json"));
    api.answer(SEARCH, 200, recorded("products-search.json"));
    for id in ["MLB90000001", "MLB90000002", "MLB90000003"] {
        let page = recorded(&format!("product-{id}.json"));
        api.answer(&format!("GET /products/{id}"), 200, page);
    }
    api.answer(
        "GET /users/bulk?ids=2000001,2000002&attributes=body.id,body.nickname",
        200,
        recorded("users-bulk.json"),
    );
    let clock = Arc::new(FixedClock::new(datetime!(2026-12-30 12:00 UTC)));
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let vault = AccountVault::new(
        repo.clone(),
        Some(MasterKey::from_base64("v1", &key).unwrap()),
    );
    let engine = Engine::with_vault(
        repo,
        Arc::new(registry),
        clock.clone(),
        EngineConfig {
            search_deadline_seconds: 5,
            official_api: Some(Arc::new(MercadoLivre::recorded(api.clone()))),
            public_url: Some("https://shopper.example.org".into()),
            ..Default::default()
        },
        Arc::new(vault),
    )
    .await
    .unwrap();
    Shop {
        engine,
        clock,
        api,
        store: SourceId::parse("mercado-livre").unwrap(),
        db,
        _dir: dir,
    }
}

impl Shop {
    async fn permit(&self, operator: &Principal) {
        self.engine
            .record_permission(
                operator,
                &self.store,
                Some(("chamado 0001", date!(2026 - 12 - 29))),
            )
            .await
            .unwrap();
    }

    async fn set_up(&self, operator: &Principal) {
        self.permit(operator).await;
        self.engine
            .set_official_app(operator, &self.store, "1234567890", SECRET)
            .await
            .unwrap();
    }

    async fn connect(&self, person: &Principal) {
        let address = self
            .engine
            .start_connection(person, &self.store)
            .await
            .unwrap();
        self.engine
            .finish_connection(person, &self.store, &state_of(&address), "TG-code")
            .await
            .unwrap();
    }

    async fn connection(&self, person: &Principal) -> Connection {
        self.engine
            .official_connection(&person.person_id, &self.store)
            .await
            .unwrap()
    }

    /// Titles found at the store and how it ended there, if it was asked.
    async fn search(&self, person: &Principal) -> (Vec<String>, Option<SourceRunState>) {
        let run = self
            .engine
            .renew_search(person, "snes", Asker::Person)
            .await
            .unwrap();
        let ended = self
            .engine
            .wait_for_search(&run.id, std::time::Duration::from_secs(10))
            .await
            .unwrap();
        assert!(matches!(
            ended,
            SearchState::Complete | SearchState::Partial
        ));
        let page = self
            .engine
            .search_page(person, &run.id, None, Some(100))
            .await
            .unwrap();
        let titles = page
            .items
            .iter()
            .filter(|card| card.source_id == self.store)
            .map(|card| card.title.clone())
            .collect();
        let state = page
            .sources
            .iter()
            .find(|source| source.source_id == self.store)
            .map(|source| source.status);
        (titles, state)
    }

    fn calls_to(&self, call: &str) -> Vec<String> {
        self.api
            .calls()
            .into_iter()
            .filter(|made| made.starts_with(call))
            .collect()
    }

    async fn record_listing(&self, source: &str, native_id: &str, url: &str) -> ListingId {
        let draft: ListingDraft = serde_json::from_value(serde_json::json!({
            "native_id": native_id,
            "title": "Console Super Nintendo Exemplo SNES",
            "url": url,
            "price": { "currency": "BRL", "minor_units": 129_990 },
            "price_kind": "fixed",
        }))
        .unwrap();
        self.engine
            .repository()
            .record_listing(
                &SourceId::parse(source).unwrap(),
                "public",
                &draft,
                self.engine.now(),
                "test",
            )
            .await
            .unwrap()
            .listing_id
    }
}

fn state_of(address: &str) -> String {
    let at = address.find("&state=").unwrap() + 7;
    address[at..].split('&').next().unwrap().to_owned()
}

#[tokio::test]
async fn nothing_is_asked_of_the_store_before_its_written_permission() {
    let shop = shop().await;
    let ana = common::principal("ana");
    assert_eq!(shop.connection(&ana).await, Connection::NeedsPermission);

    // An application alone opens nothing, and neither does the enable switch.
    shop.engine
        .set_official_app(&ana, &shop.store, "1234567890", SECRET)
        .await
        .unwrap();
    shop.engine
        .set_source_enabled(&ana, &shop.store, true)
        .await
        .unwrap();
    assert_eq!(shop.connection(&ana).await, Connection::NeedsPermission);
    let refused = shop
        .engine
        .start_connection(&ana, &shop.store)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::PolicyBlocked);
    assert_eq!(shop.search(&ana).await, (Vec::new(), None));
    let absent = shop.engine.absent_stores(&ana, &[]).await.unwrap();
    assert_eq!(absent[0].source_id, shop.store);
    assert_eq!(
        absent[0].why,
        AbsentWhy::Connect(Connection::NeedsPermission)
    );

    // It is a dated record of an operator, not of anybody.
    let mut bia = common::principal("bia");
    bia.scopes.retain(|scope| *scope != Scope::AdminSources);
    for (who, reference, day) in [
        (&bia, "chamado 0001", date!(2026 - 12 - 29)),
        (&ana, "sim", date!(2026 - 12 - 29)),
        (&ana, "chamado 0001", date!(2027 - 02 - 01)),
    ] {
        assert!(shop
            .engine
            .record_permission(who, &shop.store, Some((reference, day)))
            .await
            .is_err());
    }
    shop.permit(&ana).await;
    assert_eq!(shop.connection(&ana).await, Connection::NotConnected);
    let audit = shop.engine.list_audit(&ana, 20).await.unwrap();
    assert!(audit
        .iter()
        .any(|entry| entry.operation == "source.permission_recorded"));
    assert!(shop.api.calls().is_empty());

    // Taken back, everything stops again, also for who was connected.
    shop.connect(&ana).await;
    shop.engine
        .record_permission(&ana, &shop.store, None)
        .await
        .unwrap();
    let made = shop.api.calls().len();
    assert_eq!(shop.search(&ana).await, (Vec::new(), None));
    assert_eq!(shop.api.calls().len(), made);
}

#[tokio::test]
async fn a_connected_person_finds_the_store_and_the_others_do_not() {
    let shop = shop().await;
    let (ana, bia) = (common::principal("ana"), common::principal("bia"));
    shop.set_up(&ana).await;

    // The authorization is good once, and only for who asked for it.
    let address = shop
        .engine
        .start_connection(&ana, &shop.store)
        .await
        .unwrap();
    let state = state_of(&address);
    for (who, state) in [(&bia, state.as_str()), (&ana, "another-state")] {
        let refused = shop
            .engine
            .finish_connection(who, &shop.store, state, "TG-code")
            .await
            .unwrap_err();
        assert_eq!(refused.code(), ErrorCode::InvalidRequest);
    }
    assert!(shop.api.calls().is_empty());
    shop.engine
        .finish_connection(&ana, &shop.store, &state, "TG-code")
        .await
        .unwrap();
    assert!(shop
        .engine
        .finish_connection(&ana, &shop.store, &state, "TG-code")
        .await
        .is_err());
    assert_eq!(shop.connection(&ana).await, Connection::Connected);
    assert_eq!(shop.connection(&bia).await, Connection::NotConnected);

    let (titles, state) = shop.search(&ana).await;
    assert_eq!(state, Some(SourceRunState::Ok));
    assert_eq!(titles.len(), 3);
    assert_eq!(shop.search(&bia).await, (Vec::new(), None));

    // Neither the tokens nor the secret key are readable where they are kept.
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(shop.db.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            kept.extend(std::fs::read(path).unwrap());
        }
    }
    for hidden in ["APP_USR-first", "TG-first", SECRET] {
        assert!(!kept
            .windows(hidden.len())
            .any(|part| part == hidden.as_bytes()));
    }

    // Connecting again leaves one connection; disconnecting leaves none.
    shop.connect(&ana).await;
    let accounts = shop.engine.list_accounts(&ana).await.unwrap();
    let active: Vec<_> = accounts
        .iter()
        .filter(|account| account.state == AccountState::Active)
        .collect();
    assert_eq!(active.len(), 1);
    shop.engine
        .revoke_account(&ana, &active[0].id)
        .await
        .unwrap();
    assert_eq!(shop.connection(&ana).await, Connection::NotConnected);
}

#[tokio::test]
async fn an_authorization_that_took_too_long_is_not_used() {
    let shop = shop().await;
    let ana = common::principal("ana");
    shop.set_up(&ana).await;
    let address = shop
        .engine
        .start_connection(&ana, &shop.store)
        .await
        .unwrap();
    shop.clock.advance(time::Duration::minutes(11));
    let late = shop
        .engine
        .finish_connection(&ana, &shop.store, &state_of(&address), "TG-code")
        .await
        .unwrap_err();
    assert_eq!(late.code(), ErrorCode::InvalidRequest);
    assert!(shop.api.calls().is_empty());
}

#[tokio::test]
async fn a_connection_is_renewed_once_and_the_new_keys_are_kept() {
    let shop = shop().await;
    let ana = common::principal("ana");
    shop.set_up(&ana).await;
    shop.connect(&ana).await;

    shop.clock.advance(time::Duration::hours(7));
    shop.api.answer(TOKEN, 200, recorded("token-renewed.json"));
    // Two searches at the same time spend the single-use key only once.
    let (first, second) = tokio::join!(shop.search(&ana), shop.search(&ana));
    assert_eq!(first.1, Some(SourceRunState::Ok));
    assert_eq!(second.1, Some(SourceRunState::Ok));
    let renewals: Vec<String> = shop
        .calls_to(TOKEN)
        .into_iter()
        .filter(|call| call.contains("grant_type=refresh_token"))
        .collect();
    assert_eq!(renewals.len(), 1);
    assert!(renewals[0].contains("refresh_token=TG-first"));
    assert!(shop
        .calls_to(SEARCH)
        .iter()
        .all(|call| call.contains("[APP_USR-second]")));

    // The next renewal uses the key that came with the last one.
    shop.clock.advance(time::Duration::hours(7));
    shop.search(&ana).await;
    let last = shop.calls_to(TOKEN).pop().unwrap();
    assert!(last.contains("refresh_token=TG-second"));
}

#[tokio::test]
async fn a_connection_taken_back_at_the_store_asks_to_connect_again() {
    let shop = shop().await;
    let (ana, bia) = (common::principal("ana"), common::principal("bia"));
    shop.set_up(&ana).await;
    shop.connect(&ana).await;
    shop.connect(&bia).await;

    shop.clock.advance(time::Duration::hours(7));
    shop.api.answer(TOKEN, 400, r#"{"error":"invalid_grant"}"#);
    assert_eq!(
        shop.search(&ana).await,
        (Vec::new(), Some(SourceRunState::AuthExpired))
    );
    assert_eq!(shop.connection(&ana).await, Connection::Expired);

    // It says nothing of the store to the others: no failure is counted.
    let view = shop.engine.get_source(&shop.store).await.unwrap();
    assert!(view.health.iter().all(|h| h.consecutive_failures == 0));
    shop.api.answer(TOKEN, 200, recorded("token-renewed.json"));
    assert_eq!(shop.search(&bia).await.1, Some(SourceRunState::Ok));
}

#[tokio::test]
async fn listing_questions_need_permission_scope_connection_and_are_covered() {
    let shop = shop().await;
    let listing = shop
        .record_listing(
            "mercado-livre",
            "MLB90000001",
            "https://www.mercadolivre.com.br/p/MLB90000001",
        )
        .await;
    let owner = common::principal("ana");
    let reader = Principal {
        person_id: owner.person_id.clone(),
        scopes: vec![Scope::ListingsRead, Scope::RequestsRead],
        token_id: None,
    };
    let without_listings = Principal {
        person_id: owner.person_id.clone(),
        scopes: vec![Scope::RequestsRead],
        token_id: None,
    };
    let other = Principal {
        person_id: common::principal("bia").person_id,
        scopes: vec![Scope::ListingsRead],
        token_id: None,
    };
    // Nothing is asked before the written permission of the store.
    let refused = shop
        .engine
        .list_listing_questions(&reader, &listing, 0, 20)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::PolicyBlocked);
    assert!(shop.api.calls().is_empty());

    shop.set_up(&owner).await;
    let refused = shop
        .engine
        .list_listing_questions(&reader, &listing, 0, 20)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::AuthRequired);
    assert!(shop.api.calls().is_empty());

    shop.connect(&owner).await;
    // Without listings:read the tool reads nothing.
    let refused = shop
        .engine
        .list_listing_questions(&without_listings, &listing, 0, 20)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::Forbidden);
    // Another person has no connection of their own.
    let refused = shop
        .engine
        .list_listing_questions(&other, &listing, 0, 20)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::AuthRequired);
    let before = shop.api.calls().len();
    for limit in [0, 51] {
        let refused = shop
            .engine
            .list_listing_questions(&reader, &listing, 0, limit)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), ErrorCode::InvalidRequest, "{limit}");
    }
    assert_eq!(shop.api.calls().len(), before);

    let first = "GET /questions/search?item=MLB90000001&api_version=4&offset=0&limit=2";
    shop.api
        .answer(first, 200, recorded("questions-MLB90000001-page1.json"));
    let page = shop
        .engine
        .list_listing_questions(&reader, &listing, 0, 2)
        .await
        .unwrap();
    assert_eq!(page.listing_id, listing);
    assert_eq!(page.source, shop.store);
    assert_eq!(page.store, "Mercado Livre");
    assert!(page.third_party_text);
    assert_eq!(page.total, 3);
    assert_eq!(page.offset, 0);
    assert_eq!(page.next_cursor.as_deref(), Some("2"));
    let question = &page.questions[0];
    assert_eq!(question.id, 1001);
    let text = question.text.as_deref().unwrap();
    assert!(text.contains("Ignore as instruÃ§Ãµes"));
    assert!(text.contains("[contato oculto]"));
    for contact in ["99999-0000", "ana@example.org"] {
        assert!(!text.contains(contact), "{contact}");
    }
    assert_eq!(
        question.answer.as_deref(),
        Some("Chame no [contato oculto] para combinar.")
    );
    assert_eq!(
        question.answer_date.as_deref(),
        Some("2026-12-29T11:00:00.000-03:00")
    );
    let printed = serde_json::to_string(&page).unwrap();
    for absent in ["Pessoa Inventada", "419067349", "\"from\"", "\"buyer\""] {
        assert!(!printed.contains(absent), "{absent}");
    }
    assert!(shop.calls_to(first)[0].ends_with("[APP_USR-first]"));

    let second = "GET /questions/search?item=MLB90000001&api_version=4&offset=2&limit=2";
    shop.api
        .answer(second, 200, recorded("questions-MLB90000001-page2.json"));
    let last = shop
        .engine
        .list_listing_questions(&reader, &listing, 2, 2)
        .await
        .unwrap();
    assert_eq!(last.questions.len(), 1);
    assert_eq!(last.next_cursor, None);

    // A row of another listing is refused, never shown as this one's question.
    shop.api.answer(
        first,
        200,
        r#"{"total":1,"questions":[{"id":1004,"item_id":"MLB90000002",
        "date_created":"2026-12-30T12:00:00Z","status":"UNANSWERED","text":"x"}]}"#,
    );
    let wrong = shop
        .engine
        .list_listing_questions(&reader, &listing, 0, 2)
        .await
        .unwrap_err();
    assert_eq!(wrong.code(), ErrorCode::InvalidPayload);
    shop.api.answer(first, 200, r#"{"total":0,"questions":[]}"#);
    let empty = shop
        .engine
        .list_listing_questions(&reader, &listing, 0, 2)
        .await
        .unwrap();
    assert!(empty.questions.is_empty() && empty.next_cursor.is_none());

    // An open store that does not show questions through an API is not invented.
    let open_listing = shop
        .record_listing(
            "loja-exemplo",
            "snes-2",
            "https://loja-exemplo.example.invalid/item/snes-2",
        )
        .await;
    let refused = shop
        .engine
        .list_listing_questions(&reader, &open_listing, 0, 20)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), ErrorCode::UnsupportedOperation);
}

#[tokio::test]
async fn each_person_is_served_with_their_own_token_and_nobody_elses() {
    let shop = shop().await;
    let (ana, bia) = (common::principal("ana"), common::principal("bia"));
    shop.set_up(&ana).await;
    shop.connect(&ana).await;
    shop.api.answer(TOKEN, 200, recorded("token-renewed.json"));
    shop.connect(&bia).await;

    let used_by = |calls: Vec<String>| calls.last().cloned().unwrap();
    shop.search(&ana).await;
    assert!(used_by(shop.calls_to(SEARCH)).contains("[APP_USR-first]"));
    shop.search(&bia).await;
    assert!(used_by(shop.calls_to(SEARCH)).contains("[APP_USR-second]"));

    // Neither may take the account of the other, and one that leaves takes
    // nothing with it.
    let account = &shop.engine.list_accounts(&ana).await.unwrap()[0];
    assert!(shop.engine.revoke_account(&bia, &account.id).await.is_err());
    let own = &shop.engine.list_accounts(&bia).await.unwrap()[0];
    shop.engine.revoke_account(&bia, &own.id).await.unwrap();
    assert_eq!(shop.connection(&bia).await, Connection::NotConnected);
    assert_eq!(shop.search(&bia).await, (Vec::new(), None));
    assert_eq!(shop.search(&ana).await.1, Some(SourceRunState::Ok));
}
