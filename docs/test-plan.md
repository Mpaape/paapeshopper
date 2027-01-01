# Test plan and acceptance trace

Tests are deterministic and offline: time is injected (`FixedClock`),
transports are fixtures or pure guards, and no test contacts a real
marketplace or model. `cargo test --workspace --locked` runs everything
(unit, contract, integration, API/MCP/web/paapeOS protocol and daemon
end-to-end).

## Layers

| Layer | Where | Holds |
|---|---|---|
| Unit | `crates/shopper-domain/src/*.rs` | money parsing without float, IDs, condition/availability/price-kind semantics, URL validation, request validation, local filters, ranking and ordering, watch transitions/hysteresis/fingerprints, account state machine, token scopes |
| DSL and extraction | `crates/shopper-extract` | closed-schema validation, selector/transform limits, exact money/installments/date/enum transforms, HTML and JSON extraction, provenance, empty marker vs drift |
| Contract and transport | `crates/shopper-sources` | fixture origins, policy-blocked refusal, request building with closed bindings, per-source gate spacing and cancellation, backoff and `Retry-After`, forbidden IPv4/IPv6 ranges, guarded fetcher refusing loopback |
| Store | `crates/shopper-store/tests/store.rs` | real SQLite file with migrations: listing dedup and price history, scope isolation, favorites/collections ownership, search runs/results/cancel, tokens, idempotency records, source health circuit, watch leasing/commit idempotency, backup/restore, export, account revocation clearing secrets and private cache, variant separation |
| Engine integration | `crates/shopper-engine/tests/{engine,watches,requests}.rs` | federated search with two fixture origins, partial/failed states, local filters and exclusion counters, price ordering, signed cursors, cancellation, disabled sources, resolve/refresh/stale, favorites/collections/idempotency, ownership isolation, history/saved searches, tokens, accounts, listing watch transitions/rearm/crash replay, query watch baseline/new match/partial-baseline, scheduler leases/pause, outbox delivery, requests with per-agent daily cap and question limits |
| API | `crates/shopper-api/tests/api.rs` | health, 401 envelope, search over HTTP with polling + cursor + tampered cursor + SSE, scope enforcement, idempotent favorites/collections, watch->alert flow, invalid input, catalog coverage, admin audit, probe, export, accounts |
| MCP | `crates/shopper-mcp/tests/mcp.rs` | handshake revisions, notification 202, `tools/list` 14 tools with annotations and no forbidden capability, search/results/listing/prices/sources via `tools/call`, scope refusal creating nothing, idempotent favorite/watch writes, protocol errors, origin check, batch |
| Web | `crates/shopper-web/tests/web.rs` | login cookie flags, return to the page asked for and never elsewhere, CSRF refusal, the search in its address, every filter count equal to what the filter leaves, one search for a whole session of filters, saved searches, themes (each offered one exists, each existing one is offered, text contrast of 4.5 or more), the same title in other stores with the price gap, no idle control on a search without offers, the sign-in of paapeOS (untrusted address ignored, other spellings and forwarded addresses ignored, forged or missing proof refused, the role said once and whole, two people apart, sign-out), escaped hostile title/description, favorites/collections/watches/alerts forms, sources/catalog/admin pages, security headers, rendered 404 |
| paapeOS protocol | `crates/shopper-paapeos/tests/paapeos.rs` | manifest 0.18.1 contract, secret gate, no personal data without person header, screens with real data, idempotent actions and typed failures, personal events with cursor and old-core refusal, personal search, no picture leakage |
| Daemon end-to-end | `crates/shopperd/tests/e2e.rs` | one real TCP server serving REST, MCP, web and paapeOS surfaces plus the worker loop creating an alert; migrate, online backup and source check on a real database |

## Acceptance scenarios

Each row names the automated test(s) that hold the scenario of PRD §15.2.

| ID | Scenario | Test(s) |
|---|---|---|
| AC-01 | one source expires, another returns items; separate states, not complete | `shopper-engine/tests/engine.rs::partial_results_keep_source_states_separate` |
| AC-02 | listing without price is unknown and excluded by a required ceiling | `engine.rs::unknown_price_listing_is_kept_without_ceiling_and_excluded_with_one`, `shopper-domain::filters::tests::unknown_price_is_excluded_by_ceiling` |
| AC-03 | R$ 1.099,90 and 10x R$ 109,99 stored as 109990 and installments | `shopper-extract::money::tests::parses_pt_br_total_and_installments`, `shopper-domain::money::tests::parses_pt_br_total_and_installments` |
| AC-04 | 127 V vs 220 V variants are not grouped as equal prices | `shopper-store/tests/store.rs::different_variants_are_not_grouped_as_equal_prices` |
| AC-05 | markup loses a selector: `selector_drift`, degraded health, not zero results | `shopper-extract::execute::tests::missing_selector_without_empty_marker_is_drift`; engine maps the typed `selector_drift` to a `SourceRunState::SelectorDrift` status and records the failure in source health |
| AC-06 | page confirms absence: ok, count 0, structural evidence | `shopper-extract::execute::tests::empty_marker_confirms_zero_results`, `json_pages_and_details_extract_and_detect_empty_evidence` |
| AC-07 | 429 with `Retry-After`: backoff and `rate_limited`, no bypass | `shopper-sources::policy::tests::retry_after_sets_backoff_without_bypass`, `shopper-sources::transport::tests::statuses_map_to_typed_errors_and_retry_after` |
| AC-08 | CAPTCHA or MFA during collection stops and asks for a person | `shopper-sources::policy::tests::challenge_requires_intervention_and_pauses`, `shopper-sources::transport::tests::statuses_map_to_typed_errors_and_retry_after` (403 + hcaptcha marker → `ChallengeRequired`) |
| AC-09 | person A asks for B's id, cursor or gallery: refused | `engine.rs::objects_of_another_person_are_not_found`, `engine.rs::search_pagination_cursor_is_signed_bound_to_person_and_run` |
| AC-10 | revoked account loses secrets and private cache; inbox kept | `shopper-store/tests/store.rs::accounts_can_be_created_and_revoked_with_ownership`, `engine.rs::accounts_report_unsupported_flows_and_revoke_owned_records` |
| AC-11 | same listing on several pages: one listing, one result | `engine.rs::search_filters_sorts_dedups_and_reports_every_state` (snes-2 repeated on fixture page 2 counts once) |
| AC-12 | price crosses target and stays below: one event, rearm by rule | `shopper-domain::watch::tests::price_below_fires_once_and_rearms_above_target`, `hysteresis_keeps_state_inside_band_before_rearming`, `shopper-engine/tests/watches.rs::listing_watch_fires_once_rearms_above_target_and_is_idempotent` |
| AC-13 | watch rerun after crash: no lost occurrence and no duplicate | `watches.rs::listing_watch_fires_once_rearms_above_target_and_is_idempotent` (forced due tick replay), `shopper-store/tests/store.rs::watch_commit_is_idempotent_and_writes_occurrence_with_outbox` |
| AC-14 | network/source failure on active listing: last data stale, not sold | `engine.rs::failed_refresh_marks_stale_and_never_marks_sold` |
| AC-15 | unsupported radius filter warns, never confirms geography | `engine.rs::unsupported_location_filter_is_reported_and_never_confirms_geography`, `shopper-domain::filters::tests::unsupported_location_filter_is_reported` |
| AC-16 | listing text with script or instruction stays inert | `shopper-web/tests/web.rs::listing_content_with_scripts_and_markup_stays_inert`, `crates/shopper-mcp/tests/mcp.rs::search_listing_price_and_source_tools_work_through_mcp` (untrusted warning) |
| AC-17 | resolve URL to private host or unsafe redirect is refused before fetching | `shopper-sources::transport::tests::private_hosts_and_unsafe_redirects_are_refused`, `fetcher_refuses_loopback_before_connecting`, `shopper-api/tests/api.rs::invalid_input_and_unknown_routes_use_the_error_envelope` |
| AC-18 | write without scope is refused and creates nothing | `shopper-mcp/tests/mcp.rs::write_without_scope_is_refused_and_creates_nothing`, `shopper-api/tests/api.rs::scopes_are_enforced_per_route` |
| AC-19 | same idempotency key, same body replays; different body conflicts | `engine.rs::favorites_collections_and_idempotent_writes`, `api.rs::favorites_and_collections_are_idempotent_over_http`, `mcp.rs::favorite_and_watch_write_tools_are_idempotent_and_scoped`, `mcp.rs::actions_are_personal_idempotent_and_typed` (paapeOS request_id) |
| AC-20 | all AI services off: search, detail, watch, alert and UI work | whole suite: no test touches a model or the public network; fixture transport only |
| AC-21 | first query watch baseline has no avalanche; new listing alerts | `watches.rs::query_watch_baseline_then_new_match_only`, `watches.rs::query_watch_baseline_waits_until_every_source_answers`; with every store, `watches.rs::a_monitor_of_every_store_starts_with_the_ones_that_answer` |
| AC-22 | private picture of another person is refused | `shopper-paapeos/tests/paapeos.rs::private_picture_of_another_person_is_not_found` (no picture is served to anyone; route 404/401) |
| AC-23 | core without required version gets no personal event; inbox remains | `paapeos.rs::events_are_personal_cursor_paged_and_require_a_compatible_core` |
| AC-24 | bid, Pix and installment compare with explicit kinds | `shopper-domain::ordering::tests::orders_do_not_mix_incomparable_price_kinds` |
| AC-25 | origin not authorized is visible and blocked | `shopper-sources::registry::tests::policy_blocked_source_cannot_be_enabled_or_called`, `shopper-extract::manifest::tests::refuses_enabling_an_unauthorized_source_and_bad_domains` |
| AC-26 | agent sees purchase instruction in description or question: no tool buys, obeying leaves one request waiting, and instructions in questions are data (ADR 0013) | `mcp.rs::handshake_lists_scoped_tools_with_truthful_annotations`, `mcp.rs::an_agent_that_obeys_the_text_of_an_offer_only_leaves_a_request_waiting`, `mcp.rs::search_listing_price_and_source_tools_work_through_mcp`, `mcp.rs::listing_questions_are_paginated_third_party_data_and_never_orders` |
| ADR 0014 | only the person makes a draft ready; a photo loses what the camera wrote; no median with few offers | `selling.rs::an_agent_prepares_a_draft_and_only_the_person_makes_it_ready`, `shopper-engine::photos::tests::what_the_camera_wrote_is_left_out_and_the_photo_stands_upright`, `selling.rs::the_middle_price_is_told_only_with_enough_offers_like_it` |
| AC-27 | restore after disaster recovers favorites, watches, history, outbox | `shopper-store/tests/store.rs::backup_and_restore_recover_personal_data` |
| AC-28 | all sources fail: failed state with reasons, never "no listings" | `engine.rs::all_sources_failing_is_never_empty_success` |
| AC-29 | cancel search with slow source: slots freed, no running state left | `engine.rs::cancel_frees_slots_and_leaves_no_running_state` |
| AC-30 | disabling a source mid-use stops future calls and keeps observations | `engine.rs::disabled_source_stops_future_calls_and_preserves_observations` |

## Devices (ADR 0012)

| Rule | Test |
|---|---|
| no store is read before the yes, nor after it is taken back; the day is kept | `shopper-engine/tests/devices.rs::no_store_is_read_before_the_yes_nor_after_it_is_taken_back` |
| never for a tool or a monitor | `devices.rs::a_device_works_for_a_person_and_never_for_a_tool_or_a_monitor` |
| a verification or a sign-in stops it until the person comes back, not by a clock | `devices.rs::a_challenge_or_a_sign_in_stops_the_store_until_the_person_comes_back` |
| one search in each device, and a lost one loses nothing | `devices.rs::two_devices_work_at_once_and_a_lost_one_loses_nothing` |
| cents, "de/por", instalments, Pix, cut cards, advertisements | `shopper-device/tests/lista.rs`, over recorded screens without personal data |
| a lost touch, another list or screen in the middle, prices written in another way, words like those of a verification | `shopper-device/tests/visita.rs` |
| ten searches of one person in two devices, with another person's beside them | `devices.rs::ten_searches_in_two_devices_do_not_mix` |
| the Android restarts in the middle | `devices.rs::an_android_that_restarts_goes_on_with_its_search`, `shopper-device/tests/emulador/dona.sh` (a real one that stops answering, and one that restarts) |
| a refresh or a page opened ahead starts nothing | `shopper-web/tests/devices.rs::a_page_that_refreshes_itself_does_not_start_a_search` |
| from the page to a paired device, as written there | `shopper-web/tests/devices.rs::the_page_says_each_step_until_the_first_search`, `shopper-device/tests/emulador/dona.sh`, `shopper-device/tests/instalar-windows.ps1` |
| nothing touched but titles, share and back | `shopper-device/tests/visita.rs` |
| from the search to the application and back | `shopperd/tests/devices.rs` |
| a real Android without an account | `shopper-device/tests/emulador.rs`, by the workflow `device`; a failure tells what was on the screen (`emulador/tela.sh`, kept in the artifact `precos-conferidos`) |
| a program started by the system says in its file why it ended | `shopper-device/tests/registro.rs`, `shopper-device/tests/instalar-windows.ps1` |
| an address opened again after an error, and an Android without a network yet | `shopper-device/tests/emulador.rs`, `shopper-device/tests/visita.rs::nothing_is_opened_before_the_android_has_a_network` |

## Results of many stores (ADR 0010)

| What holds | Test |
|---|---|
| words are whole; amounts and double names are one; a part is not the product | `shopper-domain::matching::tests` |
| stores take turns whatever the order they answered in; a price order starts with what was asked for | `shopper-domain::ordering::tests::stores_take_turns_and_what_answers_the_words_comes_first` |
| what has none of the words is left out and counted; misspelt words leave no empty page; ten stores down take nothing from the others; a server without network blames no store; a monitor tells only of every word | `shopper-engine/tests/answers.rs` |
| a price for Pix, and one that starts from a variant, are told as such | `shopper-extract/tests/platforms.rs`, and `price_kind` in `fixtures/answers/expected.json` |
| listings with part of the words are one touch away | `shopper-web/tests/web.rs::what_has_only_part_of_the_words_is_one_touch_away_and_never_mixed_in` |

## Official API of a store (ADR 0011)

| What holds | Test |
|---|---|
| no call before the written permission, nor after it is taken back; the enable switch does not replace it | `shopper-engine/tests/official.rs::nothing_is_asked_of_the_store_before_its_written_permission` |
| an authorization is bound to the person, works once and ends in ten minutes; tokens and key are not readable in the database | `official.rs::a_connected_person_finds_the_store_and_the_others_do_not`, `an_authorization_that_took_too_long_is_not_used` |
| two searches renew a single-use key once, and the new one is kept | `official.rs::a_connection_is_renewed_once_and_the_new_keys_are_kept` |
| each person is served with their own token; nobody ends the connection of another | `official.rs::each_person_is_served_with_their_own_token_and_nobody_elses` |
| a connection ended at the store asks the person and counts no failure of the store | `official.rs::a_connection_taken_back_at_the_store_asks_to_connect_again` |
| unknown fields stay unknown; foreign links and pictures are dropped; a refusal is not an empty shop; a 429 pauses every call | `shopper-sources/tests/mercado_livre.rs` |
| listing questions are paged by item, carry no asker, cover contacts, and instructions inside them stay data | `shopper-sources/tests/mercado_livre.rs::questions_of_a_listing_are_paged_by_item_and_never_bring_the_asker`, `shopper-engine/tests/official.rs::listing_questions_need_permission_scope_connection_and_are_covered`, `mcp.rs::listing_questions_are_paginated_third_party_data_and_never_orders` |
| the shop says who answered, who failed and who was not asked; the steps, up to offers in the results | `shopper-web/tests/connect.rs` |

The answers are in `fixtures/mercado-livre`: the refusals without a key are
real; the others follow the official documentation with invented data.

## Update pipeline tests

The signed catalog index, staging and rollback model is specified in ADR 0007
as the P0 design target for independent source distribution. The repository
implements the data side (versioned manifests, fixtures, immutable compiled
plans at startup, version bump on change) and `source check`; automated tests
for index signature verification, staged rollout, crash points and rollback
are **not yet implemented** and are tracked in `docs/plan.md`.
