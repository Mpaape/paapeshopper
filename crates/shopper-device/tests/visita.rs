//! A whole piece of work over recorded screens: what is opened, touched and
//! told, and where it stops.

mod recorded;

use std::sync::Mutex;

use async_trait::async_trait;
use recorded::{recorded, Recorded};
use shopper_device::apps::shipped;
use shopper_device::screen::{Screen, Trouble};
use shopper_device::visit::{Reader, Visit};
use shopper_domain::devices::{Need, Report, ReportReply, Stage, Task};

const OUT: &str = r#"<hierarchy><node class="android.widget.TextView" package="com.mercadolibre" text="Iniciar sessão" bounds="[0,0][10,10]"/></hierarchy>"#;
const CHECK: &str = r#"<hierarchy><node class="android.widget.TextView" package="com.mercadolibre" text="Confirme que é você" bounds="[0,0][10,10]"/></hierarchy>"#;
const HOME: &str = r#"<hierarchy><node class="android.widget.FrameLayout" package="org.example.launcher" bounds="[0,0][10,10]"/></hierarchy>"#;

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
