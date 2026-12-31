//! The program on a real Android, with a page of an invented shop in the place
//! of an application, and no account of anyone. Asked for by name, with an
//! emulator running: `cargo test -p shopper-device --test emulador -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use shopper_device::adb::{Adb, Android};
use shopper_device::apps::App;
use shopper_device::proof::{read_folder, sheet};
use shopper_device::screen::{Screen, Trouble};
use shopper_device::visit::{Reader, Visit};
use shopper_domain::devices::{Need, ReadOffer, Report, ReportReply, Stage, Task};
use shopper_domain::{Money, PriceKind};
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

/// Keeps the tree and the picture of each screen of a list, so that a person
/// can compare them.
struct Filmed<'a> {
    adb: &'a Adb,
    app: App,
    folder: PathBuf,
    number: AtomicUsize,
    /// How many times the program was told that there is no network.
    offline: AtomicUsize,
}

impl<'a> Filmed<'a> {
    fn new(adb: &'a Adb, folder: PathBuf) -> Self {
        std::fs::create_dir_all(&folder).unwrap();
        Self {
            adb,
            app: invented(),
            folder,
            number: AtomicUsize::new(0),
            offline: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Android for Filmed<'_> {
    async fn applications(&self) -> anyhow::Result<Result<Vec<String>, Need>> {
        self.adb.applications().await
    }
    async fn wake(&self) -> anyhow::Result<bool> {
        self.adb.wake().await
    }
    async fn locked(&self) -> anyhow::Result<bool> {
        self.adb.locked().await
    }
    async fn online(&self) -> anyhow::Result<bool> {
        let online = self.adb.online().await?;
        if !online {
            self.offline.fetch_add(1, Ordering::Relaxed);
        }
        Ok(online)
    }
    async fn open(&self, address: &str, package: &str) -> anyhow::Result<()> {
        self.adb.open(address, package).await
    }
    async fn process(&self, package: &str) -> anyhow::Result<Option<String>> {
        self.adb.process(package).await
    }
    async fn screen(&self) -> anyhow::Result<Option<Screen>> {
        let tree = self.adb.tree().await?.unwrap_or_default();
        let screen = Screen::parse(&tree);
        if screen
            .as_ref()
            .is_some_and(|screen| !self.app.cards(screen).is_empty())
        {
            let number = self.number.fetch_add(1, Ordering::Relaxed);
            let name = |kind: &str| self.folder.join(format!("tela-{number:02}.{kind}"));
            self.adb.shot().await?.save(name("png"))?;
            std::fs::write(name("xml"), &tree)?;
        }
        Ok(screen)
    }
    async fn shot(&self) -> anyhow::Result<image::DynamicImage> {
        self.adb.shot().await
    }
    async fn tap(&self, at: (i32, i32)) -> anyhow::Result<()> {
        self.adb.tap(at).await
    }
    async fn swipe_up(&self, x: i32, from: i32, to: i32) -> anyhow::Result<()> {
        self.adb.swipe_up(x, from, to).await
    }
    async fn back(&self) -> anyhow::Result<()> {
        self.adb.back().await
    }
    async fn pause(&self, time: Duration) {
        self.adb.pause(time).await;
    }
}

/// Not `App::parse`: a shop outside a test is reached only by https.
fn invented() -> App {
    serde_yaml_ng::from_str(include_str!("emulador/loja.yaml")).unwrap()
}

/// What the page writes for each product.
fn price_of(number: i64) -> i64 {
    match number {
        1..=10 => 10_000 + number * 1_111,
        _ => number * number * 977,
    }
}

/// Every amount of an offer against what the page wrote; its number.
fn check(offer: &ReadOffer) -> i64 {
    let number: i64 = offer.title.split(' ').nth(3).unwrap().parse().unwrap();
    let price = price_of(number);
    let units = |money: &Option<Money>| money.as_ref().map(Money::minor_units);
    assert_eq!(units(&offer.price), Some(price), "{}", offer.title);
    let before = (number % 2 == 1).then_some(price + 5_000);
    assert_eq!(units(&offer.before), before, "{}", offer.title);
    let plan = offer
        .installments
        .as_ref()
        .map(|plan| plan.amount.minor_units());
    let each = (number % 3 != 0).then_some((price + 5) / 10);
    assert_eq!(plan, each, "{}", offer.title);
    assert_eq!(offer.sponsored, number % 5 == 1, "{}", offer.title);
    let pix = number > 10 && number % 6 == 0;
    assert_eq!(offer.price_kind == PriceKind::Pix, pix, "{}", offer.title);
    number
}

async fn search(
    android: &dyn Android,
    words: &str,
    links: u8,
) -> (Result<(), Trouble>, Vec<Report>) {
    let app = invented();
    let told = Told::default();
    let visit = Visit {
        android,
        app: &app,
        reader: &told,
    };
    let task = Task::Search {
        words: words.into(),
        links,
    };
    let outcome = visit.run(&task).await;
    (outcome, told.0.into_inner().unwrap())
}

/// Whether these words come to the screen. Nothing is opened again meanwhile.
async fn comes(android: &Adb, words: &str) -> bool {
    for _ in 0..15 {
        android.pause(Duration::from_secs(2)).await;
        let tree = android.tree().await.unwrap().unwrap_or_default();
        if tree.contains(words) {
            return true;
        }
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an emulator"]
async fn a_whole_list_is_read_on_an_android_without_an_account() {
    let serial = std::env::var("ANDROID_SERIAL").unwrap_or_else(|_| "emulator-5554".into());
    let outcome = tokio::spawn(whole_list(serial.clone())).await;
    if let Err(error) = outcome {
        // Nobody is at this computer: what was in front goes to its log.
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/emulador/tela.sh");
        let told = std::process::Command::new("bash")
            .arg(script)
            .env("ANDROID_SERIAL", serial)
            .status();
        println!("tela.sh: {told:?}");
        std::panic::resume_unwind(error.into_panic());
    }
}

/// Turns one of the networks of the Android, `wifi` or `data`, on or off.
async fn turn(serial: &str, network: &str, state: &str) {
    let done = tokio::process::Command::new("adb")
        .args(["-s", serial, "shell", "svc", network, state])
        .status()
        .await
        .unwrap();
    assert!(done.success(), "svc {network} {state}");
}

async fn whole_list(serial: String) {
    let android = Adb::new("adb", &serial).unwrap();
    assert!(android.applications().await.unwrap().is_ok());

    // The first screen of a clean Android sets up its network, and an
    // application opened over it leaves the Android without one.
    let mut online = false;
    for _ in 0..60 {
        online = android.online().await.unwrap();
        if online {
            break;
        }
        android.pause(Duration::from_secs(2)).await;
    }
    assert!(online, "the Android never had a network");

    // Nobody serves the page yet. Once somebody does, the same address opened
    // again is the page, and not the error the browser had.
    let (app, words) = (invented(), "café em grãos");
    let address = app.search_url(words);
    android.open(&address, &app.package).await.unwrap();
    assert!(comes(&android, "net::ERR_").await, "no error to begin with");
    let cart = page().await;
    android.open(&address, &app.package).await.unwrap();
    assert!(
        comes(&android, "Produto inventado").await,
        "the page never opened"
    );

    // The links are read from the same address, opened a second time.
    let (outcome, reports) = search(&android, words, 2).await;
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
        numbers.push(check(offer));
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

    // Two more lists, each amount beside its picture for a person to compare.
    let results = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/conferir");
    let mut many = 0;
    for words in ["lista 2", "lista 3"] {
        let folder = results.join(words);
        let filmed = Filmed::new(&android, folder.clone());
        let (outcome, reports) = search(&filmed, words, 0).await;
        outcome.unwrap();
        let told: std::collections::BTreeSet<i64> =
            reports.iter().flat_map(|r| &r.offers).map(check).collect();
        many += told.len();
        let seen = read_folder(&filmed.app, &folder).unwrap();
        for one in &seen {
            check(&one.offer);
        }
        std::fs::write(results.join(format!("{words}.html")), sheet(words, &seen)).unwrap();
    }
    assert_eq!(many, 20, "every offer of the two lists");

    // Quotes and the signs of a shell are only words.
    for words in ["d'água \"2,5\" lista 1", "a;reboot $(id) `id` && x | y > z"] {
        let (outcome, reports) = search(&android, words, 0).await;
        outcome.unwrap_or_else(|_| panic!("{words}"));
        assert!(!reports[0].offers.is_empty(), "{words}");
    }

    // The Wi-Fi falls, and no mobile network takes its place: the program sees
    // it, and waits until it is back.
    turn(&serial, "data", "disable").await;
    turn(&serial, "wifi", "disable").await;
    let mut fell = false;
    for _ in 0..20 {
        fell = !android.online().await.unwrap();
        if fell {
            break;
        }
        android.pause(Duration::from_secs(1)).await;
    }
    assert!(fell, "with both turned off the Android still has a network");
    let filmed = Filmed::new(&android, results.join("lista 4"));
    let started = std::time::Instant::now();
    let ((outcome, reports), back) = tokio::join!(search(&filmed, "lista 4", 0), async {
        // Only once the program was told that there is none: turned on before
        // that, it would find a network and have nothing to wait for.
        for _ in 0..60 {
            if filmed.offline.load(Ordering::Relaxed) > 0 {
                break;
            }
            android.pause(Duration::from_millis(500)).await;
        }
        turn(&serial, "wifi", "enable").await;
        for _ in 0..60 {
            if android.online().await.unwrap_or(false) {
                return Some(started.elapsed());
            }
            android.pause(Duration::from_millis(500)).await;
        }
        None
    });
    let waits = filmed.offline.load(Ordering::Relaxed);
    println!(
        "told {waits} times of no network, back after {back:?}, read after {:?}",
        started.elapsed()
    );
    outcome.unwrap();
    assert!(waits > 0, "the program never saw the network missing");
    let read: std::collections::BTreeSet<i64> =
        reports.iter().flat_map(|r| &r.offers).map(check).collect();
    assert!(!read.is_empty());

    let (outcome, reports) = search(&android, "verificação", 2).await;
    assert!(matches!(outcome, Err(Trouble::Need(Need::Challenge))));
    assert!(reports.is_empty());
    assert!(!cart.load(Ordering::Relaxed), "the cart is never touched");
}
