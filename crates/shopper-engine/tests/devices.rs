//! Devices as sources: pairing, work for the one that is free, work that
//! survives a device that goes away, and results only their owner sees.

mod common;

use std::sync::Arc;
use std::time::Duration;

use shopper_domain::auth::Principal;
use shopper_domain::devices::{
    AppState, Need, PairRequest, Paired, ReadLink, ReadOffer, Report, Stage, Task, Turn, Work,
    PROTOCOL, STATED_FROM,
};
use shopper_domain::ports::DeviceRepository;
use shopper_domain::search::{SearchPage, SearchRequest, SearchRun, SearchState, SourceRunState};
use shopper_domain::watch::{NewWatch, WatchKind, WatchRule, WatchState};
use shopper_domain::{Currency, ErrorCode, Money, PriceKind, SourceId};
use shopper_engine::devices::{Asker, LinkOutcome};
use shopper_engine::{Clock, Engine};

const STORE: &str = "loja-exemplo";

/// A shop whose store is, as Mercado Livre, off for everyone without a
/// device; or one that also has a way of its own.
async fn shop(also_without_device: bool) -> Shop {
    let (dir, fixtures) = common::temp_fixtures();
    let path = fixtures.join("sources/loja-exemplo.yaml");
    let manifest = std::fs::read_to_string(&path).unwrap();
    assert!(manifest.contains("  enabled: true"));
    let enabled = format!("  enabled: {also_without_device}");
    std::fs::write(&path, manifest.replace("  enabled: true", &enabled)).unwrap();
    let start = time::macros::datetime!(2026-12-30 15:00 UTC);
    Shop {
        shop: common::harness_at(fixtures, start, None).await,
        _pages: dir,
    }
}

struct Shop {
    shop: common::Harness,
    /// Read while the store is asked.
    _pages: tempfile::TempDir,
}

impl std::ops::Deref for Shop {
    type Target = common::Harness;
    fn deref(&self) -> &common::Harness {
        &self.shop
    }
}

fn turn(need: Option<Need>, app_need: Option<Need>) -> Turn {
    Turn {
        protocol: PROTOCOL,
        need,
        apps: vec![AppState {
            app: SourceId::parse(STORE).unwrap(),
            name: "Loja Exemplo".into(),
            proven: true,
            need: app_need,
        }],
    }
}

async fn pair(engine: &Engine, person: &Principal, name: &str) -> Paired {
    let code = engine.new_pairing_code(person).unwrap().code;
    engine
        .pair_device(&PairRequest {
            protocol: PROTOCOL,
            // As typed by a person.
            code: format!("{}-{}", &code[..4], &code[4..]).to_lowercase(),
            name: name.into(),
        })
        .await
        .unwrap()
}

/// Tells the shop that the device is there, without waiting for work.
async fn arrive(engine: &Engine, device: &Paired) {
    let _ = tokio::time::timeout(
        Duration::from_millis(60),
        engine.device_turn(&device.token, turn(None, None)),
    )
    .await;
}

async fn work(engine: &Engine, device: &Paired) -> Option<Work> {
    tokio::time::timeout(
        Duration::from_secs(3),
        engine.device_turn(&device.token, turn(None, None)),
    )
    .await
    .ok()?
    .unwrap()
    .work
}

async fn search(engine: &Arc<Engine>, person: &Principal, words: &str) -> SearchRun {
    engine
        .search_as(person, request(words), Asker::Person)
        .await
        .unwrap()
}

fn request(words: &str) -> SearchRequest {
    SearchRequest {
        query: words.into(),
        sources: vec![SourceId::parse(STORE).unwrap()],
        ..Default::default()
    }
}

fn store() -> SourceId {
    SourceId::parse(STORE).unwrap()
}

/// A device that is there, of a person who said yes to the store.
async fn ready(engine: &Engine, person: &Principal, name: &str) -> Paired {
    let device = pair(engine, person, name).await;
    arrive(engine, &device).await;
    engine
        .allow_store(person, &store(), common::TERMS[0].read_on)
        .await
        .unwrap();
    device
}

fn offer(key: u32, title: &str, units: i64) -> ReadOffer {
    let money = |units| Money::new(Currency::parse("BRL").unwrap(), units).unwrap();
    ReadOffer {
        key,
        title: title.into(),
        price: Some(money(units)),
        price_kind: PriceKind::Fixed,
        price_note: None,
        before: Some(money(units + 1_000)),
        installments: None,
        plan: None,
        other_price: None,
        rating: Some("4.8".into()),
        sold: None,
        official_store: None,
        free_delivery: false,
        delivery: None,
        sponsored: false,
        search_url: "https://loja-exemplo.example.invalid/busca/x".into(),
        picture: Some(picture()),
    }
}

/// The start of a JPEG is all the shop looks at.
fn picture() -> String {
    "/9j/4AAQSkZJRg==".into()
}

fn read(offers: Vec<ReadOffer>, stage: Stage) -> Report {
    Report {
        stage,
        offers,
        ..Report::default()
    }
}

async fn page(engine: &Engine, person: &Principal, run: &SearchRun) -> SearchPage {
    engine
        .search_page(person, &run.id, None, Some(100))
        .await
        .unwrap()
}

/// Waits until the search shows this many offers.
async fn shows(engine: &Engine, person: &Principal, run: &SearchRun, count: usize) -> SearchPage {
    for _ in 0..200 {
        let now = page(engine, person, run).await;
        if now.items.len() == count {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the search never showed {count} offers");
}

async fn ended(engine: &Engine, person: &Principal, run: &SearchRun) -> SearchPage {
    engine
        .wait_for_search(&run.id, Duration::from_secs(8))
        .await
        .unwrap();
    page(engine, person, run).await
}

#[tokio::test]
async fn a_code_works_once_and_a_device_can_be_taken_away() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let bia = common::principal("bia");
    let code = t.engine.new_pairing_code(&ana).unwrap();
    assert_eq!(t.engine.pairing_code(&ana), Some(code.clone()));
    assert_eq!(t.engine.pairing_code(&bia), None);
    let request = PairRequest {
        protocol: PROTOCOL,
        code: code.code.clone(),
        name: "Sala".into(),
    };
    let paired = t.engine.pair_device(&request).await.unwrap();
    let again = t.engine.pair_device(&request).await.unwrap_err();
    assert_eq!(again.code(), ErrorCode::Unauthorized);
    let old = PairRequest {
        protocol: PROTOCOL + 1,
        ..request
    };
    let old = t.engine.pair_device(&old).await.unwrap_err();
    assert_eq!(old.code(), ErrorCode::InvalidRequest);

    arrive(&t.engine, &paired).await;
    let mine = t.engine.devices_of(&ana);
    assert_eq!((mine.len(), mine[0].online), (1, true));
    assert!(t.engine.devices_of(&bia).is_empty());
    assert!(!t
        .engine
        .remove_device(&bia, &paired.device_id)
        .await
        .unwrap());
    assert!(t
        .engine
        .remove_device(&ana, &paired.device_id)
        .await
        .unwrap());
    let gone = t
        .engine
        .device_turn(&paired.token, turn(None, None))
        .await
        .unwrap_err();
    assert_eq!(gone.code(), ErrorCode::Unauthorized);
}

#[tokio::test]
async fn guessing_codes_is_stopped() {
    let t = shop(false).await;
    t.engine
        .new_pairing_code(&common::principal("ana"))
        .unwrap();
    let mut last = ErrorCode::Unauthorized;
    for n in 0..25 {
        let guess = PairRequest {
            protocol: PROTOCOL,
            code: format!("AAAA{n:04}"),
            name: "x".into(),
        };
        last = t.engine.pair_device(&guess).await.unwrap_err().code();
    }
    assert_eq!(last, ErrorCode::TooManyRequests);
}

#[tokio::test]
async fn the_first_screen_shows_before_the_list_ends_and_only_to_its_owner() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let bia = common::principal("bia");
    let device = ready(&t.engine, &ana, "Sala").await;
    let run = search(&t.engine, &ana, "café em grãos").await;
    let job = work(&t.engine, &device).await.unwrap();
    assert!(matches!(&job.task, Task::Search { words, .. } if words == "café em grãos"));

    let first = read(vec![offer(0, "Café um", 6_790)], Stage::Reading);
    let reply = t
        .engine
        .device_report(&device.token, &job.id, first)
        .await
        .unwrap();
    assert!(reply.go_on);
    let early = shows(&t.engine, &ana, &run, 1).await;
    assert_eq!(early.status, SearchState::Running);
    assert_eq!(early.items[0].price.as_ref().unwrap().minor_units(), 6_790);

    let rest = read(vec![offer(1, "Café dois", 7_404)], Stage::Listed);
    t.engine
        .device_report(&device.token, &job.id, rest)
        .await
        .unwrap();
    let all = ended(&t.engine, &ana, &run).await;
    assert_eq!((all.status, all.items.len()), (SearchState::Complete, 2));

    let card = &all.items[0];
    let detail = t.engine.get_listing(&ana, &card.listing_id).await.unwrap();
    assert_eq!(
        detail.attributes[STATED_FROM],
        "Aplicativo no aparelho Sala"
    );
    let hidden = t.engine.get_listing(&bia, &card.listing_id).await;
    assert_eq!(hidden.unwrap_err().code(), ErrorCode::NotFound);
    let stolen = t.engine.add_favorite(&bia, &card.listing_id, None).await;
    assert_eq!(stolen.unwrap_err().code(), ErrorCode::NotFound);
    assert!(t
        .engine
        .listing_prices(&bia, &card.listing_id)
        .await
        .is_err());
    // Another person's search does not reach the device.
    assert_eq!(t.engine.android_reachable(&bia, &card.source_id), None);
}

#[tokio::test]
async fn the_link_takes_the_place_of_the_search_and_is_remembered() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    let run = search(&t.engine, &ana, "café").await;
    let job = work(&t.engine, &device).await.unwrap();
    let offers = vec![offer(0, "Café um", 6_790), offer(1, "Café dois", 100)];
    t.engine
        .device_report(&device.token, &job.id, read(offers.clone(), Stage::Listed))
        .await
        .unwrap();
    let found = ended(&t.engine, &ana, &run).await;
    let id = |title: &str| {
        let card = found.items.iter().find(|card| card.title == title);
        card.unwrap().listing_id.clone()
    };
    let links = Report {
        links: vec![
            ReadLink {
                key: 0,
                url: "https://loja-exemplo.example.invalid/p/1".into(),
            },
            ReadLink {
                key: 1,
                url: "https://other.example.org/p/2".into(),
            },
        ],
        ..Report::default()
    };
    t.engine
        .device_report(&device.token, &job.id, links)
        .await
        .unwrap();
    let one = t.engine.get_listing(&ana, &id("Café um")).await.unwrap();
    assert_eq!(
        one.card.url.as_str(),
        "https://loja-exemplo.example.invalid/p/1"
    );
    assert!(!shopper_engine::devices::only_searches(&one.card));
    let two = t.engine.get_listing(&ana, &id("Café dois")).await.unwrap();
    assert!(
        shopper_engine::devices::only_searches(&two.card),
        "a link of another site is refused"
    );

    // Asked for by the page of the offer, for the one still without a link.
    let engine = Arc::clone(&t.engine);
    let (person, wanted) = (ana.clone(), id("Café dois"));
    let asked = tokio::spawn(async move {
        engine
            .read_link(&person, &wanted, Duration::from_secs(5))
            .await
    });
    let job = work(&t.engine, &device).await.unwrap();
    assert!(matches!(&job.task, Task::Link { title, .. } if title == "Café dois"));
    let link = Report {
        stage: Stage::Done,
        links: vec![ReadLink {
            key: 0,
            url: "https://loja-exemplo.example.invalid/p/2".into(),
        }],
        ..Report::default()
    };
    t.engine
        .device_report(&device.token, &job.id, link)
        .await
        .unwrap();
    assert_eq!(asked.await.unwrap().unwrap(), LinkOutcome::Known);

    // Seen again later: the device is told that both links are known.
    t.clock.advance(time::Duration::seconds(700));
    arrive(&t.engine, &device).await;
    search(&t.engine, &ana, "café").await;
    let job = work(&t.engine, &device).await.unwrap();
    let reply = t
        .engine
        .device_report(&device.token, &job.id, read(offers, Stage::Listed))
        .await
        .unwrap();
    assert_eq!(reply.known, [0, 1]);
}

#[tokio::test]
async fn the_same_search_does_not_go_twice_to_the_device() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    let one = search(&t.engine, &ana, "Café em Grãos").await;
    let job = work(&t.engine, &device).await.unwrap();
    let two = search(&t.engine, &ana, "cafe em graos").await;
    t.engine
        .device_report(
            &device.token,
            &job.id,
            read(vec![offer(0, "Café um", 6_790)], Stage::Done),
        )
        .await
        .unwrap();
    assert_eq!(ended(&t.engine, &ana, &one).await.items.len(), 1);
    assert_eq!(ended(&t.engine, &ana, &two).await.items.len(), 1);
    t.clock.advance(time::Duration::seconds(300));
    arrive(&t.engine, &device).await;
    let three = search(&t.engine, &ana, "café em grãos").await;
    assert_eq!(ended(&t.engine, &ana, &three).await.items.len(), 1);
    assert_eq!(work_now(&t.engine, &device).await, None);
}

async fn work_now(engine: &Engine, device: &Paired) -> Option<Work> {
    tokio::time::timeout(
        Duration::from_millis(80),
        engine.device_turn(&device.token, turn(None, None)),
    )
    .await
    .ok()?
    .unwrap()
    .work
}

#[tokio::test]
async fn two_devices_work_at_once_and_a_lost_one_loses_nothing() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let sala = pair(&t.engine, &ana, "Sala").await;
    let mesa = ready(&t.engine, &ana, "Mesa").await;
    arrive(&t.engine, &mesa).await;
    let coffee = search(&t.engine, &ana, "café").await;
    let first = work(&t.engine, &sala).await.unwrap();
    let lamp = search(&t.engine, &ana, "lâmpada").await;
    let second = work(&t.engine, &mesa).await.unwrap();
    assert_ne!(first.id, second.id, "one search in each");

    // The first one shows an offer and goes silent.
    let begun = read(vec![offer(0, "Café um", 6_790)], Stage::Reading);
    t.engine
        .device_report(&sala.token, &first.id, begun)
        .await
        .unwrap();
    shows(&t.engine, &ana, &coffee, 1).await;
    let done = read(vec![offer(0, "Lâmpada", 990)], Stage::Done);
    t.engine
        .device_report(&mesa.token, &second.id, done)
        .await
        .unwrap();
    assert_eq!(ended(&t.engine, &ana, &lamp).await.items.len(), 1);

    t.clock.advance(time::Duration::seconds(50));
    let taken = work(&t.engine, &mesa).await.unwrap();
    assert_eq!(taken.id, first.id, "the other device goes on with it");
    let late = t
        .engine
        .device_report(&sala.token, &first.id, Report::default())
        .await
        .unwrap();
    assert!(!late.go_on, "the silent one is told to stop");
    let whole = read(
        vec![offer(7, "Café um", 6_790), offer(8, "Café dois", 7_404)],
        Stage::Done,
    );
    t.engine
        .device_report(&mesa.token, &taken.id, whole)
        .await
        .unwrap();
    let all = ended(&t.engine, &ana, &coffee).await;
    assert_eq!((all.status, all.items.len()), (SearchState::Complete, 2));
}

fn problem(need: Need) -> Report {
    Report {
        stage: Stage::Done,
        problem: Some(need),
        ..Report::default()
    }
}

fn state(page: &SearchPage) -> (SourceRunState, String) {
    let source = &page.sources[0];
    (source.status, source.message.clone().unwrap_or_default())
}

#[tokio::test]
async fn a_device_that_is_off_says_so() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    ready(&t.engine, &ana, "Sala").await;
    t.clock.advance(time::Duration::seconds(3_600));
    assert!(!t.engine.devices_of(&ana)[0].online);
    let run = search(&t.engine, &ana, "chá").await;
    let (status, message) = state(&ended(&t.engine, &ana, &run).await);
    assert_eq!(status, SourceRunState::UpstreamUnavailable);
    assert!(message.contains("Sala"));
}

#[tokio::test]
async fn a_challenge_or_a_sign_in_stops_the_store_until_the_person_comes_back() {
    for (need, status) in [
        (Need::Challenge, SourceRunState::ChallengeRequired),
        (Need::SignedOut, SourceRunState::AuthRequired),
        (Need::UnknownScreen, SourceRunState::SelectorDrift),
    ] {
        let t = shop(false).await;
        let ana = common::principal("ana");
        let sala = ready(&t.engine, &ana, "Sala").await;
        let mesa = ready(&t.engine, &ana, "Mesa").await;
        let watch = t
            .engine
            .create_watch(
                &ana,
                NewWatch {
                    kind: WatchKind::Query,
                    listing_id: None,
                    query: Some(request("café")),
                    rule: WatchRule::NewResults {
                        notify_existing: false,
                    },
                    interval_seconds: Some(3600),
                },
            )
            .await
            .unwrap();
        assert_eq!(watch.state, WatchState::Active);
        let run = search(&t.engine, &ana, "café").await;
        let other = search(&t.engine, &ana, "lâmpada").await;
        let job = work(&t.engine, &sala).await.unwrap();
        let second = work(&t.engine, &mesa).await.unwrap();
        t.engine
            .device_report(&sala.token, &job.id, problem(need))
            .await
            .unwrap();
        let page = ended(&t.engine, &ana, &run).await;
        assert_eq!(page.status, SearchState::Failed);
        assert_eq!(state(&page).0, status);
        // The other device has the same account: it stops as well.
        ended(&t.engine, &ana, &other).await;
        let begun = read(vec![offer(0, "Lâmpada", 990)], Stage::Reading);
        let reply = t
            .engine
            .device_report(&mesa.token, &second.id, begun)
            .await
            .unwrap();
        assert!(!reply.go_on);
        let devices = t.engine.devices_of(&ana);
        assert_eq!(
            (devices[0].apps[0].need, devices[1].apps[0].need),
            (Some(need), None),
            "the person is told where to look"
        );

        // Neither time nor a new start of the shop ends it.
        t.clock.advance(time::Duration::days(10));
        let engine = common::restart_with_fixtures(&t.shop, t.fixtures.clone()).await;
        arrive(&engine, &sala).await;
        arrive(&engine, &mesa).await;
        let run = search(&engine, &ana, "chá").await;
        assert_eq!(state(&ended(&engine, &ana, &run).await).0, status);
        assert_eq!(work_now(&engine, &sala).await, None);
        assert_eq!(work_now(&engine, &mesa).await, None);
        let stores = engine.device_stores(&ana);
        assert_eq!(stores[0].stopped_on.as_deref(), Some("Sala"));
        assert_eq!(
            engine.get_watch(&ana, &watch.id).await.unwrap().state,
            WatchState::Paused,
            "the monitors of the stopped store are paused"
        );

        let bia = common::principal("bia");
        assert!(!engine.resume_store(&bia, &store()).await.unwrap());
        assert!(engine.resume_store(&ana, &store()).await.unwrap());
        search(&engine, &ana, "chá").await;
        assert!(work(&engine, &sala).await.is_some());
    }
}

#[tokio::test]
async fn no_store_is_read_before_the_yes_nor_after_it_is_taken_back() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = pair(&t.engine, &ana, "Sala").await;
    let read_on = common::TERMS[0].read_on;
    let early = t.engine.allow_store(&ana, &store(), read_on).await;
    assert!(early.is_err(), "no device of hers reads it yet");
    arrive(&t.engine, &device).await;

    // Paired and ready, and still off.
    assert_eq!(t.engine.device_stores(&ana)[0].consent, None);
    assert_eq!(t.engine.android_reachable(&ana, &store()), None);
    let run = search(&t.engine, &ana, "café").await;
    let page = ended(&t.engine, &ana, &run).await;
    assert_eq!(state(&page).0, SourceRunState::PolicyBlocked);
    assert_eq!(work_now(&t.engine, &device).await, None);

    let other_terms = t.engine.allow_store(&ana, &store(), "2025-01-01").await;
    assert_eq!(other_terms.unwrap_err().code(), ErrorCode::Conflict);
    let bia = common::principal("bia");
    assert!(t.engine.allow_store(&bia, &store(), read_on).await.is_err());
    t.engine.allow_store(&ana, &store(), read_on).await.unwrap();
    let given = t.engine.device_stores(&ana)[0].consent.clone().unwrap();
    assert_eq!(given.given_at, t.clock.now());
    assert_eq!(t.engine.android_reachable(&bia, &store()), None);

    // The day is kept over a new start of the shop.
    t.clock.advance(time::Duration::seconds(30));
    let engine = common::restart_with_fixtures(&t.shop, t.fixtures.clone()).await;
    assert_eq!(engine.device_stores(&ana)[0].consent, Some(given.clone()));

    let run = search(&engine, &ana, "café").await;
    let job = work(&engine, &device).await.unwrap();
    assert!(engine.withdraw_store(&ana, &store()).await.unwrap());
    let begun = read(vec![offer(0, "Café um", 6_790)], Stage::Reading);
    let reply = engine
        .device_report(&device.token, &job.id, begun)
        .await
        .unwrap();
    assert!(!reply.go_on, "what was being read stops");
    let page = ended(&engine, &ana, &run).await;
    assert_eq!(state(&page).0, SourceRunState::PolicyBlocked);
    assert_eq!(engine.device_stores(&ana)[0].consent, None);
    let said: Vec<_> = engine
        .list_audit(&ana, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.operation)
        .collect();
    assert!(said.contains(&"device.allow".into()) && said.contains(&"device.withdraw".into()));

    // A yes to terms that were read again since does not hold.
    let old = shopper_domain::device_terms::StoreConsent {
        terms_read_on: "2025-01-01".into(),
        ..given
    };
    t.repo.put_consent(&old).await.unwrap();
    let engine = common::restart_with_fixtures(&t.shop, t.fixtures.clone()).await;
    assert_eq!(engine.android_reachable(&ana, &store()), None);
}

#[tokio::test]
async fn a_device_works_for_a_person_and_never_for_a_tool_or_a_monitor() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    let run = t.engine.start_search(&ana, request("café")).await.unwrap();
    let (status, message) = state(&ended(&t.engine, &ana, &run).await);
    assert_eq!(status, SourceRunState::PolicyBlocked);
    assert!(message.contains("quando a pessoa mesma busca"));
    assert!(t
        .engine
        .tagged_sources(&ana, &[store()], &[])
        .await
        .unwrap()
        .is_empty());

    let watch = t
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(request("café")),
                rule: WatchRule::NewResults {
                    notify_existing: false,
                },
                interval_seconds: Some(3600),
            },
        )
        .await;
    if let Ok(watch) = watch {
        let _ = t.engine.run_watch_now(&ana, &watch.id).await;
    }
    assert_eq!(work_now(&t.engine, &device).await, None);
}

#[tokio::test]
async fn a_page_opened_before_the_yes_is_not_the_answer_after_it() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
    let before = t.engine.open_search(&ana, "snes").await.unwrap();
    ended(&t.engine, &ana, &before).await;
    let read_on = common::TERMS[0].read_on;
    t.engine.allow_store(&ana, &store(), read_on).await.unwrap();
    let after = t.engine.open_search(&ana, "snes").await.unwrap();
    assert_ne!(before.id, after.id);
    assert!(work(&t.engine, &device).await.is_some());
    let again = t.engine.open_search(&ana, "snes").await.unwrap();
    assert_eq!(after.id, again.id);
}

#[tokio::test]
async fn a_store_with_a_way_of_its_own_uses_it_while_the_device_is_off() {
    let t = shop(true).await;
    let ana = common::principal("ana");
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
    t.clock.advance(time::Duration::seconds(3_600));
    let run = search(&t.engine, &ana, "snes original").await;
    let page = ended(&t.engine, &ana, &run).await;
    assert_eq!(page.sources[0].status, SourceRunState::Ok);
}

#[tokio::test]
async fn another_device_takes_the_search_that_one_cannot_do() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let sala = pair(&t.engine, &ana, "Sala").await;
    let mesa = ready(&t.engine, &ana, "Mesa").await;
    arrive(&t.engine, &mesa).await;
    let run = search(&t.engine, &ana, "café").await;
    let job = work(&t.engine, &sala).await.unwrap();
    t.engine
        .device_report(&sala.token, &job.id, problem(Need::AppCloses))
        .await
        .unwrap();
    let job = work(&t.engine, &mesa).await.unwrap();
    let done = read(vec![offer(0, "Café um", 6_790)], Stage::Done);
    t.engine
        .device_report(&mesa.token, &job.id, done)
        .await
        .unwrap();
    assert_eq!(ended(&t.engine, &ana, &run).await.items.len(), 1);
}

#[tokio::test]
async fn a_list_without_offers_is_empty_only_when_the_application_says_so() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    for (words, empty, expected) in [
        ("nada", true, SourceRunState::Ok),
        ("mudou", false, SourceRunState::SelectorDrift),
    ] {
        let run = search(&t.engine, &ana, words).await;
        let job = work(&t.engine, &device).await.unwrap();
        let report = Report {
            stage: Stage::Done,
            empty,
            ..Report::default()
        };
        t.engine
            .device_report(&device.token, &job.id, report)
            .await
            .unwrap();
        let page = ended(&t.engine, &ana, &run).await;
        assert_eq!(page.sources[0].status, expected, "{words}");
    }
}

/// Two people, two devices of one of them and ten searches at once: each goes
/// once to a device, and what it brings goes to its own search and person.
#[tokio::test]
async fn ten_searches_in_two_devices_do_not_mix() {
    let t = shop(false).await;
    let (ana, bia) = (common::principal("ana"), common::principal("bia"));
    let sala = ready(&t.engine, &ana, "Sala").await;
    let mesa = ready(&t.engine, &ana, "Mesa").await;
    let hers = ready(&t.engine, &bia, "Quarto").await;
    let mut runs = Vec::new();
    for n in 0..10 {
        runs.push(search(&t.engine, &ana, &format!("busca {n}")).await);
    }
    let same_words = search(&t.engine, &bia, "busca 0").await;

    let serve = |device: Paired, owner: &'static str| {
        let engine = Arc::clone(&t.engine);
        tokio::spawn(async move {
            let mut done = Vec::new();
            while let Some(job) = work(&engine, &device).await {
                let Task::Search { words, .. } = &job.task else {
                    panic!("only searches were asked");
                };
                let number: i64 = words.rsplit(' ').next().unwrap().parse().unwrap();
                let title = format!("Produto de {owner} para {words}");
                let report = read(vec![offer(0, &title, 1_000 + number)], Stage::Done);
                engine
                    .device_report(&device.token, &job.id, report)
                    .await
                    .unwrap();
                done.push(words.clone());
            }
            done
        })
    };
    let (sala, mesa, hers) = (serve(sala, "ana"), serve(mesa, "ana"), serve(hers, "bia"));
    for (n, run) in runs.iter().enumerate() {
        let page = ended(&t.engine, &ana, run).await;
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].title,
            format!("Produto de ana para busca {n}")
        );
        let price = page.items[0].price.as_ref().unwrap().minor_units();
        assert_eq!(price, 1_000 + n as i64);
    }
    let page = ended(&t.engine, &bia, &same_words).await;
    assert_eq!(page.items[0].title, "Produto de bia para busca 0");
    let (sala, mesa) = (sala.await.unwrap(), mesa.await.unwrap());
    assert_eq!(hers.await.unwrap(), ["busca 0"]);
    let mut all = [sala, mesa].concat();
    all.sort();
    let each: Vec<String> = (0..10).map(|n| format!("busca {n}")).collect();
    assert_eq!(all, each, "each search went once to one device");
}

#[tokio::test]
async fn one_code_asked_by_two_programs_at_once_pairs_one() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let request = PairRequest {
        protocol: PROTOCOL,
        code: t.engine.new_pairing_code(&ana).unwrap().code,
        name: "Sala".into(),
    };
    let (one, other) = tokio::join!(
        t.engine.pair_device(&request),
        t.engine.pair_device(&request)
    );
    assert!(one.is_ok() != other.is_ok());
    assert_eq!(t.engine.devices_of(&ana).len(), 1);

    // A code left on the screen is worth nothing after ten minutes.
    let late = PairRequest {
        code: t.engine.new_pairing_code(&ana).unwrap().code,
        ..request
    };
    t.clock.advance(time::Duration::seconds(601));
    assert!(t.engine.pair_device(&late).await.is_err());
}

/// The device meets a verification in the same moment the person takes the yes
/// back: the yes does not return with the stop, not even after a restart.
#[tokio::test]
async fn a_yes_taken_back_does_not_return_with_a_stop() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    ready(&t.engine, &ana, "Sala").await;
    let mut given = t.engine.device_stores(&ana)[0].consent.clone().unwrap();
    assert!(t.engine.withdraw_store(&ana, &store()).await.unwrap());
    given.stop = Some(shopper_domain::device_terms::Stop {
        need: Need::Challenge,
        device_id: t.engine.devices_of(&ana)[0].id.clone(),
        at: t.engine.now(),
    });
    assert!(!t.repo.set_consent_stop(&given).await.unwrap());
    assert!(t.repo.all_consents().await.unwrap().is_empty());
    assert!(!t.engine.resume_store(&ana, &store()).await.unwrap());
}

/// An application cannot say which list it shows for words without a letter,
/// and the store would stop for a screen that is only strange.
#[tokio::test]
async fn words_without_a_letter_do_not_reach_the_device() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    for words in ["!!!", "'; --"] {
        let run = search(&t.engine, &ana, words).await;
        let page = ended(&t.engine, &ana, &run).await;
        assert!(state(&page).1.contains("letra"), "{:?}", state(&page));
        assert_eq!(work_now(&t.engine, &device).await, None);
    }
}

/// The Android restarts in the middle of a search: its program says so, and
/// the same search goes on when it is back.
#[tokio::test]
async fn an_android_that_restarts_goes_on_with_its_search() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = ready(&t.engine, &ana, "Sala").await;
    let run = search(&t.engine, &ana, "café").await;
    let first = work(&t.engine, &device).await.unwrap();
    let begun = read(vec![offer(0, "Café um", 6_790)], Stage::Reading);
    t.engine
        .device_report(&device.token, &first.id, begun)
        .await
        .unwrap();
    let down = Duration::from_millis(80);
    let away = t
        .engine
        .device_turn(&device.token, turn(Some(Need::Unplugged), None));
    assert!(tokio::time::timeout(down, away).await.is_err(), "no work");
    assert_eq!(t.engine.devices_of(&ana)[0].need, Some(Need::Unplugged));

    let again = work(&t.engine, &device).await.unwrap();
    assert_eq!(again.id, first.id);
    let whole = read(
        vec![offer(4, "Café um", 6_790), offer(5, "Café dois", 7_404)],
        Stage::Done,
    );
    t.engine
        .device_report(&device.token, &again.id, whole)
        .await
        .unwrap();
    assert_eq!(ended(&t.engine, &ana, &run).await.items.len(), 2);
}
