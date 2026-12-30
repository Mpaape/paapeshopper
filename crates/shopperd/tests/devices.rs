//! The program of a device against the whole daemon, over HTTP: the way it
//! pairs, takes work, tells what it read and is taken away.

#[path = "../../shopper-device/tests/recorded/mod.rs"]
mod recorded;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use recorded::Recorded;
use shopper_device::shop::{Removed, Shop};
use shopper_device::work::attend;
use shopper_domain::auth::Principal;
use shopper_domain::devices::{AppState, Report, Stage, Task, Turn, PROTOCOL};
use shopper_domain::search::{SearchRequest, SourceRunState};
use shopper_domain::{PersonId, SourceId};
use shopper_engine::devices::Asker;
use shopperd::ServeConfig;

struct Daemon {
    engine: Arc<shopper_engine::Engine>,
    base: String,
    ana: Principal,
    _dir: tempfile::TempDir,
}

async fn daemon() -> Daemon {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let running = shopperd::build(&ServeConfig {
        db: dir.path().join("shopper.db"),
        bind: "127.0.0.1:0".into(),
        sources_dir: Some(root.join("sources")),
        fixtures_dir: None,
        web_base_url: "https://shopper.example.org".into(),
        admin_token: None,
        worker_interval_ms: 1000,
        paapeos_secret: None,
        master_key: None,
        browser_url: None,
        web: Default::default(),
    })
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = running.app.clone();
    tokio::spawn(async move { axum::serve(listener, shopperd::service(app)).await });
    let ana = Principal {
        person_id: PersonId::parse("ana").unwrap(),
        scopes: shopper_domain::auth::Scope::ALL.to_vec(),
        token_id: None,
    };
    Daemon {
        engine: running.engine,
        base,
        ana,
        _dir: dir,
    }
}

async fn allow(daemon: &Daemon, store: &SourceId) {
    // As soon as the device told which applications it has.
    while daemon
        .engine
        .allow_store(&daemon.ana, store, "2026-12-30")
        .await
        .is_err()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_program_calls_the_shop_and_the_shop_never_calls_it() {
    let daemon = daemon().await;
    let (engine, base, ana) = (&daemon.engine, &daemon.base, &daemon.ana);

    let stranger = Shop::new(base, "", None).unwrap();
    assert!(stranger.pair("ERRADO12", "Sala").await.is_err());
    let code = engine.new_pairing_code(ana).unwrap().code;
    let paired = stranger.pair(&code, "Sala").await.unwrap();
    let shop = Shop::new(base, &paired.token, None).unwrap();
    let store = SourceId::parse("mercado-livre").unwrap();
    let turn = Turn {
        protocol: PROTOCOL,
        need: None,
        apps: vec![AppState {
            app: store.clone(),
            name: "Mercado Livre".into(),
            proven: true,
            need: None,
        }],
    };
    // The device waits for work, and gets it the moment there is some.
    let waiting = tokio::spawn({
        let (shop, turn) = (shop.clone(), turn.clone());
        async move { shop.turn(&turn).await }
    });
    allow(&daemon, &store).await;
    let run = engine
        .search_as(
            ana,
            SearchRequest {
                query: "pão de açúcar".into(),
                sources: vec![store.clone()],
                ..Default::default()
            },
            Asker::Person,
        )
        .await
        .unwrap();
    let work = waiting.await.unwrap().unwrap().work.unwrap();
    assert_eq!(work.app, store);
    assert!(matches!(&work.task, Task::Search { words, .. } if words == "pão de açúcar"));
    let empty = Report {
        stage: Stage::Done,
        empty: true,
        ..Report::default()
    };
    shop.report(&work.id, &empty).await.unwrap();
    let state = engine
        .wait_for_search(&run.id, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(state.is_terminal());

    engine.remove_device(ana, &paired.device_id).await.unwrap();
    let gone = shop.turn(&turn).await.unwrap_err();
    assert!(gone.is::<Removed>(), "{gone:#}");
}

/// Everything between a person who searches and a recorded application.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_goes_to_the_application_and_comes_back_with_its_prices() {
    let daemon = daemon().await;
    let (engine, ana) = (&daemon.engine, &daemon.ana);
    let code = engine.new_pairing_code(ana).unwrap().code;
    let stranger = Shop::new(&daemon.base, "", None).unwrap();
    let paired = stranger.pair(&code, "Sala").await.unwrap();
    let shop = Shop::new(&daemon.base, &paired.token, None).unwrap();
    let screens = ["lista-1", "lista-2", "lista-3", "lista-4"];
    let android = Arc::new(Recorded::new(&[], &screens));
    let program = tokio::spawn({
        let android = Arc::clone(&android);
        async move {
            let apps = shopper_device::apps::shipped().unwrap();
            attend(&shop, android.as_ref(), &apps, "Sala").await
        }
    });
    let store = SourceId::parse("mercado-livre").unwrap();
    let request = |words: &str| SearchRequest {
        query: words.into(),
        sources: vec![store.clone()],
        ..Default::default()
    };
    let search = |words: &str| {
        let request = request(words);
        async move {
            let run = engine.search_as(ana, request, Asker::Person).await.unwrap();
            engine
                .wait_for_search(&run.id, Duration::from_secs(20))
                .await
                .unwrap();
            engine
                .search_page(ana, &run.id, None, Some(100))
                .await
                .unwrap()
        }
    };

    // The device is on and nobody said yes: the application is not opened.
    while engine.device_stores(ana).is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let off = search("luminária de teste").await;
    assert_eq!(off.sources[0].status, SourceRunState::PolicyBlocked);
    assert!(android.opened.lock().unwrap().is_empty());

    allow(&daemon, &store).await;
    let found = search("luminária de teste").await;
    let mut prices: Vec<i64> = found
        .items
        .iter()
        .map(|card| card.price.as_ref().unwrap().minor_units())
        .collect();
    prices.sort_unstable();
    assert_eq!(
        prices,
        [58_900, 87_387, 110_500, 113_000, 123_900, 192_900, 225_300, 305_200]
    );
    assert!(found.items.iter().all(|card| card.image_url.is_some()));
    // The same words again are answered from memory.
    let again = search("Luminária de TESTE").await;
    assert_eq!(again.items.len(), 8);

    // The next search meets a verification, and nothing is opened after it.
    while engine.devices_of(ana)[0].busy.is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let check = r#"<hierarchy><node class="android.widget.TextView" package="com.mercadolibre" text="Confirme que é você" bounds="[0,0][10,10]"/></hierarchy>"#;
    android.before.lock().unwrap().push(check.into());
    let stopped = search("mochila").await;
    assert_eq!(stopped.sources[0].status, SourceRunState::ChallengeRequired);
    let opened = android.opened.lock().unwrap().len();
    let refused = search("teclado").await;
    assert_eq!(refused.sources[0].status, SourceRunState::ChallengeRequired);
    assert_eq!(android.opened.lock().unwrap().len(), opened);

    engine.remove_device(ana, &paired.device_id).await.unwrap();
    let ended = program.await.unwrap().unwrap_err();
    assert!(ended.is::<Removed>(), "{ended:#}");
}
