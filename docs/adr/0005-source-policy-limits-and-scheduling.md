# ADR 0005 — Policy gates, quotas, circuit breaker and watch leases

- Status: accepted
- Date: 2026-12-27
- Issue: Mpaape/paapeos#151

## Context

Most marketplace failures are not bugs in the parser; they are access
limits, blocks, sessions and changing pages. The PRD requires that a source
with no authorized access stays visible but not executable (`AC-25`), that
429 and `Retry-After` are respected (`AC-07`), that CAPTCHA and MFA stop the
run (`AC-08`), that consecutive failures open a circuit, and that a watch
restarted after a crash neither loses a confirmed occurrence nor duplicates
a logical alert (`AC-13`).

## Decision

1. **Authorized capability = implemented ∩ policy-allowed ∩ (optionally)
   certified.** The registry computes the declared operations and the policy
   block of each manifest. A source whose manifest has `policy.enabled =
   false` or `access_basis` other than `public_html`, `authorized_feed`,
   `official_api` or `user_session` is listed in the catalog and refused
   with `policy_blocked` when an execution is attempted. Clicking enable
   cannot override an unverified access basis.
2. **Per-operation limits from the manifest**: `max_concurrent`,
   `min_interval_ms`, `cache_ttl_seconds`, `max_pages`, `timeout_ms`,
   `max_body_bytes`. Per-source slots are Tokio semaphores plus a minimum
   interval gate. Effective values are `max(manifest min, operator config)`.
3. **Cache by scope.** Search responses are cached by
   `(source, normalized query, scope)` for the manifest TTL; listing details
   by `(source, native_id, scope)`. Private scopes (account-bound) never
   collide with public ones. A cached partial result may be reused within
   its TTL and is labelled with its age and `stale`.
4. **Backoff and circuit breaker.** Transient errors (`rate_limited`,
   `upstream_timeout`, `upstream_unavailable`) get exponential backoff with
   jitter, honour `Retry-After` when present, and at most three attempts for
   a scheduled probe. `auth_required`, `auth_expired`, `challenge_required`,
   `policy_blocked` and `selector_drift` are persistent: they pause the
   operation and set health to `degraded` or `blocked`, without retries.
   Three consecutive relevant failures open the circuit for 15 minutes;
   after the cooldown a single controlled probe closes it on success.
   Circuit state is per `(source, operation)`.
5. **Watch intervals** are 15 min, 30 min, 1 h, 6 h or 24 h; default 1 h;
   never below the source's declared minimum. The effective cadence is shown
   in the UI and API.
6. **Leases and idempotency.** Due watches are selected and leased in a
   transaction. The evaluation transaction writes the new observation, the
   watch state, the occurrence with a unique fingerprint and its outbox row
   together. Re-running an evaluation after a crash either finds the
   fingerprint already present (no duplicate) or commits the whole change
   once. Delivered outbox items are attempted at least once; in-app
   notifications are always recorded by the inbox regardless of external
   delivery.
7. **Alerts have transitions, not polling noise.** A price-below-target rule
   fires on the transition from not-below to below (or on the first
   observation below, when `notify_first_below` is true) and re-arms only
   when the price rises back above the target (with optional hysteresis).
   Query watches establish a baseline on the first successful run; if the
   source was unavailable, the first success creates the baseline instead of
   a false avalanche (`AC-21`).
8. **Cancellation and deadline** propagate to transport futures; a cancelled
   search frees its slots and never creates a watch (`AC-29`). Disabling a
   source stops future calls while preserving allowed observations (`AC-30`).

## Amended by ADR 0010

`enabled: false` with an access basis that permits collection now means "off
from the start": a person may turn it on. Slots are shared by every search, and
a query watch that names no store has one baseline per store.

## Consequences

- Limiting behaviour is testable with a fake clock and fixture transport.
- The scheduler is a periodic tick (`SHOPPER_WORKER_INTERVAL_MS`, default
  5000) that leases at most a bounded batch per tick: no unbounded backlog
  and no replay of every missed run after downtime.
