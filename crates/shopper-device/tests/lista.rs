//! Recorded screens of a real application, with every product, store and
//! address changed for an invented one: what they say must come out whole.

use shopper_device::apps::{shipped, App};
use shopper_device::list::{touchable, Followed, List};
use shopper_device::screen::Screen;
use shopper_domain::devices::ReadOffer;
use shopper_domain::{Money, PriceKind};

fn app() -> App {
    shipped().unwrap().remove(0)
}

fn screen(name: &str) -> Screen {
    let path = format!("{}/tests/telas/{name}.xml", env!("CARGO_MANIFEST_DIR"));
    Screen::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn cents(money: Option<&Money>) -> Option<i64> {
    money.map(|money| {
        assert_eq!(money.currency().code(), "BRL");
        money.minor_units()
    })
}

/// Number of the invented product, price, before, instalments.
type Figures = (u32, Option<i64>, Option<i64>, Option<(u16, i64)>);

fn figures(offer: &ReadOffer) -> Figures {
    let number = offer.title.split_whitespace().nth(4).unwrap();
    (
        number.parse().unwrap(),
        cents(offer.price.as_ref()),
        cents(offer.before.as_ref()),
        offer
            .installments
            .as_ref()
            .map(|plan| (plan.count, plan.amount.minor_units())),
    )
}

#[test]
fn cards_cut_by_the_edge_are_told_once_and_whole() {
    let app = app();
    let mut list = List::default();
    let mut told = Vec::new();
    let mut each = Vec::new();
    for (at, name) in ["lista-1", "lista-2", "lista-3", "lista-4"]
        .into_iter()
        .enumerate()
    {
        let followed = list.add(&app, &screen(name));
        assert_eq!(
            at == 0,
            followed == Followed::First,
            "{name} follows the one before"
        );
        assert_ne!(followed, Followed::Lost, "{name}");
        let now = list.whole(&app, false);
        each.push(now.len());
        told.extend(now.into_iter().map(|one| one.offer));
    }
    assert_eq!(each, [2, 2, 2, 2], "the first screen is told at once");
    assert_eq!(
        told.iter().map(figures).collect::<Vec<_>>(),
        [
            (1, Some(123_900), None, Some((10, 12_390))),
            (2, Some(110_500), Some(120_000), Some((12, 10_735))),
            (3, Some(192_900), None, Some((10, 19_299))),
            // The card also has "another way to buy" for 1.249: not the price.
            (4, Some(113_000), None, Some((12, 10_969))),
            (5, Some(87_387), Some(100_000), Some((10, 8_739))),
            (6, Some(225_300), None, Some((12, 21_655))),
            (7, Some(305_200), None, Some((12, 29_344))),
            (8, Some(58_900), None, Some((12, 5_696))),
        ]
    );
    let first = &told[0];
    assert!(first.sponsored && first.free_delivery);
    assert_eq!(first.rating.as_deref(), Some("4.9"));
    assert_eq!(first.sold.as_deref(), Some("+10mil"));
    assert_eq!(first.delivery.as_deref(), Some("Domingo · FULL"));
    assert_eq!(first.plan.as_deref(), Some("10x R$ 123,90 sem juros"));
    assert_eq!(first.price_kind, PriceKind::Fixed);
    assert!(!told[2].sponsored);
    assert_eq!(
        told[3].delivery.as_deref(),
        Some("Disponível 4 dias após sua compra")
    );
    assert_eq!(told[6].official_store.as_deref(), Some("Loja Inventada 1"));
}

#[test]
fn the_same_screen_again_ends_the_list() {
    let app = app();
    let mut list = List::default();
    list.add(&app, &screen("lista-2"));
    list.whole(&app, false);
    assert_eq!(list.add(&app, &screen("lista-2")), Followed::Still);
}

#[test]
fn screens_with_nothing_in_common_do_not_mix_their_cards() {
    let app = app();
    let mut list = List::default();
    list.add(&app, &screen("lista-1"));
    list.whole(&app, false);
    assert_eq!(list.add(&app, &screen("pix-embaixo-2")), Followed::Lost);
    for one in list.whole(&app, false) {
        let price = cents(one.offer.price.as_ref()).unwrap();
        assert!(price > 100_000, "a price of the other list: {price}");
    }
}

#[test]
fn a_price_by_pix_says_so_beside_or_below() {
    let app = app();
    let mut list = List::default();
    list.add(&app, &screen("pix-ao-lado"));
    let told = list.whole(&app, false);
    assert_eq!(told.len(), 2);
    let pix = &told[0].offer;
    assert_eq!(cents(pix.price.as_ref()), Some(7_036));
    assert_eq!(cents(pix.before.as_ref()), Some(14_900));
    assert_eq!(cents(pix.other_price.as_ref()), Some(7_566));
    assert_eq!(pix.price_kind, PriceKind::Pix);
    assert_eq!(pix.installments, None);
    let fixed = &told[1].offer;
    assert_eq!(cents(fixed.price.as_ref()), Some(6_318));
    assert_eq!(fixed.price_kind, PriceKind::Fixed);

    let mut list = List::default();
    list.add(&app, &screen("pix-embaixo-1"));
    let told = list.whole(&app, false);
    let below = &told[0].offer;
    assert_eq!(cents(below.price.as_ref()), Some(71_910));
    assert_eq!(below.price_kind, PriceKind::Pix);
    assert_eq!(
        below.price_note.as_deref(),
        Some("no Pix ou Saldo no Mercado Pago")
    );
    assert_eq!(cents(below.other_price.as_ref()), Some(79_900));
    let plan = below.installments.as_ref().unwrap();
    assert_eq!((plan.count, plan.amount.minor_units()), (10, 7_990));
}

#[test]
fn an_offer_is_touched_on_its_title_and_only_when_it_can_be_seen() {
    let app = app();
    let places = touchable(&app, &screen("lista-2"));
    assert_eq!(places.len(), 4);
    for (offer, (x, y)) in places {
        assert!(offer.price.is_some(), "{}", offer.title);
        assert!((32..=1048).contains(&x) && (72..2187).contains(&y));
    }
}

#[test]
fn a_list_below_other_words_is_not_of_this_search() {
    let app = app();
    let first = screen("lista-1");
    assert_eq!(app.is_about(&first, "Luminária de  teste"), Some(true));
    assert_eq!(app.is_about(&first, "luminária"), Some(false));
    assert_eq!(
        app.is_about(&screen("carregando"), "luminária"),
        Some(false)
    );
    assert_eq!(app.is_about(&screen("lista-2"), "luminária"), None);
}

/// Seen on an emulator: the first line, cut by the edge, goes a little into
/// the second one, and the end of the list was never recognised.
#[test]
fn lines_that_touch_a_little_are_not_a_contradiction() {
    let line = |id: &str, text: &str, top: i32, bottom: i32| {
        format!("<node class=\"V.TextView\" resource-id=\"{id}\" text=\"{text}\" content-desc=\"\" bounds=\"[32,{top}][500,{bottom}]\"/>")
    };
    let card = |top: i32, bottom: i32, inside: String| {
        format!("<node class=\"V\" resource-id=\"polycard_component\" bounds=\"[0,{top}][539,{bottom}]\">{inside}</node>")
    };
    let screen = Screen::parse(&format!(
        "<hierarchy><node class=\"V\" resource-id=\"search_content\" bounds=\"[0,337][1080,2211]\">{}{}</node></hierarchy>",
        card(337, 551, line("", "Antes R$ 205,55", 337, 367) + &line("", "R$ 155,55 inventados", 361, 458)),
        card(551, 2211, line("", "Produto inventado número sete", 994, 1153) + &line("", "Uma linha depois dele", 1159, 1230)),
    ))
    .unwrap();
    let app = app();
    let mut list = List::default();
    list.add(&app, &screen);
    assert_eq!(list.add(&app, &screen), Followed::Still);
    assert_eq!(list.whole(&app, true).len(), 2);
}

/// Two screens of the invented shop on an emulator, where one scroll measures
/// 998 by one line and 999 by another: a whole row was left out.
#[test]
fn a_scroll_measured_with_rounding_joins_its_cards() {
    two_rows(
        include_str!("emulador/arredondada-1.xml"),
        include_str!("emulador/arredondada-2.xml"),
    );
}

/// The same list, where the scroll measures 1012 or 1015 and the edge leaves 11
/// pixels of a price: with three of difference they were half in the line below.
#[test]
fn a_thread_of_a_line_does_not_contradict_the_next_one() {
    two_rows(
        include_str!("emulador/fio-1.xml"),
        include_str!("emulador/fio-2.xml"),
    );
}

/// Another list in the place of the first, with its labels and its price: by
/// them nothing moved, and only the title tells that the offer is another.
#[test]
fn another_title_in_the_same_place_is_another_offer() {
    let app: App = serde_yaml_ng::from_str(include_str!("emulador/loja.yaml")).unwrap();
    let screen = |title: &str, tall: i32| {
        let line = |id: &str, text: &str, top: i32, bottom: i32| {
            format!("<node class=\"V.TextView\" resource-id=\"{id}\" text=\"{text}\" content-desc=\"\" bounds=\"[8,{top}][500,{bottom}]\"/>")
        };
        let inside = line("patrocinado", "Patrocinado", 900, 940)
            + &line("titulo", title, 950, 950 + tall)
            + &line("preco", "R$ 111,11", 1090, 1156)
            + &line("parcelas", "10x R$ 11,11 sem juros", 1170, 1210);
        Screen::parse(&format!(
            "<hierarchy><node class=\"V\" resource-id=\"lista\" bounds=\"[0,337][1080,2211]\"><node class=\"V\" resource-id=\"cartao\" bounds=\"[0,400][539,1300]\">{inside}</node></node></hierarchy>"
        ))
        .unwrap()
    };
    // A whole line, and one of so few pixels that the tolerance weighs most.
    for tall in [84, 9] {
        let mut list = List::default();
        list.add(&app, &screen("Produto inventado número um", tall));
        let followed = list.add(&app, &screen("Outro produto número dois", tall));
        assert_eq!(followed, Followed::Lost, "{tall} pixels");
        let told = list.whole(&app, false);
        let titles: Vec<_> = told.iter().map(|one| one.offer.title.as_str()).collect();
        assert_eq!(titles, ["Outro produto número dois"], "{tall} pixels");
    }
}

fn two_rows(first: &str, second: &str) {
    let app: App = serde_yaml_ng::from_str(include_str!("emulador/loja.yaml")).unwrap();
    let mut list = List::default();
    let mut told = Vec::new();
    for tree in [first, second] {
        assert_ne!(
            list.add(&app, &Screen::parse(tree).unwrap()),
            Followed::Lost
        );
        told.extend(list.whole(&app, false).into_iter().map(|one| one.offer));
    }
    let read: Vec<_> = told
        .iter()
        .map(|offer| {
            let number = offer.title.split(' ').nth(3).unwrap();
            (number, cents(offer.price.as_ref()).unwrap())
        })
        .collect();
    assert_eq!(
        read,
        [
            ("11", 118_217),
            ("12", 140_688),
            ("13", 165_113),
            ("14", 191_492)
        ]
    );
}

#[test]
fn every_price_read_is_shown_beside_the_place_it_was_read_from() {
    let folder = tempfile::tempdir().unwrap();
    for (at, name) in ["lista-1", "lista-2", "lista-3", "lista-4"]
        .into_iter()
        .enumerate()
    {
        let from = format!("{}/tests/telas/{name}.xml", env!("CARGO_MANIFEST_DIR"));
        std::fs::copy(from, folder.path().join(format!("tela-{at}.xml"))).unwrap();
        image::RgbImage::new(1080, 2400)
            .save(folder.path().join(format!("tela-{at}.png")))
            .unwrap();
    }
    let seen = shopper_device::proof::read_folder(&app(), folder.path()).unwrap();
    assert_eq!(seen.len(), 8);
    assert!(seen.iter().all(|one| one.cut.is_some()));
    let page = shopper_device::proof::sheet("Loja", &seen);
    assert_eq!(page.matches("data:image/jpeg").count(), 8);
    assert!(page.contains("1.105,00") && page.contains("10x de"));
}

/// A list as the application lays it out: rows of two cards with the same
/// labels, seen through a window as `uiautomator` writes it, clipped.
struct Generated {
    /// Top and height of each row.
    rows: Vec<(i32, i32)>,
    /// Each edge is rounded by itself, as by a browser.
    rounds: bool,
}

const TOP: i32 = 71;
const BOTTOM: i32 = 2187;

impl Generated {
    fn new(heights: &[i32], rounds: bool) -> Self {
        let mut top = 0;
        let rows = heights
            .iter()
            .map(|height| {
                let row = (top, *height);
                top += height + 3;
                row
            })
            .collect();
        Self { rows, rounds }
    }

    fn end(&self) -> i32 {
        let (top, height) = self.rows[self.rows.len() - 1];
        top + height + 8
    }

    fn price(number: usize) -> i64 {
        // Neighbours differ, and some repeat further down, as in life.
        100 + (number as i64 * 37) % 11
    }

    fn at(&self, scrolled: i32) -> Screen {
        let mut xml = format!(
            "<hierarchy><node class=\"V\" package=\"com.mercadolibre\" bounds=\"[0,0][1080,2400]\">\
             <node class=\"V\" resource-id=\"search_content\" bounds=\"[0,{TOP}][1080,{BOTTOM}]\">"
        );
        let node = |xml: &mut String,
                    id: &str,
                    text: &str,
                    said: &str,
                    (l, r): (i32, i32),
                    (t, b): (i32, i32),
                    open: bool| {
            let edge = |y: i32| {
                let rounding = i32::from(self.rounds) * ((y * 7 + scrolled * 3) / 5 % 2);
                y - scrolled + TOP + rounding
            };
            let (t, b) = (edge(t), edge(b));
            let (t, b) = (t.max(TOP), b.min(BOTTOM));
            if t < b {
                xml.push_str(&format!(
                    "<node class=\"android.widget.TextView\" resource-id=\"{id}\" text=\"{text}\" content-desc=\"{said}\" bounds=\"[{l},{t}][{r},{b}]\"{}>",
                    if open { "" } else { "/" }
                ));
            }
            t < b
        };
        for (at, (top, height)) in self.rows.iter().enumerate() {
            for column in 0..2 {
                let number = at * 2 + column;
                let left = if column == 0 { 0 } else { 541 };
                let inner = (left + 32, left + 507);
                let line = |from: i32, tall: i32| (top + from, top + from + tall);
                if !node(
                    &mut xml,
                    "polycard_component",
                    "",
                    "",
                    (left, left + 539),
                    line(0, *height),
                    true,
                ) {
                    continue;
                }
                let price = Self::price(number);
                node(
                    &mut xml,
                    "picture",
                    "",
                    "",
                    (left + 11, left + 529),
                    line(11, 518),
                    false,
                );
                node(
                    &mut xml,
                    "",
                    &format!("Produto inventado número {number}"),
                    "",
                    inner,
                    line(550, 84),
                    false,
                );
                node(
                    &mut xml,
                    "current amount",
                    "",
                    &format!("{price} Reais"),
                    (left + 32, left + 230),
                    line(690, 66),
                    false,
                );
                node(
                    &mut xml,
                    "",
                    "20%",
                    "20% OFF com Saldo",
                    (left + 43, left + 103),
                    line(790, 40),
                    false,
                );
                node(
                    &mut xml,
                    "",
                    "Grátis",
                    "Grátis",
                    (left + 88, left + 170),
                    line(height - 60, 40),
                    false,
                );
                xml.push_str("</node>");
            }
        }
        xml.push_str("</node></node></hierarchy>");
        Screen::parse(&xml).unwrap()
    }
}

#[test]
fn no_length_of_scroll_gives_an_offer_the_price_of_another() {
    let app = app();
    let equal = vec![900; 12];
    let uneven: Vec<i32> = (0..12).map(|n| 900 + (n * 83) % 340).collect();
    let kinds = [&equal, &uneven].map(|heights| [(heights, false), (heights, true)]);
    for (heights, rounds) in kinds.into_iter().flatten() {
        let list = Generated::new(heights, rounds);
        let last = list.end() - (BOTTOM - TOP);
        for step in (150..2100).step_by(50) {
            let mut read = List::default();
            let mut told = Vec::new();
            let mut scrolled = 0;
            loop {
                let followed = read.add(&app, &list.at(scrolled));
                let ended = followed == Followed::Still;
                told.extend(read.whole(&app, ended).into_iter().map(|one| one.offer));
                if ended {
                    break;
                }
                scrolled = (scrolled + step).min(last);
            }
            let mut numbers: Vec<usize> = Vec::new();
            for offer in &told {
                let number: usize = offer.title.rsplit(' ').next().unwrap().parse().unwrap();
                assert_eq!(
                    cents(offer.price.as_ref()),
                    Some(Generated::price(number) * 100),
                    "step {step}, product {number}, rounds {rounds}"
                );
                numbers.push(number);
            }
            let many = numbers.len();
            numbers.sort_unstable();
            numbers.dedup();
            assert_eq!(
                numbers.len(),
                many,
                "step {step}, rounds {rounds}: told twice"
            );
            // The program scrolls some 1270: nothing is left out up to there.
            if step <= 1300 {
                assert_eq!(numbers.len(), 24, "step {step}, rounds {rounds}");
            }
        }
    }
}
