# ADR 0003 — Sources are versioned declarative manifests behind one adapter contract

- Status: accepted
- Date: 2026-12-27
- Issue: Mpaape/paapeos#151

## Context

The product must grow from a handful to dozens of origins without changing
the engine each time. Collection must be deterministic, testable without a
real account, and safe against untrusted page content. The PRD fixes an
order of preference for collection: official APIs and authorized feeds,
static HTML and structured data, structured payloads delivered by the page,
an isolated browser for dynamic pages, and honest unavailability. A failure
in one mechanism never implies a fallback in another: each mechanism needs
its own authorization.

## Decision

1. **`SourceAdapter` is the only way the engine reaches an origin.** The
   contract has descriptor, search, get_listing, resolve_url and probe, all
   returning typed errors from the PRD's error typology. Unsupported
   operations return `unsupported_operation`; there is no silent fallback.
2. **Every source is a versioned manifest** (`sources/<id>.yaml` or a
   fixture manifest under `fixtures/sources/`) with a closed schema
   (`schema_version: 1`, `deny_unknown_fields`), SemVer version, type,
   domains, policy block and declared operations. A manifest that mentions
   an unknown key, an unknown transform, an unknown filter or a script is
   rejected before activation.
3. **Declarative DSL first.** P0 operations are `search` and `get_listing`
   over `http_html` or `http_json`. Each operation declares:
   - accepted filters and orders (`supports`), so the engine knows what can
     be pushed to the source and what must be applied locally or reported as
     unsupported;
   - a request template limited to a path and named query parameters filled
     from a closed set of sources (`query.text`, `query.page`, price bounds,
     condition, category, city and state);
   - `items`, `empty_marker` and field extraction rules built from CSS
     selectors (HTML) or dotted paths (JSON) plus whitelisted transforms
     (trim, whitespace collapse, HTML entity decoding, Unicode normalization,
     validated regex replace with length limits, absolute URL resolution,
     exact money parsing, installment parsing, date parsing, enum mapping).
4. **Empty is evidence.** A page with zero items counts as `ok` with count 0
   only when `empty_marker` matches. Otherwise it is `selector_drift`, never
   "no results" (`AC-05`, `AC-06`).
5. **Compiled plans are immutable per version.** The manifest is parsed,
   validated and compiled into typed selectors, regexes and transforms once at
   load. Jobs carry the compiled version they started with; activation of a
   new version is atomic (future work for hot reload; P0 loads at startup).
6. **Rust adapters coexist with the DSL.** An origin with an official API or
   peculiar logic implements `SourceAdapter` directly and keeps the same
   policy, guardrails, fixtures and tests. The registry accepts both.
7. **Transports are ports.** The adapter asks a `Fetcher` port for a page.
   The production implementation is the guarded HTTP transport (domain
   allowlist per operation, DNS resolution checked against loopback,
   link-local, private, reserved and metadata ranges on every hop, redirect
   limit, body size and timeout limits, MIME and decoding checks). Tests and
   local exploration use the fixture transport, which serves files from
   `fixtures/` and is only enabled with an explicit flag.
8. **Dynamic pages and sessions are Phase 2.** A browser adapter speaks CDP
   to an isolated Chromium worker with its own profile per person and
   account. It is a distinct transport, preferred last, and never triggered
   by a block or CAPTCHA to bypass it. The P0 engine ships the session state
   machine and policy gates; the browser worker is a later increment whose
   absence is reported, not simulated.

## Consequences

- Adding a simple origin is a manifest, fixtures and catalog metadata; adding
  a complex one is a Rust module implementing the same trait.
- Every manifest is covered by contract tests that run on fixtures: normal
  page, empty page, missing price, drift, etc.
- The manifest schema lives in `shopper-extract`; the adapter and registry
  live in `shopper-sources`.
