//! Watches, alerts and the outbox delivery tick.

use std::collections::BTreeSet;

use futures_util::stream::{self, StreamExt};
use shopper_domain::auth::Principal;
use shopper_domain::filters::{evaluate_local_filters, FilterVerdict};
use shopper_domain::matching::{Wanted, WordMatch};
use shopper_domain::ports::{AlertView, OutboxRow, SourceOutcome};
use shopper_domain::search::{ListingCard, SearchRequest, SortOrder};
use shopper_domain::source::{OperationName, ReadContext, SourceQuery};
use shopper_domain::watch::{
    evaluate_listing_rule, listing_fingerprint, ListingWatchState, NewOccurrence, NewWatch,
    Occurrence, QueryWatchCommit, Watch, WatchCommit, WatchKind, WatchPatch, WatchRule, WatchState,
    RULE_VERSION,
};
use shopper_domain::{
    ErrorCode, ListingId, Money, OccurrenceId, Offer, PersonId, SourceError, SourceId, WatchId,
};

use crate::error::EngineError;
use crate::official::is_personal;
use crate::Engine;

/// Stores one monitor asks at the same time. Fewer than a search a person
/// waits for.
const WATCH_STORES_AT_ONCE: usize = 4;

fn new_id(prefix: &str) -> String {
    format!(
        "{prefix}{}",
        ulid::Ulid::new().to_string().to_ascii_lowercase()
    )
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct WatchTick {
    pub evaluated: u32,
    pub occurrences: u32,
    pub failures: u32,
}

fn parse_state(raw: Option<String>) -> ListingWatchState {
    raw.filter(|text| !text.trim().is_empty())
        .and_then(|text| serde_json::from_str::<ListingWatchState>(&text).ok())
        .unwrap_or_default()
}

fn next_run(now: time::OffsetDateTime, interval_seconds: u32) -> time::OffsetDateTime {
    now + time::Duration::seconds(i64::from(interval_seconds))
}

impl Engine {
    pub async fn create_watch(
        &self,
        principal: &Principal,
        spec: NewWatch,
    ) -> Result<Watch, EngineError> {
        let spec = spec.validated().map_err(EngineError::from)?;
        if let Some(listing_id) = &spec.listing_id {
            self.require_visible(&principal.person_id, listing_id)
                .await?;
            if self.read_by_device(listing_id).await {
                return Err(EngineError::coded(
                    ErrorCode::UnsupportedOperation,
                    "the price of a listing read in an application cannot be watched",
                ));
            }
            let Some(card) = self
                .repo
                .get_listing_card(listing_id)
                .await
                .map_err(EngineError::from)?
            else {
                return Err(EngineError::coded(ErrorCode::NotFound, "listing not found"));
            };
            // A monitor that could only fail is not created.
            if !self.reads_one_listing(&card.source_id) {
                return Err(EngineError::coded(
                    ErrorCode::UnsupportedOperation,
                    "this store answers only searches: watch a search instead of one listing",
                ));
            }
        }
        let now = self.now();
        let watch = Watch {
            id: WatchId::parse(new_id(WatchId::PREFIX)).map_err(EngineError::from)?,
            person_id: principal.person_id.clone(),
            kind: spec.kind,
            listing_id: spec.listing_id,
            query: spec.query,
            rule: spec.rule,
            rule_version: RULE_VERSION,
            interval_seconds: spec
                .interval_seconds
                .unwrap_or(shopper_domain::watch::DEFAULT_INTERVAL_SECONDS),
            state: WatchState::Active,
            next_run_at: now,
            last_run_at: None,
            last_success_at: None,
            baseline_at: None,
            created_at: now,
            updated_at: now,
        };
        self.repo
            .create_watch(&watch)
            .await
            .map_err(EngineError::from)?;
        Ok(watch)
    }

    /// Whether a listing of this store can be read by itself.
    pub fn reads_one_listing(&self, id: &SourceId) -> bool {
        self.registry
            .descriptor(id)
            .is_some_and(|descriptor| descriptor.supports(OperationName::GetListing))
    }

    pub async fn list_watches(&self, principal: &Principal) -> Result<Vec<Watch>, EngineError> {
        self.repo
            .list_watches(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    pub async fn get_watch(
        &self,
        principal: &Principal,
        id: &WatchId,
    ) -> Result<Watch, EngineError> {
        self.repo
            .get_watch(&principal.person_id, id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "watch not found"))
    }

    /// Pauses the person's active monitors that read this store. A store that
    /// stopped until the person solves something does not spend more tries.
    pub(crate) async fn pause_watches_for(
        &self,
        person: &PersonId,
        app: &SourceId,
    ) -> Result<usize, EngineError> {
        let watches = self
            .repo
            .list_watches(person)
            .await
            .map_err(EngineError::from)?;
        let now = self.now();
        let mut paused = 0;
        for mut watch in watches {
            if watch.state != WatchState::Active {
                continue;
            }
            let watches_store = match watch.kind {
                WatchKind::Listing => match watch.listing_id.as_ref() {
                    Some(id) => self
                        .repo
                        .get_listing_card(id)
                        .await
                        .map_err(EngineError::from)?
                        .is_some_and(|card| card.source_id == *app),
                    None => false,
                },
                WatchKind::Query => watch.query.as_ref().is_some_and(|request| {
                    request.sources.is_empty() || request.sources.iter().any(|one| one == app)
                }),
            };
            if watches_store {
                watch.state = WatchState::Paused;
                watch.updated_at = now;
                self.repo
                    .update_watch(&watch)
                    .await
                    .map_err(EngineError::from)?;
                paused += 1;
            }
        }
        Ok(paused)
    }

    pub async fn update_watch(
        &self,
        principal: &Principal,
        id: &WatchId,
        patch: WatchPatch,
    ) -> Result<Watch, EngineError> {
        let mut watch = self.get_watch(principal, id).await?;
        let previous_state = watch.state;
        let now = self.now();
        watch.apply_patch(patch, now).map_err(EngineError::from)?;
        if previous_state == WatchState::Paused && watch.state == WatchState::Active {
            // A resumed watch is due on the next scheduler tick.
            watch.next_run_at = now;
        }
        self.repo
            .update_watch(&watch)
            .await
            .map_err(EngineError::from)?;
        Ok(watch)
    }

    pub async fn delete_watch(
        &self,
        principal: &Principal,
        id: &WatchId,
    ) -> Result<bool, EngineError> {
        self.repo
            .delete_watch(&principal.person_id, id)
            .await
            .map_err(EngineError::from)
    }

    /// Runs a watch immediately (also allowed while paused: it is the
    /// "test" action of the UI). Occurrences are written atomically and
    /// deduplicated by fingerprint.
    pub async fn run_watch_now(
        &self,
        principal: &Principal,
        id: &WatchId,
    ) -> Result<Vec<Occurrence>, EngineError> {
        let watch = self.get_watch(principal, id).await?;
        self.evaluate_watch(&watch).await
    }

    /// Scheduler tick: leases due active watches, evaluates a bounded batch
    /// and returns what happened.
    pub async fn process_due_watches(&self) -> Result<WatchTick, EngineError> {
        let now = self.now();
        let leased = self
            .repo
            .lease_due_watches(
                now,
                self.config.watch_lease_seconds,
                self.config.watch_batch_size,
            )
            .await
            .map_err(EngineError::from)?;
        let mut tick = WatchTick::default();
        for watch in leased {
            tick.evaluated += 1;
            match self.evaluate_watch(&watch).await {
                Ok(occurrences) => tick.occurrences += occurrences.len() as u32,
                Err(error) => {
                    tick.failures += 1;
                    tracing::warn!(watch = %watch.id, error = %error, "watch evaluation failed");
                }
            }
        }
        Ok(tick)
    }

    pub(crate) async fn evaluate_watch(
        &self,
        watch: &Watch,
    ) -> Result<Vec<Occurrence>, EngineError> {
        match watch.kind {
            WatchKind::Listing => self.evaluate_listing_watch(watch).await,
            WatchKind::Query => self.evaluate_query_watch(watch).await,
        }
    }

    async fn reschedule_failed(
        &self,
        watch: &Watch,
        now: time::OffsetDateTime,
    ) -> Result<(), EngineError> {
        let previous_state = self
            .repo
            .watch_state(&watch.id)
            .await
            .map_err(EngineError::from)?
            .unwrap_or_else(|| "{}".to_owned());
        let commit = WatchCommit {
            watch_id: watch.id.clone(),
            person_id: watch.person_id.clone(),
            state_json: previous_state,
            next_run_at: next_run(now, watch.interval_seconds),
            now,
            success: false,
            occurrences: Vec::new(),
        };
        self.repo
            .commit_listing_watch(&commit)
            .await
            .map_err(EngineError::from)?;
        Ok(())
    }

    fn read_context(&self, watch: &Watch, now: time::OffsetDateTime) -> ReadContext {
        ReadContext {
            now,
            person_id: Some(watch.person_id.clone()),
            account_id: None,
            correlation_id: format!("watch:{}", watch.id),
            deadline: Some(now + time::Duration::seconds(20)),
        }
    }

    async fn evaluate_listing_watch(&self, watch: &Watch) -> Result<Vec<Occurrence>, EngineError> {
        let Some(listing_id) = watch.listing_id.clone() else {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "a listing watch has no listing id",
            ));
        };
        let now = self.now();
        let Some(card) = self
            .repo
            .get_listing_card(&listing_id)
            .await
            .map_err(EngineError::from)?
        else {
            return Err(EngineError::coded(ErrorCode::NotFound, "listing not found"));
        };
        let source_id = card.source_id.clone();
        let Some(descriptor) = self.registry.descriptor(&source_id) else {
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::coded(
                ErrorCode::NotFound,
                "source is not registered",
            ));
        };
        let official = self.official_ready(&watch.person_id, &source_id).await;
        let Some(adapter) = self.registry.adapter(&source_id) else {
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::coded(
                ErrorCode::NotFound,
                "source is not registered",
            ));
        };
        let open = self.reads_openly(&descriptor).await?;
        if !official && !(open && descriptor.supports(OperationName::GetListing)) {
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "the source of this watch is not authorized for collection or is disabled",
            ));
        }
        let ctx = self.read_context(watch, now);
        let started = std::time::Instant::now();
        let read = if official {
            self.official_listing(&watch.person_id, &source_id, &card.native_id)
                .await
        } else {
            adapter.get_listing(&ctx, &card.native_id).await
        };
        match read {
            Ok(draft) => {
                let version = format!("{}@{}", descriptor.id, descriptor.version);
                let recorded = self
                    .repo
                    .record_listing(&source_id, "public", &draft, now, &version)
                    .await
                    .map_err(EngineError::from)?;
                let mut previous = parse_state(
                    self.repo
                        .watch_state(&watch.id)
                        .await
                        .map_err(EngineError::from)?,
                );
                if previous.reference_rule != watch.rule_version {
                    previous.reference = None;
                    previous.reference_rule = watch.rule_version;
                }
                if watch.rule == WatchRule::LowestPrice && previous.reference.is_none() {
                    previous.reference = self.lowest_seen(&listing_id, &recorded.card).await?;
                }
                let (event, new_state) = evaluate_listing_rule(
                    &watch.rule,
                    &previous,
                    recorded.card.price.as_ref(),
                    recorded.card.availability,
                );
                let occurrences: Vec<NewOccurrence> = event
                    .map(|event| {
                        let fingerprint = listing_fingerprint(
                            &watch.id,
                            event.kind,
                            &listing_id,
                            event.cycle,
                            watch.rule_version,
                        );
                        let mut payload = serde_json::json!({
                            "kind": event.kind,
                            "cycle": event.cycle,
                            "price": recorded.card.price,
                            "price_kind": recorded.card.price_kind,
                            "condition": recorded.card.condition,
                            "availability": recorded.card.availability,
                            "title": recorded.card.title,
                            "url": recorded.card.url,
                        });
                        if let WatchRule::PriceBelow { target, .. } = &watch.rule {
                            payload["target"] = serde_json::json!(target);
                        }
                        if let WatchRule::PriceDropped { .. } | WatchRule::LowestPrice = &watch.rule
                        {
                            payload["before"] = serde_json::json!(previous.reference);
                        }
                        NewOccurrence {
                            fingerprint,
                            event_kind: event.kind.to_owned(),
                            listing_id: listing_id.clone(),
                            payload,
                        }
                    })
                    .into_iter()
                    .collect();
                let state_json = serde_json::to_string(&new_state)
                    .map_err(|e| EngineError::coded(ErrorCode::InternalError, e.to_string()))?;
                let commit = WatchCommit {
                    watch_id: watch.id.clone(),
                    person_id: watch.person_id.clone(),
                    state_json,
                    next_run_at: next_run(now, watch.interval_seconds),
                    now,
                    success: true,
                    occurrences,
                };
                let inserted = self
                    .repo
                    .commit_listing_watch(&commit)
                    .await
                    .map_err(EngineError::from)?;
                let outcome = SourceOutcome {
                    at: now,
                    ok: true,
                    error: None,
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let _ = self
                    .repo
                    .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                    .await;
                Ok(inserted)
            }
            Err(error) => {
                let _ = self
                    .repo
                    .mark_listing_refresh_failed(&listing_id, now)
                    .await;
                if !(official && is_personal(&error)) {
                    let outcome = SourceOutcome {
                        at: now,
                        ok: false,
                        error: Some(error.clone()),
                        latency_ms: Some(started.elapsed().as_millis() as u64),
                        circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                    };
                    let _ = self
                        .repo
                        .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                        .await;
                }
                self.reschedule_failed(watch, now).await?;
                Err(EngineError::Source(error))
            }
        }
    }

    /// The lowest price kept of a listing, of the kind and currency it has now.
    async fn lowest_seen(
        &self,
        id: &ListingId,
        card: &ListingCard,
    ) -> Result<Option<Money>, EngineError> {
        let Some(price) = &card.price else {
            return Ok(None);
        };
        let prices = self
            .repo
            .listing_prices(id)
            .await
            .map_err(EngineError::from)?;
        Ok(prices
            .iter()
            .filter(|seen| seen.price_kind == card.price_kind && seen.currency == *price.currency())
            .filter_map(Offer::money)
            .min_by_key(Money::minor_units))
    }

    /// Asks one store for a query monitor and keeps what it answered. Returns
    /// the listings that pass the monitor's filters.
    async fn ask_for_watch(
        &self,
        watch: &Watch,
        request: &SearchRequest,
        source_id: &SourceId,
    ) -> Result<Vec<ListingId>, SourceError> {
        let not_registered = || SourceError::new(ErrorCode::NotFound, "source is not registered");
        let descriptor = self
            .registry
            .descriptor(source_id)
            .ok_or_else(not_registered)?;
        let adapter = self
            .registry
            .adapter(source_id)
            .ok_or_else(not_registered)?;
        let official = self.official_ready(&watch.person_id, source_id).await;
        let open = official || self.reads_openly(&descriptor).await.unwrap_or(false);
        let Some(operation) = descriptor.operation(OperationName::Search).filter(|_| open) else {
            return Err(SourceError::new(
                ErrorCode::PolicyBlocked,
                "a source of this watch is disabled or not authorized",
            ));
        };
        let now = self.now();
        let health = self
            .repo
            .source_health(source_id, OperationName::Search)
            .await;
        if let Ok(Some(health)) = health {
            if health.circuit_open(now) {
                return Err(SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "the store failed several times and is left alone for a while",
                ));
            }
        }
        let max_pages = operation
            .max_pages
            .min(self.config.search_max_pages_per_source.max(1));
        let ctx = self.read_context(watch, now);
        let started = std::time::Instant::now();
        let version = format!("{}@{}", descriptor.id, descriptor.version);
        let wanted = Wanted::new(&request.query);
        let mut found = Vec::new();
        let mut query = SourceQuery {
            text: request.query.clone(),
            page: 1,
            min_price: None,
            max_price: None,
            condition: None,
            category: None,
            location: None,
            order: SortOrder::Relevance,
            limit: 50,
        };
        let failed = loop {
            let read = if official {
                self.official_search(&watch.person_id, source_id, &query)
                    .await
            } else {
                adapter.search(&ctx, &query).await
            };
            let page = match read {
                Ok(page) => page,
                Err(error) => break Some(error),
            };
            for draft in page.listings {
                if let Ok(recorded) = self
                    .repo
                    .record_listing(source_id, "public", &draft, now, &version)
                    .await
                {
                    // What has only part of the words is not news to anybody.
                    if wanted.judge(&recorded.card) == WordMatch::All
                        && evaluate_local_filters(&recorded.card, &request.filters)
                            == FilterVerdict::Eligible
                    {
                        found.push(recorded.listing_id);
                    }
                }
            }
            match page.next_page {
                Some(next) if next > query.page && next <= u32::from(max_pages) => {
                    query.page = next;
                }
                _ => break None,
            }
        };
        if !(official && failed.as_ref().is_some_and(is_personal)) {
            let outcome = SourceOutcome {
                at: now,
                ok: failed.is_none(),
                error: failed.clone(),
                latency_ms: Some(started.elapsed().as_millis() as u64),
                circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
            };
            let _ = self
                .repo
                .record_source_outcome(source_id, OperationName::Search, &outcome)
                .await;
        }
        failed.map_or(Ok(found), Err)
    }

    async fn evaluate_query_watch(&self, watch: &Watch) -> Result<Vec<Occurrence>, EngineError> {
        let Some(request) = watch.query.clone() else {
            return Err(EngineError::coded(
                ErrorCode::InvalidRequest,
                "a query watch has no query",
            ));
        };
        let notify_existing = matches!(
            watch.rule,
            WatchRule::NewResults {
                notify_existing: true
            }
        );
        let now = self.now();
        let source_ids: Vec<SourceId> = if request.sources.is_empty() {
            let mut ids = Vec::new();
            for descriptor in self.registry.descriptors() {
                if descriptor.supports(OperationName::Search)
                    && (self.reads_openly(&descriptor).await?
                        || self.official_ready(&watch.person_id, &descriptor.id).await)
                {
                    ids.push(descriptor.id);
                }
            }
            if ids.is_empty() {
                self.reschedule_failed(watch, now).await?;
                return Err(EngineError::coded(
                    ErrorCode::InvalidRequest,
                    "no enabled source supports this query watch",
                ));
            }
            ids
        } else {
            request.sources.clone()
        };

        // A monitor of every store starts with the ones that answer: with
        // dozens of them there is always one that does not. One that names
        // its stores waits for all of them.
        let named = !request.sources.is_empty();
        let known: BTreeSet<SourceId> = self
            .repo
            .watch_sources(&watch.id)
            .await
            .map_err(EngineError::from)?
            .into_iter()
            .collect();
        let answers: Vec<_> = stream::iter(source_ids)
            .map(|source_id| {
                let request = &request;
                async move {
                    let _place = self.asking.acquire().await;
                    let found = self.ask_for_watch(watch, request, &source_id).await;
                    (source_id, found)
                }
            })
            .buffer_unordered(WATCH_STORES_AT_ONCE)
            .collect()
            .await;
        let mut first_error: Option<SourceError> = None;
        let mut listing_ids: BTreeSet<ListingId> = BTreeSet::new();
        let mut first_answers: BTreeSet<ListingId> = BTreeSet::new();
        let mut answered = Vec::new();
        for (source_id, found) in answers {
            match found {
                Ok(ids) => {
                    if !known.contains(&source_id) {
                        first_answers.extend(ids.iter().cloned());
                    }
                    listing_ids.extend(ids);
                    answered.push(source_id);
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        // One that does not name its stores also starts with a store that
        // stays silent: what it has is not told as new when it answers.
        let baseline = watch.baseline_at.is_none();
        if answered.is_empty() || (baseline && named && first_error.is_some()) {
            // AC-21: a first run without a store the person named never
            // becomes the baseline, so its items can never be reported as
            // "new" later.
            self.reschedule_failed(watch, self.now()).await?;
            return Err(EngineError::Source(first_error.unwrap_or_else(|| {
                SourceError::new(ErrorCode::UpstreamUnavailable, "no source answered")
            })));
        }
        let commit = QueryWatchCommit {
            watch_id: watch.id.clone(),
            person_id: watch.person_id.clone(),
            listing_ids: listing_ids.into_iter().collect(),
            baseline,
            answered,
            first_answers,
            notify_existing,
            rule_version: watch.rule_version,
            next_run_at: next_run(now, watch.interval_seconds),
            now,
        };
        self.repo
            .commit_query_watch(&commit)
            .await
            .map_err(EngineError::from)
    }

    pub async fn list_alerts(
        &self,
        principal: &Principal,
        unread_only: bool,
        limit: u16,
    ) -> Result<Vec<AlertView>, EngineError> {
        self.repo
            .list_alerts(&principal.person_id, unread_only, limit)
            .await
            .map_err(EngineError::from)
    }

    pub async fn mark_alert_read(
        &self,
        principal: &Principal,
        occurrence: &OccurrenceId,
    ) -> Result<(), EngineError> {
        let updated = self
            .repo
            .mark_alert_read(&principal.person_id, occurrence, self.now())
            .await
            .map_err(EngineError::from)?;
        if updated {
            Ok(())
        } else {
            Err(EngineError::coded(ErrorCode::NotFound, "alert not found"))
        }
    }

    pub async fn unread_alert_count(&self, principal: &Principal) -> Result<u64, EngineError> {
        self.repo
            .unread_alert_count(&principal.person_id)
            .await
            .map_err(EngineError::from)
    }

    /// Delivers pending outbox rows. The in-app channel is satisfied by the
    /// occurrence row itself; other channels are not configured in P0 and
    /// are retried with bounded attempts.
    pub async fn deliver_outbox(&self) -> Result<u64, EngineError> {
        let now = self.now();
        let rows: Vec<OutboxRow> = self
            .repo
            .claim_outbox(now, 100)
            .await
            .map_err(EngineError::from)?;
        let mut delivered = 0u64;
        for row in rows {
            if row.channel == "inapp" {
                self.repo
                    .mark_outbox_delivered(row.id, now)
                    .await
                    .map_err(EngineError::from)?;
                delivered += 1;
            } else if row.attempts >= 3 {
                // Give up without dropping the row; the inbox is unaffected.
                let _ = self
                    .repo
                    .fail_outbox(row.id, now + time::Duration::hours(24))
                    .await;
            } else {
                let _ = self
                    .repo
                    .fail_outbox(row.id, now + time::Duration::minutes(5))
                    .await;
            }
        }
        Ok(delivered)
    }
}
