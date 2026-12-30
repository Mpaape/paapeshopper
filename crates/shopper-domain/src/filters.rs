//! Local filter evaluation. A filter is applied locally only over fields the
//! observation actually knows; unknown is never treated as zero, new or
//! "probably nearby": the item is excluded with a counted reason instead.

use crate::listing::PriceKind;
use crate::money::Money;
use crate::normalize::matching_key;
use crate::search::{exclusion, ListingCard, SearchFilters};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterVerdict {
    Eligible,
    Excluded(&'static str),
}

/// Evaluates `filters` against one card. The engine passes only the residual
/// filters that the source did not already apply server-side.
pub fn evaluate_local_filters(card: &ListingCard, filters: &SearchFilters) -> FilterVerdict {
    // --- price bounds ---
    if filters.min_price.is_some() || filters.max_price.is_some() {
        let Some(price) = card.price.as_ref() else {
            return FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE);
        };
        if !card.price_kind.is_comparable_sale_price() {
            return FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE);
        }
        if let Some(min) = &filters.min_price {
            if price.currency() != min.currency() {
                return FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE);
            }
            if price.minor_units() < min.minor_units() {
                return FilterVerdict::Excluded(exclusion::PRICE_OUT_OF_RANGE);
            }
        }
        if let Some(max) = &filters.max_price {
            if price.currency() != max.currency() {
                return FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE);
            }
            if price.minor_units() > max.minor_units() {
                return FilterVerdict::Excluded(exclusion::PRICE_OUT_OF_RANGE);
            }
        }
    }

    // --- condition ---
    if !filters.conditions.is_empty() {
        if card.condition == crate::listing::Condition::Unknown {
            return FilterVerdict::Excluded(exclusion::UNKNOWN_CONDITION);
        }
        if !filters.conditions.contains(&card.condition) {
            return FilterVerdict::Excluded(exclusion::CONDITION_MISMATCH);
        }
    }

    // --- category ---
    if !filters.categories.is_empty() {
        let Some(category) = card.category.as_deref() else {
            return FilterVerdict::Excluded(exclusion::UNCONFIRMED_CATEGORY);
        };
        let key = matching_key(category);
        let matches = filters
            .categories
            .iter()
            .any(|wanted| matching_key(wanted) == key);
        if !matches {
            return FilterVerdict::Excluded(exclusion::CATEGORY_MISMATCH);
        }
    }

    // --- seller ---
    if !filters.sellers.is_empty() {
        let Some(seller) = card.seller.as_ref() else {
            return FilterVerdict::Excluded(exclusion::UNCONFIRMED_SELLER);
        };
        let names: Vec<String> = [seller.name.as_deref(), seller.public_id.as_deref()]
            .into_iter()
            .flatten()
            .map(matching_key)
            .collect();
        let matches = filters
            .sellers
            .iter()
            .any(|wanted| names.iter().any(|n| *n == matching_key(wanted)));
        if !matches {
            return FilterVerdict::Excluded(exclusion::SELLER_MISMATCH);
        }
    }

    // --- location ---
    if let Some(location) = &filters.location {
        if !location.is_empty() {
            // Radius and postal code cannot be confirmed from city/state text
            // alone; they are reported as unconfirmed rather than guessed.
            if location.radius_km.is_some() || location.postal_code.is_some() {
                return FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION);
            }
            let Some(card_location) = card.location.as_ref() else {
                return FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION);
            };
            if let Some(city) = &location.city {
                match card_location.city.as_deref() {
                    Some(card_city) if matching_key(card_city) == matching_key(city) => {}
                    Some(_) => return FilterVerdict::Excluded(exclusion::LOCATION_MISMATCH),
                    None => return FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION),
                }
            }
            if let Some(state) = &location.state {
                match card_location.state.as_deref() {
                    Some(card_state) if matching_key(card_state) == matching_key(state) => {}
                    Some(_) => return FilterVerdict::Excluded(exclusion::LOCATION_MISMATCH),
                    None => return FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION),
                }
            }
        }
    }

    FilterVerdict::Eligible
}

/// Whether a price bound can be evaluated at all for a card with the given
/// currency, used to classify exclusions precisely.
pub fn price_is_comparable(card: &ListingCard, bound: &Money) -> bool {
    card.price
        .as_ref()
        .is_some_and(|p| p.currency() == bound.currency())
        && card.price_kind.is_comparable_sale_price()
        && card.price_kind != PriceKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ListingId, SourceId};
    use crate::listing::{Condition, Location, Seller};
    use crate::money::Currency;
    use crate::search::LocationFilter;
    use crate::validated_url::ValidatedUrl;
    use time::macros::datetime;

    fn brl(cents: i64) -> Money {
        Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
    }

    fn card() -> ListingCard {
        ListingCard {
            listing_id: ListingId::from_suffix("01j00000000000000000000001").unwrap(),
            source_id: SourceId::parse("loja-exemplo").unwrap(),
            native_id: "1".into(),
            title: "Console".into(),
            url: ValidatedUrl::parse("https://example.invalid/1").unwrap(),
            price: Some(brl(20_000)),
            price_kind: PriceKind::Fixed,
            previous_price: None,
            shipping: None,
            installments: None,
            condition: Condition::Used,
            condition_raw: Some("Usado".into()),
            availability: crate::listing::Availability::Unknown,
            image_url: None,
            category: Some("Games".into()),
            location: Some(Location {
                city: Some("Rio de Janeiro".into()),
                state: Some("RJ".into()),
                ..Default::default()
            }),
            seller: Some(Seller {
                name: Some("Loja Exemplo".into()),
                public_id: None,
            }),
            gtin: None,
            published_at: None,
            observed_at: datetime!(2026-12-27 12:00 UTC),
            first_seen_at: datetime!(2026-12-27 12:00 UTC),
            last_seen_at: datetime!(2026-12-27 12:00 UTC),
            stale: false,
            stated: Default::default(),
        }
    }

    #[test]
    fn unknown_price_is_excluded_by_ceiling() {
        let mut c = card();
        c.price = None;
        let filters = SearchFilters {
            max_price: Some(brl(25_000)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE)
        );
        // Without a price filter the unknown price is perfectly eligible.
        assert_eq!(
            evaluate_local_filters(&c, &SearchFilters::default()),
            FilterVerdict::Eligible
        );
    }

    #[test]
    fn price_bounds_are_inclusive_and_strict_about_kind_and_currency() {
        let c = card();
        let filters = SearchFilters {
            min_price: Some(brl(20_000)),
            max_price: Some(brl(20_000)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Eligible
        );

        let mut bid = card();
        bid.price_kind = PriceKind::Bid;
        let filters = SearchFilters {
            max_price: Some(brl(25_000)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&bid, &filters),
            FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE)
        );

        let mut usd = card();
        usd.price = Some(Money::new(Currency::parse("USD").unwrap(), 100).unwrap());
        assert_eq!(
            evaluate_local_filters(&usd, &filters),
            FilterVerdict::Excluded(exclusion::UNKNOWN_PRICE)
        );

        let cheap = SearchFilters {
            max_price: Some(brl(15_000)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &cheap),
            FilterVerdict::Excluded(exclusion::PRICE_OUT_OF_RANGE)
        );
    }

    #[test]
    fn condition_and_category_filter_unknown_versus_mismatch() {
        let mut c = card();
        c.condition = Condition::Unknown;
        c.category = None;
        let filters = SearchFilters {
            conditions: vec![Condition::Used],
            categories: vec!["games".into()],
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Excluded(exclusion::UNKNOWN_CONDITION)
        );
        c.condition = Condition::New;
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Excluded(exclusion::CONDITION_MISMATCH)
        );
        c.condition = Condition::Used;
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Excluded(exclusion::UNCONFIRMED_CATEGORY)
        );
        c.category = Some("Games".into());
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Eligible
        );
    }

    #[test]
    fn unsupported_location_filter_is_reported() {
        let c = card();
        let radius = SearchFilters {
            location: Some(LocationFilter {
                city: Some("Rio de Janeiro".into()),
                radius_km: Some(20),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &radius),
            FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION)
        );
        let no_location = SearchFilters {
            location: Some(LocationFilter {
                city: Some("São Paulo".into()),
                state: Some("SP".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &no_location),
            FilterVerdict::Excluded(exclusion::LOCATION_MISMATCH)
        );
        let mut c2 = card();
        c2.location = None;
        let rio = SearchFilters {
            location: Some(LocationFilter {
                city: Some("Rio de Janeiro".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c2, &rio),
            FilterVerdict::Excluded(exclusion::UNCONFIRMED_LOCATION)
        );
        // Accent and case differences do not defeat a confirmed match.
        let mut c3 = card();
        c3.location = Some(Location {
            city: Some("Sao Paulo".into()),
            state: Some("SP".into()),
            ..Default::default()
        });
        let sp = SearchFilters {
            location: Some(LocationFilter {
                city: Some("São Paulo".into()),
                state: Some("sp".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(evaluate_local_filters(&c3, &sp), FilterVerdict::Eligible);
    }

    #[test]
    fn seller_filter_matches_name_or_public_id() {
        let c = card();
        let filters = SearchFilters {
            sellers: vec!["loja exemplo".into()],
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &filters),
            FilterVerdict::Eligible
        );
        let other = SearchFilters {
            sellers: vec!["outra loja".into()],
            ..Default::default()
        };
        assert_eq!(
            evaluate_local_filters(&c, &other),
            FilterVerdict::Excluded(exclusion::SELLER_MISMATCH)
        );
        let mut c2 = card();
        c2.seller = None;
        assert_eq!(
            evaluate_local_filters(&c2, &filters),
            FilterVerdict::Excluded(exclusion::UNCONFIRMED_SELLER)
        );
    }
}
