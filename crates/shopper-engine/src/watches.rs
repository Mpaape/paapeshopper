//! Watches, alerts and the outbox delivery tick.

use std::collections::BTreeSet;

use shopper_domain::auth::Principal;
use shopper_domain::filters::{evaluate_local_filters, FilterVerdict};
use shopper_domain::ports::{AlertView, OutboxRow, SourceOutcome};
use shopper_domain::search::SortOrder;
use shopper_domain::source::{OperationName, ReadContext, SourceQuery};
use shopper_domain::watch::{
    evaluate_listing_rule, listing_fingerprint, ListingWatchState, NewOccurrence, NewWatch,
    Occurrence, QueryWatchCommit, Watch, WatchCommit, WatchKind, WatchPatch, WatchRule, WatchState,
    RULE_VERSION,
};
use shopper_domain::{ErrorCode, ListingId, OccurrenceId, SourceError, SourceId, WatchId};

use crate::error::EngineError;
use crate::Engine;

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
            if self
                .repo
                .get_listing_card(listing_id)
                .await
                .map_err(EngineError::from)?
                .is_none()
            {
                return Err(EngineError::coded(ErrorCode::NotFound, "listing not found"));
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
        let enabled = self.effective_enabled(&descriptor).await?;
        let Some(adapter) = self.registry.adapter(&source_id) else {
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::coded(
                ErrorCode::NotFound,
                "source is not registered",
            ));
        };
        let executable = enabled && descriptor.operation_is_executable(OperationName::GetListing);
        if !official && !executable {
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
                let previous = parse_state(
                    self.repo
                        .watch_state(&watch.id)
                        .await
                        .map_err(EngineError::from)?,
                );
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
                self.reschedule_failed(watch, now).await?;
                Err(EngineError::Source(error))
            }
        }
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
                    && (self.effective_enabled(&descriptor).await?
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

        let mut all_ok = true;
        let mut any_ok = false;
        let mut first_error: Option<SourceError> = None;
        let mut listing_ids: BTreeSet<ListingId> = BTreeSet::new();
        for source_id in &source_ids {
            let Some(descriptor) = self.registry.descriptor(source_id) else {
                all_ok = false;
                first_error.get_or_insert_with(|| {
                    SourceError::new(ErrorCode::NotFound, "source is not registered")
                });
                continue;
            };
            let official = self.official_ready(&watch.person_id, source_id).await;
            let enabled = self.effective_enabled(&descriptor).await?;
            let Some(adapter) = self.registry.adapter(source_id) else {
                all_ok = false;
                first_error.get_or_insert_with(|| {
                    SourceError::new(ErrorCode::NotFound, "source is not registered")
                });
                continue;
            };
            let executable = enabled && descriptor.operation_is_executable(OperationName::Search);
            if !official && !executable {
                all_ok = false;
                first_error.get_or_insert_with(|| {
                    SourceError::new(
                        ErrorCode::PolicyBlocked,
                        "a source of this watch is disabled or not authorized",
                    )
                });
                continue;
            }
            let max_pages = descriptor
                .operation(OperationName::Search)
                .map(|op| op.max_pages)
                .unwrap_or(1)
                .min(self.config.search_max_pages_per_source.max(1));
            let base_query = SourceQuery {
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
            let ctx = self.read_context(watch, now);
            let started = std::time::Instant::now();
            let version = format!("{}@{}", descriptor.id, descriptor.version);
            let mut page_no: u32 = 1;
            let mut page_error: Option<SourceError> = None;
            loop {
                let mut query = base_query.clone();
                query.page = page_no;
                let read = if official {
                    self.official_search(&watch.person_id, source_id, &query)
                        .await
                } else {
                    adapter.search(&ctx, &query).await
                };
                match read {
                    Ok(page) => {
                        for draft in page.listings {
                            if let Ok(recorded) = self
                                .repo
                                .record_listing(source_id, "public", &draft, now, &version)
                                .await
                            {
                                if evaluate_local_filters(&recorded.card, &request.filters)
                                    == FilterVerdict::Eligible
                                {
                                    listing_ids.insert(recorded.listing_id);
                                }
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
                        page_error = Some(error);
                        break;
                    }
                }
            }
            match page_error {
                None => {
                    any_ok = true;
                    let outcome = SourceOutcome {
                        at: now,
                        ok: true,
                        error: None,
                        latency_ms: Some(started.elapsed().as_millis() as u64),
                        circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                    };
                    let _ = self
                        .repo
                        .record_source_outcome(source_id, OperationName::Search, &outcome)
                        .await;
                }
                Some(error) => {
                    all_ok = false;
                    let outcome = SourceOutcome {
                        at: now,
                        ok: false,
                        error: Some(error.clone()),
                        latency_ms: Some(started.elapsed().as_millis() as u64),
                        circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                    };
                    let _ = self
                        .repo
                        .record_source_outcome(source_id, OperationName::Search, &outcome)
                        .await;
                    first_error.get_or_insert(error);
                }
            }
        }

        let baseline = watch.baseline_at.is_none();
        if baseline && !all_ok {
            // AC-21: a partial first run never becomes the baseline, so its
            // items can never be reported as "new" later.
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::Source(first_error.unwrap_or_else(|| {
                SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "baseline postponed because not all sources answered",
                )
            })));
        }
        if !any_ok {
            self.reschedule_failed(watch, now).await?;
            return Err(EngineError::Source(first_error.unwrap_or_else(|| {
                SourceError::new(ErrorCode::UpstreamUnavailable, "no source answered")
            })));
        }
        let commit = QueryWatchCommit {
            watch_id: watch.id.clone(),
            person_id: watch.person_id.clone(),
            listing_ids: listing_ids.into_iter().collect(),
            baseline,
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
