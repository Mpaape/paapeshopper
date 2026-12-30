# Implementation plan and status

The plan follows section 16 of issue Mpaape/paapeos#151. One small commit per
step that builds; this file records what is done in this repository and what
is deliberately deferred, with honest evidence.

## Phase 0 — investigation and ADRs

- [x] Repository rules, license, changelog, AGENTS.md
- [x] ADRs 0001–0007 (architecture, persistence, source contract, auth,
      policy and scheduling, MCP, updates)
- [x] Catalog of candidate origins (`catalog/candidates.json`), 112 at first
- [x] Threat model and certification matrix; 3 origins certified for search
      and detail on 2026-12-27 (Carrefour, KaBuM!, Havan), 109 still
      `candidate`
- [x] Real-origin investigations for Carrefour, KaBuM! and Havan (robots.txt,
      public HTML, live pages and fields documented in the certification
      matrix); other origins await review and nothing is claimed for them

## Phase 1 — deterministic core

- [x] Workspace, exact money, listings, offers, conditions, price kinds,
      errors and invariants
- [x] Manifest DSL validation, transforms, HTML/JSON extraction, drift vs
      empty evidence
- [x] Source registry, generic manifest adapter, guarded HTTP transport,
      fixture transport with three synthetic origins
- [x] SQLite WAL store, migrations, dedup keys, price history, scopes
- [x] Federated search: parallel sources, per-source states, deadlines,
      cancellation, circuit check, residual local filters with exclusions,
      progressive results, deterministic ordering, signed cursor
- [x] Favorites, collections, history, saved searches
- [x] Watches (listing price/availability and query new-results), baseline
      rules, hysteresis/rearm, price history, occurrences, outbox, worker tick
- [x] REST API with scopes, idempotency, SSE, health, uniform errors
- [x] MCP read and write tools over Streamable HTTP with annotations
- [x] Web interface (Explorar, Detalhe, Favoritos, Monitores, Alertas,
      Fontes, Contas, Administração) with progressive fragments
- [x] paapeOS app protocol adapter using `paapeos-app-sdk` 0.18.1
- [x] `paapeshopperd` binary, CLI, composition, worker

## Phase 2 — browser and accounts

- [x] Account records, state machine, revocation deleting secret rows and
      account-scoped private cache; account secrets table (ciphertext/nonce
      columns) exists
- [x] API-key accounts: connected through `POST /api/v1/accounts/connect`,
      encrypted in `account_secrets` with XChaCha20-Poly1305 (random nonce,
      AAD binding person/source/account, key version), injected only into
      declared `auth: api_key` operations after ownership checks, verified by
      `POST /api/v1/accounts/{id}/verify`, revoked with secret/private-cache
      cleanup; master key lives in a Kubernetes Secret separate from the PVC
- [x] Mobile account portal: one-time ticket issued by the paapeOS adapter
      (identity from `X-Paapeos-Person`), HTTPS page receives the secret in a
      POST body, masked list, test and revoke from the phone; loopback links
      are suppressed
- [ ] Interactive Chromium login worker (CDP) — deferred
- [ ] OAuth authorization-code + PKCE flows — deferred to the next step
      (Mercado Livre sandbox first)
- [ ] Vaultwarden reference integration — deferred; first demonstrate a
      service identity that can unlock and read only the authorised items of
      the `Compras` collection
- [x] Seller-account, Vaultwarden-backed secret storage, supervised browser
      automation and AI-assisted listing design analysed in
      [seller auth and publishing](seller-auth-and-publishing.md); not
      implemented yet

## Phase 3 — UI and paapeOS

- [x] Server-rendered pages in pt-BR, progressive search fragments, CSRF,
      CSP headers
- [x] `paapeos-app.toml` (validated by `Manifest::from_toml` in tests) and
      manifest/health/screens/actions/events/search routes
- [x] `paapeos app validate .` with paapeOS 0.18.1 accepts the manifest
      (`paapeshopper 0.1.0 is a valid manifest ... 4 widgets, 4 actions,
      1 events`); the validator notes that section `shopping` must exist in
      the installation
- [x] `paapeos app check` with the real paapeOS 0.18.1 binary against a
      locally running daemon (fixture data, person with favorite and watch):
      manifest, entry, health, secret refusals, four screens, the personal
      action button on the monitors table, events and search all passed
      (exit 0)
- [x] k3s deployment artifacts following the homelab pattern of the other
      paapeOS apps: `deploy/k8s/paapeshopper.yaml` (namespace, Longhorn PVC,
      Deployment, ClusterIP Service, secret file), optional Ingress example,
      `deploy/paapeos/config.additions.toml` (section `shopping` +
      `allowed_hosts`) and `deploy/k8s/README.md` with the restore/update
      steps
- [x] Installation in a live paapeOS 0.18.1 instance: `paapeos app install`
      with the secret stored in the namespace Secret, app listed as enabled
      and healthy under section `shopping`, all four screens served, and the
      linux/amd64 container image built and deployed

## Phase 4 — monitoring and MCP

- [x] Watch evaluation in one transaction with occurrences and outbox
- [x] MCP tools for reading and for favorites/watches
- [x] Export, deletion endpoints, online backup, Dockerfile and compose
- [x] Web session login, alert inbox, mark read
- [x] k3s deployment files for the homelab pattern (no Ingress by default,
      Longhorn PVC, secret file, optional Ingress for the web UI)
- [ ] Real Hermes / ChatGPT client validation — needs external clients;
      compatibility is tested against the MCP wire contract only
- [ ] Prometheus/OpenMetrics exporter — not shipped; structured logs and
      source health API exist

## Phase 5 — Brazilian coverage

- [x] Catalog (112), coverage counters, synthetic fixture origins
- [x] Real origin manifests for `carrefour`, `kabum` and `havan` in
      `sources/`, with `{query}` path search, `http_embedded_json` transport,
      JSON fallback paths, sanitized fixtures under `fixtures/real/`, contract
      tests and live search/detail/empty evidence recorded in the
      certification matrix
- [x] Shared platforms (VTEX, WooCommerce, Oracle Commerce Cloud) and seventy
      stores searched, each with a recorded answer and a live run (2026-12-30);
      robots.txt asked before every address (ADR 0010)
- [ ] The origins still `candidate` in `catalog/candidates.json`, and a
      recorded repeated run of a monitor for certification in watch

## Phase 6 — evolution

- [ ] Signed catalog index verification, staged update, atomic activation,
      rollback — designed in ADR 0007, **not yet implemented** (no tests yet)
- [ ] Executable extension runtime — requires a separate ADR and security
      gates; out of P0
- [ ] Checkout, second factor and PaapeFinance — explicitly out of P0
