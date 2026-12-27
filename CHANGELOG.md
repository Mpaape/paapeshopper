# Changelog

All notable changes to PaapeShopper are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Initial repository rules, roadmap and architecture decision records for
  PaapeShopper, the deterministic marketplace aggregator of paapeOS.
- Domain model: exact money and installments, listings, offers, conditions,
  availability and price kinds, the source capability contract, validated
  URLs, search requests, filters, deterministic ordering, watch rules with
  hysteresis and fingerprints, accounts and the error typology of the PRD.
- Declarative source manifests: closed-schema validation, whitelisted
  transforms, HTML (CSS) and JSON extraction, typed errors, selector-drift
  and explicit empty-page evidence.
- Sources: registry, generic manifest adapter with per-source rate gates and
  deadlines, guarded HTTP transport (address allow checks, DNS filtering,
  manual hop validation, size and time limits) and synthetic fixture
  origins `loja-exemplo` and `classificados-exemplo`.
- Store: SQLite WAL schema and migrations for sources, health, listings,
  observations, offers, search runs and results, history, saved searches,
  favorites, collections, watches, occurrences, outbox, accounts, tokens,
  idempotency and audit; online backup and restore.
