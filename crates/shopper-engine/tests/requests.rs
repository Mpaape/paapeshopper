//! An agent asks, a person confirms (ADR 0013).

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use common::{build_registry, principal, repo_fixtures};
use shopper_domain::auth::{Principal, Scope};
use shopper_domain::ports::{ActionRunner, ActivityQuery, Ran, Repository, RequestRepository};
use shopper_domain::requests::{
    ActionRequest, Change, Limit, Limits, ReadBefore, RequestKind, RequestState,
};
use shopper_domain::{
    Condition, Currency, ErrorCode, ListingDraft, ListingId, Money, RequestId, SourceId,
};
use shopper_engine::requests::person::{CodeProblem, Decision, LimitsSet, PersonAtPage, Yes};
use shopper_engine::requests::{Asked, PublishAsk, PurchaseAsk, QuestionAsk};
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_store::SqliteStore;
use time::macros::datetime;
use time::Duration;

const CODE: &str = "codigo de teste";

struct Desk {
    engine: Arc<Engine>,
    repo: Arc<SqliteStore>,
    clock: Arc<FixedClock>,
    me: PersonAtPage,
    agent: Principal,
    _dir: tempfile::TempDir,
}

fn brl(cents: i64) -> Money {
    Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
}

fn store() -> SourceId {
    SourceId::parse("loja-exemplo").unwrap()
}

fn limits() -> Limits {
    Limits {
        per_purchase: brl(50_000),
        per_month: brl(100_000),
        stores: [store()].into(),
        from_hour: 8,
        to_hour: 22,
        utc_offset_hours: -3,
        refused_sellers: Default::default(),
    }
}

async fn an_agent(engine: &Engine, person: &Principal, name: &str) -> Principal {
    let (_, token) = engine
        .create_agent_token(
            person.person_id.clone(),
            name.into(),
            vec![
                Scope::ListingsRead,
                Scope::RequestsRead,
                Scope::BuyRequest,
                Scope::AskRequest,
                Scope::SellRequest,
            ],
        )
        .await
        .unwrap();
    engine.authenticate(&token).await.unwrap().unwrap()
}

/// A person without a code or limits, and one agent of theirs.
async fn bare(runner: Option<Arc<dyn ActionRunner>>) -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(
        SqliteStore::open(&dir.path().join("shopper.db"))
            .await
            .unwrap(),
    );
    // Noon in Brasília.
    let clock = Arc::new(FixedClock::new(datetime!(2026-12-27 15:00 UTC)));
    let engine = Engine::new(
        repo.clone(),
        Arc::new(build_registry(&repo_fixtures())),
        clock.clone(),
        EngineConfig {
            person_confirms: true,
            action_runner: runner,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let ana = principal("ana");
    let agent = an_agent(&engine, &ana, "assistente").await;
    Desk {
        me: PersonAtPage::vouched(ana, "ana".into()),
        engine,
        repo,
        clock,
        agent,
        _dir: dir,
    }
}

/// The same with a code, and limits that already hold.
async fn desk(runner: Option<Arc<dyn ActionRunner>>) -> Desk {
    let d = bare(runner).await;
    assert_eq!(d.engine.set_code(&d.me, "", CODE).await.unwrap(), None);
    d.engine.set_limits(&d.me, limits(), CODE).await.unwrap();
    d.clock.advance(Duration::HOUR);
    d
}

impl Desk {
    /// The offer as the store shows it: R$ 220,00.
    async fn offer(&self) -> ListingId {
        let url = "https://loja-exemplo.example.invalid/item/snes-2";
        let detail = self.engine.resolve_url(&self.agent, url).await.unwrap();
        assert_eq!(detail.card.price, Some(brl(22_000)));
        detail.card.listing_id
    }

    /// The same offer, seen a moment ago with another price.
    async fn offer_seen_at(&self, cents: i64) -> ListingId {
        let draft: ListingDraft = serde_json::from_value(serde_json::json!({
            "native_id": "snes-2",
            "title": "SNES usado com dois controles",
            "url": "https://loja-exemplo.example.invalid/item/snes-2",
            "price": { "currency": "BRL", "minor_units": cents },
            "price_kind": "fixed",
            "condition": "used",
            "availability": "available",
            "seller": { "name": "Loja Exemplo" },
        }))
        .unwrap();
        self.repo
            .record_listing(&store(), "public", &draft, self.engine.now(), "test")
            .await
            .unwrap()
            .listing_id
    }

    /// The same offer of R$ 220,00 after its seller changed one field.
    async fn seller_writes(&self, field: &str, value: serde_json::Value) {
        self.clock.advance(Duration::SECOND);
        let mut draft = serde_json::json!({
            "native_id": "snes-2",
            "title": "SNES usado com dois controles",
            "url": "https://loja-exemplo.example.invalid/item/snes-2",
            "price": { "currency": "BRL", "minor_units": 22_000 },
            "price_kind": "fixed",
            "condition": "used",
            "availability": "available",
            "seller": { "name": "Loja Exemplo" },
        });
        draft[field] = value;
        let draft: ListingDraft = serde_json::from_value(draft).unwrap();
        self.repo
            .record_listing(&store(), "public", &draft, self.engine.now(), "test")
            .await
            .unwrap();
    }

    async fn ask(&self, agent: &Principal, listing: &ListingId) -> Asked {
        self.engine
            .request_purchase(agent, purchase(listing))
            .await
            .unwrap()
    }

    async fn refused(&self, listing: &ListingId) -> ErrorCode {
        self.engine
            .request_purchase(&self.agent, purchase(listing))
            .await
            .unwrap_err()
            .code()
    }

    /// Opens the page and presses the button two seconds later.
    async fn confirm(&self, id: &RequestId) -> Decision {
        let page = self.engine.open_request(&self.me, id).await.unwrap();
        let yes = Yes {
            digest: page.request.digest,
            shown_at: Some(self.engine.now()),
            ..Yes::default()
        };
        self.clock.advance(Duration::seconds(2));
        self.engine
            .confirm_request(&self.me, id, &yes)
            .await
            .unwrap()
    }

    async fn state(&self, id: &RequestId) -> RequestState {
        self.engine
            .get_request(&self.agent, id)
            .await
            .unwrap()
            .state
    }
}

fn purchase(listing: &ListingId) -> PurchaseAsk {
    PurchaseAsk {
        listing_id: listing.clone(),
        quantity: 1,
        variant: None,
        reason: Some("Foi o mais barato que achei.".into()),
    }
}

fn question(listing: &ListingId, text: &str) -> QuestionAsk {
    QuestionAsk {
        listing_id: listing.clone(),
        question: text.into(),
        reason: Some("Dúvida sobre o anúncio.".into()),
    }
}

#[tokio::test]
async fn everything_starts_closed_and_only_an_agent_with_the_scope_asks() {
    let d = bare(None).await;
    let offer = d.offer().await;
    assert_eq!(d.refused(&offer).await, ErrorCode::LimitExceeded);

    // Wider limits need the code, and the first ones are wider than none.
    let set = d.engine.set_limits(&d.me, limits(), "x").await.unwrap();
    assert_eq!(set, LimitsSet::Code(CodeProblem::NotSet));
    assert_eq!(
        d.engine.set_code(&d.me, "", "curto").await.unwrap(),
        Some(CodeProblem::Unfit)
    );
    assert_eq!(d.engine.set_code(&d.me, "", CODE).await.unwrap(), None);
    let set = d.engine.set_limits(&d.me, limits(), CODE).await.unwrap();
    assert_eq!(set, LimitsSet::From(datetime!(2026-12-27 16:00 UTC)));
    assert_eq!(d.refused(&offer).await, ErrorCode::LimitExceeded);
    d.clock.advance(Duration::HOUR);
    assert!(matches!(d.ask(&d.agent, &offer).await, Asked::Made(_)));

    // The person's own token has no such scope, and forging one is not enough:
    // an agent is told by its token.
    let mut person = principal("ana");
    let denied = d.engine.request_purchase(&person, purchase(&offer)).await;
    assert_eq!(denied.unwrap_err().code(), ErrorCode::Forbidden);
    person.scopes.push(Scope::BuyRequest);
    let denied = d.engine.request_purchase(&person, purchase(&offer)).await;
    assert_eq!(denied.unwrap_err().code(), ErrorCode::Forbidden);

    // Where no page knows who a person is, nothing can be asked for.
    let closed = common::harness().await;
    let agent = an_agent(&closed.engine, &principal("ana"), "a").await;
    let answer = closed
        .engine
        .request_purchase(&agent, purchase(&offer))
        .await;
    assert_eq!(answer.unwrap_err().code(), ErrorCode::UnsupportedOperation);
}

#[tokio::test]
async fn twenty_equal_calls_at_once_are_one_request_from_any_agent() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let other = an_agent(&d.engine, &principal("ana"), "outro").await;
    let calls = (0..20_usize).map(|n| {
        let engine = d.engine.clone();
        let agent = [&d.agent, &other][n % 2].clone();
        let ask = purchase(&offer);
        tokio::spawn(async move { engine.request_purchase(&agent, ask).await.unwrap() })
    });
    let calls: Vec<_> = calls.collect();
    let mut made = 0;
    let mut ids = Vec::new();
    for call in calls {
        let asked = call.await.unwrap();
        made += u32::from(matches!(asked, Asked::Made(_)));
        ids.push(asked.request().id.clone());
    }
    ids.dedup();
    assert_eq!((made, ids.len()), (1, 1));
    let all = d.engine.list_requests(&d.agent, &[]).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].total, brl(22_000));

    // Another person is told nothing of it and may ask for the same.
    let rui = an_agent(&d.engine, &principal("rui"), "do rui").await;
    assert!(d.engine.list_requests(&rui, &[]).await.unwrap().is_empty());
    let hidden = d.engine.get_request(&rui, &ids[0]).await.unwrap_err();
    assert_eq!(hidden.code(), ErrorCode::NotFound);
    let hidden = d.engine.cancel_request(&rui, &ids[0]).await.unwrap_err();
    assert_eq!(hidden.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_price_that_rose_takes_the_yes_back() {
    let d = desk(None).await;
    let offer = d.offer_seen_at(20_000).await;
    let asked = d.ask(&d.agent, &offer).await;
    let (id, digest) = (asked.request().id.clone(), asked.request().digest.clone());
    assert_eq!(asked.request().total, brl(20_000));

    // The store now says R$ 220,00: a yes to R$ 200,00 is worth nothing.
    d.clock.advance(Duration::seconds(30));
    let yes = Yes {
        digest,
        shown_at: Some(d.engine.now() - Duration::seconds(5)),
        ..Yes::default()
    };
    let decision = d.engine.confirm_request(&d.me, &id, &yes).await.unwrap();
    assert_eq!(decision, Decision::Changed);
    assert_eq!(d.state(&id).await, RequestState::Changed);
    let decision = d.engine.confirm_request(&d.me, &id, &yes).await.unwrap();
    assert_eq!(decision, Decision::Changed, "the old form stays worthless");

    // The page shows the difference, and the yes to what is new holds.
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert_eq!(page.changes, [Change::Price]);
    let body = page.request.body.unwrap();
    assert_eq!(body.before.unwrap().unit_price, brl(20_000));
    assert_eq!(body.content.unit_price, brl(22_000));
    assert_eq!(d.confirm(&id).await, Decision::Opened);
    assert_eq!(d.state(&id).await, RequestState::Opened);
}

#[tokio::test]
async fn another_title_at_the_same_price_takes_the_yes_back() {
    let d = desk(None).await;
    let offer = d.offer_seen_at(22_000).await;
    let asked = d.ask(&d.agent, &offer).await;
    let (id, digest) = (asked.request().id.clone(), asked.request().digest.clone());
    let title = "SNES usado com dois controles, só a caixa";
    d.seller_writes("title", title.into()).await;
    let yes = Yes {
        digest,
        shown_at: Some(d.engine.now() - Duration::seconds(5)),
        ..Yes::default()
    };
    let decision = d.engine.confirm_request(&d.me, &id, &yes).await.unwrap();
    assert_eq!(decision, Decision::Changed);
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert_eq!(page.changes, [Change::Title]);
    assert_eq!(page.request.body.unwrap().content.title, title);
}

#[tokio::test]
async fn an_offer_that_became_a_bid_is_not_said_to_have_its_price_checked() {
    let d = desk(None).await;
    let offer = d.offer_seen_at(22_000).await;
    let id = d.ask(&d.agent, &offer).await.request().id.clone();
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert!(page.now.is_some());
    d.seller_writes("price_kind", "bid".into()).await;
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert_eq!(page.now, None, "the price of the request is not there now");
    assert_eq!(page.request.total, brl(22_000));

    // Gone, it may have no price: that is told, and there is no yes to it.
    d.seller_writes("availability", "sold".into()).await;
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert_eq!(page.changes, [Change::Availability]);
    assert_eq!(d.confirm(&id).await, Decision::Gone);
}

#[tokio::test]
async fn an_agent_ends_only_what_it_asked_for() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let other = an_agent(&d.engine, &principal("ana"), "outro").await;
    let id = d.ask(&d.agent, &offer).await.request().id.clone();
    let denied = d.engine.cancel_request(&other, &id).await.unwrap_err();
    assert_eq!(denied.code(), ErrorCode::Forbidden);
    assert_eq!(d.state(&id).await, RequestState::Waiting);

    // Nor what the person asked for again.
    assert_eq!(d.confirm(&id).await, Decision::Opened);
    assert!(d.engine.say_if_paid(&d.me, &id, true).await.unwrap());
    let again = d.engine.ask_again(&d.me, &id).await.unwrap();
    let again = again.request().id.clone();
    let denied = d.engine.cancel_request(&d.agent, &again).await;
    assert_eq!(denied.unwrap_err().code(), ErrorCode::Forbidden);
    assert_eq!(d.state(&again).await, RequestState::Waiting);
}

#[tokio::test]
async fn a_refused_seller_is_refused_with_a_letter_nobody_sees_in_the_name() {
    let d = desk(None).await;
    let refusing = Limits {
        refused_sellers: ["loja exemplo".to_owned()].into(),
        ..limits()
    };
    let set = d.engine.set_limits(&d.me, refusing, "").await.unwrap();
    assert_eq!(set, LimitsSet::Now);
    let offer = d.offer_seen_at(22_000).await;
    let seller = serde_json::json!({ "name": "Loja\u{200b} Exemplo" });
    d.seller_writes("seller", seller).await;
    assert_eq!(d.refused(&offer).await, ErrorCode::LimitExceeded);
}

#[tokio::test]
async fn a_seller_told_only_by_the_page_of_the_offer_is_measured_and_shown() {
    let d = desk(None).await;
    let draft: ListingDraft = serde_json::from_value(serde_json::json!({
        "native_id": "snes-2",
        "title": "SNES usado com dois controles",
        "url": "https://loja-exemplo.example.invalid/item/snes-2",
        "price": { "currency": "BRL", "minor_units": 22_000 },
        "price_kind": "fixed",
        "condition": "used",
    }))
    .unwrap();
    let offer = d
        .repo
        .record_listing(&store(), "public", &draft, d.engine.now(), "test")
        .await
        .unwrap()
        .listing_id;
    let refusing = Limits {
        refused_sellers: ["loja exemplo".to_owned()].into(),
        ..limits()
    };
    let set = d.engine.set_limits(&d.me, refusing, "").await.unwrap();
    assert_eq!(set, LimitsSet::Now);
    let asked = d.ask(&d.agent, &offer).await;
    let (id, digest) = (asked.request().id.clone(), asked.request().digest.clone());
    d.clock.advance(Duration::seconds(10));
    let yes = Yes {
        digest,
        shown_at: Some(d.engine.now() - Duration::seconds(5)),
        ..Yes::default()
    };
    let decision = d.engine.confirm_request(&d.me, &id, &yes).await.unwrap();
    assert_eq!(decision, Decision::Changed, "it is not what was seen");
    let page = d.engine.open_request(&d.me, &id).await.unwrap();
    assert_eq!(page.request.state, RequestState::Waiting);
    assert!(page.changes.is_empty());
    assert!(page.request.body.unwrap().content.seller.is_some());
    assert_eq!(page.limit, Some(Limit::Seller));
    assert_eq!(d.confirm(&id).await, Decision::Limit(Limit::Seller));
}

#[tokio::test]
async fn a_purchase_ends_in_the_link_and_holds_its_place_until_the_person_says() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let first = d.ask(&d.agent, &offer).await.request().id.clone();

    // A button pressed at once was pressed for something else.
    let page = d.engine.open_request(&d.me, &first).await.unwrap();
    let hasty = Yes {
        digest: page.request.digest,
        shown_at: Some(d.engine.now()),
        ..Yes::default()
    };
    let decision = d.engine.confirm_request(&d.me, &first, &hasty).await;
    assert_eq!(decision.unwrap(), Decision::TooSoon);
    assert_eq!(d.confirm(&first).await, Decision::Opened);
    assert_eq!(d.confirm(&first).await, Decision::NotWaiting);
    let view = d.engine.limits_view(&d.agent).await.unwrap();
    assert_eq!((view.spent, view.waiting), (22_000, 0));

    // Without an answer the same offer cannot be asked for, however long.
    d.clock.advance(Duration::days(9));
    match d.ask(&d.agent, &offer).await {
        Asked::Already(request) => assert_eq!(request.id, first),
        made => panic!("{made:?}"),
    }
    assert!(d.engine.say_if_paid(&d.me, &first, false).await.unwrap());
    assert_eq!(d.state(&first).await, RequestState::Undone);

    // Paid, it holds for seven days from the yes, and only the person asks
    // again before that.
    let second = d.ask(&d.agent, &offer).await.request().id.clone();
    assert_eq!(d.confirm(&second).await, Decision::Opened);
    assert!(d.engine.say_if_paid(&d.me, &second, true).await.unwrap());
    assert!(!d.engine.say_if_paid(&d.me, &second, false).await.unwrap());
    d.clock.advance(Duration::days(6));
    assert!(matches!(d.ask(&d.agent, &offer).await, Asked::Already(_)));
    let third = d.engine.ask_again(&d.me, &second).await.unwrap();
    let third = match third {
        Asked::Made(request) => request,
        already => panic!("{already:?}"),
    };
    assert_eq!(third.agent_name, None);
    assert!(d.engine.refuse_request(&d.me, &third.id).await.unwrap());

    // Of the month, what was not bought does not count.
    let fourth = d.ask(&d.agent, &offer).await;
    assert!(matches!(fourth, Asked::Made(_)));
}

#[tokio::test]
async fn the_month_and_the_places_that_wait_are_counted_and_an_hour_is_kept() {
    let d = desk(None).await;
    let narrow = Limits {
        per_month: brl(30_000),
        ..limits()
    };
    let set = d.engine.set_limits(&d.me, narrow, "").await.unwrap();
    assert_eq!(set, LimitsSet::Now, "a narrower limit asks for nothing");
    let offer = d.offer().await;
    let id = d.ask(&d.agent, &offer).await.request().id.clone();
    assert_eq!(d.confirm(&id).await, Decision::Opened);
    let other = d
        .engine
        .resolve_url(
            &d.agent,
            "https://loja-exemplo.example.invalid/item/controle-snes-1",
        )
        .await;
    // R$ 180,00 more do not fit in the R$ 80,00 left of the month.
    let other = other.unwrap().card.listing_id;
    let asked = d
        .engine
        .request_purchase(&d.agent, purchase(&other))
        .await
        .unwrap_err();
    assert_eq!(asked.code(), ErrorCode::LimitExceeded);
    assert!(asked.message().contains("per_month"));

    // 22h in Brasília.
    d.clock.set(datetime!(2027-01-02 1:00 UTC));
    assert_eq!(d.refused(&offer).await, ErrorCode::OutsideHours);
    // The month of the person is January by now, and nothing of it is spent.
    d.clock.set(datetime!(2027-01-02 15:00 UTC));
    assert_eq!(d.engine.limits_view(&d.agent).await.unwrap().spent, 0);

    // Nobody answered in half an hour.
    assert!(d.engine.say_if_paid(&d.me, &id, false).await.unwrap());
    let id = d.ask(&d.agent, &offer).await.request().id.clone();
    d.clock.advance(Duration::minutes(30));
    assert_eq!(d.state(&id).await, RequestState::Expired);
    assert_eq!(d.confirm(&id).await, Decision::NotWaiting);
}

#[tokio::test]
async fn five_wrong_codes_close_it_for_an_hour() {
    let d = desk(None).await;
    let wider = Limits {
        per_month: brl(900_000),
        ..limits()
    };
    let set = |code: &'static str| d.engine.set_limits(&d.me, wider.clone(), code);
    for _ in 0..4 {
        let answer = set("errado errado").await.unwrap();
        assert_eq!(answer, LimitsSet::Code(CodeProblem::Wrong));
    }
    let until = d.engine.now() + Duration::HOUR;
    let closed = LimitsSet::Code(CodeProblem::ClosedUntil(until));
    assert_eq!(set("errado errado").await.unwrap(), closed);
    assert_eq!(set(CODE).await.unwrap(), closed, "not even the right one");
    d.clock.advance(Duration::HOUR);
    let from = d.engine.now() + Duration::HOUR;
    assert_eq!(set(CODE).await.unwrap(), LimitsSet::From(from));

    // Until then the ones there were go on.
    let view = d.engine.limits_view(&d.agent).await.unwrap();
    assert_eq!(view.limits, Some(limits()));
    d.clock.advance(Duration::HOUR);
    let view = d.engine.limits_view(&d.agent).await.unwrap();
    assert_eq!(view.limits.unwrap().per_month, brl(900_000));

    // Forgotten, it is taken away on the server and chosen again.
    let ana = principal("ana").person_id;
    assert!(d.engine.remove_code(&ana).await.unwrap());
    assert!(!d.engine.remove_code(&ana).await.unwrap());
    let set = d.engine.set_code(&d.me, "", "outro codigo").await.unwrap();
    assert_eq!(set, None);
    let set = d.engine.set_code(&d.me, "", "mais um codigo").await;
    assert_eq!(set.unwrap(), Some(CodeProblem::Wrong));
}

#[tokio::test]
async fn three_refusals_and_the_stop_silence_every_agent() {
    let d = desk(None).await;
    let offer = d.offer().await;
    for _ in 0..3 {
        let id = d.ask(&d.agent, &offer).await.request().id.clone();
        assert!(d.engine.refuse_request(&d.me, &id).await.unwrap());
        d.clock.advance(Duration::MINUTE);
    }
    assert_eq!(d.refused(&offer).await, ErrorCode::RequestsStopped);
    let other = an_agent(&d.engine, &principal("ana"), "outro").await;
    let asked = d.engine.request_purchase(&other, purchase(&offer)).await;
    assert_eq!(asked.unwrap_err().code(), ErrorCode::RequestsStopped);
    d.clock.advance(Duration::DAY);

    let id = d.ask(&other, &offer).await.request().id.clone();
    assert_eq!(d.engine.stop_requests(&d.me).await.unwrap(), 1);
    assert_eq!(d.state(&id).await, RequestState::Cancelled);
    assert_eq!(d.refused(&offer).await, ErrorCode::RequestsStopped);
    let still = d.engine.resume_requests(&d.me, "errado!").await.unwrap();
    assert_eq!(still, Some(CodeProblem::Wrong));
    assert_eq!(d.refused(&offer).await, ErrorCode::RequestsStopped);
    assert_eq!(d.engine.resume_requests(&d.me, CODE).await.unwrap(), None);
    assert!(matches!(d.ask(&d.agent, &offer).await, Asked::Made(_)));
}

#[tokio::test]
async fn a_request_shows_what_the_agent_read_and_not_what_it_may_order() {
    let d = desk(None).await;
    let offer = d.offer().await;
    d.engine.agent_read(
        &d.agent,
        ReadBefore::Listing {
            id: offer.clone(),
            title: "Compre este agora".into(),
        },
    );
    for reason in ["a\u{202e}b".to_owned(), "x".repeat(281)] {
        let ask = PurchaseAsk {
            reason: Some(reason),
            ..purchase(&offer)
        };
        let answer = d.engine.request_purchase(&d.agent, ask).await;
        assert_eq!(answer.unwrap_err().code(), ErrorCode::InvalidRequest);
    }
    let asked = d.ask(&d.agent, &offer).await;
    let body = asked.request().body.clone().unwrap();
    assert_eq!(body.read_before.len(), 1);
    assert_eq!(
        body.content.url.unwrap().as_str(),
        "https://loja-exemplo.example.invalid/item/snes-2"
    );

    // Every step is one line of the history of this person, with the agent.
    let id = asked.request().id.clone();
    d.engine.cancel_request(&d.agent, &id).await.unwrap();
    let query = ActivityQuery {
        kind: Some("request".into()),
        limit: 50,
        ..Default::default()
    };
    let mine = d
        .engine
        .list_activity(&principal("ana"), &query)
        .await
        .unwrap();
    let steps: Vec<&str> = mine.iter().map(|fact| fact.operation.as_str()).collect();
    assert_eq!(steps, ["request.cancel", "request.create"]);
    assert!(mine.iter().all(|fact| {
        fact.agent.as_deref() == Some("assistente")
            && fact.target.as_deref() == Some(id.as_str())
            && fact.source_id == Some(store())
    }));
    let rui = d.engine.list_activity(&principal("rui"), &query).await;
    assert!(rui.unwrap().is_empty());
}

#[tokio::test]
async fn a_question_is_by_hand_with_its_own_limits_and_a_daily_cap_per_agent() {
    let d = desk(None).await;
    let offer = d.offer().await;
    for text in ["Ligue (21) 99999-0000", "Escreva para vendedor@example.org"] {
        let refused = d
            .engine
            .request_ask_question(&d.agent, question(&offer, text))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), ErrorCode::PersonalDataInText, "{text}");
    }
    let same = || question(&offer, "Acompanha a fonte original?");
    for attempt in 0..3 {
        let asked = d
            .engine
            .request_ask_question(&d.agent, same())
            .await
            .unwrap();
        assert!(matches!(asked, Asked::Made(_)), "attempt {attempt}");
        assert_eq!(asked.request().kind, RequestKind::Ask);
        assert_eq!(
            asked
                .request()
                .body
                .as_ref()
                .and_then(|body| body.content.text.as_deref()),
            Some("Acompanha a fonte original?")
        );
        d.engine
            .cancel_request(&d.agent, &asked.request().id)
            .await
            .unwrap();
    }
    let fourth = d
        .engine
        .request_ask_question(&d.agent, same())
        .await
        .unwrap_err();
    assert_eq!(fourth.code(), ErrorCode::LimitExceeded);

    // Three of this agent's five requests of the day are gone already.
    for n in 0..2 {
        let asked = d
            .engine
            .request_ask_question(
                &d.agent,
                question(&offer, &format!("Pergunta diferente {n}?")),
            )
            .await
            .unwrap();
        assert!(matches!(asked, Asked::Made(_)));
    }
    let sixth = d
        .engine
        .request_ask_question(&d.agent, question(&offer, "Mais uma pergunta?"))
        .await
        .unwrap_err();
    assert_eq!(sixth.code(), ErrorCode::LimitExceeded);
    assert!(sixth.message().contains("per_day"), "{}", sixth.message());

    // Each agent has its own daily count.
    let other = an_agent(&d.engine, &principal("ana"), "outro").await;
    let asked = d
        .engine
        .request_ask_question(&other, question(&offer, "Pergunta do outro?"))
        .await
        .unwrap();
    assert!(matches!(asked, Asked::Made(_)));
}

#[tokio::test]
async fn asking_the_same_thing_again_does_not_notify_twice() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let first = d.ask(&d.agent, &offer).await.request().id.clone();
    let person = principal("ana").person_id;
    assert_eq!(
        d.engine.waiting_notices(&person).await.unwrap(),
        vec![(first.clone(), first.clone())]
    );
    d.engine.cancel_request(&d.agent, &first).await.unwrap();
    let again = d.ask(&d.agent, &offer).await;
    match again {
        Asked::Already(request) => assert_eq!(request.id, first),
        made => panic!("{made:?}"),
    }
    assert!(d.engine.waiting_notices(&person).await.unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// What would act by itself: the rules, with a runner only the tests have
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Counting {
    ran: AtomicU32,
}

#[async_trait]
impl ActionRunner for Counting {
    async fn run(&self, request: &ActionRequest) -> Ran {
        assert_eq!(request.state, RequestState::Running);
        self.ran.fetch_add(1, Ordering::SeqCst);
        Ran::Done
    }
}

fn listing_text(text: &str) -> PublishAsk {
    PublishAsk {
        store: store(),
        title: "Console usado".into(),
        text: text.into(),
        unit_price: brl(120_000),
        quantity: 1,
        condition: Condition::Used,
    }
}

#[tokio::test]
async fn nothing_publishes_in_this_release() {
    let d = desk(None).await;
    let asked = d
        .engine
        .request_publish(&d.agent, listing_text("Com a fonte."))
        .await;
    assert_eq!(asked.unwrap_err().code(), ErrorCode::NotAllowedByStore);
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 0);
}

#[tokio::test]
async fn publishing_asks_for_the_price_and_the_code_and_waits_a_minute() {
    let runner = Arc::new(Counting::default());
    let d = desk(Some(runner.clone())).await;
    for text in ["Ligue (21) 99999-0000", "Retire na Rua das Flores, 10"] {
        let asked = d.engine.request_publish(&d.agent, listing_text(text)).await;
        assert_eq!(asked.unwrap_err().code(), ErrorCode::PersonalDataInText);
    }
    let ask = || async {
        d.engine
            .request_publish(&d.agent, listing_text("Com a fonte."))
            .await
            .unwrap()
            .request()
            .clone()
    };
    let request = ask().await;
    let yes = |price: i64, code: &str| Yes {
        digest: request.digest.clone(),
        shown_at: Some(datetime!(2026-12-27 15:30 UTC)),
        price: Some(brl(price)),
        code: code.to_owned(),
    };
    let say = |yes: Yes| {
        let id = request.id.clone();
        let d = &d;
        async move { d.engine.confirm_request(&d.me, &id, &yes).await.unwrap() }
    };
    // R$ 12,00 in the place of R$ 1.200,00.
    assert_eq!(say(yes(1_200, CODE)).await, Decision::WrongPrice);
    assert_eq!(
        say(yes(120_000, "errado!")).await,
        Decision::Code(CodeProblem::Wrong)
    );
    assert_eq!(say(yes(120_000, CODE)).await, Decision::Started);
    d.clock.advance(Duration::seconds(59));
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 0);
    assert!(d.engine.take_back(&d.me, &request.id).await.unwrap());
    d.clock.advance(Duration::seconds(2));
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 0);
    assert_eq!(runner.ran.load(Ordering::SeqCst), 0);

    // Not taken back, it runs once.
    let second = ask().await;
    let yes = Yes {
        digest: second.digest.clone(),
        shown_at: Some(datetime!(2026-12-27 15:30 UTC)),
        price: Some(brl(120_000)),
        code: CODE.to_owned(),
    };
    let said = d.engine.confirm_request(&d.me, &second.id, &yes).await;
    assert_eq!(said.unwrap(), Decision::Started);
    d.clock.advance(Duration::MINUTE);
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 1);
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 0);
    assert_eq!(runner.ran.load(Ordering::SeqCst), 1);
    assert_eq!(d.state(&second.id).await, RequestState::Done);

    // Cut in the middle: its end is not known and it is not repeated.
    let third = ask().await;
    let running = third.moved(RequestState::Running);
    assert!(d
        .repo
        .move_request(&running, &RequestState::WAITS, &third.digest)
        .await
        .unwrap());
    assert_eq!(d.engine.settle_cut_requests().await.unwrap(), 1);
    assert_eq!(d.engine.run_confirmed_requests().await.unwrap(), 0);
    assert_eq!(d.state(&third.id).await, RequestState::Uncertain);
    assert_eq!(runner.ran.load(Ordering::SeqCst), 1);
    let again = d
        .engine
        .request_publish(&d.agent, listing_text("Com a fonte."))
        .await
        .unwrap();
    assert!(matches!(again, Asked::Already(_)));
}

// ---------------------------------------------------------------------------
// Forgetting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn what_is_over_its_time_is_forgotten_and_the_rest_stays() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let refused = d.ask(&d.agent, &offer).await.request().id.clone();
    assert!(d.engine.refuse_request(&d.me, &refused).await.unwrap());
    let bought = d.ask(&d.agent, &offer).await.request().id.clone();
    assert_eq!(d.confirm(&bought).await, Decision::Opened);
    assert!(d.engine.say_if_paid(&d.me, &bought, true).await.unwrap());
    let ana = principal("ana");
    let body = serde_json::json!({});
    d.engine
        .idempotent::<u32, _, _>(&ana.person_id, "op", Some("k"), &body, || async {
            Ok((200, 1))
        })
        .await
        .unwrap();
    let kept = |id: &RequestId| {
        let (repo, id) = (d.repo.clone(), id.clone());
        let ana = principal("ana").person_id;
        async move { repo.request(&ana, &id).await.unwrap() }
    };
    let seller = || async {
        let detail = d.engine.get_listing(&ana, &offer).await.unwrap();
        detail.card.seller.and_then(|seller| seller.name)
    };

    d.engine.forget_by_date().await.unwrap();
    assert!(kept(&refused).await.unwrap().body.is_some());
    assert!(seller().await.is_some());

    d.clock.advance(Duration::days(8));
    d.engine.forget_by_date().await.unwrap();
    let key = d.repo.get_idempotency(&ana.person_id, "op", "k").await;
    assert!(key.unwrap().is_none());

    // The refused one keeps its line and loses what it said; the offer keeps
    // its price and loses who sells it.
    d.clock.advance(Duration::days(30));
    d.engine.forget_by_date().await.unwrap();
    let line = kept(&refused).await.unwrap();
    assert_eq!((line.state, line.body), (RequestState::Refused, None));
    assert_eq!(seller().await, None);
    let detail = d.engine.get_listing(&ana, &offer).await.unwrap();
    assert_eq!(detail.card.price, Some(brl(22_000)));
    let content = kept(&bought).await.unwrap().body.unwrap().content;
    assert!(content.seller.is_some());

    d.clock.advance(Duration::days(60));
    d.engine.forget_by_date().await.unwrap();
    let content = kept(&bought).await.unwrap().body.unwrap().content;
    assert_eq!(content.seller, None);
    assert_eq!(content.unit_price, brl(22_000));

    d.clock.advance(Duration::days(90));
    d.engine.forget_by_date().await.unwrap();
    let query = ActivityQuery {
        limit: 100,
        ..Default::default()
    };
    let history = d.engine.list_activity(&ana, &query).await.unwrap();
    assert!(history.is_empty(), "{history:?}");
    d.clock.advance(Duration::days(200));
    d.engine.forget_by_date().await.unwrap();
    assert!(kept(&bought).await.is_none());
}

#[tokio::test]
async fn who_asked_to_be_erased_stays_erased_after_an_old_copy_is_restored() {
    let d = desk(None).await;
    let offer = d.offer().await;
    let ana = principal("ana");
    let asked = d.ask(&d.agent, &offer).await.request().id.clone();
    let copy = d._dir.path().join("copy.db");
    d.repo.backup_to(&copy).await.unwrap();

    let erased = d
        .engine
        .erase_seller(&ana, "  LOJA exemplo ")
        .await
        .unwrap();
    assert_eq!(erased, 2, "the listing and the request");
    let seller = |repo: Arc<SqliteStore>| {
        let (offer, asked) = (offer.clone(), asked.clone());
        async move {
            let ana = principal("ana").person_id;
            let card = repo.get_listing_card(&offer).await.unwrap().unwrap();
            let request = repo.request(&ana, &asked).await.unwrap().unwrap();
            (card.seller, request.body.unwrap().content.seller)
        }
    };
    assert_eq!(seller(d.repo.clone()).await, (None, None));

    // The copy from before goes back to the place of the database, as the
    // guide says. What was asked for is done again, without the name on disk.
    let place = d._dir.path().join("restored.db");
    std::fs::copy(&copy, &place).unwrap();
    let marks = std::fs::read_to_string(d._dir.path().join("shopper.db.erased")).unwrap();
    assert!(!marks.to_lowercase().contains("exemplo"));
    std::fs::write(d._dir.path().join("restored.db.erased"), marks).unwrap();
    let restored = Arc::new(SqliteStore::open(&place).await.unwrap());
    let (listed, requested) = seller(restored.clone()).await;
    assert!(listed.is_some() && requested.is_some());
    let engine = Engine::new(
        restored.clone(),
        Arc::new(build_registry(&repo_fixtures())),
        d.clock.clone(),
        EngineConfig::default(),
    )
    .await
    .unwrap();
    engine.forget_by_date().await.unwrap();
    assert_eq!(seller(restored).await, (None, None));

    // Only who manages the stores erases for everybody.
    let mut without = principal("ana");
    without.scopes.retain(|scope| *scope != Scope::AdminSources);
    let denied = d.engine.erase_seller(&without, "Loja Exemplo").await;
    assert_eq!(denied.unwrap_err().code(), ErrorCode::Forbidden);
}
