# PaapeShopper

PaapeShopper is a self-hosted aggregator of marketplace listings and an app
of [paapeOS](https://github.com/Mpaape/paapeos). It finds, collects, extracts,
validates, normalizes, indexes and monitors listings across Brazilian
commerce origins: marketplaces, classifieds, retailers, specialty stores and
auctions — with an extensible source catalog built for dozens of origins.

The **engine is deterministic**. Search, reading, monitoring and alerts work
with every AI service disconnected. An LLM, when used, only reads results the
engine already produced through the HTTP API or MCP.

The specification is issue
[Mpaape/paapeos#151](https://github.com/Mpaape/paapeos/issues/151) and its
three follow-up comments (PRD, visual discovery/extensions complement,
independent plugin update requirement).

## Principles

- **Rust, always.** One workspace, one process (`paapeshopperd`) with the API,
  MCP, worker, web interface and paapeOS adapter on Tokio tasks.
- **Built like an operating system, inside out.** Domain values and rules,
  then ports, store, sources/extraction, engine use cases, and only then the
  HTTP surfaces. The shell draws what the engine exposes.
- **No LLM in any P0 flow.** No model parses HTML, fills fields, classifies
  listings or writes selectors in production.
- **Nothing invented.** A field the source does not state is unknown, never
  zero, new or free. A failure is never "no results". A source that was not
  demonstrated stays `candidate`, `blocked` or `degraded`, never `certified`.
- **Respect the origin.** Access is declared per source and per operation.
  CAPTCHA, login walls, rate limits and blocks end the run with an honest
  state; nothing bypasses them.
- **Private by default.** Secrets, cookies and personal data stay out of logs,
  URLs and MCP results; each person only sees their own data.

## Workspace

| Crate | Responsibility |
|---|---|
| `shopper-domain` | money, listings, offers, conditions, filters, ordering, watch rules, accounts, scopes, error typology, ports |
| `shopper-extract` | declarative source manifest DSL, validation, transforms, HTML/JSON extraction |
| `shopper-sources` | registry, `SourceAdapter`, guarded HTTP transport, fixture transport, generic manifest adapter |
| `shopper-store` | SQLite WAL persistence and embedded migrations |
| `shopper-engine` | federated search, ranking, favorites, collections, watches, alerts, tokens, idempotency, export |
| `shopper-api` | REST API `/api/v1`, SSE progress, bearer scopes, idempotency keys |
| `shopper-mcp` | MCP server over Streamable HTTP (`POST /mcp`) |
| `shopper-web` | server-rendered web interface (pt-BR) |
| `shopper-paapeos` | paapeOS app manifest and protocol adapter (`paapeos-app-sdk` 0.18.1) |
| `shopperd` | `paapeshopperd` binary, configuration, CLI and worker loop |

## Quick start

Requirements: Rust 1.90 or newer (the toolchain is pinned in
`rust-toolchain.toml`).

```sh
cargo build --release -p shopperd
BIN=./target/release/paapeshopperd

# 1. Create the database schema.
$BIN --db ./data/shopper.db migrate

# 2. Create a personal token (prints the token once; only its hash is stored).
$BIN --db ./data/shopper.db token create --person operator --label dev --scopes all

# 3. Run with the synthetic fixture origins enabled for local exploration.
SHOPPER_ADMIN_TOKEN=<token> $BIN --db ./data/shopper.db serve \
  --bind 127.0.0.1:8787 --fixtures ./fixtures
```

Open `http://127.0.0.1:8787/` and sign in with the token for the web interface,
or call the REST API:

```sh
curl -H "Authorization: Bearer <token>" http://127.0.0.1:8787/api/v1/sources
curl -H "Authorization: Bearer <token>" -H "Content-Type: application/json" \
  -d '{"query":"snes original","sources":["loja-exemplo","classificados-exemplo"],
       "filters":{"max_price":{"currency":"BRL","minor_units":25000},"conditions":["used"]}}' \
  http://127.0.0.1:8787/api/v1/searches
```

One-shot CLI search (prints the JSON result page):

```sh
$BIN --db ./data/shopper.db search --fixtures ./fixtures \
  --source loja-exemplo --source classificados-exemplo \
  --query "snes original" --max-price-minor 25000 --condition used
```

The fixture origins are synthetic (`example.invalid`), always labelled as
fixtures and only loaded with `--fixtures`. 85 real stores are searched by what ships in
`sources/`, 65 of them on from the start: run them with `--sources ./sources`
(or `--real-sources ./sources` in the one-shot search command). Only public
pages are read, with GET, slowly, where the robots.txt of the store allows it,
and under this program's own name. Which stores answer, with what evidence, and
which ones refuse is in
[docs/certification-matrix.md](docs/certification-matrix.md).

To ask every store one real search and see which ones changed:

```sh
$BIN source ask
```

## Deploy on k3s beside paapeOS

The expected target is k3s, where paapeOS and each personal app run
in their own namespace with a Longhorn PVC and no public Ingress; only
paapeOS talks to the app inside the cluster. Files:

- `deploy/k8s/paapeshopper.yaml` — Namespace, Longhorn PVC for `/data`,
  Deployment (non-root, read-only root, secret file), ClusterIP Service
  `paapeshopper:8787`.
- `deploy/paapeos/config.additions.toml` — `[[sections]] id = "shopping"`
  and the service host in `[app_platform] allowed_hosts` for the paapeOS
  configuration.
- `deploy/k8s/ingress.example.yaml` — optional Traefik Ingress for the web
  UI/MCP (placeholder host; use your installation's host and TLS).
- `deploy/k8s/README.md` — build/import the image, `paapeos app install
  --endpoint http://paapeshopper.paapeshopper.svc.cluster.local:8787 ...`,
  store the printed secret in `paapeshopper-secret` (`app_secret`), create
  personal tokens, update, backup/restore.

## Documentation

- [Architecture](docs/architecture.md) and [ADRs](docs/adr/)
- [REST API](docs/api.md), [MCP tools](docs/mcp.md), [source manifest DSL](docs/source-manifest.md)
- [Operations, backup and runbook](docs/operations.md)
- [Catalog](docs/catalog.md), [certification matrix](docs/certification-matrix.md), [threat model](docs/threat-model.md)
- [Test plan and acceptance trace](docs/test-plan.md), [implementation status](docs/plan.md)
- [CHANGELOG](CHANGELOG.md)

## Status

This is the P0 implementation of the PRD: deterministic engine, federated
search, store, REST API, MCP, web interface, paapeOS adapter, daemon and
tests. Real marketplace certifications depend on each origin's terms and
authorized access and are tracked honestly in `docs/certification-matrix.md`;
seventy stores are searched with live evidence, eighty are written down as
refusing, and deferred items
(interactive browser login/OAuth, encrypted account vault service, signed
catalog index pipeline, Prometheus exporter, remaining real-origin adapters)
are listed in [docs/plan.md](docs/plan.md).
