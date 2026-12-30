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
use shopper_domain::search::{SearchPage, SearchRequest, SearchRun, SearchState, SourceRunState};
use shopper_domain::{Currency, ErrorCode, Money, PriceKind, SourceId};
use shopper_engine::devices::LinkOutcome;
use shopper_engine::Engine;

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
        .start_search(
            person,
            SearchRequest {
                query: words.into(),
                sources: vec![SourceId::parse(STORE).unwrap()],
                ..Default::default()
            },
        )
        .await
        .unwrap()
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
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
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
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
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
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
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
    let mesa = pair(&t.engine, &ana, "Mesa").await;
    arrive(&t.engine, &sala).await;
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

#[tokio::test]
async fn a_device_that_is_off_or_needs_someone_says_so() {
    let t = shop(false).await;
    let ana = common::principal("ana");
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
    let state = |page: &SearchPage| (page.sources[0].status, page.sources[0].message.clone());

    let run = search(&t.engine, &ana, "café").await;
    let job = work(&t.engine, &device).await.unwrap();
    let challenged = Report {
        stage: Stage::Done,
        problem: Some(Need::Challenge),
        ..Report::default()
    };
    t.engine
        .device_report(&device.token, &job.id, challenged)
        .await
        .unwrap();
    let page = ended(&t.engine, &ana, &run).await;
    assert_eq!(page.status, SearchState::Failed);
    assert_eq!(state(&page).0, SourceRunState::ChallengeRequired);
    assert_eq!(
        t.engine.devices_of(&ana)[0].apps[0].need,
        Some(Need::Challenge)
    );
    // It is not asked again while the verification waits for the person.
    let run = search(&t.engine, &ana, "chá").await;
    let page = ended(&t.engine, &ana, &run).await;
    assert_eq!(state(&page).0, SourceRunState::ChallengeRequired);

    t.clock.advance(time::Duration::seconds(3_600));
    assert!(!t.engine.devices_of(&ana)[0].online);
    let run = search(&t.engine, &ana, "chá").await;
    let page = ended(&t.engine, &ana, &run).await;
    assert_eq!(state(&page).0, SourceRunState::UpstreamUnavailable);
    assert!(state(&page).1.unwrap().contains("Sala"));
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
    let mesa = pair(&t.engine, &ana, "Mesa").await;
    arrive(&t.engine, &sala).await;
    arrive(&t.engine, &mesa).await;
    let run = search(&t.engine, &ana, "café").await;
    let job = work(&t.engine, &sala).await.unwrap();
    let out = Report {
        stage: Stage::Done,
        problem: Some(Need::SignedOut),
        ..Report::default()
    };
    t.engine
        .device_report(&sala.token, &job.id, out)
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
    let device = pair(&t.engine, &ana, "Sala").await;
    arrive(&t.engine, &device).await;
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
