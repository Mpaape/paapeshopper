//! Watches: versioned rules, serialisable state, transition evaluation and
//! occurrence fingerprints. Every rule is data; no free-form script and no
//! model decides whether an alert fires.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::error::DomainError;
use crate::ids::{ListingId, OccurrenceId, PersonId, SourceId, WatchId};
use crate::listing::Availability;
use crate::money::Money;
use crate::search::SearchRequest;

pub const RULE_VERSION: u16 = 1;
pub const DEFAULT_INTERVAL_SECONDS: u32 = 3600;
pub const ALLOWED_INTERVALS: [u32; 5] = [900, 1800, 3600, 21600, 86400];
pub const MAX_RULES_PER_WATCH: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchKind {
    Listing,
    Query,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchState {
    Active,
    Paused,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WatchRule {
    PriceBelow {
        target: Money,
        #[serde(default = "default_true")]
        notify_first_below: bool,
        #[serde(default)]
        rearm_hysteresis_bps: u32,
    },
    BackInStock,
    AvailabilityChanged,
    NewResults {
        #[serde(default)]
        notify_existing: bool,
    },
}

impl WatchRule {
    pub fn event_kind(&self) -> &'static str {
        match self {
            Self::PriceBelow { .. } => "price_below",
            Self::BackInStock => "back_in_stock",
            Self::AvailabilityChanged => "availability_changed",
            Self::NewResults { .. } => "new_result",
        }
    }

    pub fn validate_for(&self, kind: WatchKind) -> Result<(), DomainError> {
        match (kind, self) {
            (
                WatchKind::Listing,
                Self::PriceBelow {
                    rearm_hysteresis_bps,
                    ..
                },
            ) => {
                if *rearm_hysteresis_bps > 5000 {
                    return Err(DomainError::invalid(
                        "rearm_hysteresis_bps must be at most 5000 (50%)",
                    ));
                }
                Ok(())
            }
            (WatchKind::Listing, Self::BackInStock | Self::AvailabilityChanged) => Ok(()),
            (WatchKind::Query, Self::NewResults { .. }) => Ok(()),
            (WatchKind::Listing, Self::NewResults { .. }) => Err(DomainError::invalid(
                "NewResults is a rule for query watches; use a listing rule",
            )),
            (WatchKind::Query, other) => Err(DomainError::invalid(format!(
                "{} is a listing rule; a query watch uses NewResults",
                other.event_kind()
            ))),
        }
    }
}

/// A watch as persisted. `rule_version` travels into every fingerprint so a
/// changed rule never collides with an occurrence produced by an older one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watch {
    pub id: WatchId,
    pub person_id: PersonId,
    pub kind: WatchKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_id: Option<ListingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<SearchRequest>,
    pub rule: WatchRule,
    pub rule_version: u16,
    pub interval_seconds: u32,
    pub state: WatchState,
    pub next_run_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<OffsetDateTime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// What a person asks for when creating a watch, before ids and times exist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWatch {
    pub kind: WatchKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_id: Option<ListingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<SearchRequest>,
    pub rule: WatchRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u32>,
}

impl NewWatch {
    pub fn validated(mut self) -> Result<Self, DomainError> {
        self.rule.validate_for(self.kind)?;
        match self.kind {
            WatchKind::Listing => {
                if self.listing_id.is_none() {
                    return Err(DomainError::invalid("a listing watch requires listing_id"));
                }
                if self.query.is_some() {
                    return Err(DomainError::invalid(
                        "a listing watch does not take a query",
                    ));
                }
            }
            WatchKind::Query => {
                let Some(query) = self.query.take() else {
                    return Err(DomainError::invalid("a query watch requires query"));
                };
                if self.listing_id.is_some() {
                    return Err(DomainError::invalid(
                        "a query watch does not take listing_id",
                    ));
                }
                self.query = Some(query.validated()?);
            }
        }
        let interval = self.interval_seconds.unwrap_or(DEFAULT_INTERVAL_SECONDS);
        if !ALLOWED_INTERVALS.contains(&interval) {
            return Err(DomainError::invalid(format!(
                "interval_seconds must be one of {ALLOWED_INTERVALS:?}"
            )));
        }
        self.interval_seconds = Some(interval);
        Ok(self)
    }
}

/// Changeable parts of a watch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<WatchRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<WatchState>,
}

impl Watch {
    pub fn apply_patch(
        &mut self,
        patch: WatchPatch,
        now: OffsetDateTime,
    ) -> Result<(), DomainError> {
        if let Some(rule) = patch.rule {
            rule.validate_for(self.kind)?;
            if rule != self.rule {
                self.rule = rule;
                self.rule_version = self.rule_version.wrapping_add(1).max(1);
            }
        }
        if let Some(interval) = patch.interval_seconds {
            if !ALLOWED_INTERVALS.contains(&interval) {
                return Err(DomainError::invalid(format!(
                    "interval_seconds must be one of {ALLOWED_INTERVALS:?}"
                )));
            }
            self.interval_seconds = interval;
        }
        if let Some(state) = patch.state {
            self.state = state;
        }
        self.updated_at = now;
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        self.state == WatchState::Active
    }
}

/// Serialisable state of a listing watch between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingWatchState {
    /// Whether the last evaluated price was below the target (with hysteresis
    /// applied when re-arming).
    #[serde(default)]
    pub below: bool,
    /// True once at least one known price was evaluated.
    #[serde(default)]
    pub below_initialized: bool,
    /// Increments on each emitted occurrence; part of the fingerprint.
    #[serde(default)]
    pub cycle: u64,
    #[serde(default)]
    pub last_availability: Option<Availability>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub kind: &'static str,
    pub cycle: u64,
}

/// Evaluates a listing rule from the previous state and the newly observed
/// price/availability. A missing price (or a currency mismatch) never fires a
/// price event and never changes the price state.
pub fn evaluate_listing_rule(
    rule: &WatchRule,
    previous: &ListingWatchState,
    price: Option<&Money>,
    availability: Availability,
) -> (Option<WatchEvent>, ListingWatchState) {
    match rule {
        WatchRule::PriceBelow {
            target,
            notify_first_below,
            rearm_hysteresis_bps,
        } => {
            let Some(price) = price else {
                return (None, previous.clone());
            };
            if price.currency() != target.currency() {
                return (None, previous.clone());
            }
            let mut next = previous.clone();
            let below_now = price.minor_units() < target.minor_units();
            if below_now {
                let emit = if !previous.below_initialized {
                    *notify_first_below
                } else {
                    !previous.below
                };
                next.below = true;
                next.below_initialized = true;
                if emit {
                    next.cycle = previous.cycle.saturating_add(1);
                    return (
                        Some(WatchEvent {
                            kind: "price_below",
                            cycle: next.cycle,
                        }),
                        next,
                    );
                }
                return (None, next);
            }
            // Not below now. Re-arm only once the price leaves the hysteresis
            // band above the target; without hysteresis, at the target itself.
            let threshold =
                (target.minor_units() as i128) * (10_000 + *rearm_hysteresis_bps as i128) / 10_000;
            let armed_price = (price.minor_units() as i128) >= threshold;
            if (previous.below && armed_price) || !previous.below_initialized {
                next.below = false;
            }
            next.below_initialized = true;
            (None, next)
        }
        WatchRule::BackInStock => evaluate_availability_transition(
            previous,
            availability,
            "back_in_stock",
            |prev, new| {
                matches!(prev, Availability::OutOfStock | Availability::Removed)
                    && new == Availability::Available
            },
        ),
        WatchRule::AvailabilityChanged => evaluate_availability_transition(
            previous,
            availability,
            "availability_changed",
            |prev, new| prev != new,
        ),
        WatchRule::NewResults { .. } => (None, previous.clone()),
    }
}

fn evaluate_availability_transition(
    previous: &ListingWatchState,
    availability: Availability,
    kind: &'static str,
    fires: impl Fn(Availability, Availability) -> bool,
) -> (Option<WatchEvent>, ListingWatchState) {
    if availability == Availability::Unknown {
        return (None, previous.clone());
    }
    let mut next = previous.clone();
    let Some(prev) = previous.last_availability else {
        next.last_availability = Some(availability);
        return (None, next);
    };
    if prev == Availability::Unknown {
        next.last_availability = Some(availability);
        return (None, next);
    }
    if fires(prev, availability) {
        next.cycle = previous.cycle.saturating_add(1);
        next.last_availability = Some(availability);
        return (
            Some(WatchEvent {
                kind,
                cycle: next.cycle,
            }),
            next,
        );
    }
    next.last_availability = Some(availability);
    (None, next)
}

fn hex_sha256(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Fingerprint of a listing-watch occurrence: rule version, watch, event,
/// listing and cycle. Unique index on `(watch_id, fingerprint)` makes a
/// repeated evaluation after a crash a no-op.
pub fn listing_fingerprint(
    watch_id: &WatchId,
    event_kind: &str,
    listing_id: &ListingId,
    cycle: u64,
    rule_version: u16,
) -> String {
    hex_sha256(&format!(
        "v{rule_version}|{}|{event_kind}|{}|{cycle}",
        watch_id.as_str(),
        listing_id.as_str()
    ))
}

/// A query result alerts once per watch and listing for the given rule
/// version.
pub fn query_fingerprint(watch_id: &WatchId, listing_id: &ListingId, rule_version: u16) -> String {
    hex_sha256(&format!(
        "v{rule_version}|{}|new_result|{}|q",
        watch_id.as_str(),
        listing_id.as_str()
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewOccurrence {
    pub fingerprint: String,
    pub event_kind: String,
    pub listing_id: ListingId,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    pub id: OccurrenceId,
    pub watch_id: WatchId,
    pub person_id: PersonId,
    pub fingerprint: String,
    pub event_kind: String,
    pub listing_id: ListingId,
    pub payload: serde_json::Value,
    pub rule_version: u16,
    pub created_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchCommit {
    pub watch_id: WatchId,
    pub person_id: PersonId,
    pub state_json: String,
    pub next_run_at: OffsetDateTime,
    pub now: OffsetDateTime,
    pub success: bool,
    pub occurrences: Vec<NewOccurrence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryWatchCommit {
    pub watch_id: WatchId,
    pub person_id: PersonId,
    pub listing_ids: Vec<ListingId>,
    pub baseline: bool,
    /// The stores that answered.
    pub answered: Vec<SourceId>,
    /// Listings of stores that answered this monitor for the first time: they
    /// were already there, so they are not new.
    pub first_answers: BTreeSet<ListingId>,
    pub notify_existing: bool,
    pub rule_version: u16,
    pub next_run_at: OffsetDateTime,
    pub now: OffsetDateTime,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::Currency;

    fn brl(cents: i64) -> Money {
        Money::new(Currency::parse("BRL").unwrap(), cents).unwrap()
    }

    fn target_rule(cents: i64, hysteresis_bps: u32) -> WatchRule {
        WatchRule::PriceBelow {
            target: brl(cents),
            notify_first_below: true,
            rearm_hysteresis_bps: hysteresis_bps,
        }
    }

    #[test]
    fn price_below_fires_once_and_rearms_above_target() {
        let rule = target_rule(25_000, 0);
        let mut state = ListingWatchState::default();

        // First observation above target: no event, armed.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(30_000)), Availability::Unknown);
        assert!(event.is_none());
        state = next;
        assert!(!state.below && state.below_initialized);

        // Crosses below: one event, cycle 1.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(24_000)), Availability::Unknown);
        let event = event.unwrap();
        assert_eq!(event.kind, "price_below");
        assert_eq!(event.cycle, 1);
        state = next;
        assert!(state.below);

        // Stays below across polls: no further events.
        for price in [24_000, 23_000, 20_000, 24_999] {
            let (event, next) =
                evaluate_listing_rule(&rule, &state, Some(&brl(price)), Availability::Unknown);
            assert!(event.is_none(), "unexpected event at {price}");
            state = next;
        }

        // Returns to the target: re-arms without an event.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(25_000)), Availability::Unknown);
        assert!(event.is_none());
        state = next;
        assert!(!state.below);

        // Crosses below again: new event with a new cycle -> new fingerprint.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(24_000)), Availability::Unknown);
        let event = event.unwrap();
        assert_eq!(event.cycle, 2);
        assert_ne!(
            listing_fingerprint(
                &WatchId::from_suffix("01j00000000000000000000001").unwrap(),
                "price_below",
                &ListingId::from_suffix("01j00000000000000000000002").unwrap(),
                1,
                RULE_VERSION
            ),
            listing_fingerprint(
                &WatchId::from_suffix("01j00000000000000000000001").unwrap(),
                "price_below",
                &ListingId::from_suffix("01j00000000000000000000002").unwrap(),
                2,
                RULE_VERSION
            )
        );
        state = next;
        assert!(state.below);
    }

    #[test]
    fn hysteresis_keeps_state_inside_band_before_rearming() {
        let rule = target_rule(10_000, 500); // rearm at 10_500
        let mut state = ListingWatchState::default();
        let (_, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(9_000)), Availability::Unknown);
        state = next;
        assert!(state.below);

        // Price at target is not below, but inside the band: still not re-armed.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(10_000)), Availability::Unknown);
        assert!(event.is_none());
        state = next;
        assert!(state.below);

        // Price back below: state was still below, so no duplicate event.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(9_900)), Availability::Unknown);
        assert!(event.is_none());
        state = next;

        // Above the band: re-arm.
        let (event, next) =
            evaluate_listing_rule(&rule, &state, Some(&brl(10_500)), Availability::Unknown);
        assert!(event.is_none());
        state = next;
        assert!(!state.below);

        // Below again fires cycle 2.
        let (event, _) =
            evaluate_listing_rule(&rule, &state, Some(&brl(9_000)), Availability::Unknown);
        assert_eq!(event.unwrap().cycle, 2);
    }

    #[test]
    fn missing_price_or_other_currency_never_fires() {
        let rule = target_rule(25_000, 0);
        let state = ListingWatchState {
            below: false,
            below_initialized: true,
            cycle: 3,
            last_availability: None,
        };
        let (event, next) = evaluate_listing_rule(&rule, &state, None, Availability::Sold);
        assert!(event.is_none());
        assert_eq!(next, state);
        let usd = Money::new(Currency::parse("USD").unwrap(), 100).unwrap();
        let (event, next) = evaluate_listing_rule(&rule, &state, Some(&usd), Availability::Sold);
        assert!(event.is_none());
        assert_eq!(next, state);
    }

    #[test]
    fn first_below_can_be_silent_when_configured() {
        let rule = WatchRule::PriceBelow {
            target: brl(10_000),
            notify_first_below: false,
            rearm_hysteresis_bps: 0,
        };
        let (event, state) = evaluate_listing_rule(
            &rule,
            &ListingWatchState::default(),
            Some(&brl(9_000)),
            Availability::Unknown,
        );
        assert!(event.is_none());
        assert!(state.below && state.below_initialized && state.cycle == 0);
    }

    #[test]
    fn availability_transitions_are_explicit() {
        let rule = WatchRule::BackInStock;
        let mut state = ListingWatchState::default();
        let (event, next) = evaluate_listing_rule(&rule, &state, None, Availability::OutOfStock);
        assert!(event.is_none());
        state = next;
        // Network failure leaves availability unknown and changes nothing.
        let (event, next) = evaluate_listing_rule(&rule, &state, None, Availability::Unknown);
        assert!(event.is_none());
        assert_eq!(next, state);
        let (event, next) = evaluate_listing_rule(&rule, &state, None, Availability::Available);
        assert_eq!(event.unwrap().kind, "back_in_stock");
        state = next;
        let (event, _) = evaluate_listing_rule(&rule, &state, None, Availability::Available);
        assert!(event.is_none());

        let changed = WatchRule::AvailabilityChanged;
        let (event, next) = evaluate_listing_rule(
            &changed,
            &ListingWatchState::default(),
            None,
            Availability::Available,
        );
        assert!(event.is_none());
        let (event, _) = evaluate_listing_rule(&changed, &next, None, Availability::Sold);
        assert_eq!(event.unwrap().kind, "availability_changed");
    }

    #[test]
    fn watch_specs_are_checked_for_kind_and_interval() {
        let listing_id = ListingId::from_suffix("01j00000000000000000000002").unwrap();
        let ok = NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(listing_id.clone()),
            query: None,
            rule: target_rule(25_000, 0),
            interval_seconds: None,
        }
        .validated()
        .unwrap();
        assert_eq!(ok.interval_seconds, Some(DEFAULT_INTERVAL_SECONDS));

        assert!(NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(listing_id.clone()),
            query: None,
            rule: WatchRule::NewResults {
                notify_existing: false
            },
            interval_seconds: None,
        }
        .validated()
        .is_err());

        assert!(NewWatch {
            kind: WatchKind::Query,
            listing_id: None,
            query: Some(SearchRequest {
                query: "snes".into(),
                ..Default::default()
            }),
            rule: target_rule(25_000, 0),
            interval_seconds: None,
        }
        .validated()
        .is_err());

        assert!(NewWatch {
            kind: WatchKind::Listing,
            listing_id: Some(listing_id),
            query: None,
            rule: target_rule(25_000, 0),
            interval_seconds: Some(60),
        }
        .validated()
        .is_err());
    }
}
