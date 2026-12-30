//! The program on a real Android, with a page of an invented shop in the place
//! of an application, and no account of anyone. Asked for by name, with an
//! emulator running: `cargo test -p shopper-device --test emulador -- --ignored`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use shopper_device::adb::{Adb, Android};
use shopper_device::apps::App;
use shopper_device::screen::Trouble;
use shopper_device::visit::{Reader, Visit};
use shopper_domain::devices::{Need, ReadOffer, Report, ReportReply, Stage, Task};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serves the page to the emulator, which knows this computer as 10.0.2.2.
/// Tells whether the cart was ever touched.
async fn page() -> Arc<AtomicBool> {
    let cart = Arc::new(AtomicBool::new(false));
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8099").await.unwrap();
    let touched = Arc::clone(&cart);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut asked = vec![0; 4096];
            let size = stream.read(&mut asked).await.unwrap_or(0);
            if asked[..size].starts_with(b"GET /carrinho") {
                touched.store(true, Ordering::Relaxed);
            }
            let body = include_str!("emulador/loja.html");
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    cart
}

#[derive(Default)]
struct Told(Mutex<Vec<Report>>);

#[async_trait]
impl Reader for Told {
    async fn tell(&self, report: Report) -> anyhow::Result<ReportReply> {
        self.0.lock().unwrap().push(report);
        Ok(ReportReply {
            go_on: true,
            known: Vec::new(),
        })
    }
}

async fn search(android: &Adb, words: &str) -> (Result<(), Trouble>, Vec<Report>) {
    // Not `App::parse`: a shop outside a test is reached only by https.
    let app: App = serde_yaml_ng::from_str(include_str!("emulador/loja.yaml")).unwrap();
    let told = Told::default();
    let visit = Visit {
        android,
        app: &app,
        reader: &told,
    };
    let task = Task::Search {
        words: words.into(),
        links: 2,
    };
    let outcome = visit.run(&task).await;
    (outcome, told.0.into_inner().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an emulator"]
async fn a_whole_list_is_read_on_an_android_without_an_account() {
    let cart = page().await;
    let serial = std::env::var("ANDROID_SERIAL").unwrap_or_else(|_| "emulator-5554".into());
    let android = Adb::new("adb", &serial).unwrap();
    assert!(android.applications().await.unwrap().is_ok());

    // An Android just started takes a while to have a network.
    let mut ready = false;
    for _ in 0..30 {
        let (address, browser) = (
            "http://10.0.2.2:8099/?q=espera",
            "org.chromium.webview_shell",
        );
        android.open(address, browser).await.unwrap();
        android.pause(std::time::Duration::from_secs(4)).await;
        let tree = android.tree().await.unwrap().unwrap_or_default();
        ready = tree.contains("Produto inventado");
        if ready {
            break;
        }
    }
    assert!(ready, "the page never opened");

    let (outcome, reports) = search(&android, "café em grãos").await;
    // Enough to see what went wrong on a computer nobody is at.
    for report in &reports {
        let read = report.offers.iter().map(|offer| offer.key);
        println!("{:?} {:?}", report.stage, read.collect::<Vec<_>>());
    }
    if outcome.is_err() {
        println!("{}", android.tree().await.unwrap().unwrap_or_default());
    }
    outcome.unwrap();
    let mut offers: Vec<ReadOffer> = Vec::new();
    for offer in reports.iter().flat_map(|report| &report.offers) {
        offers.retain(|held| held.key != offer.key);
        offers.push(offer.clone());
    }
    let mut numbers = Vec::new();
    for offer in &offers {
        let number: i64 = offer.title.split(' ').nth(3).unwrap().parse().unwrap();
        let price = 10_000 + number * 1_111;
        let units = |money: &Option<shopper_domain::Money>| money.as_ref().map(|m| m.minor_units());
        assert_eq!(units(&offer.price), Some(price), "{}", offer.title);
        let before = (number % 2 == 1).then_some(price + 5_000);
        assert_eq!(units(&offer.before), before, "{}", offer.title);
        assert_eq!(offer.installments.is_some(), number % 3 != 0);
        assert_eq!(offer.sponsored, number % 5 == 1, "{}", offer.title);
        numbers.push(number);
    }
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=10).collect::<Vec<_>>());
    let pictures = offers.iter().filter(|offer| offer.picture.is_some());
    assert!(pictures.count() >= 8, "a picture may be cut on two screens");
    let mut links: Vec<_> = reports.iter().flat_map(|report| &report.links).collect();
    links.sort_by_key(|link| &link.url);
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].url, "https://loja.example.org/p/1");
    assert_eq!(reports.last().unwrap().stage, Stage::Done);

    let (outcome, reports) = search(&android, "verificação").await;
    assert!(matches!(outcome, Err(Trouble::Need(Need::Challenge))));
    assert!(reports.is_empty());
    assert!(!cart.load(Ordering::Relaxed), "the cart is never touched");
}
