//! Deterministic ranking and ordering. Documented rules only:
//!
//! Relevance: exact normalized phrase in the title (500), each query term in
//! the title (100), each term equal to or inside the category (30), each term
//! inside the native id (40), bonus 100 when every term is in the title.
//! Ties break by listing id, never by arrival order.
//!
//! Price orders only compare sale-like prices of the same kind and currency,
//! fixed first, then pix, card and "from" prices; bids, installments, coupons
//! and unknown prices are listed after comparable ones and never mixed into
//! their order (`AC-24`).

use std::cmp::Ordering;

use crate::listing::PriceKind;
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

/// Total order for a result set. `reference_currency` is the currency the
/// person asked for (or BRL by default).
pub fn compare_cards(
    query: &str,
    order: SortOrder,
    reference_currency: &Currency,
    a: &ListingCard,
    b: &ListingCard,
) -> Ordering {
    let by_id = || a.listing_id.as_str().cmp(b.listing_id.as_str());
    match order {
        SortOrder::Relevance | SortOrder::DistanceAsc => card_relevance(query, b)
            .cmp(&card_relevance(query, a))
            .then_with(|| b.published_at.cmp(&a.published_at))
            .then_with(by_id),
        SortOrder::Newest => match (&a.published_at, &b.published_at) {
            (Some(x), Some(y)) => y.cmp(x),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| card_relevance(query, b).cmp(&card_relevance(query, a)))
        .then_with(by_id),
        SortOrder::PriceAsc | SortOrder::PriceDesc => match (
            price_key(a, reference_currency),
            price_key(b, reference_currency),
        ) {
            (Some(ka), Some(kb)) => {
                let base =
                    ka.0.cmp(&kb.0)
                        .then_with(|| ka.1.cmp(&kb.1))
                        .then_with(|| ka.2.cmp(&kb.2));
                let price_order = if order == SortOrder::PriceAsc {
                    ka.3.cmp(&kb.3)
                } else {
                    kb.3.cmp(&ka.3)
                };
                base.then(price_order)
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| card_relevance(query, b).cmp(&card_relevance(query, a)))
        .then_with(by_id),
    }
}

pub fn sort_cards(
    cards: &mut [ListingCard],
    query: &str,
    order: SortOrder,
    reference_currency: &Currency,
) {
    cards.sort_by(|a, b| compare_cards(query, order, reference_currency, a, b));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ListingId, SourceId};
    use crate::listing::{Availability, Condition, Location, Seller};
    use crate::money::{Installments, Money};
    use crate::validated_url::ValidatedUrl;
    use time::macros::datetime;

    fn brl() -> Currency {
        Currency::parse("BRL").unwrap()
    }

    fn card(id: &str, title: &str, price: Option<i64>, kind: PriceKind) -> ListingCard {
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
}
