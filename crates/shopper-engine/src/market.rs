//! What others ask for the same thing now: numbers of offers the stores
//! showed, and no guess. With too few of them there is no middle to tell.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use shopper_domain::auth::Principal;
use shopper_domain::matching::{Wanted, WordMatch};
use shopper_domain::normalize::matching_key;
use shopper_domain::search::{ListingCard, SearchRun, SearchState};
use shopper_domain::{Condition, Money, PriceKind, SourceId};

use crate::devices::Asker;
use crate::error::EngineError;
use crate::Engine;

/// Fewer comparable offers than this have no median.
pub const ENOUGH: usize = 5;
const EXAMPLES: usize = 8;

/// The middle of the comparable prices: a quarter of the offers ask at most
/// `quarter`, half of them at most `median`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Middle {
    pub quarter: Money,
    pub median: Money,
    pub three_quarters: Money,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarketPrices {
    pub query: String,
    pub condition: Option<Condition>,
    /// Stores are still answering; the numbers may change.
    pub running: bool,
    pub comparable: usize,
    /// Why the other offers of the search are not counted.
    pub left_out: BTreeMap<&'static str, usize>,
    pub lowest: Option<Money>,
    pub highest: Option<Money>,
    pub middle: Option<Middle>,
    /// Offers next to the middle, from the lowest price.
    #[serde(skip)]
    pub examples: Vec<ListingCard>,
    /// Every comparable price, in order, for the drawing of the page.
    #[serde(skip)]
    pub prices: Vec<i64>,
}

/// The value a part of the sorted prices is at or below.
fn at_part(prices: &[i64], part: usize, of: usize) -> i64 {
    prices[(prices.len() * part).div_ceil(of).max(1) - 1]
}

fn median(prices: &[i64]) -> i64 {
    let half = prices.len() / 2;
    if prices.len() % 2 == 1 {
        prices[half]
    } else {
        prices[half - 1] + (prices[half] - prices[half - 1]) / 2
    }
}

/// A seller lists one thing under several titles at one price: that is one
/// offer. Without the name of the seller nothing is taken for another.
fn same_offer(card: &ListingCard) -> Option<(SourceId, String, i64)> {
    let seller = card.seller.as_ref()?.name.as_deref()?;
    let price = card.price.as_ref()?.minor_units();
    Some((card.source_id.clone(), matching_key(seller), price))
}

/// Why an offer says nothing about the price asked for one like it.
fn reason_out(
    card: &ListingCard,
    wanted: &Wanted,
    condition: Option<Condition>,
    stores: &[SourceId],
) -> Option<&'static str> {
    if !stores.is_empty() && !stores.contains(&card.source_id) {
        Some("other_store")
    } else if wanted.judge(card) != WordMatch::All {
        Some("other_words")
    } else if card.price.is_none() {
        Some("no_price")
    } else if !matches!(
        card.price_kind,
        PriceKind::Fixed | PriceKind::Pix | PriceKind::Card
    ) {
        Some("not_a_whole_price")
    } else if card.availability.is_gone() {
        Some("not_available")
    } else if condition.is_some_and(|condition| card.condition != condition) {
        Some("other_condition")
    } else {
        None
    }
}

impl Engine {
    /// Asks the stores, or takes the answer they gave a moment ago, and waits
    /// up to `wait` for them.
    pub async fn suggest_price(
        self: &Arc<Self>,
        principal: &Principal,
        query: &str,
        condition: Option<Condition>,
        stores: &[SourceId],
        wait: Duration,
    ) -> Result<MarketPrices, EngineError> {
        let run = self
            .open_search_as(principal, query, Asker::Program)
            .await?;
        self.wait_for_search(&run.id, wait).await?;
        self.market_of(principal, run, condition, stores).await
    }

    /// The same from the last search for these words, without asking anybody.
    pub async fn seen_prices(
        &self,
        principal: &Principal,
        query: &str,
        condition: Option<Condition>,
    ) -> Result<Option<MarketPrices>, EngineError> {
        match self.last_search(principal, query).await? {
            Some(run) => self
                .market_of(principal, run, condition, &[])
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    async fn market_of(
        &self,
        principal: &Principal,
        run: SearchRun,
        condition: Option<Condition>,
        stores: &[SourceId],
    ) -> Result<MarketPrices, EngineError> {
        let state = self.search_status(principal, &run.id).await?.status;
        let condition = condition.filter(|condition| *condition != Condition::Unknown);
        let wanted = Wanted::new(&run.request.query);
        let currency = self.default_reference_currency(&Default::default());
        // The terms of the program of a store rule out mixing what its API
        // gives with the offers of others (ADR 0011).
        let official = self.official_source();
        let mut left_out: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut cards = Vec::new();
        let mut counted = HashSet::new();
        for card in self
            .repo
            .search_cards(&run.id)
            .await
            .map_err(EngineError::from)?
        {
            let out = if official.as_ref() == Some(&card.source_id) {
                Some("terms_of_the_store")
            } else if let Some(reason) = reason_out(&card, &wanted, condition, stores) {
                Some(reason)
            } else if card
                .price
                .as_ref()
                .is_some_and(|price| *price.currency() != currency)
            {
                Some("other_currency")
            } else if principal.token_id.is_some() && self.read_by_device(&card.listing_id).await {
                // What a device read is for the page of the person.
                Some("only_on_page")
            } else if same_offer(&card).is_some_and(|offer| !counted.insert(offer)) {
                Some("repeated")
            } else {
                None
            };
            match out {
                Some(reason) => *left_out.entry(reason).or_default() += 1,
                None => cards.push(card),
            }
        }
        let cents = |card: &ListingCard| card.price.as_ref().map_or(0, Money::minor_units);
        cards.sort_by_key(cents);
        let prices: Vec<i64> = cards.iter().map(cents).collect();
        let amount = |minor| Money::new(currency.clone(), minor).map_err(EngineError::from);
        let middle = if prices.len() >= ENOUGH {
            Some(Middle {
                quarter: amount(at_part(&prices, 1, 4))?,
                median: amount(median(&prices))?,
                three_quarters: amount(at_part(&prices, 3, 4))?,
            })
        } else {
            None
        };
        let skip = cards.len().saturating_sub(EXAMPLES) / 2;
        Ok(MarketPrices {
            query: run.request.query,
            condition,
            running: matches!(state, SearchState::Queued | SearchState::Running),
            comparable: prices.len(),
            left_out,
            lowest: prices.first().copied().map(amount).transpose()?,
            highest: prices.last().copied().map(amount).transpose()?,
            middle,
            examples: cards.into_iter().skip(skip).take(EXAMPLES).collect(),
            prices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_the_prices_is_of_prices_that_were_asked() {
        let odd = [100, 200, 300, 400, 1000];
        assert_eq!(median(&odd), 300);
        assert_eq!((at_part(&odd, 1, 4), at_part(&odd, 3, 4)), (200, 400));
        let even = [100, 200, 300, 401, 500, 600];
        assert_eq!(median(&even), 350);
        assert_eq!((at_part(&even, 1, 4), at_part(&even, 3, 4)), (200, 500));
    }
}
