# Rules of this repository

1. Rust only; `unsafe` is forbidden; the oldest Rust that builds it is in
   `Cargo.toml` (`rust-version`).
2. Nothing private anywhere. This repository is public: no real IP addresses,
   host names, domains, people, e-mail, credentials, cookies, tokens or
   personal installation data. Examples use `192.0.2.0/24`, `example.org`,
   `example.invalid` and invented names.
3. One small commit per step that builds, in English, as Conventional Commits
   (`feat(scope): ...`, `fix(scope): ...`, `docs: ...`, `test: ...`).
4. Before a push: `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets --locked -- -D warnings`,
   `cargo test --workspace --locked`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`.
5. Only people may be credited as authors, committers or signers. Never
   attribute work to a model or tool in Git identity fields, commit messages,
   signatures or trailers, including `Co-Authored-By` and `Signed-off-by`.
6. The engine is deterministic. Search, reading, extraction, validation,
   ranking, monitoring and alerts work with every AI service disconnected.
   No LLM parses pages, fills fields, classifies listings or writes selectors
   in production.
7. Nothing is guessed. A field the source does not state is shown as unknown,
   never as zero, new or free. An error is never shown as "no results".
8. Respect each origin. A source declares how access is allowed; a blocked or
   forbidden source cannot be collected and says so. No bypassing CAPTCHA,
   authentication, rate limits or anti-automation protections.
9. Every source is a versioned extension with a manifest, fixtures, contract
   tests and an honest certification state. A source without real authorized
   evidence stays `candidate`, `blocked` or `degraded`, never `certified`.
10. Every change to behaviour updates `CHANGELOG.md` under `[Unreleased]` and
    the docs that describe it.
11. Every text a person reads says what happened, what is missing and what
    can be done, without inventing offers or promises.
12. Tests hold the rules. The acceptance scenarios `AC-01` to `AC-30` of issue
    Mpaape/paapeos#151 are traced in `docs/test-plan.md`; weakening one to make
    a change pass is not allowed.
13. What another paapeOS app needs too, and is the same there, belongs in the
    shared app repository, not copied here.

## Where things are

| Path | What |
|---|---|
| `crates/shopper-domain` | values, entities, rules and errors; no I/O, no clock, no database |
| `crates/shopper-extract` | manifest DSL, validation, transforms and HTML/JSON extraction |
| `crates/shopper-sources` | registry, `SourceAdapter`, guarded HTTP transport, fixture transport, generic manifest adapter |
| `crates/shopper-store` | SQLite WAL persistence and migrations; the only crate that names `sqlx` |
| `crates/shopper-engine` | use cases: federated search, ranking, favorites, collections, watches, alerts, accounts, export |
| `crates/shopper-api` | versioned REST API `/api/v1`, SSE progress and bearer authentication |
| `crates/shopper-mcp` | MCP server over Streamable HTTP with scoped read and write tools |
| `crates/shopper-web` | server-rendered web interface for people |
| `crates/shopper-paapeos` | app manifest and paapeOS app protocol endpoints |
| `crates/shopper-device` | `paapeshopper-aparelho`, the program beside an Android: reads the lists of an application by its description and calls the shop |
| `crates/shopperd` | the `paapeshopperd` binary: configuration, composition, worker loop, CLI |
| `catalog/` | catalog of candidate origins and their honest state |
| `sources/` | reviewed, versioned source manifests shipped with this release |
| `fixtures/` | synthetic pages and queues used by tests and the fixture transport |
| `migrations/` | SQL migrations embedded in the binary |
| `docs/` | ADRs, architecture, data model, API, MCP, runbooks and test plan |
| `deploy/` | container and compose files |

## Layers

- `shopper-domain` never depends on another workspace crate.
- `shopper-extract` depends on `shopper-domain` only.
- `shopper-sources` depends on `shopper-domain` and `shopper-extract`.
- `shopper-store` depends on `shopper-domain` only.
- `shopper-engine` depends on `shopper-domain` and defines the ports the
  outer layers implement; it does not name HTTP, SQLite or MCP.
- `shopper-api`, `shopper-mcp`, `shopper-web`, `shopper-paapeos` and
  `shopperd` compose the inner crates; they hold no business rule of their own.

## How work reaches main

1. `main` is always releasable. One short-lived branch per change, cut from the
   latest `main`: `feat/<topic>`, `fix/<topic>`, `docs/<topic>`,
   `chore/<topic>`.
2. Commit every step that compiles. Never leave work only on disk.
3. Push after every commit when a remote is configured, and before stopping.
4. Open the pull request when the four commands above pass. Merge when CI is
   green, then delete the branch.
