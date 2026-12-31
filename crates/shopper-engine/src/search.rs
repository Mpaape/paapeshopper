//! Federated search, progressive results, status, history and saved searches.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use shopper_domain::auth::Principal;
use shopper_domain::filters::{evaluate_local_filters, FilterVerdict};
use shopper_domain::matching::{Wanted, WordMatch};
use shopper_domain::ports::{SavedSearch, SearchHistoryEntry, SourceOutcome};
use shopper_domain::search::{
    exclusion, ListingCard, SearchFilters, SearchPage, SearchRequest, SearchRun, SearchState,
    SourceRunState, SourceStatus,
};
use shopper_domain::source::{FilterName, OperationName, ReadContext, SourceQuery};
use shopper_domain::{ErrorCode, HistoryId, ListingId, SavedSearchId, SearchId, SourceId};
use time::OffsetDateTime;
use tokio::sync::watch;

use crate::cursor::{decode_cursor, encode_cursor};
use crate::devices::{Asker, Standing};
use crate::error::EngineError;
use crate::official::is_personal;
use crate::{Engine, SearchEvent, CURSOR_TTL_SECONDS};

fn new_id(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        ulid::Ulid::new().to_string().to_ascii_lowercase()
    )
}

const STORES_TO_BLAME_THE_NETWORK: usize = 3;

/// Nothing came back: the store is down, or this server is cut off.
fn is_silence(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::UpstreamUnavailable | ErrorCode::UpstreamTimeout
    )
}

/// One source's finished contribution to a search.
pub(crate) struct SourceContribution {
    pub(crate) status: SourceStatus,
    pub(crate) eligible: Vec<ListingCard>,
    /// Listings with none of the words of the search. Stores answer with
    /// something else when they do not have it.
    pub(crate) beside: Vec<ListingCard>,
    pub(crate) excluded: BTreeMap<String, u32>,
    /// The store was not reached. Whether that is its failure is known only
    /// when the others have answered.
    pub(crate) silent: Option<SourceOutcome>,
}

pub(crate) async fn cancellation_requested(rx: &mut Option<watch::Receiver<bool>>) -> bool {
    let Some(rx) = rx else {
        std::future::pending::<()>().await;
        return false;
    };
    if *rx.borrow() {
        return true;
    }
    loop {
        if rx.changed().await.is_err() {
            // The sender is dropped when the search task finishes; there is
            // nothing left to cancel.
            std::future::pending::<()>().await;
        }
        if *rx.borrow() {
            return true;
        }
    }
}

fn requested_filters(filters: &SearchFilters) -> Vec<(&'static str, FilterName)> {
    let mut names = Vec::new();
    if filters.min_price.is_some() {
        names.push(("price_min", FilterName::PriceMin));
    }
    if filters.max_price.is_some() {
        names.push(("price_max", FilterName::PriceMax));
    }
    if !filters.conditions.is_empty() {
        names.push(("condition", FilterName::Condition));
    }
    if !filters.categories.is_empty() {
        names.push(("category", FilterName::Category));
    }
    if filters.location.as_ref().is_some_and(|l| !l.is_empty()) {
        names.push(("location", FilterName::Location));
    }
    if !filters.sellers.is_empty() {
        names.push(("seller", FilterName::Seller));
    }
    names
}

fn order_name(order: shopper_domain::search::SortOrder) -> &'static str {
    match order {
        shopper_domain::search::SortOrder::Relevance => "relevance",
        shopper_domain::search::SortOrder::PriceAsc => "price_asc",
        shopper_domain::search::SortOrder::PriceDesc => "price_desc",
        shopper_domain::search::SortOrder::Newest => "newest",
        shopper_domain::search::SortOrder::DistanceAsc => "distance_asc",
    }
}

impl Engine {
    /// Validates a request and resolves which sources it will consult.
    async fn prepare_search(
        &self,
        person: &shopper_domain::PersonId,
        request: SearchRequest,
        asker: Asker,
    ) -> Result<Vec<SourceId>, EngineError> {
        let request = request.validated().map_err(EngineError::from)?;
        if request.sources.is_empty() {
            let mut ids = Vec::new();
            for descriptor in self.registry.descriptors() {
                if descriptor.supports(OperationName::Search)
                    && self.enabled_for(&descriptor, person, asker).await?
                {
                    ids.push(descriptor.id);
                }
            }
            if ids.is_empty() {
                return Err(EngineError::coded(
                    ErrorCode::InvalidRequest,
                    "no enabled source supports search",
                ));
            }
            Ok(ids)
        } else {
            for id in &request.sources {
                if self.registry.descriptor(id).is_none() {
                    return Err(EngineError::coded(
                        ErrorCode::InvalidRequest,
                        format!("unknown source '{id}'"),
                    ));
                }
            }
            Ok(request.sources.clone())
        }
    }

    /// Whether this store takes part in a search of this asker.
    pub(crate) async fn enabled_for(
        &self,
        descriptor: &shopper_domain::source::SourceDescriptor,
        person: &shopper_domain::PersonId,
        asker: Asker,
    ) -> Result<bool, EngineError> {
        match asker {
            Asker::Person => self.effective_search_enabled(descriptor, person).await,
            Asker::Program => self.enabled_without_device(descriptor, person).await,
        }
    }

    /// Creates a search run and spawns its execution. Returns immediately with
    /// the run in `queued`; progress is read through `search_status`,
    /// `search_page` and `subscribe`. The devices of the person take no part
    /// in it: that is for `search_as` a person.
    pub async fn start_search(
        self: &Arc<Self>,
        principal: &Principal,
        request: SearchRequest,
    ) -> Result<SearchRun, EngineError> {
        self.search_as(principal, request, Asker::Program).await
    }

    pub async fn search_as(
        self: &Arc<Self>,
        principal: &Principal,
        request: SearchRequest,
        asker: Asker,
    ) -> Result<SearchRun, EngineError> {
        let request = request.validated().map_err(EngineError::from)?;
        let source_ids = self
            .prepare_search(&principal.person_id, request.clone(), asker)
            .await?;
        let mut has_device = false;
        for id in source_ids.iter().filter(|_| asker == Asker::Person) {
            has_device |= self.device_standing(&principal.person_id, id) == Some(Standing::Ready)
                && !self.official_ready(&principal.person_id, id).await;
        }
        let now = self.now();
        let run = SearchRun {
            id: SearchId::parse(new_id(SearchId::PREFIX)).map_err(EngineError::from)?,
            person_id: principal.person_id.clone(),
            request: request.clone(),
            state: SearchState::Queued,
            created_at: now,
            deadline_at: now
                + time::Duration::seconds(if has_device {
                    // A device reads one screen after another, and may have
                    // another search before this one.
                    150
                } else {
                    self.config.search_deadline_seconds as i64
                }),
            finished_at: None,
            excluded: BTreeMap::new(),
            applied_filters: Vec::new(),
            unsupported_filters: Vec::new(),
        };
        let statuses: Vec<SourceStatus> = source_ids
            .iter()
            .cloned()
            .map(SourceStatus::pending)
            .collect();
        self.repo
            .create_search_run(&run, &statuses)
            .await
            .map_err(EngineError::from)?;
        // History is personal data and is recorded for every accepted search.
        let _ = self
            .repo
            .add_search_history(&principal.person_id, &request, now)
            .await;
        let (cancel_tx, _) = watch::channel(false);
        self.running.lock().await.insert(run.id.clone(), cancel_tx);
        let engine = Arc::clone(self);
        let search_id = run.id.clone();
        tokio::spawn(async move {
            if let Err(error) = run_search_task(Arc::clone(&engine), search_id.clone(), asker).await
            {
                tracing::error!(search = %search_id, error = %error, "search task ended with an internal error");
            }
            engine.running.lock().await.remove(&search_id);
        });
        Ok(run)
    }

    /// Effective status/progress of a search run owned by the caller.
    pub async fn search_status(
        &self,
        principal: &Principal,
        search_id: &SearchId,
    ) -> Result<SearchPage, EngineError> {
        let run = self.owned_run(principal, search_id).await?;
        let statuses = self
            .repo
            .search_source_statuses(search_id)
            .await
            .map_err(EngineError::from)?;
        let effective = if run.state == SearchState::Queued
            && statuses.iter().any(|s| s.status == SourceRunState::Running)
        {
            SearchState::Running
        } else {
            run.state
        };
        Ok(SearchPage {
            search_id: search_id.clone(),
            status: effective,
            items: Vec::new(),
            sources: statuses,
            applied_filters: run.applied_filters.clone(),
            unsupported_filters: run.unsupported_filters.clone(),
            excluded: run.excluded.clone(),
            next_cursor: None,
            total: 0,
            partial: !effective.is_terminal() || effective == SearchState::Partial,
        })
    }

    async fn owned_run(
        &self,
        principal: &Principal,
        search_id: &SearchId,
    ) -> Result<SearchRun, EngineError> {
        let run = self
            .repo
            .get_search_run(search_id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "search not found"))?;
        if run.person_id != principal.person_id {
            // Do not reveal that another person's search exists.
            return Err(EngineError::coded(ErrorCode::NotFound, "search not found"));
        }
        Ok(run)
    }

    /// One page of results with an opaque cursor bound to person and run.
    pub async fn search_page(
        &self,
        principal: &Principal,
        search_id: &SearchId,
        cursor: Option<&str>,
        limit: Option<u16>,
    ) -> Result<SearchPage, EngineError> {
        let mut page = self.search_status(principal, search_id).await?;
        let cards = self
            .repo
            .search_cards(search_id)
            .await
            .map_err(EngineError::from)?;
        let now_unix = self.now().unix_timestamp();
        let offset = match cursor {
            Some(cursor) => decode_cursor(
                &self.cursor_secret,
                cursor,
                &principal.person_id,
                search_id,
                now_unix,
            )
            .map_err(|_| {
                EngineError::coded(
                    ErrorCode::InvalidCursor,
                    "cursor is invalid, expired or belongs to another query",
                )
            })?,
            None => 0,
        };
        let limit = usize::from(limit.unwrap_or(25).clamp(1, 100));
        let total = cards.len();
        let start = offset.min(total);
        let end = (start + limit).min(total);
        page.items = cards[start..end].to_vec();
        page.total = total as u32;
        page.next_cursor = (end < total).then(|| {
            encode_cursor(
                &self.cursor_secret,
                &principal.person_id,
                search_id,
                end,
                now_unix + CURSOR_TTL_SECONDS,
            )
        });
        Ok(page)
    }

    /// Stops a running search; source futures are dropped so slots are freed
    /// and pending sources become `cancelled`.
    pub async fn cancel_search(
        &self,
        principal: &Principal,
        search_id: &SearchId,
    ) -> Result<SearchState, EngineError> {
        let run = self.owned_run(principal, search_id).await?;
        if run.state.is_terminal() {
            return Ok(run.state);
        }
        let now = self.now();
        let changed = self
            .repo
            .cancel_search_run(search_id, now)
            .await
            .map_err(EngineError::from)?;
        if let Some(tx) = self.running.lock().await.get(search_id) {
            let _ = tx.send(true);
        }
        let statuses = self
            .repo
            .search_source_statuses(search_id)
            .await
            .map_err(EngineError::from)?;
        for mut status in statuses {
            if matches!(
                status.status,
                SourceRunState::Pending | SourceRunState::Running
            ) {
                status.status = SourceRunState::Cancelled;
                status.error_code = Some(ErrorCode::Cancelled);
                status.message = Some("search cancelled by the person".into());
                status.finished_at = Some(now);
                let _ = self.repo.update_source_status(search_id, &status).await;
            }
        }
        let state = if changed {
            SearchState::Cancelled
        } else {
            run.state
        };
        self.emit(SearchEvent {
            search_id: search_id.clone(),
            state,
            sources: self
                .repo
                .search_source_statuses(search_id)
                .await
                .unwrap_or_default(),
        });
        Ok(state)
    }

    /// Polls until the run reaches a terminal state or the timeout elapses.
    pub async fn wait_for_search(
        &self,
        search_id: &SearchId,
        timeout: Duration,
    ) -> Result<SearchState, EngineError> {
        let started = Instant::now();
        loop {
            let run = self
                .repo
                .get_search_run(search_id)
                .await
                .map_err(EngineError::from)?
                .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "search not found"))?;
            if run.state.is_terminal() || started.elapsed() >= timeout {
                return Ok(run.state);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn list_history(
        &self,
        principal: &Principal,
        limit: u16,
    ) -> Result<Vec<SearchHistoryEntry>, EngineError> {
        self.repo
            .list_search_history(&principal.person_id, limit)
            .await
            .map_err(EngineError::from)
    }

    pub async fn delete_history_entry(
        &self,
        principal: &Principal,
        id: &HistoryId,
    ) -> Result<bool, EngineError> {
        self.only_the_person(principal).await?;
        self.repo
            .delete_search_history_entry(&principal.person_id, id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn clear_history(&self, principal: &Principal) -> Result<u64, EngineError> {
        self.only_the_person(principal).await?;
        self.repo
            .clear_search_history(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn list_saved_searches(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SavedSearch>, EngineError> {
        self.repo
            .list_saved_searches(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn create_saved_search(
        &self,
        principal: &Principal,
        title: String,
        request: SearchRequest,
    ) -> Result<SavedSearch, EngineError> {
        let title = validate_title(&title)?;
        let request = request.validated().map_err(EngineError::from)?;
        self.repo
            .create_saved_search(&principal.person_id, &title, &request, self.now())
            .await
            .map_err(EngineError::from)
    }

    pub async fn update_saved_search(
        &self,
        principal: &Principal,
        id: &SavedSearchId,
        title: Option<String>,
        request: Option<SearchRequest>,
        paused: Option<bool>,
    ) -> Result<SavedSearch, EngineError> {
        let mut saved = self
            .repo
            .get_saved_search(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "saved search not found"))?;
        if let Some(title) = title {
            saved.title = validate_title(&title)?;
        }
        if let Some(request) = request {
            saved.request = request.validated().map_err(EngineError::from)?;
        }
        if let Some(paused) = paused {
            saved.paused = paused;
        }
        saved.updated_at = self.now();
        self.repo
            .update_saved_search(&saved)
            .await
            .map_err(EngineError::from)?;
        Ok(saved)
    }

    pub async fn get_saved_search(
        &self,
        principal: &Principal,
        id: &SavedSearchId,
    ) -> Result<SavedSearch, EngineError> {
        self.repo
            .get_saved_search(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "saved search not found"))
    }

    pub async fn delete_saved_search(
        &self,
        principal: &Principal,
        id: &SavedSearchId,
    ) -> Result<bool, EngineError> {
        self.repo
            .delete_saved_search(&principal.person_id, id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn run_saved_search(
        self: &Arc<Self>,
        principal: &Principal,
        id: &SavedSearchId,
    ) -> Result<SearchRun, EngineError> {
        let saved = self
            .repo
            .get_saved_search(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "saved search not found"))?;
        if saved.paused {
            return Err(EngineError::coded(
                ErrorCode::Conflict,
                "saved search is paused; resume it before running",
            ));
        }
        self.start_search(principal, saved.request).await
    }

    pub(crate) async fn emit_current(&self, search_id: &SearchId, state: SearchState) {
        let sources = self
            .repo
            .search_source_statuses(search_id)
            .await
            .unwrap_or_default();
        self.emit(SearchEvent {
            search_id: search_id.clone(),
            state,
            sources,
        });
    }
}

fn validate_title(title: &str) -> Result<String, EngineError> {
    let clean = title.trim().to_owned();
    if clean.is_empty() || clean.chars().count() > 80 || clean.chars().any(|c| c.is_control()) {
        return Err(EngineError::coded(
            ErrorCode::InvalidRequest,
            "title must have 1 to 80 printable characters",
        ));
    }
    Ok(clean)
}

async fn run_search_task(
    engine: Arc<Engine>,
    search_id: SearchId,
    asker: Asker,
) -> Result<(), EngineError> {
    let Some(run) = engine
        .repo
        .get_search_run(&search_id)
        .await
        .map_err(EngineError::from)?
    else {
        return Ok(());
    };
    if run.state == SearchState::Cancelled {
        engine
            .emit_current(&search_id, SearchState::Cancelled)
            .await;
        return Ok(());
    }
    let cancel_rx = engine
        .running
        .lock()
        .await
        .get(&search_id)
        .map(|tx| tx.subscribe());
    let statuses = engine
        .repo
        .search_source_statuses(&search_id)
        .await
        .map_err(EngineError::from)?;
    let mut source_ids: Vec<SourceId> = statuses.into_iter().map(|s| s.source_id).collect();
    // A store that failed last time is asked after the ones that answered.
    let failures: BTreeMap<SourceId, u32> = engine
        .repo
        .source_health_all()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|health| health.operation == OperationName::Search)
        .map(|health| (health.source_id, health.consecutive_failures))
        .collect();
    source_ids.sort_by_key(|id| failures.get(id).copied().unwrap_or(0));
    // Every store is waited for at once; how many are asked at once is for
    // `Engine::asking` to say, so two searches do not ask twice as many.
    let stores = source_ids.len().max(1);
    let mut contributions: Vec<SourceContribution> = stream::iter(source_ids)
        .map(|source_id| {
            let engine = Arc::clone(&engine);
            let run = run.clone();
            let cancel_rx = cancel_rx.clone();
            async move { run_one_source(engine, run, source_id, asker, cancel_rx).await }
        })
        .buffer_unordered(stores)
        .collect()
        .await;

    // When no store at all was reached, the network of this server failed and
    // not the stores: none of them is left alone for that.
    let alone = contributions.len() >= STORES_TO_BLAME_THE_NETWORK
        && contributions
            .iter()
            .all(|c| c.status.error_code.is_some_and(is_silence));
    if !alone {
        for contribution in &contributions {
            if let Some(outcome) = &contribution.silent {
                let _ = engine
                    .repo
                    .record_source_outcome(
                        &contribution.status.source_id,
                        OperationName::Search,
                        outcome,
                    )
                    .await;
            }
        }
    }

    // If the person cancelled while sources were finishing, keep the
    // cancelled state and never report a complete search.
    let current = engine
        .repo
        .get_search_run(&search_id)
        .await
        .map_err(EngineError::from)?;
    if current.as_ref().map(|r| r.state) == Some(SearchState::Cancelled) {
        engine
            .emit_current(&search_id, SearchState::Cancelled)
            .await;
        return Ok(());
    }

    // When no store has any of the words, they may be written in another way:
    // what the stores understood is then better than nothing.
    if contributions.iter().all(|c| c.eligible.is_empty()) {
        for contribution in &mut contributions {
            contribution.eligible = std::mem::take(&mut contribution.beside);
            if !contribution.eligible.is_empty() {
                contribution.status.count = contribution.eligible.len() as u32;
                let _ = engine
                    .repo
                    .update_source_status(&search_id, &contribution.status)
                    .await;
            }
        }
    }

    let mut excluded: BTreeMap<String, u32> = BTreeMap::new();
    let mut all_cards: Vec<ListingCard> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut ok_count = 0usize;
    let mut attempted = 0usize;
    for contribution in &contributions {
        attempted += 1;
        if contribution.status.status == SourceRunState::Ok {
            ok_count += 1;
        }
        for (reason, count) in &contribution.excluded {
            *excluded.entry(reason.clone()).or_insert(0) += count;
        }
        if !contribution.beside.is_empty() {
            *excluded
                .entry(exclusion::OTHER_WORDS.to_owned())
                .or_insert(0) += contribution.beside.len() as u32;
        }
        for card in &contribution.eligible {
            if seen_ids.insert(card.listing_id.as_str().to_owned()) {
                all_cards.push(card.clone());
            }
        }
    }

    let reference_currency = engine.default_reference_currency(&run.request.filters);
    shopper_domain::ordering::sort_cards(
        &mut all_cards,
        &run.request.query,
        run.request.order,
        &reference_currency,
    );
    let final_ids: Vec<ListingId> = all_cards.iter().map(|c| c.listing_id.clone()).collect();
    engine
        .repo
        .replace_search_results(&search_id, &final_ids)
        .await
        .map_err(EngineError::from)?;

    // Which requested filters did at least one consulted source enforce
    // itself? The rest had to be applied locally and are reported honestly.
    let selected_descriptors: Vec<_> = contributions
        .iter()
        .filter_map(|c| engine.registry.descriptor(&c.status.source_id))
        .collect();
    let mut applied_filters = vec!["text".to_owned()];
    let mut unsupported_filters = Vec::new();
    for (name, filter) in requested_filters(&run.request.filters) {
        let server_supported = selected_descriptors.iter().any(|descriptor| {
            descriptor
                .operation(OperationName::Search)
                .is_some_and(|op| op.accepts_filter(filter))
        });
        if server_supported {
            applied_filters.push(name.to_owned());
        } else {
            unsupported_filters.push(name.to_owned());
        }
    }
    let order = run.request.order;
    if order != shopper_domain::search::SortOrder::Relevance {
        let server_ordered = selected_descriptors.iter().any(|descriptor| {
            descriptor
                .operation(OperationName::Search)
                .is_some_and(|op| op.accepts_order(order))
        });
        if !server_ordered {
            unsupported_filters.push(format!("order:{}", order_name(order)));
        }
    }
    if order == shopper_domain::search::SortOrder::DistanceAsc {
        // No distance data exists in the P0 model; the order falls back to
        // relevance and says so.
        let entry = "order:distance_asc".to_owned();
        if !unsupported_filters.contains(&entry) {
            unsupported_filters.push(entry);
        }
    }

    let state = if ok_count == 0 {
        SearchState::Failed
    } else if ok_count == attempted {
        SearchState::Complete
    } else {
        SearchState::Partial
    };
    let finished_at: OffsetDateTime = engine.now();
    engine
        .repo
        .finish_search_run(
            &search_id,
            state,
            finished_at,
            &applied_filters,
            &unsupported_filters,
            &excluded,
        )
        .await
        .map_err(EngineError::from)?;
    engine.emit_current(&search_id, state).await;
    Ok(())
}

async fn run_one_source(
    engine: Arc<Engine>,
    run: SearchRun,
    source_id: SourceId,
    asker: Asker,
    mut cancel_rx: Option<watch::Receiver<bool>>,
) -> SourceContribution {
    let empty = |status: SourceStatus| SourceContribution {
        status,
        eligible: Vec::new(),
        beside: Vec::new(),
        excluded: BTreeMap::new(),
        silent: None,
    };
    // The store's own API comes before a device, and a device answers only a
    // person. One that cannot search now leaves the store to the way it has
    // without a device, when there is any.
    let official = engine.official_ready(&run.person_id, &source_id).await;
    let standing = engine.device_standing(&run.person_id, &source_id);
    let on_device = match (&standing, engine.registry.descriptor(&source_id)) {
        (Some(standing), Some(store)) if !official && asker == Asker::Person => {
            *standing == Standing::Ready || !engine.reads_openly(&store).await.unwrap_or(false)
        }
        _ => false,
    };
    // A phone takes a minute and asks nobody else's store: it has no place in
    // the queue of the ones that are asked over the network.
    let _place = if on_device {
        None
    } else {
        tokio::select! {
            biased;
            _ = cancellation_requested(&mut cancel_rx) => None,
            place = engine.asking.acquire() => place.ok(),
        }
    };
    let started = engine.now();
    let started_clock = Instant::now();
    if started >= run.deadline_at {
        // The search ended before this store's turn: nothing is known of it,
        // so nothing is written in its health.
        let mut status = SourceStatus::pending(source_id.clone());
        status.status = SourceRunState::UpstreamTimeout;
        status.error_code = Some(ErrorCode::UpstreamTimeout);
        status.message = Some("the search ended before this source was asked".into());
        status.finished_at = Some(started);
        let _ = engine.repo.update_source_status(&run.id, &status).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(status);
    }
    let mut running = SourceStatus {
        source_id: source_id.clone(),
        status: SourceRunState::Running,
        count: 0,
        error_code: None,
        message: None,
        latency_ms: None,
        started_at: Some(started),
        finished_at: None,
    };
    let _ = engine.repo.update_source_status(&run.id, &running).await;
    engine.emit_current(&run.id, SearchState::Running).await;

    let finish_error = |mut status: SourceStatus, error: &shopper_domain::SourceError| {
        status.error_code = Some(error.code);
        status.message = Some(error.message.clone());
        status.finished_at = Some(engine.now());
        status.latency_ms = Some(started_clock.elapsed().as_millis() as u64);
        status
    };

    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        running.status = SourceRunState::Cancelled;
        running.error_code = Some(ErrorCode::Cancelled);
        running.finished_at = Some(engine.now());
        let _ = engine.repo.update_source_status(&run.id, &running).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(running);
    }

    let Some(descriptor) = engine.registry.descriptor(&source_id) else {
        running.status = SourceRunState::InternalError;
        running.error_code = Some(ErrorCode::InternalError);
        running.message = Some("source is not registered in this process".into());
        running.finished_at = Some(engine.now());
        let _ = engine.repo.update_source_status(&run.id, &running).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(running);
    };

    let enabled = engine
        .enabled_for(&descriptor, &run.person_id, asker)
        .await
        .unwrap_or(false);
    if !descriptor.policy.access_basis.permits_collection() || !enabled {
        let error = shopper_domain::SourceError::new(
            ErrorCode::PolicyBlocked,
            if asker == Asker::Program && standing.is_some() {
                "O aparelho só procura nesta loja quando a pessoa mesma busca na página."
            } else {
                "source is disabled or its access basis does not authorize collection"
            },
        );
        running.status = SourceRunState::PolicyBlocked;
        let status = finish_error(running, &error);
        let _ = engine.repo.update_source_status(&run.id, &status).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(status);
    }
    if let Some(standing) = standing.filter(|_| on_device) {
        return crate::devices::run_on_device(
            &engine,
            &run,
            &source_id,
            &descriptor.name,
            &standing,
            cancel_rx,
            running,
        )
        .await;
    }
    let Some(adapter) = engine.registry.adapter(&source_id) else {
        running.status = SourceRunState::InternalError;
        running.error_code = Some(ErrorCode::InternalError);
        running.message = Some("source adapter is not available".into());
        running.finished_at = Some(engine.now());
        let _ = engine.repo.update_source_status(&run.id, &running).await;
        return empty(running);
    };
    let Some(op_spec) = descriptor.operation(OperationName::Search) else {
        let error = shopper_domain::SourceError::new(
            ErrorCode::UnsupportedOperation,
            "source does not declare search",
        );
        running.status = SourceRunState::UnsupportedOperation;
        let status = finish_error(running, &error);
        let _ = engine.repo.update_source_status(&run.id, &status).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(status);
    };

    // Circuit breaker: an open circuit skips the source until cooldown ends.
    match engine
        .repo
        .source_health(&source_id, OperationName::Search)
        .await
    {
        Ok(Some(health)) if health.circuit_open(started) => {
            let error = shopper_domain::SourceError::new(
                ErrorCode::UpstreamUnavailable,
                format!(
                    "{} after {} consecutive failures; next probe after {}",
                    SourceStatus::LEFT_ALONE,
                    health.consecutive_failures,
                    health
                        .circuit_open_until
                        .map(|t| t
                            .format(&time::format_description::well_known::Rfc3339)
                            .unwrap_or_default())
                        .unwrap_or_default()
                ),
            );
            running.status = SourceRunState::UpstreamUnavailable;
            let status = finish_error(running, &error);
            let _ = engine.repo.update_source_status(&run.id, &status).await;
            engine.emit_current(&run.id, SearchState::Running).await;
            return empty(status);
        }
        _ => {}
    }

    // Decide which filters this source applies server-side; the rest are
    // residual filters evaluated locally over known fields only.
    let filters = &run.request.filters;
    let push_min = op_spec.accepts_filter(FilterName::PriceMin)
        && filters
            .min_price
            .as_ref()
            .is_some_and(|m| op_spec.currencies.contains(m.currency()));
    let push_max = op_spec.accepts_filter(FilterName::PriceMax)
        && filters
            .max_price
            .as_ref()
            .is_some_and(|m| op_spec.currencies.contains(m.currency()));
    let push_condition = op_spec.accepts_filter(FilterName::Condition)
        && filters.conditions.len() == 1
        && filters.conditions[0] != shopper_domain::Condition::Unknown;
    let push_category =
        op_spec.accepts_filter(FilterName::Category) && filters.categories.len() == 1;
    let location_pushable = filters.location.as_ref().is_some_and(|l| {
        !l.is_empty()
            && l.radius_km.is_none()
            && l.postal_code.is_none()
            && (l.city.is_some() || l.state.is_some())
    });
    let push_location = op_spec.accepts_filter(FilterName::Location) && location_pushable;

    let residual = SearchFilters {
        min_price: if push_min {
            None
        } else {
            filters.min_price.clone()
        },
        max_price: if push_max {
            None
        } else {
            filters.max_price.clone()
        },
        conditions: if push_condition {
            Vec::new()
        } else {
            filters.conditions.clone()
        },
        categories: if push_category {
            Vec::new()
        } else {
            filters.categories.clone()
        },
        location: if push_location {
            None
        } else {
            filters.location.clone()
        },
        sellers: filters.sellers.clone(),
        currency: filters.currency.clone(),
    };
    let base_query = SourceQuery {
        text: run.request.query.clone(),
        page: 1,
        min_price: if push_min {
            filters.min_price.clone()
        } else {
            None
        },
        max_price: if push_max {
            filters.max_price.clone()
        } else {
            None
        },
        condition: if push_condition {
            Some(filters.conditions[0])
        } else {
            None
        },
        category: if push_category {
            Some(filters.categories[0].clone())
        } else {
            None
        },
        location: if push_location {
            filters.location.clone()
        } else {
            None
        },
        order: if op_spec.accepts_order(run.request.order) {
            run.request.order
        } else {
            shopper_domain::search::SortOrder::Relevance
        },
        limit: run.request.effective_limit(),
    };

    // Fetch pages until the source has no next page, the configured maximum
    // is reached, the search is cancelled or the deadline expires.
    let max_pages = op_spec
        .max_pages
        .min(engine.config.search_max_pages_per_source.max(1));
    let mut drafts: Vec<(shopper_domain::ListingDraft, String)> = Vec::new();
    let mut seen_native: BTreeSet<String> = BTreeSet::new();
    let mut rejected_total: u32 = 0;
    let mut page_no: u32 = 1;
    let mut source_error: Option<shopper_domain::SourceError> = None;
    let mut cancelled = false;
    let mut last_extractor = format!("{}@{}", descriptor.id, descriptor.version);

    loop {
        let now = engine.now();
        if now >= run.deadline_at {
            source_error = Some(shopper_domain::SourceError::new(
                ErrorCode::UpstreamTimeout,
                "the search deadline ended before this source finished",
            ));
            break;
        }
        let mut query = base_query.clone();
        query.page = page_no;
        let ctx = ReadContext {
            now,
            person_id: Some(run.person_id.clone()),
            account_id: None,
            correlation_id: format!("search:{}:{}:p{}", run.id, source_id, page_no),
            deadline: Some(
                run.deadline_at
                    .min(now + time::Duration::seconds(engine.config.search_source_seconds as i64)),
            ),
        };
        let response = {
            let call = async {
                if official {
                    engine
                        .official_search(&run.person_id, &source_id, &query)
                        .await
                } else {
                    adapter.search(&ctx, &query).await
                }
            };
            tokio::pin!(call);
            tokio::select! {
                biased;
                _ = cancellation_requested(&mut cancel_rx) => { cancelled = true; break; }
                result = &mut call => result,
            }
        };
        match response {
            Ok(page) => {
                rejected_total = rejected_total.saturating_add(page.rejected);
                last_extractor = page.extractor_version.clone();
                for draft in page.listings {
                    if seen_native.insert(draft.native_id.clone()) {
                        drafts.push((draft, page.extractor_version.clone()));
                    }
                }
                match page.next_page {
                    Some(next) if next > page_no && next <= u32::from(max_pages) => {
                        page_no = next;
                    }
                    _ => break,
                }
            }
            Err(error) => {
                if error.code == ErrorCode::Cancelled {
                    cancelled = true;
                }
                source_error = Some(error);
                break;
            }
        }
    }

    if cancelled || cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        running.status = SourceRunState::Cancelled;
        running.error_code = Some(ErrorCode::Cancelled);
        running.message = Some("search cancelled".into());
        running.finished_at = Some(engine.now());
        running.latency_ms = Some(started_clock.elapsed().as_millis() as u64);
        let _ = engine.repo.update_source_status(&run.id, &running).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return empty(running);
    }

    let outcome_at = engine.now();
    if let Some(error) = source_error {
        // One person's ended connection says nothing of the store to others, and
        // a store that does not take this one word is not a store in trouble.
        let personal = official && is_personal(&error);
        let mut silent = None;
        if !personal && error.code != ErrorCode::UnsupportedOperation {
            let outcome = SourceOutcome {
                at: outcome_at,
                ok: false,
                error: Some(error.clone()),
                latency_ms: Some(started_clock.elapsed().as_millis() as u64),
                circuit_cooldown_seconds: engine.config.circuit_cooldown_seconds,
            };
            if is_silence(error.code) {
                silent = Some(outcome);
            } else {
                let _ = engine
                    .repo
                    .record_source_outcome(&source_id, OperationName::Search, &outcome)
                    .await;
            }
        }
        running.status = SourceRunState::from_error_code(error.code);
        let status = finish_error(running, &error);
        let _ = engine.repo.update_source_status(&run.id, &status).await;
        engine.emit_current(&run.id, SearchState::Running).await;
        return SourceContribution {
            silent,
            ..empty(status)
        };
    }

    // Record observations and apply residual filters over known fields only.
    let mut excluded: BTreeMap<String, u32> = BTreeMap::new();
    if rejected_total > 0 {
        excluded.insert(exclusion::INVALID_LISTING.to_owned(), rejected_total);
    }
    let wanted = Wanted::new(&run.request.query);
    let mut eligible: Vec<ListingCard> = Vec::new();
    let mut beside: Vec<ListingCard> = Vec::new();
    let mut seen_listing: BTreeSet<String> = BTreeSet::new();
    for (draft, extractor_version) in drafts {
        let recorded = match engine
            .repo
            .record_listing(&source_id, "public", &draft, outcome_at, &extractor_version)
            .await
        {
            Ok(recorded) => recorded,
            Err(error) => {
                tracing::error!(source = %source_id, error = %error, "could not record listing");
                *excluded
                    .entry("excluded_storage_error".to_owned())
                    .or_insert(0) += 1;
                continue;
            }
        };
        if !seen_listing.insert(recorded.listing_id.as_str().to_owned()) {
            continue;
        }
        match evaluate_local_filters(&recorded.card, &residual) {
            FilterVerdict::Eligible if wanted.judge(&recorded.card) == WordMatch::None => {
                beside.push(recorded.card);
            }
            FilterVerdict::Eligible => eligible.push(recorded.card),
            FilterVerdict::Excluded(reason) => {
                *excluded.entry(reason.to_owned()).or_insert(0) += 1;
            }
        }
    }
    let _ = last_extractor;

    // Progressive results: append this source's eligible cards immediately;
    // the final step replaces the order with the globally sorted list.
    let ids: Vec<ListingId> = eligible.iter().map(|c| c.listing_id.clone()).collect();
    let _ = engine.repo.append_search_results(&run.id, &ids).await;

    let outcome = SourceOutcome {
        at: engine.now(),
        ok: true,
        error: None,
        latency_ms: Some(started_clock.elapsed().as_millis() as u64),
        circuit_cooldown_seconds: engine.config.circuit_cooldown_seconds,
    };
    let _ = engine
        .repo
        .record_source_outcome(&source_id, OperationName::Search, &outcome)
        .await;
    running.status = SourceRunState::Ok;
    running.count = eligible.len() as u32;
    running.finished_at = Some(engine.now());
    running.latency_ms = Some(started_clock.elapsed().as_millis() as u64);
    let _ = engine.repo.update_source_status(&run.id, &running).await;
    engine.emit_current(&run.id, SearchState::Running).await;
    SourceContribution {
        status: running,
        eligible,
        beside,
        excluded,
        silent: None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchPageQuery {
    pub cursor: Option<String>,
    pub limit: Option<u16>,
}
