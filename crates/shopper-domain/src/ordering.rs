//! Deterministic ranking and ordering. Documented rules only:
//!
//! Relevance score: exact normalized phrase in the title (500), each query term
//! in the title (100), each term equal to or inside the category (30), each
//! term inside the native id (40), bonus 100 when every term is in the title.
//! `sort_cards` says how it is used. Ties between stores break by listing id,
//! never by arrival order.
//!
//! Price orders only compare sale-like prices of the same kind and currency,
//! fixed first, then pix, card and "from" prices; bids, installments, coupons
//! and unknown prices are listed after comparable ones and never mixed into
//! their order (`AC-24`).

use std::cmp::{Ordering, Reverse};
use std::collections::BTreeMap;

use crate::listing::{Availability, PriceKind};
use crate::matching::{Wanted, WordMatch};
use crate::money::Currency;
use crate::normalize::{matching_key, terms};
use crate::search::{ListingCard, SortOrder};

pub fn relevance_score(query: &str, title: &str, category: Option<&str>, native_id: &str) -> u32 {
    let query_key = matching_key(query);
    let title_key = matching_key(title);
    let category_key = category.map(matching_key).unwrap_or_default();
    let native_key = native_id.to_ascii_lowercase();
    let query_terms = terms(query);
    let mut score = 0u32;
    if !query_key.is_empty() && title_key.contains(&query_key) {
        score += 500;
    }
    let mut all_in_title = !query_terms.is_empty();
    for term in &query_terms {
        if title_key.contains(term) {
            score += 100;
        } else {
            all_in_title = false;
        }
        if category_key.contains(term) {
            score += 30;
        }
        if native_key.contains(term) {
            score += 40;
        }
    }
    if all_in_title {
        score += 100;
    }
    score
}

pub fn card_relevance(query: &str, card: &ListingCard) -> u32 {
    relevance_score(
        query,
        &card.title,
        card.category.as_deref(),
        &card.native_id,
    )
}

fn kind_rank(kind: PriceKind) -> u8 {
    match kind {
        PriceKind::Fixed => 0,
        PriceKind::Pix => 1,
        PriceKind::Card => 2,
        PriceKind::From => 3,
        _ => 4,
    }
}

/// Sort key of a comparable price. `None` means the card has no sale-like
/// price and is placed after all priced cards.
fn price_key(card: &ListingCard, reference: &Currency) -> Option<(u8, u8, String, i64)> {
    if !card.price_kind.is_comparable_sale_price() {
        return None;
    }
    let price = card.price.as_ref()?;
    let other_currency = u8::from(price.currency() != reference);
    Some((
        kind_rank(card.price_kind),
        other_currency,
        price.currency().code().to_owned(),
        price.minor_units(),
    ))
}

/// What the orders compare, worked out once for each card.
struct Key {
    /// Listings with every word stand before those with some of them, in every
    /// order: the cheapest answer to a search is not another product.
    words: Reverse<WordMatch>,
    /// Of those with some, the ones without the word the search begins with
    /// are other products.
    not_first: bool,
    /// It has a price and is not said to be sold out.
    cannot_buy: bool,
    not_named: bool,
    no_picture: bool,
    score: Reverse<u32>,
    price: Option<(u8, u8, String, i64)>,
    /// Its turn among the listings of its store.
    turn: usize,
}

/// Orders a result set. `reference_currency` is the currency the person asked
/// for (or BRL by default).
///
/// Relevance: listings with every word first, then what can be bought, then
/// what the title names as the product, then what has a picture, and there the
/// stores take turns, each
/// with its best-scored listing, equal ones in the order the store gave them.
/// The order in which stores answered changes nothing.
pub fn sort_cards(
    cards: &mut [ListingCard],
    query: &str,
    order: SortOrder,
    reference_currency: &Currency,
) {
    let wanted = Wanted::new(query);
    let mut keyed: Vec<(Key, ListingCard)> = cards
        .iter()
        .map(|card| {
            let (words, first) = wanted.judge_first(card);
            let key = Key {
                words: Reverse(words),
                not_first: !first,
                cannot_buy: card.price.is_none() || card.availability == Availability::OutOfStock,
                not_named: !wanted.names(&card.title),
                no_picture: card.image_url.is_none(),
                score: Reverse(card_relevance(query, card)),
                price: price_key(card, reference_currency),
                turn: 0,
            };
            (key, card.clone())
        })
        .collect();
    let place = |key: &Key| {
        (
            key.words,
            key.not_first,
            key.cannot_buy,
            key.not_named,
            key.no_picture,
        )
    };
    match order {
        SortOrder::Relevance | SortOrder::DistanceAsc => {
            // Stable: what a store ranks first stays first among its equals.
            keyed.sort_by_key(|(key, _)| (place(key), key.score));
            let mut turns: BTreeMap<_, usize> = BTreeMap::new();
            for (key, card) in &mut keyed {
                let turn = turns
                    .entry((place(key), card.source_id.clone()))
                    .or_default();
                key.turn = *turn;
                *turn += 1;
            }
            keyed.sort_by(|(a, x), (b, y)| {
                (place(a), a.turn, a.score)
                    .cmp(&(place(b), b.turn, b.score))
                    .then_with(|| y.published_at.cmp(&x.published_at))
                    .then_with(|| x.listing_id.as_str().cmp(y.listing_id.as_str()))
            });
        }
        SortOrder::Newest => keyed.sort_by(|(a, x), (b, y)| {
            (a.words, a.not_first)
                .cmp(&(b.words, b.not_first))
                .then_with(|| known_first(&x.published_at, &y.published_at, |x, y| y.cmp(x)))
                .then_with(|| (place(a), a.score).cmp(&(place(b), b.score)))
                .then_with(|| x.listing_id.as_str().cmp(y.listing_id.as_str()))
        }),
        SortOrder::PriceAsc | SortOrder::PriceDesc => keyed.sort_by(|(a, x), (b, y)| {
            // A lamp for it is not the cheapest refrigerator.
            (a.words, a.not_first, a.not_named)
                .cmp(&(b.words, b.not_first, b.not_named))
                .then_with(|| {
                    known_first(&a.price, &b.price, |x, y| {
                        let price = if order == SortOrder::PriceAsc {
                            x.3.cmp(&y.3)
                        } else {
                            y.3.cmp(&x.3)
                        };
                        (x.0, x.1, &x.2).cmp(&(y.0, y.1, &y.2)).then(price)
                    })
                })
                .then_with(|| a.score.cmp(&b.score))
                .then_with(|| x.listing_id.as_str().cmp(y.listing_id.as_str()))
        }),
    }
    for (place, (_, card)) in cards.iter_mut().zip(keyed) {
        *place = card;
    }
}

/// What is known stands before what is not.
fn known_first<T>(a: &Option<T>, b: &Option<T>, compare: impl Fn(&T, &T) -> Ordering) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => compare(x, y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ids::{ListingId, SourceId};
    use crate::listing::{Condition, Location, Seller};
    use crate::money::{Installments, Money};
    use crate::validated_url::ValidatedUrl;
    use time::macros::datetime;

    fn brl() -> Currency {
        Currency::parse("BRL").unwrap()
    }

    pub(crate) fn card(id: &str, title: &str, price: Option<i64>, kind: PriceKind) -> ListingCard {
        ListingCard {
            listing_id: ListingId::parse(format!("lst_{id:0>26}")).unwrap(),
            source_id: SourceId::parse("loja-exemplo").unwrap(),
            native_id: id.into(),
            title: title.into(),
            url: ValidatedUrl::parse("https://example.invalid/x").unwrap(),
            price: price.map(|c| Money::new(brl(), c).unwrap()),
            price_kind: kind,
            previous_price: None,
            shipping: None,
            installments: None::<Installments>,
            condition: Condition::Used,
            condition_raw: None,
            availability: Availability::Unknown,
            image_url: None,
            category: None,
            location: None::<Location>,
            seller: None::<Seller>,
            gtin: None,
            published_at: None,
            observed_at: datetime!(2026-12-27 12:00 UTC),
            first_seen_at: datetime!(2026-12-27 12:00 UTC),
            last_seen_at: datetime!(2026-12-27 12:00 UTC),
            stale: false,
            stated: Default::default(),
        }
    }

    fn ids(cards: &[ListingCard]) -> Vec<String> {
        cards
            .iter()
            .map(|c| c.listing_id.suffix().trim_start_matches('0').to_owned())
            .collect()
    }

    #[test]
    fn relevance_ranks_phrase_then_terms_deterministically() {
        let q = "snes original";
        let phrase = card("a", "SNES Original completo", None, PriceKind::Unknown);
        let all_terms = card(
            "b",
            "Console SNES em estado original",
            None,
            PriceKind::Unknown,
        );
        let one_term = card("c", "SNES com dois controles", None, PriceKind::Unknown);
        let none = card("d", "Mega Drive", None, PriceKind::Unknown);
        assert!(card_relevance(q, &phrase) > card_relevance(q, &all_terms));
        assert!(card_relevance(q, &all_terms) > card_relevance(q, &one_term));
        assert!(card_relevance(q, &one_term) > card_relevance(q, &none));

        let mut list = vec![none, one_term, phrase, all_terms];
        sort_cards(&mut list, q, SortOrder::Relevance, &brl());
        assert_eq!(ids(&list), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn orders_do_not_mix_incomparable_price_kinds() {
        // Fixed 100, Pix 90, Bid 50, installment 10, unknown, card 95.
        let fixed = card("a", "x", Some(10_000), PriceKind::Fixed);
        let pix = card("b", "x", Some(9_000), PriceKind::Pix);
        let bid = card("c", "x", Some(5_000), PriceKind::Bid);
        let installment = card("d", "x", Some(1_000), PriceKind::Installment);
        let unknown = card("e", "x", None, PriceKind::Unknown);
        let card_price = card("f", "x", Some(9_500), PriceKind::Card);

        let mut list = vec![
            unknown.clone(),
            installment.clone(),
            bid.clone(),
            pix.clone(),
            card_price.clone(),
            fixed.clone(),
        ];
        sort_cards(&mut list, "x", SortOrder::PriceAsc, &brl());
        // Comparable sale kinds first: fixed, pix, card; then non-sale kinds
        // in id order; unknown price last.
        assert_eq!(ids(&list), vec!["a", "b", "f", "c", "d", "e"]);

        let mut list = vec![fixed, pix, bid, installment, unknown, card_price];
        sort_cards(&mut list, "x", SortOrder::PriceDesc, &brl());
        // Fixed, then pix, then card even in descending order: kinds are
        // never mixed with each other.
        assert_eq!(ids(&list), vec!["a", "b", "f", "c", "d", "e"]);
    }

    #[test]
    fn foreign_currency_goes_after_reference_currency() {
        let brl_card = card("a", "x", Some(50_000), PriceKind::Fixed);
        let mut usd_card = card("b", "x", Some(1_00), PriceKind::Fixed);
        usd_card.price = Some(Money::new(Currency::parse("USD").unwrap(), 100).unwrap());
        let mut list = vec![usd_card, brl_card];
        sort_cards(&mut list, "x", SortOrder::PriceAsc, &brl());
        assert_eq!(ids(&list), vec!["a", "b"]);
    }

    #[test]
    fn newest_puts_unknown_dates_last() {
        let mut older = card("a", "x", None, PriceKind::Unknown);
        older.published_at = Some(datetime!(2026-12-01 00:00 UTC));
        let mut newer = card("b", "x", None, PriceKind::Unknown);
        newer.published_at = Some(datetime!(2026-12-20 00:00 UTC));
        let unknown = card("c", "x", None, PriceKind::Unknown);
        let mut list = vec![unknown, older, newer];
        sort_cards(&mut list, "x", SortOrder::Newest, &brl());
        assert_eq!(ids(&list), vec!["b", "a", "c"]);
    }

    #[test]
    fn stores_take_turns_and_what_answers_the_words_comes_first() {
        let of = |store: &str, id: &str, title: &str, price: Option<i64>| {
            let mut card = card(id, title, price, PriceKind::Fixed);
            card.source_id = SourceId::parse(store).unwrap();
            card
        };
        let cards = vec![
            of(
                "loja-a",
                "1",
                "Computador Intel Core i7 16GB SSD 1TB",
                Some(200_000),
            ),
            of("loja-a", "2", "SSD 1TB Alfa", Some(50_000)),
            of("loja-a", "3", "SSD 1TB Beta", Some(40_000)),
            of("loja-a", "4", "SSD 1TB Gama", None),
            of("loja-b", "5", "SSD 1 TB Delta", Some(45_000)),
            of("loja-b", "6", "Dissipador para SSD", Some(1_000)),
        ];
        let sorted = |mut cards: Vec<ListingCard>, order| {
            sort_cards(&mut cards, "ssd 1tb", order, &brl());
            ids(&cards)
        };
        let expected = vec!["2", "5", "3", "1", "4", "6"];
        assert_eq!(sorted(cards.clone(), SortOrder::Relevance), expected);
        // Which store answered first changes nothing.
        let mut swapped = cards.clone();
        swapped.rotate_left(4);
        assert_eq!(sorted(swapped, SortOrder::Relevance), expected);
        // The cheapest is the cheapest of what was asked for.
        assert_eq!(
            sorted(cards, SortOrder::PriceAsc),
            vec!["3", "5", "2", "4", "1", "6"]
        );
    }
}
