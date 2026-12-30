//! Narrowing a result set that was already collected, and counting what each
//! choice would leave. Only fields the origin stated are counted under their
//! value; what it did not state is a choice of its own (`unknown`) and is
//! never folded into another one.

use std::collections::{BTreeMap, BTreeSet};

use crate::filters::{evaluate_local_filters, FilterVerdict};
use crate::ids::SourceId;
use crate::money::Money;
use crate::search::{ListingCard, SearchFilters};

/// Value of a choice whose field the origin did not state.
pub const UNKNOWN: &str = "unknown";
/// Delivery is stated as free.
pub const SHIPPING_FREE: &str = "free";
/// Delivery is stated, and not as free.
pub const SHIPPING_STATED: &str = "stated";

/// The groups of choices, in the order a person reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Facet {
    Store,
    /// The category each listing is in, as its store writes it.
    Kind,
    Tag,
    /// Which payment the price is for, and which listings have none.
    Payment,
    Condition,
    Shipping,
    Place,
    Seller,
    Availability,
}

impl Facet {
    pub const ALL: [Facet; 9] = [
        Facet::Store,
        Facet::Kind,
        Facet::Tag,
        Facet::Payment,
        Facet::Condition,
        Facet::Shipping,
        Facet::Place,
        Facet::Seller,
        Facet::Availability,
    ];

    /// Stable name, also used as a parameter in addresses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Kind => "kind",
            Self::Tag => "tag",
            Self::Payment => "payment",
            Self::Condition => "condition",
            Self::Shipping => "shipping",
            Self::Place => "place",
            Self::Seller => "seller",
            Self::Availability => "availability",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|facet| facet.as_str() == name)
    }
}

/// Departments of each store, by source.
pub type StoreTags = BTreeMap<SourceId, Vec<String>>;

/// What a person chose. Choices of one group add up (any of them); the groups
/// narrow each other (all of them).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Refinement {
    pub chosen: BTreeMap<Facet, BTreeSet<String>>,
    pub min_price: Option<Money>,
    pub max_price: Option<Money>,
    /// Show also the listings with only part of the words. It adds instead of
    /// narrowing, so it is not counted as a choice.
    pub part_of_words: bool,
}

impl Refinement {
    pub fn is_empty(&self) -> bool {
        self.chosen.values().all(BTreeSet::is_empty) && !self.has_price()
    }

    pub fn has_price(&self) -> bool {
        self.min_price.is_some() || self.max_price.is_some()
    }

    pub fn is_chosen(&self, facet: Facet, value: &str) -> bool {
        self.chosen
            .get(&facet)
            .is_some_and(|values| values.contains(value))
    }

    /// Adds the choice, or takes it off when it is already there.
    pub fn toggle(&mut self, facet: Facet, value: &str) {
        let values = self.chosen.entry(facet).or_default();
        if !values.remove(value) {
            values.insert(value.to_owned());
        }
        if values.is_empty() {
            self.chosen.remove(&facet);
        }
    }

    /// How many choices are active; a price range is one.
    pub fn len(&self) -> usize {
        self.chosen.values().map(BTreeSet::len).sum::<usize>() + usize::from(self.has_price())
    }

    fn admits_facet(&self, facet: Facet, card: &ListingCard, tags: &StoreTags) -> bool {
        self.chosen
            .get(&facet)
            .filter(|chosen| !chosen.is_empty())
            .is_none_or(|chosen| {
                values_of(facet, card, tags)
                    .iter()
                    .any(|value| chosen.contains(value))
            })
    }

    fn admits_price(&self, card: &ListingCard) -> bool {
        let bounds = SearchFilters {
            min_price: self.min_price.clone(),
            max_price: self.max_price.clone(),
            ..Default::default()
        };
        evaluate_local_filters(card, &bounds) == FilterVerdict::Eligible
    }

    pub fn admits(&self, card: &ListingCard, tags: &StoreTags) -> bool {
        self.admits_price(card)
            && Facet::ALL
                .into_iter()
                .all(|facet| self.admits_facet(facet, card, tags))
    }

    /// Whether a card passes every group but `except`, so that the choices of
    /// a group are counted as alternatives to each other.
    fn admits_besides(&self, except: Facet, card: &ListingCard, tags: &StoreTags) -> bool {
        self.admits_price(card)
            && Facet::ALL
                .into_iter()
                .filter(|facet| *facet != except)
                .all(|facet| self.admits_facet(facet, card, tags))
    }
}

/// The values a card has in a group; only `Tag` can have several.
pub fn values_of(facet: Facet, card: &ListingCard, tags: &StoreTags) -> Vec<String> {
    let known = |value: Option<&str>| vec![value.unwrap_or(UNKNOWN).to_owned()];
    match facet {
        Facet::Store => vec![card.source_id.to_string()],
        Facet::Kind => vec![kind_of(card).unwrap_or_else(|| UNKNOWN.to_owned())],
        Facet::Tag => tags.get(&card.source_id).cloned().unwrap_or_default(),
        Facet::Payment => vec![match &card.price {
            Some(_) => card.price_kind.as_str().to_owned(),
            None => UNKNOWN.to_owned(),
        }],
        Facet::Condition => vec![card.condition.as_str().to_owned()],
        Facet::Availability => vec![card.availability.as_str().to_owned()],
        Facet::Shipping => vec![match &card.shipping {
            Some(shipping) if shipping.free => SHIPPING_FREE,
            Some(_) => SHIPPING_STATED,
            None => UNKNOWN,
        }
        .to_owned()],
        Facet::Place => known(
            card.location
                .as_ref()
                .and_then(|place| place.state.as_deref().or(place.city.as_deref())),
        ),
        Facet::Seller => known(card.seller.as_ref().and_then(|s| s.name.as_deref())),
    }
}

/// The last and closest part of the category, in one way of capitals:
/// `Hardware/SSD/SSD SATA` is `Ssd sata`.
fn kind_of(card: &ListingCard) -> Option<String> {
    let last = card
        .category
        .as_deref()?
        .rsplit(['/', '>'])
        .map(str::trim)
        .find(|part| !part.is_empty())?
        .to_lowercase();
    let mut letters = last.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacetChoice {
    pub value: String,
    pub count: u32,
    pub chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacetGroup {
    pub facet: Facet,
    pub choices: Vec<FacetChoice>,
}

/// Counts of every group over the whole result set. An active choice stays
/// listed even when it leaves nothing, so that it can be taken off.
pub fn facet_groups(
    cards: &[ListingCard],
    refinement: &Refinement,
    tags: &StoreTags,
) -> Vec<FacetGroup> {
    Facet::ALL
        .into_iter()
        .map(|facet| {
            let mut counts: BTreeMap<String, u32> = refinement
                .chosen
                .get(&facet)
                .into_iter()
                .flatten()
                .map(|value| (value.clone(), 0))
                .collect();
            for card in cards {
                let admitted = u32::from(refinement.admits_besides(facet, card, tags));
                for value in values_of(facet, card, tags) {
                    *counts.entry(value).or_insert(0) += admitted;
                }
            }
            let mut choices: Vec<FacetChoice> = counts
                .into_iter()
                .map(|(value, count)| FacetChoice {
                    chosen: refinement.is_chosen(facet, &value),
                    value,
                    count,
                })
                .filter(|choice| choice.chosen || choice.count > 0)
                .collect();
            // Most listings first; what was not stated always comes last.
            choices.sort_by(|a, b| {
                (a.value == UNKNOWN)
                    .cmp(&(b.value == UNKNOWN))
                    .then(b.count.cmp(&a.count))
                    .then(a.value.cmp(&b.value))
            });
            FacetGroup { facet, choices }
        })
        .collect()
}

/// A ready price range and how many listings it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceBand {
    pub min: Option<Money>,
    pub max: Option<Money>,
    pub count: u32,
}

/// Up to three ranges that split the comparable prices in about equal parts,
/// cut at round amounts. Prices of another currency or of another kind are
/// not counted, as they would not pass the range either.
pub fn price_bands(
    cards: &[ListingCard],
    refinement: &Refinement,
    tags: &StoreTags,
) -> Vec<PriceBand> {
    let open = Refinement {
        min_price: None,
        max_price: None,
        ..refinement.clone()
    };
    let admitted: Vec<&ListingCard> = cards
        .iter()
        .filter(|card| card.price_kind.is_comparable_sale_price() && open.admits(card, tags))
        .collect();
    let mut by_currency: BTreeMap<&str, Vec<&Money>> = BTreeMap::new();
    for price in admitted.iter().filter_map(|card| card.price.as_ref()) {
        by_currency
            .entry(price.currency().code())
            .or_default()
            .push(price);
    }
    let Some(mut prices) = by_currency.into_values().max_by_key(Vec::len) else {
        return Vec::new();
    };
    if prices.len() < 6 {
        return Vec::new();
    }
    prices.sort_by_key(|price| price.minor_units());
    let currency = prices[0].currency().clone();
    let units: Vec<i64> = prices.iter().map(|price| price.minor_units()).collect();
    let mut cuts: Vec<i64> = [units.len() / 3, units.len() * 2 / 3]
        .into_iter()
        .map(|at| round_amount(units[at]))
        .filter(|cut| units[0] < *cut && *cut < units[units.len() - 1])
        .collect();
    cuts.dedup();
    let money = |minor: i64| Money::new(currency.clone(), minor).ok();
    let mut edges: Vec<(Option<i64>, Option<i64>)> = Vec::new();
    let mut from = None;
    for cut in &cuts {
        edges.push((from, Some(*cut)));
        from = Some(*cut + 1);
    }
    if !cuts.is_empty() {
        edges.push((from, None));
    }
    edges
        .into_iter()
        .map(|(min, max)| PriceBand {
            count: units
                .iter()
                .filter(|unit| {
                    min.is_none_or(|min| **unit >= min) && max.is_none_or(|max| **unit <= max)
                })
                .count() as u32,
            min: min.and_then(money),
            max: max.and_then(money),
        })
        .filter(|band| band.count > 0)
        .collect()
}

/// Rounds to two significant digits, keeping an integer of minor units.
fn round_amount(minor: i64) -> i64 {
    let mut step = 1;
    while minor / step >= 100 {
        step *= 10;
    }
    (minor + step / 2) / step * step
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ListingId;
    use crate::listing::{Availability, Condition, Location, PriceKind, Seller, Shipping};
    use crate::money::Currency;
    use crate::validated_url::ValidatedUrl;
    use time::macros::datetime;

    fn brl(cents: i64) -> Money {
        Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
    }

    fn card(n: u32, store: &str, price: Option<i64>, condition: Condition) -> ListingCard {
        ListingCard {
            listing_id: ListingId::from_suffix(&format!("{n:026}")).unwrap(),
            source_id: SourceId::parse(store).unwrap(),
            native_id: n.to_string(),
            title: format!("Item {n}"),
            url: ValidatedUrl::parse("https://example.invalid/1").unwrap(),
            price: price.map(brl),
            price_kind: PriceKind::Fixed,
            previous_price: None,
            shipping: None,
            installments: None,
            condition,
            condition_raw: None,
            availability: Availability::Unknown,
            image_url: None,
            category: None,
            location: None,
            seller: None,
            gtin: None,
            published_at: None,
            observed_at: datetime!(2026-12-27 12:00 UTC),
            first_seen_at: datetime!(2026-12-27 12:00 UTC),
            last_seen_at: datetime!(2026-12-27 12:00 UTC),
            stale: false,
            stated: Default::default(),
        }
    }

    fn count(groups: &[FacetGroup], facet: Facet, value: &str) -> Option<u32> {
        groups
            .iter()
            .find(|group| group.facet == facet)?
            .choices
            .iter()
            .find(|choice| choice.value == value)
            .map(|choice| choice.count)
    }

    #[test]
    fn a_group_counts_its_choices_as_alternatives_and_narrows_the_others() {
        let cards = vec![
            card(1, "loja-a", Some(100), Condition::New),
            card(2, "loja-a", Some(200), Condition::Used),
            card(3, "loja-b", Some(300), Condition::New),
            card(4, "loja-b", None, Condition::Unknown),
        ];
        let tags = StoreTags::from([(SourceId::parse("loja-a").unwrap(), vec!["Games".into()])]);
        let mut chosen = Refinement::default();
        chosen.toggle(Facet::Condition, "new");
        let groups = facet_groups(&cards, &chosen, &tags);
        assert_eq!(count(&groups, Facet::Condition, "used"), Some(1));
        assert_eq!(count(&groups, Facet::Condition, UNKNOWN), Some(1));
        assert_eq!(count(&groups, Facet::Store, "loja-a"), Some(1));
        assert_eq!(count(&groups, Facet::Store, "loja-b"), Some(1));
        assert_eq!(count(&groups, Facet::Tag, "Games"), Some(1));
        assert_eq!(cards.iter().filter(|c| chosen.admits(c, &tags)).count(), 2);

        chosen.toggle(Facet::Condition, "used");
        assert_eq!(cards.iter().filter(|c| chosen.admits(c, &tags)).count(), 3);
        chosen.toggle(Facet::Condition, "used");
        chosen.toggle(Facet::Condition, "new");
        assert!(chosen.is_empty());
    }

    #[test]
    fn what_is_not_stated_is_its_own_choice_and_an_active_choice_never_disappears() {
        let mut free = card(1, "loja-a", Some(100), Condition::New);
        free.shipping = Shipping::from_raw_label("Frete grátis");
        free.location = Some(Location {
            state: Some("RJ".into()),
            ..Default::default()
        });
        free.seller = Some(Seller {
            name: Some("Loja A".into()),
            public_id: None,
        });
        let silent = card(2, "loja-a", None, Condition::Unknown);
        let cards = vec![free, silent];
        let mut chosen = Refinement::default();
        chosen.toggle(Facet::Shipping, SHIPPING_STATED);
        let groups = facet_groups(&cards, &chosen, &StoreTags::new());
        assert_eq!(count(&groups, Facet::Shipping, SHIPPING_FREE), Some(1));
        assert_eq!(count(&groups, Facet::Shipping, UNKNOWN), Some(1));
        assert_eq!(count(&groups, Facet::Shipping, SHIPPING_STATED), Some(0));

        // A price range leaves out what has no price: it is not zero.
        let ranged = Refinement {
            max_price: Some(brl(1_000)),
            ..Default::default()
        };
        assert!(ranged.admits(&cards[0], &StoreTags::new()));
        assert!(!ranged.admits(&cards[1], &StoreTags::new()));
        assert_eq!(ranged.len(), 1);
    }

    #[test]
    fn price_bands_split_at_round_amounts_and_count_everything_once() {
        let cards: Vec<ListingCard> = (1..=9)
            .map(|n| card(n, "loja-a", Some(i64::from(n) * 10_123), Condition::Unknown))
            .collect();
        let bands = price_bands(&cards, &Refinement::default(), &StoreTags::new());
        assert_eq!(bands.len(), 3);
        assert_eq!(bands.iter().map(|band| band.count).sum::<u32>(), 9);
        assert_eq!(bands[0].max, Some(brl(40_000)));
        assert!(price_bands(&cards[..3], &Refinement::default(), &StoreTags::new()).is_empty());
    }

    #[test]
    fn a_discount_exists_only_below_a_stated_previous_price() {
        let mut item = card(1, "loja-a", Some(7_500), Condition::New);
        assert_eq!(item.discount_percent(), None);
        item.previous_price = Some(brl(10_000));
        assert_eq!(item.discount_percent(), Some(25));
        item.previous_price = Some(brl(7_500));
        assert_eq!(item.discount_percent(), None);
    }

    #[test]
    fn the_kind_is_the_closest_category_in_one_way_of_writing() {
        let mut card = card(1, "loja-a", Some(100), Condition::New);
        let tags = StoreTags::new();
        for (category, kind) in [
            (Some("Hardware/SSD/SSD SATA"), "Ssd sata"),
            (Some("Casa > Geladeiras > "), "Geladeiras"),
            (Some("ÓLEOS"), "Óleos"),
            (Some(" / "), UNKNOWN),
            (None, UNKNOWN),
        ] {
            card.category = category.map(str::to_owned);
            assert_eq!(values_of(Facet::Kind, &card, &tags), [kind]);
        }
    }
}
