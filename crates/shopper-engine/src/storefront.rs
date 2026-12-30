//! What the storefront shows: one collected result set narrowed and counted
//! without asking the stores again, what a person was looking for, reductions
//! and the same product elsewhere.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use shopper_domain::auth::{Principal, Scope};
use shopper_domain::facets::{
    facet_groups, price_bands, FacetGroup, PriceBand, Refinement, StoreTags,
};
use shopper_domain::matching::{Wanted, WordMatch};
use shopper_domain::normalize::matching_key;
use shopper_domain::ordering::sort_cards;
use shopper_domain::ports::PriceDrop;
use shopper_domain::search::{
    ListingCard, SearchPage, SearchRequest, SearchRun, SearchState, SortOrder, MAX_LIMIT,
};
use shopper_domain::source::OperationName;
use shopper_domain::{
    Availability, Condition, Currency, ErrorCode, PersonId, PriceKind, SearchId, SourceId,
    ValidatedUrl,
};
use time::OffsetDateTime;

use crate::devices::{Asker, Standing};
use crate::error::EngineError;
use crate::official::Connection;
use crate::Engine;

/// How long a finished search answers the same words before the stores are
/// asked again. Asking again is always one button away.
pub const RESULTS_FRESH_SECONDS: i64 = 900;
pub const RESULTS_PER_PAGE: usize = 24;
const RUNS_LOOKED_AT: u16 = 60;

/// Offers of one product, told by the code printed on it. An offer without a
/// code stands alone: a like title is not proof of a like product.
#[derive(Debug, Clone)]
pub struct Together {
    /// The cheapest one that says it can be bought.
    pub best: ListingCard,
    /// The others, from the lowest price to the highest.
    pub others: Vec<ListingCard>,
}

/// Puts the offers of one product where the first of them stood.
fn together(cards: Vec<ListingCard>, currency: &Currency) -> Vec<Together> {
    // A used one is not the same offer as a new one, nor as one whose store
    // does not say: only like condition stands together.
    let mut places: HashMap<(String, Condition), usize> = HashMap::new();
    let mut groups: Vec<Vec<ListingCard>> = Vec::with_capacity(cards.len());
    for card in cards {
        let condition = card.condition;
        match card.gtin.clone().and_then(|code| {
            let next = groups.len();
            match places.entry((code, condition)) {
                Entry::Occupied(place) => Some(*place.get()),
                Entry::Vacant(place) => {
                    place.insert(next);
                    None
                }
            }
        }) {
            Some(place) => groups[place].push(card),
            None => groups.push(vec![card]),
        }
    }
    groups
        .into_iter()
        .map(|mut offers| {
            if offers.len() > 1 {
                sort_cards(&mut offers, "", SortOrder::PriceAsc, currency);
                // Stable: only what cannot be bought goes behind.
                offers.sort_by_key(|card| card.availability == Availability::OutOfStock);
            }
            let best = offers.remove(0);
            Together {
                best,
                others: offers,
            }
        })
        .collect()
}

/// The listings a search shows without being asked for more, and how many
/// with only part of the words stay behind.
struct Answering {
    cards: Vec<ListingCard>,
    behind: usize,
    words: WordMatch,
}

fn answering(query: &str, cards: Vec<ListingCard>, part_of_words: bool) -> Answering {
    let wanted = Wanted::new(query);
    let judged: Vec<(WordMatch, ListingCard)> = cards
        .into_iter()
        .map(|card| (wanted.judge(&card), card))
        .collect();
    let words = judged
        .iter()
        .map(|(words, _)| *words)
        .max()
        .unwrap_or(WordMatch::All);
    let all = judged.len();
    let with_every_word = judged
        .iter()
        .filter(|(words, _)| *words == WordMatch::All)
        .count();
    let only = words == WordMatch::All && !part_of_words;
    Answering {
        cards: judged
            .into_iter()
            .filter(|(words, _)| !only || *words == WordMatch::All)
            .map(|(_, card)| card)
            .collect(),
        behind: if words == WordMatch::All {
            all - with_every_word
        } else {
            0
        },
        words,
    }
}

/// Why a store took no part in a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbsentWhy {
    /// It has an official API and something is still missing for this person.
    Connect(Connection),
    /// Its access basis does not authorize reading it.
    NotAuthorized,
    SwitchedOff,
    /// It was turned on after the search.
    NotAskedYet,
}

#[derive(Debug, Clone)]
pub struct Absent {
    pub source_id: SourceId,
    pub name: String,
    pub why: AbsentWhy,
}

/// One page of a narrowed result set, with the counts of every choice.
#[derive(Debug, Clone)]
pub struct Results {
    /// Status of the run and of each store; `items` is empty.
    pub status: SearchPage,
    pub started_at: OffsetDateTime,
    /// Stores of this server that were not asked, and why.
    pub absent: Vec<Absent>,
    /// Stores a person can connect an account of, asked or not.
    pub connectable: Vec<SourceId>,
    pub cards: Vec<Together>,
    pub groups: Vec<FacetGroup>,
    pub bands: Vec<PriceBand>,
    /// Listings that pass every choice.
    pub total: usize,
    /// How many places they take: offers of one product share one.
    pub products: usize,
    /// Listings that answer the words, before any choice.
    pub collected: usize,
    /// Listings with only part of the words, when others have all of them;
    /// shown or not, as `Refinement::part_of_words` says.
    pub part_of_words: usize,
    /// The most any listing has of the words.
    pub words: WordMatch,
    /// Listings with a price of another kind than the usual one, which a
    /// price order puts after the others, by kind.
    pub other_prices: Vec<(PriceKind, usize)>,
    /// Listings whose title has the words as something they are made for or
    /// have inside; a price order puts them last.
    pub only_mentioned: usize,
    /// Listings a price range leaves out only because their price is unknown.
    pub without_price: usize,
    pub page: usize,
    pub pages: usize,
}

/// A search the person made before.
#[derive(Debug, Clone)]
pub struct PastSearch {
    pub query: String,
    pub at: OffsetDateTime,
    pub found: usize,
    pub photos: Vec<ValidatedUrl>,
}

impl Engine {
    fn storefront_request(query: &str) -> Result<SearchRequest, EngineError> {
        SearchRequest {
            query: query.to_owned(),
            limit: Some(MAX_LIMIT),
            ..Default::default()
        }
        .validated()
        .map_err(EngineError::from)
    }

    /// The person's current search for these words: the one running, or one
    /// that ended a short time ago; otherwise the stores are asked. A search
    /// in which no store answered is never reused.
    pub async fn open_search(
        self: &Arc<Self>,
        principal: &Principal,
        query: &str,
    ) -> Result<SearchRun, EngineError> {
        self.open_search_as(principal, query, Asker::Person).await
    }

    pub async fn open_search_as(
        self: &Arc<Self>,
        principal: &Principal,
        query: &str,
        asker: Asker,
    ) -> Result<SearchRun, EngineError> {
        principal
            .require(Scope::ListingsRead)
            .map_err(EngineError::from)?;
        let request = Self::storefront_request(query)?;
        let key = request.canonical_key();
        // Two requests for one page (a page and its own refresh) are one search.
        let _turn = self.opening.lock().await;
        let now = self.now();
        let runs = self
            .repo
            .recent_search_runs(&principal.person_id, RUNS_LOOKED_AT)
            .await
            .map_err(EngineError::from)?;
        let current = runs.into_iter().find(|run| {
            run.request.canonical_key() == key
                && (now - run.created_at).whole_seconds() < RESULTS_FRESH_SECONDS
                && match run.state {
                    SearchState::Complete | SearchState::Partial => true,
                    SearchState::Queued | SearchState::Running => now < run.deadline_at,
                    SearchState::Failed => self.is_last_word(run, now),
                    SearchState::Cancelled => false,
                }
        });
        match current {
            Some(run) if !self.a_device_was_left_out(&run, asker).await? => Ok(run),
            _ => self.search_as(principal, request, asker).await,
        }
    }

    /// The latest search for these words, whatever became of it. A page that
    /// refreshes itself asks this: only a person starts a search.
    pub async fn last_search(
        &self,
        principal: &Principal,
        query: &str,
    ) -> Result<Option<SearchRun>, EngineError> {
        let key = Self::storefront_request(query)?.canonical_key();
        Ok(self
            .repo
            .recent_search_runs(&principal.person_id, RUNS_LOOKED_AT)
            .await
            .map_err(EngineError::from)?
            .into_iter()
            .find(|run| run.request.canonical_key() == key))
    }

    /// The search in memory is of before the yes to a store, or was asked by a
    /// program: a device can now add what is not in it.
    async fn a_device_was_left_out(
        &self,
        run: &SearchRun,
        asker: Asker,
    ) -> Result<bool, EngineError> {
        if asker == Asker::Program {
            return Ok(false);
        }
        let asked = self
            .repo
            .search_source_statuses(&run.id)
            .await
            .map_err(EngineError::from)?;
        for descriptor in self.registry.descriptors() {
            if !asked.iter().any(|status| status.source_id == descriptor.id)
                && self.device_standing(&run.person_id, &descriptor.id) == Some(Standing::Ready)
                && self
                    .effective_search_enabled(&descriptor, &run.person_id)
                    .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A failure is shown for a moment, so that a page does not ask the
    /// stores again each time it refreshes itself.
    fn is_last_word(&self, run: &SearchRun, now: OffsetDateTime) -> bool {
        run.finished_at
            .is_some_and(|at| (now - at).whole_seconds() < 30)
    }

    /// Asks the stores again for the same words.
    pub async fn renew_search(
        self: &Arc<Self>,
        principal: &Principal,
        query: &str,
        asker: Asker,
    ) -> Result<SearchRun, EngineError> {
        principal
            .require(Scope::ListingsRead)
            .map_err(EngineError::from)?;
        self.search_as(principal, Self::storefront_request(query)?, asker)
            .await
    }

    pub async fn search_run(
        &self,
        principal: &Principal,
        id: &SearchId,
    ) -> Result<SearchRun, EngineError> {
        self.repo
            .get_search_run(id)
            .await
            .map_err(EngineError::from)?
            .filter(|run| run.person_id == principal.person_id)
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "search not found"))
    }

    /// The stores of this server that are not among `asked`, those that only
    /// miss a connection first. Synthetic test origins are not stores.
    pub async fn absent_stores(
        &self,
        principal: &Principal,
        asked: &[SourceId],
    ) -> Result<Vec<Absent>, EngineError> {
        let mut absent = Vec::new();
        for view in self.sources_for(principal).await? {
            let id = &view.descriptor.id;
            if view.fixture
                || asked.contains(id)
                || !view.descriptor.supports(OperationName::Search)
            {
                continue;
            }
            let connection = self.official_connection(&principal.person_id, id).await;
            let why = match connection {
                _ if view.enabled => AbsentWhy::NotAskedYet,
                Some(connection) => AbsentWhy::Connect(connection),
                None if !view.authorized => AbsentWhy::NotAuthorized,
                None => AbsentWhy::SwitchedOff,
            };
            absent.push(Absent {
                source_id: view.descriptor.id,
                name: view.descriptor.name,
                why,
            });
        }
        absent.sort_by_key(|store| !matches!(store.why, AbsentWhy::Connect(_)));
        Ok(absent)
    }

    pub async fn store_tags(&self) -> Result<StoreTags, EngineError> {
        Ok(self
            .list_sources()
            .await?
            .into_iter()
            .map(|view| (view.descriptor.id, view.tags))
            .collect())
    }

    /// Narrows, orders and counts what a search collected so far.
    pub async fn results(
        &self,
        principal: &Principal,
        run: &SearchRun,
        refinement: &Refinement,
        order: SortOrder,
        page: usize,
    ) -> Result<Results, EngineError> {
        let status = self.search_status(principal, &run.id).await?;
        let cards = self
            .repo
            .search_cards(&run.id)
            .await
            .map_err(EngineError::from)?;
        let Answering {
            cards,
            behind,
            words,
        } = answering(&run.request.query, cards, refinement.part_of_words);
        let asked: Vec<SourceId> = status
            .sources
            .iter()
            .map(|source| source.source_id.clone())
            .collect();
        let absent = self.absent_stores(principal, &asked).await?;
        let connectable = self.official_source().into_iter().collect();
        let tags = self.store_tags().await?;
        let groups = facet_groups(&cards, refinement, &tags);
        let bands = price_bands(&cards, refinement, &tags);
        let collected = cards.len();
        let unpriced = Refinement {
            min_price: None,
            max_price: None,
            ..refinement.clone()
        };
        let without_price = if refinement.has_price() {
            cards
                .iter()
                .filter(|card| card.price.is_none() && unpriced.admits(card, &tags))
                .count()
        } else {
            0
        };
        let mut kept: Vec<ListingCard> = cards
            .into_iter()
            .filter(|card| refinement.admits(card, &tags))
            .collect();
        let currency = self.default_reference_currency(&run.request.filters);
        sort_cards(&mut kept, &run.request.query, order, &currency);
        let total = kept.len();
        let mut other_prices: Vec<(PriceKind, usize)> = Vec::new();
        for card in &kept {
            let kind = card.price_kind;
            if card.price.is_none() || kind == PriceKind::Fixed {
                continue;
            }
            match other_prices.iter_mut().find(|(seen, _)| *seen == kind) {
                Some((_, count)) => *count += 1,
                None => other_prices.push((kind, 1)),
            }
        }
        other_prices.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let wanted = Wanted::new(&run.request.query);
        let only_mentioned = kept
            .iter()
            .filter(|card| !wanted.names(&card.title))
            .count();
        let kept = together(kept, &currency);
        let products = kept.len();
        let pages = products.div_ceil(RESULTS_PER_PAGE).max(1);
        let page = page.clamp(1, pages);
        Ok(Results {
            status,
            started_at: run.created_at,
            absent,
            connectable,
            cards: kept
                .into_iter()
                .skip((page - 1) * RESULTS_PER_PAGE)
                .take(RESULTS_PER_PAGE)
                .collect(),
            groups,
            bands,
            total,
            products,
            collected,
            part_of_words: behind,
            words,
            other_prices,
            only_mentioned,
            without_price,
            page,
            pages,
        })
    }

    /// The person's latest different searches that found something.
    pub async fn past_searches(
        &self,
        principal: &Principal,
        limit: usize,
    ) -> Result<Vec<PastSearch>, EngineError> {
        let runs = self
            .repo
            .recent_search_runs(&principal.person_id, RUNS_LOOKED_AT)
            .await
            .map_err(EngineError::from)?;
        let mut seen = BTreeSet::new();
        let mut past = Vec::new();
        for run in runs {
            if past.len() == limit {
                break;
            }
            if !seen.insert(matching_key(&run.request.query)) {
                continue;
            }
            let cards = self
                .repo
                .search_cards(&run.id)
                .await
                .map_err(EngineError::from)?;
            let cards = answering(&run.request.query, cards, false).cards;
            if cards.is_empty() {
                continue;
            }
            past.push(PastSearch {
                query: run.request.query,
                at: run.created_at,
                found: cards.len(),
                photos: cards
                    .into_iter()
                    .filter_map(|card| card.image_url)
                    .take(4)
                    .collect(),
            });
        }
        Ok(past)
    }

    /// Forgets some of the listings nobody kept and nobody has seen for long.
    pub async fn forget_old_listings(&self) -> Result<u64, EngineError> {
        let before = self.now() - time::Duration::days(self.config.listing_days);
        self.repo
            .forget_old_listings(before, 500)
            .await
            .map_err(EngineError::from)
    }

    pub async fn price_drops(
        &self,
        principal: &Principal,
        limit: u16,
    ) -> Result<Vec<PriceDrop>, EngineError> {
        self.repo
            .price_drops(&principal.person_id, limit)
            .await
            .map_err(EngineError::from)
    }

    /// Listings of other stores, among the person's own recent results, that
    /// have the same product code, or whose title has exactly the same words.
    /// A similar title is not claimed to be the same product.
    pub async fn same_title_elsewhere(
        &self,
        principal: &Principal,
        card: &ListingCard,
    ) -> Result<Vec<ListingCard>, EngineError> {
        let words = title_words(&card.title);
        let runs = self
            .repo
            .recent_search_runs(&principal.person_id, 12)
            .await
            .map_err(EngineError::from)?;
        let mut seen = BTreeSet::from([card.listing_id.to_string()]);
        let mut same = Vec::new();
        for run in runs {
            for other in self
                .repo
                .search_cards(&run.id)
                .await
                .map_err(EngineError::from)?
            {
                if other.source_id != card.source_id
                    && (is_same_code(card, &other) || title_words(&other.title) == words)
                    && seen.insert(other.listing_id.to_string())
                {
                    same.push(other);
                }
            }
        }
        let currency = self.default_reference_currency(&Default::default());
        sort_cards(&mut same, &card.title, SortOrder::PriceAsc, &currency);
        Ok(same)
    }

    /// The profile of a name paapeOS vouched for through the reverse proxy:
    /// the one linked by the app protocol, or one of its own until then. It is
    /// never the profile of a local token that happens to have the same name.
    pub async fn paapeos_profile(&self, name: &str) -> Result<PersonId, EngineError> {
        match self
            .repo
            .paapeos_person(name)
            .await
            .map_err(EngineError::from)?
        {
            Some(person) => Ok(person),
            None => provisional_profile(name),
        }
    }

    /// Records that `name` is the person paapeOS calls `person` in the app
    /// protocol. Both must come from one authenticated call of paapeOS.
    pub async fn link_paapeos_person(
        &self,
        name: &str,
        person: &PersonId,
    ) -> Result<(), EngineError> {
        let known = self
            .repo
            .paapeos_person(name)
            .await
            .map_err(EngineError::from)?;
        if known.as_ref() == Some(person) {
            return Ok(());
        }
        let provisional = provisional_profile(name)?;
        self.repo
            .link_paapeos_person(name, person, &provisional, self.now())
            .await
            .map_err(EngineError::from)?;
        self.devices.move_person(&provisional, person);
        Ok(())
    }
}

fn provisional_profile(name: &str) -> Result<PersonId, EngineError> {
    // Hashed so that any name fits a person key and two names never meet.
    let digest = crate::auth::hash_token(&format!("paapeos-name|{name}"));
    PersonId::parse(format!("paapeos:{}", &digest[..32])).map_err(EngineError::from)
}

/// Two offers whose code, printed on the product, is one.
pub fn is_same_code(one: &ListingCard, other: &ListingCard) -> bool {
    one.gtin.is_some() && one.gtin == other.gtin
}

fn title_words(title: &str) -> BTreeSet<String> {
    matching_key(title)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shopper_domain::{ListingId, Money, PriceKind, SourceId};
    use time::macros::datetime;

    fn card(n: u8, store: &str, cents: i64, code: Option<&str>) -> ListingCard {
        let at = datetime!(2026-12-27 12:00 UTC);
        ListingCard {
            listing_id: ListingId::parse(format!("lst_{n:0>26}")).unwrap(),
            source_id: SourceId::parse(store).unwrap(),
            native_id: n.to_string(),
            title: "SSD 1 TB".into(),
            url: ValidatedUrl::parse("https://example.invalid/x").unwrap(),
            price: Some(Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()),
            price_kind: PriceKind::Fixed,
            previous_price: None,
            shipping: None,
            installments: None,
            condition: Condition::Unknown,
            condition_raw: None,
            availability: Availability::Available,
            image_url: None,
            category: None,
            location: None,
            seller: None,
            gtin: code.map(str::to_owned),
            published_at: None,
            observed_at: at,
            first_seen_at: at,
            last_seen_at: at,
            stale: false,
            stated: Default::default(),
        }
    }

    #[test]
    fn one_product_of_many_stores_takes_one_place_led_by_its_best_price() {
        let code = Some("07891129594487");
        let mut sold_out = card(4, "loja-d", 10, code);
        sold_out.availability = Availability::OutOfStock;
        let found = together(
            vec![
                card(1, "loja-a", 500, code),
                card(2, "loja-b", 100, None),
                card(3, "loja-c", 300, code),
                sold_out,
                card(5, "loja-e", 100, None),
            ],
            &Currency::parse("BRL").unwrap(),
        );
        let ids = |cards: &[ListingCard]| -> Vec<String> {
            cards.iter().map(|card| card.native_id.clone()).collect()
        };
        let mut used = card(6, "loja-f", 50, code);
        used.condition = Condition::Used;
        let apart = together(
            vec![card(1, "loja-a", 500, code), used],
            &Currency::parse("BRL").unwrap(),
        );
        assert_eq!(apart.len(), 2, "a used one is another offer");
        // Without a code nothing is put together, even with the same title.
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].best.native_id, "3");
        assert_eq!(ids(&found[0].others), ["1", "4"]);
        assert!(found[1].others.is_empty() && found[2].others.is_empty());
    }
}
