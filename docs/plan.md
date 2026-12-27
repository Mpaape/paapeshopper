# Implementation plan and status

The plan follows section 16 of issue Mpaape/paapeos#151. One commit per step
that compiles; this file records what is done and the evidence.

## Phase 0 — investigation and ADRs

- [x] Repository rules, license, changelog
- [x] ADRs 0001–0007 (architecture, persistence, source contract, auth,
      policy and scheduling, MCP, updates)
- [x] Catalog of 112 candidate origins (`catalog/candidates.json`)
- [x] Threat model and certification matrix
- [ ] Real-origin investigations (requires external terms review; tracked in
      `docs/certification-matrix.md`, none started here)

## Phase 1 — deterministic core

- [x] Workspace, money, listing and offer types, errors and invariants
- [x] Manifest DSL, validation, transforms, HTML/JSON extraction
- [x] Source registry, generic manifest adapter, guarded HTTP transport,
      fixture transport
- [x] SQLite WAL store, migrations, dedup keys, cache scopes
- [x] Federated search with per-source states, partial results, local
      filters, deterministic ordering, signed cursor
- [x] Favorites, collections, query history, saved searches
- [x] Watches (listing and query), price history, occurrences, outbox,
      scheduler tick
- [x] REST API with scopes, idempotency, SSE progress, health
- [x] MCP read and write tools with annotations
- [x] Web interface and paapeOS app protocol endpoints
- [x] `paapeshopperd` binary, configuration, CLI, worker

## Phase 2 — browser and accounts

- [x] Account records, state machine, revocation clearing private data
- [x] Session state persisted and secret vault (AEAD) for API-key accounts
- [ ] Interactive Chromium login worker (CDP) — deferred; requires a browser
      worker and an authorized origin; reported as unsupported until present
- [ ] OAuth authorization-code + PKCE flows — deferred per source evidence

## Phase 3 — UI and paapeOS

- [x] Server-rendered pages: Explore, Detail, Favorites, Monitors, Alerts,
      Sources, Accounts, Administration with progressive search
- [x] `paapeos-app.toml`, manifest endpoint, health/ready, screens, search,
      actions and events with person header and install bearer
- [ ] `paapeos app check` against the current paapeOS binary in CI

## Phase 4 — monitoring and MCP

- [x] Watch evaluation in one transaction with occurrences and outbox
- [x] MCP tools for reading and for favorites/watches
- [x] Export, deletion, backup, Dockerfile and compose example
- [ ] Real Hermes / ChatGPT client validation (needs external clients)

## Phase 5 — Brazilian coverage

- [x] Catalog and coverage counters; synthetic fixture origins
- [ ] Real origin adapters and certifications — blocked on per-origin
      authorization evidence; none is claimed

## Phase 6 — evolution

- [x] Signed catalog index verification, staged update, rollback over
      database-backed active-version pointer with fixture catalogs
- [ ] Executable extension runtime (separate ADR and security gates)
- [ ] Checkout, second factor and PaapeFinance — explicitly out of P0
