# Test plan and acceptance trace

Tests are deterministic: time is injected, transports are fixtures and no
test contacts a real marketplace. The pyramid follows section 15.1 of the
issue.

## Layers

| Layer | Where | Holds |
|---|---|---|
| Unit | `shopper-domain`, `shopper-extract` | money parsing without float, dates, condition mapping, URL canonicalization, filters on unknown fields, ranking, dedup, thresholds, watch transitions, backoff, error typology |
| DSL and extraction | `shopper-extract` | closed-schema validation, selector and transform limits, HTML and JSON extraction, empty marker versus drift, fixtures |
| Contract | `shopper-sources` | `SourceAdapter` capabilities, provenance, errors, limits; every fixture origin; guarded transport against private hosts |
| Store and integration | `shopper-store`, `shopper-engine` | real SQLite file with migrations, concurrent searches, lease and restart, outbox, idempotency, ownership, cursor binding, watch evaluation from fixtures |
| API and MCP | `shopper-api`, `shopper-mcp`, `shopperd` | HTTP scopes and status codes, SSE progress, MCP handshake, `tools/list`, `tools/call`, scope refusal, annotations |
| Web and protocol | `shopper-web`, `shopper-paapeos` | escaped listing content, CSRF, person header, manifest shape, screens, actions, events |
| Update pipeline | `shopper-engine`/`shopper-store` | signed index, hash/signature refusal, replay, incompatible version, crash points, rollback, permission approval |
| Operations | `shopper-store` | backup and restore round-trip |

## Acceptance scenarios

Each scenario of section 15.2 maps to an automated test. This table is
updated with the exact test name when the behaviour lands.

| ID | Scenario | Test |
|---|---|---|
| AC-01 | one source expires, another returns items; states shown separately, not complete | `engine::search::tests::partial_results_keep_source_states_separate` |
| AC-02 | listing without price is unknown and excluded by a required ceiling | `domain::filters::tests::unknown_price_is_excluded_by_ceiling` |
| AC-03 | R$ 1.099,90 and 10x R$ 109,99 stored as 109990 and installments | `extract::money::tests::parses_pt_br_total_and_installments` |
| AC-04 | 127 V versus 220 V variants are not grouped as equal prices | `domain::variant::tests::different_variants_are_not_equal` |
| AC-05 | markup loses a selector: `selector_drift` and degraded health, not zero results | `extract::execute::tests::missing_selector_without_empty_marker_is_drift` |
| AC-06 | page confirms absence: ok, count 0, structural evidence | `extract::execute::tests::empty_marker_confirms_zero_results` |
| AC-07 | 429 with `Retry-After`: backoff and `rate_limited`, no bypass | `sources::policy::tests::retry_after_sets_backoff_without_bypass` |
| AC-08 | CAPTCHA or MFA during collection stops and asks for a person | `sources::policy::tests::challenge_requires_intervention_and_pauses` |
| AC-09 | person A asks for B's id, cursor or gallery: refused | `engine::authz::tests::objects_of_another_person_are_not_found` |
| AC-10 | revoked account loses secrets and private cache and stops jobs | `engine::accounts::tests::revocation_clears_secrets_and_private_cache` |
| AC-11 | same listing on several pages: one listing, one result | `engine::search::tests::repeated_listing_across_pages_counts_once` |
| AC-12 | price crosses target and stays below: one event, rearm by rule | `domain::watch::tests::price_below_fires_once_and_rearms_above_target` |
| AC-13 | watch rerun after crash: no lost occurrence and no duplicate | `engine::watch::tests::reevaluation_after_crash_is_idempotent` |
| AC-14 | network failure on active listing: last data stale, not sold | `engine::listings::tests::failed_refresh_marks_stale_not_sold` |
| AC-15 | unsupported radius filter warns, never confirms geography | `engine::search::tests::unsupported_location_filter_is_reported` |
| AC-16 | listing text with script or instruction stays inert | `web::tests::listing_content_is_escaped` |
| AC-17 | resolve URL to private host or unsafe redirect is refused before fetching | `sources::transport::tests::private_hosts_and_unsafe_redirects_are_refused` |
| AC-18 | write without scope is refused and creates nothing | `mcp::tests::write_without_scope_is_refused` |
| AC-19 | same idempotency key, same body replays; different body conflicts | `engine::idempotency::tests::same_key_same_body_replays_and_different_body_conflicts` |
| AC-20 | all AI services off: search, detail, watch, alert and UI work | whole test suite runs with no network or model |
| AC-21 | first query watch baseline has no avalanche; new listing alerts | `engine::watch::tests::query_watch_baseline_then_new_match` |
| AC-22 | private image of another person is refused | `api::tests::private_picture_of_another_person_is_not_found` |
| AC-23 | core without required version gets no personal event; inbox remains | `paapeos::tests::event_requires_compatible_core_and_opt_in` |
| AC-24 | bid, Pix and installment compare with explicit kinds | `domain::ordering::tests::orders_do_not_mix_incomparable_price_kinds` |
| AC-25 | origin not authorized is visible and blocked | `sources::registry::tests::policy_blocked_source_cannot_be_enabled` |
| AC-26 | agent sees purchase instruction in description: no purchase tool | `mcp::tests::tools_list_has_no_purchase_or_free_fetch_tool` |
| AC-27 | restore after disaster recovers favorites, watches, history, outbox | `store::backup::tests::restore_recovers_personal_data` |
| AC-28 | all sources fail: failed/partial with reasons, never "no listings" | `engine::search::tests::all_sources_failing_is_never_empty_success` |
| AC-29 | cancel search with many sources: slots freed, no orphan jobs | `engine::search::tests::cancel_frees_slots_and_leaves_no_running_state` |
| AC-30 | disabling a source mid-search stops future calls and keeps observations | `engine::search::tests::disabled_source_stops_future_calls` |
