# ADR 0001 — PaapeShopper is an independent Rust service beside paapeOS

- Status: accepted
- Date: 2026-12-27
- Issue: Mpaape/paapeos#151

## Context

The PRD describes a marketplace aggregator with its own search engine, source
catalog, scheduler and MCP server, integrated into paapeOS as an HTTP app.
The open questions were monorepo versus separate repository, number of
processes, and how the app talks to paapeOS without changing the core.

## Decision

1. **Separate repository and workspace.** PaapeShopper lives in
   `Mpaape/paapeshopper`, on its own release cadence. paapeOS is not modified
   to accommodate it. The app contract is consumed as documented
   (`docs/reference/app-manifest.md` of paapeOS, protocol `paapeos-app/1`).
2. **One deployable process.** `paapeshopperd` runs the REST API, the MCP
   endpoint, the server-rendered web interface, the scheduler and the search
   workers as Tokio tasks in one binary. Sources are modules, not
   microservices.
3. **Layered workspace.** `shopper-domain` holds values and rules and depends
   on nothing else in the workspace. `shopper-extract` compiles declarative
   manifests and extracts observations. `shopper-sources` adds the registry,
   the `SourceAdapter` contract and transports. `shopper-store` owns SQLite.
   `shopper-engine` holds use cases over ports. `shopper-api`, `shopper-mcp`,
   `shopper-web`, `shopper-paapeos` and `shopperd` compose the inner crates.
4. **Same use cases for every surface.** HTTP, MCP and the paapeOS app
   adapter call the same engine functions. The engine never knows which
   client started an operation.
5. **Deterministic core, no LLM.** No model is called by the engine. MCP
   clients may interpret results, but the engine produces them alone.

## Consequences

- A separate repository means the source registry, catalog, fixtures and
  engine evolve together and can be released without releasing paapeOS.
- Integration bugs are caught by protocol contract tests and by running
  `paapeos app check` against the served manifest.
- A single process keeps personal self-hosting simple; browser automation,
  when added, is an isolated worker process reached through CDP (ADR 0003 and
  Phase 2 of the plan), not part of the engine's address space.
