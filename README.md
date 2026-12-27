# PaapeShopper

PaapeShopper is a self-hosted aggregator of marketplace listings and an app of
[paapeOS](https://github.com/Mpaape/paapeos). It finds, collects, extracts,
validates, normalizes, indexes and monitors listings across Brazilian commerce
origins: marketplaces, classifieds, retailers, specialized stores, auctions
and, later, international sources relevant to Brazilian buyers.

The **engine is deterministic**. Search, reading, monitoring and alerts work
with every AI service disconnected. An LLM, when used, only reads results the
engine already produced through the HTTP API or MCP.

The specification is issue
[Mpaape/paapeos#151](https://github.com/Mpaape/paapeos/issues/151) and its
three follow-up comments: the PRD, the visual discovery and extension
complement, and the independent plugin update requirement.

## Principles

- **Rust, always.** One workspace, one process (`paapeshopperd`) with the API,
  MCP, worker and web interface on Tokio tasks.
- **No LLM in any P0 flow.** No model parses HTML, fills fields, classifies
  listings or writes selectors in production.
- **Nothing invented.** A field the source does not state is unknown, never
  zero, new or free. A failure is never "no results". A source that was not
  demonstrated stays `candidate`, `blocked` or `degraded`, never `certified`.
- **Respect the origin.** Access is declared per source and per operation.
  CAPTCHA, login walls, rate limits and blocks end the run with an honest
  state; nothing bypasses them.
- **Private by default.** Secrets, cookies and personal data stay out of logs,
  URLs and MCP results.

## Workspace

| Crate | Responsibility |
|---|---|
| `shopper-domain` | money, listings, offers, conditions, filters, ordering, watch rules, error typology |
| `shopper-extract` | declarative source manifest DSL, validation, transforms, HTML/JSON extraction |
| `shopper-sources` | registry, `SourceAdapter`, guarded HTTP transport, fixture transport, generic manifest adapter |
| `shopper-store` | SQLite WAL persistence and embedded migrations |
| `shopper-engine` | federated search, ranking, favorites, collections, watches, alerts, accounts, export |
| `shopper-api` | REST API `/api/v1`, SSE progress, bearer authentication and scopes |
| `shopper-mcp` | MCP server over Streamable HTTP |
| `shopper-web` | server-rendered web interface |
| `shopper-paapeos` | paapeOS app manifest and app protocol endpoints |
| `shopperd` | `paapeshopperd` binary, configuration, CLI and worker |

## Quick start

Requirements: Rust 1.90 or newer, or the toolchain pinned in
`rust-toolchain.toml`.

```sh
cargo build --release -p shopperd

# 1. Create an operator token (prints the token once).
./target/release/paapeshopperd token create --person operator --label dev --scopes all --db ./data/shopper.db

# 2. Create the database schema.
./target/release/paapeshopperd migrate --db ./data/shopper.db

# 3. Run with the synthetic fixture origins enabled for local exploration.
SHOPPER_ADMIN_TOKEN=<token> ./target/release/paapeshopperd serve \
  --db ./data/shopper.db --bind 127.0.0.1:8787 --fixtures ./fixtures
```

Open `http://127.0.0.1:8787/` for the web interface, or call the API:

```sh
curl -H "Authorization: Bearer <token>" http://127.0.0.1:8787/api/v1/sources
curl -H "Authorization: Bearer <token>" -H "Content-Type: application/json" \
  -d '{"query":"snes","sources":["loja-exemplo","classificados-exemplo"]}' \
  http://127.0.0.1:8787/api/v1/searches
```

The fixture origins are synthetic (`example.invalid`), always labelled as
fixtures, and only loaded when `--fixtures` is given. No real marketplace is
contacted by default: every real origin in `catalog/` starts as `candidate`
until its access basis is reviewed and its adapter has certified evidence.

See [docs/](docs/) for architecture, the source manifest contract, the API,
MCP tools, operations and the test plan, and [CHANGELOG.md](CHANGELOG.md) for
what each release adds.

## Status

This is the P0 implementation of the PRD. Real marketplace certifications
depend on each origin's terms and authorized access and are tracked in
`catalog/`; a synthetic fixture proves the engine, not an integration.
