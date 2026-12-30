//! What a person reads when stores answer something else than was asked, when
//! they answer nothing, and when many of them fail together.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::principal;
use shopper_domain::auth::Principal;
use shopper_domain::facets::Refinement;
use shopper_domain::matching::WordMatch;
use shopper_domain::search::{exclusion, SearchState, SortOrder, SourceRunState};
use shopper_domain::source::{
    ReadContext, ResolvedNativeKey, SourceAdapter, SourceDescriptor, SourceHealth, SourcePage,
    SourceQuery, SourceRegistry,
};
use shopper_domain::watch::{NewWatch, WatchKind, WatchRule};
use shopper_domain::{ErrorCode, ListingDraft, SourceError, SourceId, ValidatedUrl};
use shopper_engine::storefront::Results;
use shopper_engine::{Engine, EngineConfig, FixedClock};
use shopper_store::SqliteStore;

type Answer = Result<Vec<&'static str>, ErrorCode>;

struct Shelf {
    descriptor: SourceDescriptor,
    answer: Mutex<Answer>,
}

#[async_trait]
impl SourceAdapter for Shelf {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }

    async fn search(&self, _: &ReadContext, _: &SourceQuery) -> Result<SourcePage, SourceError> {
        let id = &self.descriptor.id;
        let listings = match &*self.answer.lock().unwrap() {
            Ok(titles) => titles
                .iter()
                .enumerate()
                .map(|(at, title)| {
                    serde_json::from_value::<ListingDraft>(serde_json::json!({
                        "native_id": format!("{id}-{}", title.len() * 100 + at),
                        "title": title,
                        "url": format!("https://{id}.example.invalid/item/{at}"),
                        "price": { "currency": "BRL", "minor_units": 10_000 + 100 * at },
                        "price_kind": "fixed",
                    }))
                    .unwrap()
                })
                .collect(),
            Err(code) => return Err(SourceError::new(*code, "it did not answer")),
        };
        Ok(SourcePage {
            listings,
            next_page: None,
            valid_empty: true,
            total_reported: None,
            extractor_version: "test@1".into(),
            rejected: 0,
        })
    }

    async fn get_listing(&self, _: &ReadContext, _: &str) -> Result<ListingDraft, SourceError> {
        Err(SourceError::new(ErrorCode::UnsupportedOperation, "no"))
    }

    async fn resolve_url(
        &self,
        _: &ReadContext,
        _: &ValidatedUrl,
    ) -> Result<ResolvedNativeKey, SourceError> {
        Err(SourceError::new(ErrorCode::UnsupportedOperation, "no"))
    }

    async fn probe(&self, _: &ReadContext) -> Result<SourceHealth, SourceError> {
        Err(SourceError::new(ErrorCode::UnsupportedOperation, "no"))
    }
}

struct Street(Vec<Arc<Shelf>>);

impl SourceRegistry for Street {
    fn descriptors(&self) -> Vec<SourceDescriptor> {
        self.0.iter().map(|s| s.descriptor.clone()).collect()
    }
    fn descriptor(&self, id: &SourceId) -> Option<SourceDescriptor> {
        self.descriptors().into_iter().find(|d| d.id == *id)
    }
    fn adapter(&self, id: &SourceId) -> Option<Arc<dyn SourceAdapter>> {
        let shelf = self.0.iter().find(|s| s.descriptor.id == *id)?;
        Some(shelf.clone())
    }
    fn is_fixture(&self, _: &SourceId) -> bool {
        false
    }
}

struct Town {
    engine: Arc<Engine>,
    stores: Vec<Arc<Shelf>>,
    clock: Arc<FixedClock>,
    _dir: tempfile::TempDir,
}

async fn town(answers: Vec<Answer>) -> Town {
    let model = common::build_registry(&common::repo_fixtures())
        .descriptor(&SourceId::parse("loja-exemplo").unwrap())
        .unwrap();
    let stores: Vec<Arc<Shelf>> = answers
        .into_iter()
        .enumerate()
        .map(|(at, answer)| {
            Arc::new(Shelf {
                descriptor: SourceDescriptor {
                    id: SourceId::parse(format!("loja-{at}")).unwrap(),
                    name: format!("Loja {at}"),
                    ..model.clone()
                },
                answer: Mutex::new(answer),
            })
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(SqliteStore::open(&dir.path().join("s.db")).await.unwrap());
    let clock = Arc::new(FixedClock::new(
        time::macros::datetime!(2026-12-27 15:00 UTC),
    ));
    let engine = Engine::new(
        repo,
        Arc::new(Street(stores.clone())),
        clock.clone(),
        EngineConfig::default(),
    )
    .await
    .unwrap();
    Town {
        engine,
        stores,
        clock,
        _dir: dir,
    }
}

async fn look(town: &Town, who: &Principal, words: &str, part_of_words: bool) -> Results {
    let run = town.engine.open_search(who, words).await.unwrap();
    town.engine
        .wait_for_search(&run.id, Duration::from_secs(10))
        .await
        .unwrap();
    let refinement = Refinement {
        part_of_words,
        ..Default::default()
    };
    town.engine
        .results(who, &run, &refinement, SortOrder::Relevance, 1)
        .await
        .unwrap()
}

fn titles(results: &Results) -> Vec<&str> {
    results
        .cards
        .iter()
        .map(|product| product.best.title.as_str())
        .collect()
}

#[tokio::test]
async fn what_has_nothing_to_do_with_the_words_is_left_out_and_counted() {
    let town = town(vec![
        Ok(vec!["Ração para cães 15kg", "Trissulfin Sid 1600mg"]),
        Ok(vec!["SSD Alfa 1TB", "SSD Alfa 240GB", "SSD Beta 1 TB"]),
        Ok(vec!["PC Gamer i7 16GB com SSD 1TB"]),
    ])
    .await;
    let ana = principal("ana");
    let shown = look(&town, &ana, "ssd 1tb", false).await;
    assert_eq!(
        titles(&shown),
        [
            "SSD Alfa 1TB",
            "SSD Beta 1 TB",
            "PC Gamer i7 16GB com SSD 1TB"
        ]
    );
    assert_eq!(shown.words, WordMatch::All);
    assert_eq!((shown.collected, shown.part_of_words), (3, 1));
    let left_out = shown.status.excluded.get(exclusion::OTHER_WORDS);
    assert_eq!(left_out, Some(&2));
    // A store that had none of it says so, instead of counting dog food.
    let counts: Vec<u32> = shown.status.sources.iter().map(|s| s.count).collect();
    assert_eq!(counts, [0, 3, 1]);

    // The ones with part of the words are one touch away, after the others.
    let more = look(&town, &ana, "ssd 1tb", true).await;
    assert_eq!(more.collected, 4);
    assert_eq!(titles(&more)[3], "SSD Alfa 240GB");
}

#[tokio::test]
async fn words_written_in_another_way_do_not_leave_an_empty_page() {
    let town = town(vec![
        Ok(vec!["Geladeira Consul 340L"]),
        Ok(vec!["Geladeira Brastemp 375L"]),
    ])
    .await;
    let ana = principal("ana");
    let shown = look(&town, &ana, "jeladera", false).await;
    assert_eq!(shown.words, WordMatch::None);
    assert_eq!(shown.total, 2);
    assert!(shown.status.excluded.is_empty());
    assert!(shown.status.sources.iter().all(|s| s.count == 1));
}

#[tokio::test]
async fn ten_stores_down_at_once_take_nothing_from_the_others() {
    let codes = [
        ErrorCode::UpstreamTimeout,
        ErrorCode::UpstreamUnavailable,
        ErrorCode::RateLimited,
        ErrorCode::ChallengeRequired,
        ErrorCode::SelectorDrift,
    ];
    let mut answers: Vec<Answer> = (0..10).map(|n| Err(codes[n % codes.len()])).collect();
    answers.push(Ok(vec!["Tênis de corrida Alfa"]));
    answers.push(Ok(vec!["Tênis corrida Beta"]));
    let town = town(answers).await;
    let ana = principal("ana");
    let shown = look(&town, &ana, "tenis corrida", false).await;
    assert_eq!(shown.status.status, SearchState::Partial);
    assert_eq!(shown.total, 2);
    let failed: Vec<_> = shown
        .status
        .sources
        .iter()
        .filter(|s| s.status != SourceRunState::Ok)
        .collect();
    assert_eq!(failed.len(), 10);
    assert!(failed.iter().all(|s| s.error_code.is_some()));

    // All of them down is a failure with its reasons, never "nothing found".
    for store in &town.stores {
        *store.answer.lock().unwrap() = Err(ErrorCode::UpstreamUnavailable);
    }
    let shown = look(&town, &ana, "tenis de corrida feminino", false).await;
    assert_eq!(shown.status.status, SearchState::Failed);
    assert_eq!(shown.status.sources.len(), 12);
}

#[tokio::test]
async fn a_server_cut_off_from_the_network_does_not_leave_the_stores_alone_after_it() {
    let down = || Err(ErrorCode::UpstreamUnavailable);
    let town = town(vec![down(), down(), down(), down()]).await;
    let ana = principal("ana");
    for words in ["snes um", "snes dois", "snes tres", "snes quatro"] {
        let shown = look(&town, &ana, words, false).await;
        assert_eq!(shown.status.status, SearchState::Failed);
    }
    for store in &town.stores {
        *store.answer.lock().unwrap() = Ok(vec!["SNES cinco"]);
    }
    let shown = look(&town, &ana, "snes cinco", false).await;
    assert_eq!(shown.status.status, SearchState::Complete);

    // One that fails while the others answer is left alone for a while.
    *town.stores[0].answer.lock().unwrap() = down();
    for words in ["snes seis", "snes sete", "snes oito"] {
        look(&town, &ana, words, false).await;
    }
    *town.stores[0].answer.lock().unwrap() = Ok(vec!["SNES nove"]);
    let shown = look(&town, &ana, "snes nove", false).await;
    assert_eq!(shown.status.status, SearchState::Partial);
    let paused = |s: &&shopper_domain::search::SourceStatus| s.was_left_alone();
    assert_eq!(shown.status.sources.iter().filter(paused).count(), 1);
}

#[tokio::test]
async fn a_monitor_tells_only_of_what_has_all_the_words() {
    let town = town(vec![Ok(vec!["SSD Alfa 1TB"])]).await;
    let ana = principal("ana");
    let watch = town
        .engine
        .create_watch(
            &ana,
            NewWatch {
                kind: WatchKind::Query,
                listing_id: None,
                query: Some(shopper_domain::search::SearchRequest {
                    query: "ssd 1tb".into(),
                    ..Default::default()
                }),
                rule: WatchRule::NewResults {
                    notify_existing: false,
                },
                interval_seconds: Some(3600),
            },
        )
        .await
        .unwrap();
    let run = || town.engine.run_watch_now(&ana, &watch.id);
    assert!(run().await.unwrap().is_empty());
    *town.stores[0].answer.lock().unwrap() = Ok(vec![
        "SSD Alfa 1TB",
        "Biscoito para cães",
        "SSD Alfa 240 GB",
        "SSD Gama Pro 1 TB",
    ]);
    town.clock.advance(time::Duration::hours(1));
    let told = run().await.unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    let alerts = town.engine.list_alerts(&ana, false, 10).await.unwrap();
    let listing = alerts[0].card.as_ref().unwrap();
    assert_eq!(listing.title, "SSD Gama Pro 1 TB");
}
