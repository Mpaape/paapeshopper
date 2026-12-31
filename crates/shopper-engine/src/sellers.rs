//! Who sells an offer and how it is delivered, from what the store printed.
//! Nothing is asked of a store here, and what it does not say is named.

use std::collections::BTreeSet;

use serde::Serialize;
use shopper_domain::auth::Principal;
use shopper_domain::devices::STATED_OFFICIAL;
use shopper_domain::normalize::matching_key;
use shopper_domain::ordering::sort_cards;
use shopper_domain::search::{ListingCard, SortOrder};
use shopper_domain::{ListingId, SourceId};

use crate::error::EngineError;
use crate::Engine;

/// The latest searches of the person that are looked at for other offers.
const RUNS_LOOKED_AT: u16 = 12;
const OTHER_OFFERS: usize = 12;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SellerView {
    pub source: SourceId,
    pub store: String,
    pub name: Option<String>,
    pub public_id: Option<String>,
    /// The name of the official store, when the store marks it as one.
    pub official_store: Option<String>,
    pub city: Option<String>,
    pub state: Option<String>,
    /// What this store did not say of the seller.
    pub not_stated: Vec<&'static str>,
    /// Other offers of the same name in the same store, among the recent
    /// searches of the person.
    #[serde(skip)]
    pub other_offers: Vec<ListingCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveryView {
    pub source: SourceId,
    pub store: String,
    /// What the store printed, as it is.
    pub label: Option<String>,
    /// Known only when the store printed something.
    pub free: Option<bool>,
    pub not_stated: Vec<&'static str>,
}

/// The names of the fields that are empty.
fn missing(fields: &[(&'static str, bool)]) -> Vec<&'static str> {
    fields
        .iter()
        .filter(|(_, stated)| !stated)
        .map(|(name, _)| *name)
        .collect()
}

impl Engine {
    pub async fn seller_of(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<SellerView, EngineError> {
        let card = self.get_listing(principal, id).await?.card;
        let other_offers = self.others_of_seller(principal, &card).await?;
        let seller = card.seller.clone().unwrap_or_default();
        let place = card.location.clone().unwrap_or_default();
        let official_store = card.stated.get(STATED_OFFICIAL).cloned();
        let not_stated = missing(&[
            ("name", seller.name.is_some()),
            ("official_store", official_store.is_some()),
            ("city", place.city.is_some()),
            ("state", place.state.is_some()),
            // No store that is read here tells these of who sells.
            ("reputation", false),
            ("sales", false),
            ("since", false),
        ]);
        Ok(SellerView {
            store: self.store_name(&card.source_id),
            source: card.source_id,
            name: seller.name,
            public_id: seller.public_id,
            official_store,
            city: place.city,
            state: place.state,
            not_stated,
            other_offers,
        })
    }

    async fn others_of_seller(
        &self,
        principal: &Principal,
        card: &ListingCard,
    ) -> Result<Vec<ListingCard>, EngineError> {
        let name_of = |card: &ListingCard| {
            let name = card.seller.as_ref()?.name.as_deref()?;
            Some(matching_key(name)).filter(|key| !key.is_empty())
        };
        let Some(name) = name_of(card) else {
            return Ok(Vec::new());
        };
        let runs = self
            .repo
            .recent_search_runs(&principal.person_id, RUNS_LOOKED_AT)
            .await
            .map_err(EngineError::from)?;
        let mut seen = BTreeSet::from([card.listing_id.clone()]);
        let mut others = Vec::new();
        for run in runs {
            let cards = self
                .repo
                .search_cards(&run.id)
                .await
                .map_err(EngineError::from)?;
            others.extend(cards.into_iter().filter(|other| {
                other.source_id == card.source_id
                    && name_of(other).as_ref() == Some(&name)
                    && seen.insert(other.listing_id.clone())
            }));
        }
        let currency = self.default_reference_currency(&Default::default());
        sort_cards(&mut others, &card.title, SortOrder::PriceAsc, &currency);
        others.truncate(OTHER_OFFERS);
        Ok(others)
    }

    pub async fn delivery_of(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<DeliveryView, EngineError> {
        let card = self.get_listing(principal, id).await?.card;
        let not_stated = missing(&[
            ("label", card.shipping.is_some()),
            // Both depend on a place, and none is ever sent to a store.
            ("cost_to_a_place", false),
            ("days", false),
        ]);
        Ok(DeliveryView {
            store: self.store_name(&card.source_id),
            source: card.source_id,
            free: card.shipping.as_ref().map(|shipping| shipping.free),
            label: card.shipping.map(|shipping| shipping.label),
            not_stated,
        })
    }
}
