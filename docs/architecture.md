# Architecture

```
                 ┌──────────────────────────── paapeshopperd (one process) ───────────────────────────┐
 person ──HTTP──▶│ shopper-web (SSR, cookie + CSRF)                                                    │
 agent ──HTTP───▶│ shopper-api  (/api/v1, bearer scopes, SSE)          ─┐                              │
 agent ──HTTP───▶│ shopper-mcp  (POST /mcp, JSON-RPC tools)             ├─▶ shopper-engine (use cases) │
 paapeOS ─HTTP──▶│ shopper-paapeos (manifest, screens, actions, events)┘        │                    │
                 │                  │ worker tick (watches, outbox)             │ ports (Repository, │
                 │                  ▼                                           ▼ SourceRegistry)    │
                 │            shopper-store (SQLite WAL via sqlx)          shopper-sources          │
                 │                                                          ├ Registry + ManifestAdapter
                 │                                                          ├ HttpFetcher (guarded)  │
                 │                                                          └ FixtureFetcher (tests) │
                 └─────────────────────────────────────────────────────────────────────────────────────┘
```

## Crates

| Crate | Depends on | Holds |
|---|---|---|
| `shopper-domain` | serde, thiserror, time, url, sha2, unicode-normalization, async-trait | values, entities, rules and ports: exact money, IDs, listings/observations/offers, source contract (`SourceAdapter`, descriptors, policy), search/filter/ordering types, watch rules and fingerprints, accounts, auth scopes, `Repository` and `SourceRegistry` ports, error typology. No I/O, no clock, no database |
| `shopper-extract` | domain, scraper, regex, serde_yaml_ng, html-escape, percent-encoding | closed-schema manifest DSL, validation/compilation into immutable typed plans, whitelisted transforms, HTML/JSON field extraction, empty-marker evidence |
| `shopper-sources` | domain, extract, reqwest, tokio | registry, generic `ManifestAdapter` with per-source rate gate and deadlines, guarded `HttpFetcher`, `FixtureFetcher`, backoff/circuit helpers, fixture origins |
| `shopper-store` | domain, sqlx (SQLite) | `SqliteStore` implementing `Repository`, embedded migrations, online backup (`VACUUM INTO`) |
| `shopper-engine` | domain, tokio, hmac/base64, getrandom | use cases: federated search, cursors, history/saved searches, listing resolve/refresh/prices, favorites/collections, watches evaluation and scheduler tick, alerts/outbox, tokens/idempotency, accounts, export, source administration |
| `shopper-api` | domain, engine, axum | `/api/v1` REST, SSE, bearer auth extractor, idempotency header, error envelope |
| `shopper-mcp` | domain, engine, axum | `/mcp` JSON-RPC 2.0 over Streamable HTTP, 22 scoped tools |
| `shopper-web` | domain, engine, axum, maud | SSR pages in pt-BR, session cookie + CSRF, CSP headers, progressive search fragment polling |
| `shopper-paapeos` | domain, engine, `paapeos-app-sdk` 0.18.1 | manifest and protocol adapter: screens, actions, events, search |
| `shopperd` | all of the above, clap, tracing | `paapeshopperd` binary: CLI, composition, worker loop |

Layering: `shopper-domain` depends on nothing in the workspace;
`shopper-extract` only on domain; `shopper-sources` and `shopper-store` only
on inner crates; `shopper-engine` talks to the outside only through domain
ports (`Repository`, `SourceRegistry`); the outer crates compose and hold no
business rule.

### Marketplace and agent extension points

- A public store starts with a reviewed manifest under `sources/`. Keep its fixtures and contract evidence with the source. The engine owns search orchestration, filtering and persistence.
- A store read in its application by an Android device is a description in `crates/shopper-device/apps/`, a manifest in `sources/` and its terms in `crates/shopper-domain/src/device_terms.rs`. `crates/shopper-device` is the program beside the Android; `crates/shopper-engine/src/devices/` has the pairing, the yes for each store, the queue and the search. What both say to each other is in `crates/shopper-domain/src/devices.rs`. See ADR 0012 and `deploy/device-host/README.md`.
- For a store read through its official API, implement `OfficialApi` (`shopper-domain/src/official.rs`) in `shopper-sources`; `shopper-engine/src/official.rs` owns the written permission, the application, OAuth and renewal, and makes no call without the permission (ADR 0011).
- In `crates/shopper-mcp/src/tools/`, each module owns the schemas, arguments and handlers for one capability. Use `sources` for availability, `search` for runs, `listings` for details and history, `favorites`, `watches` or `alerts` for personal data, `requests` for what is asked of the person, and `drafts` for what the person sells. Register new calls in `tools.rs`, which checks scopes before dispatch. Keep the agent workflow in `skills/paapeshopper/SKILL.md` and exercise the contract in `crates/shopper-mcp/tests/mcp.rs`.

- What an agent asks for is in `shopper-domain/src/requests.rs` (states, limits, what takes a yes back) and `shopper-engine/src/requests.rs`. What only a person does is in `shopper-engine/src/requests/person.rs`, and takes a `PersonAtPage`, which only `shopper-web` makes. A kind that acts in a store implements `ActionRunner`; none is connected (ADR 0013). What a store allows is a file in `catalog/actions/`.

## Data model

Entities (PRD §8.1) map to SQLite tables in `migrations/0001_init.sql`:

- `listings` (`UNIQUE(source_id, native_id, scope_id)`), `listing_observations`
  (every valid observation, embedded current offer values and provenance),
  `offers` (price history points with currency, price kind, installments,
  variant, context). Public scope is `public`; account-scoped private data
  would use the account id as `scope_id` and is removed on account revocation.
- `search_runs` (canonical request JSON, state, deadline, applied/unsupported
  filters, exclusion counters), `source_run_status` (per-source state, count,
  latency, error code/message), `search_results` (ordered listing ids per run).
- `search_history`, `saved_searches`, `favorites` (unique person+listing),
  `collections`, `collection_items`.
- `watches` (kind, target listing or query JSON, rule JSON, rule version,
  interval, state, schedule, `state_json` for transitions, `lease_until`),
  `watch_seen` (query-watch baseline/new tracking), `watch_occurrences`
  (unique `(watch_id, fingerprint)` with payload and read state), `outbox`
  (pending/failed/delivered per occurrence and channel).
- `source_settings` (operator override), `source_health` (per source and
  operation, circuit state), `source_accounts`, `account_secrets`,
  `devices` (hash of the token, applications, last search), `device_consents`
  (the yes of a person for a store, the terms it saw and what stopped it),
  `device_pictures` (three days),
  `tokens` (hash, scopes, revocation), `idempotency`, `audit_log`, `meta`
  (cursor HMAC key).

All timestamps are UTC RFC 3339 text; money is integer minor units plus a
3-letter currency. Write transactions start with `BEGIN IMMEDIATE` so
concurrent sources recording listings serialise on `busy_timeout` instead of
failing with `SQLITE_BUSY`.

## Federated search flow

1. `start_search` validates the request, resolves explicit or default
   (enabled, executable) sources, persists the run and per-source `pending`
   states, records history and spawns the run task with a cancellation watch
   channel.
2. Each source task (bounded by `search_source_concurrency`) checks effective
   policy/override and the circuit, decides which filters the source accepts
   server-side, builds residual filters, fetches pages through the adapter
   (rate gate, request template, extraction), records each listing, applies
   residual filters over known fields only and counts exclusions.
3. Eligible cards are appended to the run immediately (progressive results);
   statuses are persisted and broadcast for SSE after every transition.
   Web fragment requests retain the current page cursor during polling.
4. When all sources end (or the deadline/cancel hits), cards are deduplicated
   and ordered deterministically (relevance score rules, price ordering by
   kind then currency, newest by published timestamp, tie-break by listing
   id), the ordered result set replaces the provisional one, requested
   filters are classified as server-applied vs unsupported/local, and the
   final state is `complete` (all ok), `partial` (some ok, some failed or
   blocked), `failed` (none ok) or `cancelled`.

## Deterministic guarantees

- No model, heuristic classifier or remote AI is called anywhere; the test
  suite runs with no network and no model.
- Money parsing uses decimal strings only; no floats in the domain.
- Unknown fields are never guessed: verified by unit and integration tests for
  price, condition, location, seller, category and location radius.
- Relevance rules are fixed and documented in `shopper-domain::ordering`:
  exact normalized phrase in title 500; each query term in title 100; term in
  category 30; term in native id 40; all terms in title bonus 100. Before the
  score come the words a listing has (`shopper-domain::matching`: every one,
  some, none), whether it can be bought, whether the title names the product
  and whether it has a picture; then the stores take turns; ties by
  published_at then listing id.
