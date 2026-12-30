//! The program of a device against the whole daemon, over HTTP: the way it
//! pairs, takes work, tells what it read and is taken away.

use std::path::Path;

use shopper_device::shop::{Removed, Shop};
use shopper_domain::auth::Principal;
use shopper_domain::devices::{AppState, Report, Stage, Task, Turn, PROTOCOL};
use shopper_domain::search::SearchRequest;
use shopper_domain::{PersonId, SourceId};
use shopper_engine::devices::Asker;
use shopperd::ServeConfig;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_program_calls_the_shop_and_the_shop_never_calls_it() {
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

    let stranger = Shop::new(&base, "", None).unwrap();
    assert!(stranger.pair("ERRADO12", "Sala").await.is_err());
    let code = running.engine.new_pairing_code(&ana).unwrap().code;
    let paired = stranger.pair(&code, "Sala").await.unwrap();
    let shop = Shop::new(&base, &paired.token, None).unwrap();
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
    while running
        .engine
        .allow_store(&ana, &store, "2026-12-30")
        .await
        .is_err()
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let run = running
        .engine
        .search_as(
            &ana,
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
    let state = running
        .engine
        .wait_for_search(&run.id, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(state.is_terminal());

    running
        .engine
        .remove_device(&ana, &paired.device_id)
        .await
        .unwrap();
    let gone = shop.turn(&turn).await.unwrap_err();
    assert!(gone.is::<Removed>(), "{gone:#}");
}
