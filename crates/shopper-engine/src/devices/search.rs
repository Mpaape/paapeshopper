//! A search carried out by a device: what the first screen has is a result at
//! once, and the rest joins it as it comes.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use shopper_domain::devices::Stage;
use shopper_domain::filters::{evaluate_local_filters, FilterVerdict};
use shopper_domain::matching::{Wanted, WordMatch};
use shopper_domain::search::{ListingCard, SearchRun, SearchState, SourceRunState, SourceStatus};
use shopper_domain::{ErrorCode, SourceError, SourceId};
use tokio::sync::watch;

use super::Standing;
use crate::search::{cancellation_requested, SourceContribution};
use crate::Engine;

/// How often a waiting search checks for a device that went silent.
const CHECK: Duration = Duration::from_secs(5);

pub(crate) async fn run_on_device(
    engine: &Arc<Engine>,
    run: &SearchRun,
    source_id: &SourceId,
    name: &str,
    standing: &Standing,
    mut cancel: Option<watch::Receiver<bool>>,
    mut status: SourceStatus,
) -> SourceContribution {
    let started = Instant::now();
    let wanted = Wanted::new(&run.request.query);
    let mut eligible: Vec<ListingCard> = Vec::new();
    let mut beside: Vec<ListingCard> = Vec::new();
    let mut excluded: BTreeMap<String, u32> = BTreeMap::new();
    let mut error = standing.error(name);
    // Without a letter or a digit an application cannot tell which list it
    // shows, and would be taken for one on an unknown screen.
    if !run.request.query.chars().any(char::is_alphanumeric) {
        error = Some(SourceError::new(
            ErrorCode::InvalidRequest,
            "O aparelho precisa de ao menos uma letra ou um número para buscar.",
        ));
    }
    let mut cancelled = false;
    if error.is_none() {
        let mut view = engine.devices.open(
            &run.person_id,
            source_id,
            Engine::search_task(&run.request.query),
            None,
            engine.now(),
        );
        let mut taken = 0;
        loop {
            let now = view.borrow_and_update().clone();
            let mut fresh = Vec::new();
            for card in &now.cards[taken..] {
                match evaluate_local_filters(card, &run.request.filters) {
                    FilterVerdict::Eligible if wanted.judge(card) == WordMatch::None => {
                        beside.push(card.clone());
                    }
                    FilterVerdict::Eligible => fresh.push(card.clone()),
                    FilterVerdict::Excluded(reason) => {
                        *excluded.entry(reason.to_owned()).or_insert(0) += 1;
                    }
                }
            }
            taken = now.cards.len();
            if !fresh.is_empty() {
                let ids: Vec<_> = fresh.iter().map(|card| card.listing_id.clone()).collect();
                let _ = engine.repo.append_search_results(&run.id, &ids).await;
                eligible.append(&mut fresh);
                status.count = eligible.len() as u32;
                let _ = engine.repo.update_source_status(&run.id, &status).await;
                engine.emit_current(&run.id, SearchState::Running).await;
            }
            if now.error.is_some() || now.stage != Stage::Reading {
                error = now.error;
                break;
            }
            if engine.now() >= run.deadline_at {
                // What is wrong with the device now says more than the time.
                let now = engine.device_standing(&run.person_id, source_id);
                error = now.and_then(|now| now.error(name)).or_else(|| {
                    Some(SourceError::new(
                        ErrorCode::UpstreamTimeout,
                        "O aparelho não terminou a tempo; pode estar ocupado com outra busca.",
                    ))
                });
                break;
            }
            tokio::select! {
                biased;
                _ = cancellation_requested(&mut cancel) => { cancelled = true; break; }
                changed = view.changed() => {
                    if changed.is_err() {
                        error = Some(SourceError::new(
                            ErrorCode::UpstreamUnavailable,
                            "O aparelho parou de responder no meio da busca.",
                        ));
                        break;
                    }
                }
                () = tokio::time::sleep(CHECK) => engine.devices.check(engine.now()),
            }
        }
    }
    status.finished_at = Some(engine.now());
    status.latency_ms = Some(started.elapsed().as_millis() as u64);
    match error {
        _ if cancelled => {
            status.status = SourceRunState::Cancelled;
            status.error_code = Some(ErrorCode::Cancelled);
        }
        // What was read stands; the message says that the list may be longer.
        Some(error) if !eligible.is_empty() || !beside.is_empty() => {
            status.status = SourceRunState::Ok;
            status.message = Some(format!("Lista incompleta. {}", error.message));
        }
        Some(error) => {
            status.status = SourceRunState::from_error_code(error.code);
            status.error_code = Some(error.code);
            status.message = Some(error.message);
        }
        None => {
            status.status = SourceRunState::Ok;
            status.message = Some("Lido no aplicativo, por um aparelho seu.".into());
        }
    }
    let _ = engine.repo.update_source_status(&run.id, &status).await;
    engine.emit_current(&run.id, SearchState::Running).await;
    SourceContribution {
        status,
        eligible,
        beside,
        excluded,
        silent: None,
    }
}
