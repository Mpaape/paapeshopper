//! A whole piece of work over recorded screens: what is opened, touched and
//! told, and where it stops.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use image::DynamicImage;
use shopper_device::adb::Android;
use shopper_device::apps::shipped;
use shopper_device::screen::{Screen, Trouble};
use shopper_device::visit::{Reader, Visit};
use shopper_domain::devices::{Need, Report, ReportReply, Stage, Task};

fn recorded(name: &str) -> String {
    let path = format!("{}/tests/telas/{name}.xml", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

const OUT: &str = r#"<hierarchy><node class="android.widget.TextView" package="com.mercadolibre" text="Iniciar sessão" bounds="[0,0][10,10]"/></hierarchy>"#;
const CHECK: &str = r#"<hierarchy><node class="android.widget.TextView" package="com.mercadolibre" text="Confirme que é você" bounds="[0,0][10,10]"/></hierarchy>"#;
const HOME: &str = r#"<hierarchy><node class="android.widget.FrameLayout" package="org.example.launcher" bounds="[0,0][10,10]"/></hierarchy>"#;

/// An Android that has these screens, one below the other.
struct Recorded {
    opened: Mutex<Vec<String>>,
    done: Mutex<Vec<String>>,
    /// Shown after the search opens, before the list.
    before: Mutex<Vec<String>>,
    list: Vec<String>,
    at: Mutex<usize>,
    /// The page of an offer and what opens over it.
    over: Mutex<usize>,
    locked: bool,
}

impl Recorded {
    fn new(before: &[&str], list: &[&str]) -> Self {
        Self {
            opened: Mutex::default(),
            done: Mutex::default(),
            before: Mutex::new(before.iter().rev().map(ToString::to_string).collect()),
            list: list.iter().map(|name| recorded(name)).collect(),
            at: Mutex::new(0),
            over: Mutex::new(0),
            locked: false,
        }
    }

    fn did(&self, what: impl Into<String>) {
        self.done.lock().unwrap().push(what.into());
    }
}

#[async_trait]
impl Android for Recorded {
    async fn applications(&self) -> anyhow::Result<Result<Vec<String>, Need>> {
        Ok(Ok(Vec::new()))
    }
    async fn wake(&self) -> anyhow::Result<bool> {
        Ok(self.locked)
    }
    async fn locked(&self) -> anyhow::Result<bool> {
        Ok(self.locked)
    }
    async fn open(&self, address: &str, _: &str) -> anyhow::Result<()> {
        self.opened.lock().unwrap().push(address.to_owned());
        *self.at.lock().unwrap() = 0;
        Ok(())
    }
    async fn process(&self, _: &str) -> anyhow::Result<Option<String>> {
        Ok(Some("1".into()))
    }
    async fn screen(&self) -> anyhow::Result<Option<Screen>> {
        let mut before = self.before.lock().unwrap();
        // The last one stays when there is no list to come.
        let shown = if self.list.is_empty() && before.len() == 1 {
            before[0].clone()
        } else if let Some(shown) = before.pop() {
            shown
        } else {
            match *self.over.lock().unwrap() {
                0 => self.list[*self.at.lock().unwrap()].clone(),
                1 => recorded("oferta"),
                2 => recorded("compartilhar"),
                _ => recorded("endereco"),
            }
        };
        Ok(Screen::parse(&shown))
    }
    async fn shot(&self) -> anyhow::Result<DynamicImage> {
        let mut shot = image::RgbImage::new(1080, 2400);
        for (x, y, pixel) in shot.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x / 5) as u8, (y / 10) as u8, 90]);
        }
        Ok(shot.into())
    }
    async fn tap(&self, (x, y): (i32, i32)) -> anyhow::Result<()> {
        self.did(format!("tap {x} {y}"));
        *self.over.lock().unwrap() += 1;
        Ok(())
    }
    async fn swipe_up(&self, _: i32, from: i32, to: i32) -> anyhow::Result<()> {
        assert!(from > to && from < 2187, "inside the list");
        let mut at = self.at.lock().unwrap();
        *at = (*at + 1).min(self.list.len() - 1);
        Ok(())
    }
    async fn back(&self) -> anyhow::Result<()> {
        self.did("back");
        let mut over = self.over.lock().unwrap();
        // The two sheets close together.
        *over = if *over > 1 { 1 } else { 0 };
        Ok(())
    }
    async fn pause(&self, _: Duration) {}
}

#[derive(Default)]
struct Told {
    reports: Mutex<Vec<Report>>,
    stop_after: Option<usize>,
}

#[async_trait]
impl Reader for Told {
    async fn tell(&self, report: Report) -> anyhow::Result<ReportReply> {
        let mut reports = self.reports.lock().unwrap();
        reports.push(report);
        Ok(ReportReply {
            go_on: self.stop_after.is_none_or(|n| reports.len() < n),
            known: Vec::new(),
        })
    }
}

async fn visit(android: &Recorded, told: &Told, task: Task) -> Result<(), Trouble> {
    let app = shipped().unwrap().remove(0);
    Visit {
        android,
        app: &app,
        reader: told,
        proof: None,
    }
    .run(&task)
    .await
}

fn search(links: u8) -> Task {
    Task::Search {
        words: "luminária de teste".into(),
        links,
    }
}

const LIST: [&str; 4] = ["lista-1", "lista-2", "lista-3", "lista-4"];

#[tokio::test]
async fn the_first_screen_is_told_first_and_the_list_ends_by_itself() {
    let loading = recorded("carregando");
    let android = Recorded::new(&[&loading, HOME], &LIST);
    let told = Told::default();
    visit(&android, &told, search(0)).await.unwrap();
    let reports = told.reports.lock().unwrap();
    assert_eq!(reports[0].offers.len(), 2);
    assert_eq!(reports[0].stage, Stage::Reading);
    assert!(reports[0].offers.iter().all(|o| o.picture.is_none()));
    // Told again with their pictures; each other offer once.
    assert_eq!(reports[1].offers.len(), 2);
    let offers: Vec<_> = reports[1..].iter().flat_map(|r| &r.offers).collect();
    // Of the last two cards the screen shows only the picture: not told.
    assert_eq!(offers.len(), 8);
    assert!(offers.iter().all(|offer| offer.picture.is_some()));
    assert_eq!(reports.last().unwrap().stage, Stage::Done);
    assert_eq!(
        *android.opened.lock().unwrap(),
        ["https://lista.mercadolivre.com.br/lumin%C3%A1ria-de-teste"]
    );
    assert!(
        android.done.lock().unwrap().is_empty(),
        "nothing is touched"
    );
}

#[tokio::test]
async fn a_link_is_read_on_the_offer_itself_and_nothing_else_is_touched() {
    // The recorded page is of an offer of the other list.
    let android = Recorded::new(&[], &["pix-embaixo-1"]);
    let title = {
        let screen = Screen::parse(&recorded("oferta")).unwrap();
        screen
            .nodes
            .iter()
            .find(|node| node.id == "header_component_title")
            .unwrap()
            .text
            .clone()
    };
    let told = Told::default();
    let app = shipped().unwrap().remove(0);
    let list = Screen::parse(&recorded("pix-ao-lado")).unwrap();
    let (_, price, _) = shopper_device::list::touchable(&app, &list)
        .into_iter()
        .find(|(shown, ..)| *shown == title)
        .unwrap();
    let mut shown = recorded("pix-ao-lado");
    let words = shopper_device::list::short(&title);
    shown = shown.replace("fone bluetooth", &words.replace('"', "&quot;"));
    let android = Recorded {
        list: vec![shown],
        ..android
    };
    visit(&android, &told, Task::Link { title, price })
        .await
        .unwrap();
    let reports = told.reports.lock().unwrap();
    let links: Vec<_> = reports.iter().flat_map(|r| &r.links).collect();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (links[0].key, links[0].url.as_str()),
        (0, "https://meli.la/EXEMPLO1")
    );
    assert_eq!(
        *android.done.lock().unwrap(),
        [
            "tap 810 1526",
            "tap 996 127",
            "tap 337 2287",
            "back",
            "back"
        ],
        "the title, share, and more: never the cart, never a person"
    );
}

#[tokio::test]
async fn what_needs_a_person_stops_the_work_without_a_touch() {
    for (screen, need) in [(OUT, Need::SignedOut), (CHECK, Need::Challenge)] {
        let android = Recorded::new(&[screen], &LIST);
        let told = Told::default();
        let outcome = visit(&android, &told, search(3)).await;
        assert!(matches!(outcome, Err(Trouble::Need(found)) if found == need));
        assert!(told.reports.lock().unwrap().is_empty());
        assert!(android.done.lock().unwrap().is_empty());
    }
    let android = Recorded {
        locked: true,
        ..Recorded::new(&[], &LIST)
    };
    let outcome = visit(&android, &Told::default(), search(0)).await;
    assert!(matches!(outcome, Err(Trouble::Need(Need::Locked))));
    assert!(android.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn results_that_never_come_are_not_an_empty_list() {
    let loading = recorded("carregando");
    for (screen, need) in [
        (loading.as_str(), Need::UnknownScreen),
        (HOME, Need::AppCloses),
    ] {
        let android = Recorded::new(&[screen], &[]);
        let outcome = visit(&android, &Told::default(), search(0)).await;
        assert!(matches!(outcome, Err(Trouble::Need(found)) if found == need));
    }
    // A list left on the screen by the search before is not an answer.
    let android = Recorded::new(&[&recorded("pix-ao-lado")], &[]);
    let outcome = visit(&android, &Told::default(), search(0)).await;
    assert!(matches!(outcome, Err(Trouble::Need(Need::UnknownScreen))));
}

#[tokio::test]
async fn the_shop_can_stop_the_work() {
    let android = Recorded::new(&[], &LIST);
    let told = Told {
        stop_after: Some(1),
        ..Told::default()
    };
    let outcome = visit(&android, &told, search(3)).await;
    assert!(matches!(outcome, Err(Trouble::Stop)));
    assert_eq!(told.reports.lock().unwrap().len(), 1);
}
