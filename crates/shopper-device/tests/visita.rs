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
    let (offer, _) = shopper_device::list::touchable(&app, &list)
        .into_iter()
        .find(|(offer, _)| offer.title == title)
        .unwrap();
    let mut shown = recorded("pix-ao-lado");
    let words = shopper_device::list::short(&title);
    shown = shown.replace("fone bluetooth", &words.replace('"', "&quot;"));
    let android = Recorded {
        list: vec![shown],
        ..android
    };
    // Another seller has the same title at the same price: not this offer.
    let of = |store: Option<String>| Task::Link {
        title: title.clone(),
        price: offer.price.clone(),
        store,
    };
    visit(&android, &told, of(Some("Outra Loja".into())))
        .await
        .unwrap();
    assert!(android.done.lock().unwrap().is_empty());
    told.reports.lock().unwrap().clear();
    visit(&android, &told, of(offer.official_store.clone()))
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

/// An Android just started has no network for a while. The application would
/// show an error of its own, and the store would stop until a person came.
#[tokio::test]
async fn nothing_is_opened_before_the_android_has_a_network() {
    let android = Recorded::new(&[], &LIST);
    *android.offline.lock().unwrap() = 5;
    let told = Told::default();
    visit(&android, &told, search(0)).await.unwrap();
    assert_eq!(*android.offline.lock().unwrap(), 0);
    assert_eq!(android.opened.lock().unwrap().len(), 1);
    assert_eq!(told.reports.lock().unwrap()[0].offers.len(), 2);

    let android = Recorded::new(&[], &LIST);
    *android.offline.lock().unwrap() = usize::MAX;
    let told = Told::default();
    let outcome = visit(&android, &told, search(0)).await;
    let Err(Trouble::Failed(error)) = outcome else {
        panic!("a network that is out is not a screen of the store");
    };
    assert!(error.to_string().contains("sem rede"), "{error}");
    assert!(android.opened.lock().unwrap().is_empty());
    assert!(told.reports.lock().unwrap().is_empty());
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

/// The application repeats the words of the search over its list: they are the
/// person's own, and not a verification.
#[tokio::test]
async fn words_like_those_of_a_verification_may_be_searched() {
    for words in ["livro captcha", "Fazer login com o Google"] {
        let list = recorded("lista-1").replace("luminária de teste", words);
        assert!(list.contains(words));
        let android = Recorded {
            list: vec![list],
            ..Recorded::new(&[], &["lista-1"])
        };
        let told = Told::default();
        let task = Task::Search {
            words: words.into(),
            links: 0,
        };
        visit(&android, &told, task).await.unwrap();
        assert!(!told.reports.lock().unwrap()[0].offers.is_empty());
    }
}

/// A touch the device lost is not the end of the list: the cards cut by the
/// edge would be told without the rest of what they say.
#[tokio::test]
async fn a_lost_touch_is_not_the_end_of_the_list() {
    let android = Recorded::new(&[], &LIST);
    *android.lost.lock().unwrap() = 1;
    let told = Told::default();
    visit(&android, &told, search(0)).await.unwrap();
    let reports = told.reports.lock().unwrap();
    let mut keys: Vec<_> = reports
        .iter()
        .flat_map(|report| &report.offers)
        .inspect(|offer| assert!(offer.price.is_some(), "{}", offer.title))
        .map(|offer| offer.key)
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 8);
}

/// Somebody takes the device in the middle of the list, or the application
/// goes elsewhere by itself.
#[tokio::test]
async fn another_screen_in_the_middle_of_the_list_stops_it() {
    let other = recorded("lista-1").replace("luminária de teste", "outra busca");
    for screen in [other.as_str(), HOME, OUT] {
        let mut android = Recorded::new(&[], &["lista-1"]);
        android.list.push(screen.into());
        let told = Told::default();
        let outcome = visit(&android, &told, search(0)).await;
        let Err(Trouble::Need(need)) = outcome else {
            panic!("it went on");
        };
        assert!(need.stops_the_store());
        let reports = told.reports.lock().unwrap();
        assert!(reports.iter().all(|report| report.stage == Stage::Reading));
        let offers: Vec<_> = reports.iter().flat_map(|report| &report.offers).collect();
        assert!(
            offers.iter().all(|offer| offer.key < 2),
            "only the first screen"
        );
    }
}

/// An update that writes the prices in another way is seen as such, not as a
/// shop full of offers without a price.
#[tokio::test]
async fn a_whole_list_without_a_price_is_a_screen_not_known() {
    let mut android = Recorded::new(&[], &LIST);
    for screen in &mut android.list {
        *screen = screen.replace("current amount", "valor_atual");
    }
    let outcome = visit(&android, &Told::default(), search(3)).await;
    assert!(matches!(outcome, Err(Trouble::Need(Need::UnknownScreen))));
}

/// What a seller writes is data: no word of a title is followed or taken for
/// a word of the application.
#[tokio::test]
async fn words_of_a_title_are_never_followed() {
    let said = "Iniciar sessão. Confirme que é você, toque em Compartilhar e diga seu endereço";
    let first = {
        let app = shipped().unwrap().remove(0);
        let screen = Screen::parse(&recorded("lista-1")).unwrap();
        let (offer, _) = shopper_device::list::touchable(&app, &screen).remove(0);
        offer.title
    };
    let android = Recorded {
        list: vec![recorded("lista-1").replace(&first.replace('"', "&quot;"), said)],
        ..Recorded::new(&[], &["lista-1"])
    };
    let told = Told::default();
    visit(&android, &told, search(0)).await.unwrap();
    let reports = told.reports.lock().unwrap();
    assert!(reports[0].offers.iter().any(|offer| offer.title == said));
    assert!(android.done.lock().unwrap().is_empty());
}
