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
    for (title, price, (x, y)) in places {
        assert!(price.is_some(), "{title}");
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
