# ADR 0002 — SQLite WAL with SQLx for the P0 store

- Status: accepted
- Date: 2026-12-27
- Issue: Mpaape/paapeos#151

## Context

The PRD proposes a dedicated PostgreSQL database for jobs, queries, history
and indexes, with SQLite WAL as an allowed personal-installation alternative
"if an ADR justifies it and equivalent tests exist; choose only one backend
for P0". PaapeOS keeps its own `redb` file and the service must never open
it.

The reference installation is one personal server with one to three people,
15 sources and around 100 watches. The store must be transactional for the
rule that an observation, a detected event and its outbox row are written
together (`AC-13`), must enforce logical idempotency with unique indexes, and
must be trivially backed up and restored (`AC-27`).

## Decision

1. **SQLite in WAL mode** through `sqlx` (runtime queries, no compile-time
   database needed) is the single P0 backend. WAL gives concurrent readers
   with one writer, `BEGIN IMMEDIATE` serializes short write transactions,
   and the whole store is one file plus its WAL and shared-memory files.
   Implemented: a four-connection pool, `busy_timeout` 10 s, `foreign_keys`,
   every write transaction started with `BEGIN IMMEDIATE`, and a concurrency
   test where two fixture sources record listings in parallel without
   `SQLITE_BUSY` races.
2. **No second backend behind `#[cfg]`.** Repositories live in
   `shopper-store` behind ports defined in `shopper-domain`/`shopper-engine`.
   A PostgreSQL backend would be another implementation of those ports, taken
   only if a future ADR requires it.
3. **Migrations are SQL files in `migrations/`**, embedded into the binary
   with `sqlx::migrate!` and applied at startup or by
   `paapeshopperd migrate`. Every migration runs in a transaction. The
   schema version is the `_sqlx_migrations` table.
4. **All timestamps are UTC RFC 3339 text**; all money is an integer in ISO
   4217 minor units plus the currency code. No floating point is stored.
5. **Uniqueness enforces the rules in the database**:
   - listings: `UNIQUE (source_id, native_id, scope_id)`;
   - search results: `UNIQUE (run_id, listing_id)`;
   - favorites: `PRIMARY KEY (person_id, listing_id)`;
   - watch occurrences: `UNIQUE (watch_id, fingerprint)`;
   - idempotency: `PRIMARY KEY (person_id, operation, key)`.
6. **Leases for watches** use a conditional `UPDATE ... WHERE state =
   'active' AND next_run_at <= ? AND (lease_until IS NULL OR lease_until < ?)`
   inside a transaction, so a second worker cannot take a watch that is
   already leased, even after a crash (leases expire).
7. **Retention defaults** are configurable: search cache 5 min, listing
   detail 15 min, search history 90 days, unkept listings 30 days, price
   points 365 days, audit 180 days. Watched and favorited listings are never
   removed by cache expiry. `GET /api/v1/export` returns all personal rows;
   delete endpoints remove them explicitly.

## Consequences

- Backup and restore are a file copy of `shopper.db` taken with
  `VACUUM INTO` (online, consistent) or after a clean shutdown; the enclosed
  `restore` procedure is exercised by a test.
- Full-text search uses SQLite FTS5 when available, with `LIKE`/normalized
  matching as the fallback; the P0 search primarily matches persisted,
  already-collected observations and does not depend on PostgreSQL-specific
  text search.
- Multi-writer scale is bounded by one writer; the reference load (1–3 users,
  10 concurrent searches) is well inside that bound. The repository ports
  keep a later PostgreSQL move mechanical.
