//! What the storefront shows: one collected result set narrowed and counted
//! without asking the stores again, what a person was looking for, reductions
//! and the same product elsewhere.

use std::collections::BTreeSet;
use std::sync::Arc;

use shopper_domain::auth::{Principal, Scope};
use shopper_domain::facets::{
    facet_groups, price_bands, FacetGroup, PriceBand, Refinement, StoreTags,
};
use shopper_domain::normalize::matching_key;
use shopper_domain::ordering::sort_cards;
use shopper_domain::ports::PriceDrop;
use shopper_domain::search::{
    ListingCard, SearchPage, SearchRequest, SearchRun, SearchState, SortOrder, MAX_LIMIT,
};
use shopper_domain::source::OperationName;
use shopper_domain::{ErrorCode, PersonId, SearchId, SourceId, ValidatedUrl};
use time::OffsetDateTime;

use crate::error::EngineError;
use crate::official::Connection;
use crate::Engine;

/// How long a finished search answers the same words before the stores are
/// asked again. Asking again is always one button away.
pub const RESULTS_FRESH_SECONDS: i64 = 900;
pub const RESULTS_PER_PAGE: usize = 24;
const RUNS_LOOKED_AT: u16 = 60;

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
    pub cards: Vec<ListingCard>,
    pub groups: Vec<FacetGroup>,
    pub bands: Vec<PriceBand>,
    /// Listings that pass every choice.
    pub total: usize,
    /// Listings the stores answered with, before any choice.
    pub collected: usize,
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
            Some(run) => Ok(run),
            None => self.start_search(principal, request).await,
        }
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
    ) -> Result<SearchRun, EngineError> {
        principal
            .require(Scope::ListingsRead)
            .map_err(EngineError::from)?;
        self.start_search(principal, Self::storefront_request(query)?)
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
        let pages = total.div_ceil(RESULTS_PER_PAGE).max(1);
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
            collected,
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

    /// Listings of other stores, among the person's own recent results, whose
    /// title has exactly the same words. A similar title is not claimed to be
    /// the same product.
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
                    && title_words(&other.title) == words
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
        self.repo
            .link_paapeos_person(name, person, &provisional_profile(name)?, self.now())
            .await
            .map_err(EngineError::from)
    }
}

fn provisional_profile(name: &str) -> Result<PersonId, EngineError> {
    // Hashed so that any name fits a person key and two names never meet.
    let digest = crate::auth::hash_token(&format!("paapeos-name|{name}"));
    PersonId::parse(format!("paapeos:{}", &digest[..32])).map_err(EngineError::from)
}

fn title_words(title: &str) -> BTreeSet<String> {
    matching_key(title)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}
