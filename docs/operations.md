# Operations: install, configure, back up and recover

`paapeshopperd` is one binary and one SQLite database file (plus its `-wal`
and `-shm` companions while running). Everything is stored locally; no
network dependency is needed to run the engine, the synthetic fixtures or the
tests.

## Quick start

```sh
cargo build --release -p shopperd
BIN=./target/release/paapeshopperd
$BIN --db data/shopper.db migrate
$BIN --db data/shopper.db token create --person operator --label laptop --scopes all
SHOPPER_ADMIN_TOKEN=$(...) $BIN --db data/shopper.db serve \
  --bind 127.0.0.1:8787 --fixtures fixtures
```

`token create` prints the token once; store it in your password manager. The
database keeps only its SHA-256 hash and `token list` never shows it.
`/api/v1/health/live` is public; `/api/v1/health/ready` checks the store.

## Deploy on k3s beside paapeOS

The target homelab runs paapeOS in k3s and each personal app in its own
namespace with a Longhorn PVC and no public Ingress; only paapeOS reaches the
app inside the cluster through its Service DNS name. `deploy/` follows that
pattern:

- `deploy/k8s/paapeshopper.yaml` — namespace `paapeshopper`, PVC
  `paapeshopper-data` (Longhorn, 1 GiB), Deployment (non-root uid 10001,
  read-only root, `/data`, secret file `/run/secrets/paapeshopper/app_secret`)
  and Service `paapeshopper:8787`.
- `deploy/paapeos/config.additions.toml` — the `[[sections]]` entry
  `shopping` and the service host in `[app_platform] allowed_hosts` that
  paapeOS needs before installing the app.
- `deploy/k8s/ingress.example.yaml` — optional Traefik Ingress for the
  dedicated web UI and `/mcp`; without it use `kubectl port-forward`.
- [deploy/k8s/README.md](../deploy/k8s/README.md) — full install, update,
  secret, tokens, MCP and backup steps.

Key points: paapeOS must have apps enabled (`[app_platform] enabled = true`),
the section `shopping` declared, and `paapeshopper.paapeshopper.svc.cluster.local:8787`
in `allowed_hosts`. Install with
`paapeos app install --endpoint http://paapeshopper.paapeshopper.svc.cluster.local:8787 --grant-notify --grant-action search_products --grant-action favorite_add --grant-action favorite_remove --grant-action watch_pause --grant-action watch_resume`
and store the secret printed once in the `paapeshopper-secret` Secret (key
`app_secret`). The daemon exposes the manifest and `/paapeos/v1/health`
without the secret and refuses every other protocol route with 401 until the
secret file exists, so the order above works without a restart. Personal
tokens (web UI, MCP agents) are created inside the pod with
`kubectl -n paapeshopper exec deploy/paapeshopper -- paapeshopperd --db /data/shopper.db token create ...`
and `--person` should match the person key paapeOS sends for that human.

## Configuration

| Setting | Flag | Environment | Default |
|---|---|---|---|
| Database file | `--db` (global) | `SHOPPER_DB` | `data/shopper.db` |
| Listen address | `--bind` | `SHOPPER_BIND` | `127.0.0.1:8787` |
| Reviewed manifests directory | `--sources` | `SHOPPER_SOURCES` | ignored if absent; `./sources` when it exists |
| Synthetic fixtures directory | `--fixtures` | `SHOPPER_FIXTURES` | none |
| Public web address for paapeOS links | `--web-base-url` | `SHOPPER_WEB_BASE_URL` | `http://<bind>` (0.0.0.0 mapped to 127.0.0.1) |
| Worker tick (ms) | `--worker-interval-ms` | `SHOPPER_WORKER_INTERVAL_MS` | `5000` |
| Operator bootstrap token | — | `SHOPPER_ADMIN_TOKEN` | none (only DB tokens authenticate) |
| paapeOS install secret | — | `PAAPEOS_APP_SECRET` or `PAAPEOS_APP_SECRET_FILE` | none: paapeOS routes not mounted |
| Account master key | — | `SHOPPER_MASTER_KEY` (base64 32 bytes) or `SHOPPER_MASTER_KEY_FILE`, plus `SHOPPER_MASTER_KEY_VERSION` (default `1`) | account connect/use fail closed; public sources still work |
| Reverse proxies whose word is believed | — | `SHOPPER_TRUSTED_PROXIES` (addresses or networks, comma-separated) | none: no identity header is read |
| Secret the proxy proves itself with | — | `SHOPPER_PROXY_SECRET` or `SHOPPER_PROXY_SECRET_FILE` (32 characters or more) | none; required with the line above |
| Address of paapeOS | — | `SHOPPER_PAAPEOS_URL` | none: the menu has no way back to paapeOS |
| Log filter | — | `RUST_LOG` | `info` |

Keep the daemon on loopback or a private network/VPN behind a TLS proxy. The
REST API/MCP use bearer tokens only; the web interface sets an HttpOnly,
SameSite=Strict cookie after login and never puts tokens in URLs. Set
`Secure` on the cookie at the proxy or serve over TLS when exposing it beyond
loopback.

### Open the storefront with the sign-in of paapeOS

Behind a proxy that asks paapeOS about each request, nobody types a token
([ADR 0009](adr/0009-paapeos-sign-in-behind-the-proxy.md)). The proxy must
remove `Remote-User` and the others from what the browser sent, ask paapeOS,
and then add the proof.

1. In paapeOS, name the application and let its own API check itself:

   ```toml
   [forward_auth.apps.shopper]
   host = "shopper.example.org"
   name = "PaapeShopper"
   skip = ["/api/", "/mcp"]
   identity_headers = true
   ```

2. In Traefik, add one middleware after the two paapeOS shows in **Settings**,
   **Sign-in for applications**:

   ```toml
   [http.middlewares.shopper-proof.headers.customRequestHeaders]
   "X-Shopper-Proxy-Proof" = "<the same secret>"

   # On every router of the host:
   #   middlewares = ["paapeos-sign-in", "shopper-proof"]
   ```

3. Start PaapeShopper with `SHOPPER_TRUSTED_PROXIES` (the proxy's address, or
   the pod network of a cluster), `SHOPPER_PROXY_SECRET_FILE` and
   `SHOPPER_PAAPEOS_URL`.
4. Check: signed out of paapeOS, the host leads to its sign-in. From another
   machine, the internal address with `Remote-User: ana` leads to the token
   page, not to a profile.

A person who used the app inside paapeOS before finds the same favorites and
monitors after opening its first place there once.

| What is seen | Why | What to do |
|---|---|---|
| `403`, "o proxy não provou quem ele é" | the proof is missing, wrong or sent twice | compare the secret of the proxy and of the app |
| the token page, although signed in | the connection comes from an address that is not listed, or `identity_headers` is off | read the proxy's address, correct `SHOPPER_TRUSTED_PROXIES` |
| the daemon does not start | only one of the two settings is given | give both, or neither |

`--fixtures fixtures` mounts `loja-exemplo`, `classificados-exemplo`,
the API-key test origin `loja-api-key` and the deliberately failing
`fonte-expirada` on `example.invalid`. They are labelled
as fixtures everywhere and never count as coverage.

## Connect Mercado Livre

The steps are on the page **Conectar Mercado Livre** (home, Lojas, results, or
Fontes in paapeOS). Before opening it:

1. Set `SHOPPER_MASTER_KEY`; without it no application or account is kept.
2. Set `SHOPPER_WEB_BASE_URL` to the `https://` address people use. The return
   address registered at the store is that address plus
   `/connect/mercado-livre/callback`, exactly.
3. Get the written permission of Mercado Livre for this use (ADR 0011). The
   page has the text of the request. Record it only when it was received:
   without it no call is made.

"Retirar autorização" on the same page stops every call at once, and disabling
the store under Lojas does the same without losing the record. After
`SHOPPER_MASTER_KEY` changes, the application and the accounts are entered
again.

## Backup and restore

- **Online backup**: `paapeshopperd --db data/shopper.db backup --to backup-YYYYMMDD.db`
  runs `VACUUM INTO`, producing a consistent single file while the daemon
  runs. Existing destination files are refused. The backup contains
  favorites, collections, saved searches, history, watches, occurrences,
  outbox, accounts, tokens (hashes only) and the ciphertext rows of
  `account_secrets` and `source_apps`. The master key is never in the database or backup: keep
  `SHOPPER_MASTER_KEY` and `SHOPPER_MASTER_KEY_VERSION` in a separate
  Kubernetes Secret (and your password vault). Restoring without the matching
  key leaves account credentials unreadable and use fails closed.
- **Copies are kept 30 days.** Older ones hold what was forgotten since; delete
  them. Beside the database is `<database>.erased`, with a digest for each seller
  who was erased on request and no name. Keep it when restoring: with it, the
  daemon erases them again from an old copy.
- **Restore**: stop the daemon, keep the old database aside, copy the backup
  file to the database path (remove stale `-wal`/`-shm` files next to it and
  leave the `.erased` file),
  start the daemon with the corresponding `SHOPPER_MASTER_KEY` and version
  and check `/api/v1/health/ready` and `POST /api/v1/accounts/{id}/verify`.
  `backup_and_restore_recover_personal_data` covers personal data and
  `restart_and_backup_restore_require_the_matching_master_key` covers account
  secrets after restart, restore with the same key and fail-closed restore
  with another key.
- **Upgrade**: take a backup first; migrations run automatically at startup
  inside transactions (`migrate` does it explicitly). Roll back by stopping
  the daemon and restoring the pre-upgrade backup. Account sessions live in
  browser profiles/vaults outside this procedure and may need reconnecting,
  which is expected.

## Runbook

| Situation | What happens | What to do |
|---|---|---|
| Source blocked or challenged | Adapter returns `policy_blocked` / `challenge_required` / `auth_required`; search shows the state, health becomes degraded/blocked; CAPTCHA/MFA is never solved automatically | Check the origin's terms and the manifest `access_basis`; keep it disabled or blocked. Do not add bypasses |
| Whether the stores still answer | `paapeshopperd source ask` puts one real search to each, slowly, and compares it with `catalog/answers.json`; it ends with status 1 when one changed | `--full` also asks an empty word, one listing, its link and its picture; `--only <id>` asks one; `--write` keeps what was seen as the new record; `--keep <dir>` keeps the answers. Not for a schedule: a person reads it |
| Selector drift | `selector_drift` error, health degraded, never "zero results" | Update the manifest selectors against fresh fixtures, bump the source version, run `source check` and the contract tests. Real-origin certification needs new authorized evidence |
| Three consecutive failures | Circuit opens for 15 minutes (`circuit_open_until` in source health); searches skip the source with an explanatory status | Fix the origin/manifest or wait for the cooldown; a probe (`POST /sources/{id}/probe`) after cooldown closes the circuit on success |
| Rate limit (429) | Retry-After honoured; state `rate_limited` | Slow the source (`min_interval_ms`, `max_concurrent`) or pause dependent watches |
| Queue/watch backlog | Scheduler leases at most `watch_batch_size` (10) due watches per tick; missed runs are not replayed in bulk, a crashed run is picked up after its lease (120 s) expires | Check daemon logs and `GET /api/v1/watches`; raise `--worker-interval-ms` frequency only after checking source quotas |
| Duplicate alert suspicion | Occurrences are unique per `(watch_id, fingerprint)`; price alerts re-arm only after the price rises back above target | Inspect `GET /api/v1/alerts`; a re-armed cycle is a new occurrence by design |
| Database unavailable/locked | API returns `503` / `500 internal_error` without storage details | Check disk space and file permissions; SQLite WAL + `busy_timeout(10s)` + `BEGIN IMMEDIATE` serialise writers. Restore from backup if corrupt |
| Lost admin token | — | Create a new token with `paapeshopperd token create` on the host (direct database access) or rotate `SHOPPER_ADMIN_TOKEN` and restart |
| Token leak | — | `paapeshopperd token revoke --person <key> --id <tok_...>`; revoke immediately, create a replacement |
| Account revoked | `DELETE /api/v1/accounts/{id}` (API) or the phone portal's revogar button: state `revoked`, `account_secrets` row and account-scoped private cache deleted, public observations kept | Reconnect through a new one-time portal link in paapeOS and an API key |
| Account credential rejected or master key missing/wrong | `POST /api/v1/accounts/{id}/verify` returns `auth_required` (bad key; account becomes `action_required`) or `internal_error`/`unsupported_operation` (missing/wrong master key) | Reconnect with a valid API key; check `SHOPPER_MASTER_KEY` and `SHOPPER_MASTER_KEY_VERSION`; public sources work without them |
| Mobile portal link | paapeOS → Fontes → "Gerenciar contas no celular": one-time ticket valid 10 min, exchanged for a 30-min HttpOnly account session; loopback base URLs suppress the link | Set `SHOPPER_WEB_BASE_URL` to the HTTPS Ingress URL (for example `https://shopper.example.org`) and keep the web UI behind TLS |
| Source retired or disabled | `POST /sources/{id}/disable`; future searches and watch evaluations skip it; favorites and observations are kept | Re-enable when authorized again |
| Storage growth | Search history and cache are prunable via `DELETE /api/v1/history`; data lives in one SQLite file. What is over its time is deleted every quarter of an hour: see "How long things are kept" | — |
| Somebody forgot their confirmation code | It is not shown nor changed on any page | `paapeshopperd code remove --person <key>`, with the key the page Limites shows; they choose another one |
| A seller asks to be erased | Administração, Apagar um vendedor, with the name as the store shows it | It comes off the listings and requests of everybody, and again if a store or a copy brings it back. Titles and descriptions are not changed |
| An agent asks for what it should not | Pedidos, Parar tudo cancels what waits and refuses what comes, from every agent | Revoke its token under Agentes; going on again asks for the code |
| Secret rotation | Rotate `SHOPPER_ADMIN_TOKEN` and the paapeOS install secret (reinstall in paapeOS); rotate `SHOPPER_MASTER_KEY` by re-encrypting account secrets under a new key and version | Old/revoked values stop authenticating immediately; personal DB tokens are independent |

## Requests of agents

Agents ask for a purchase or a question through MCP and only the person confirms,
on a page opened with the sign-in of paapeOS (ADR 0013). A question is copied
and sent to the seller by hand; nothing is sent to a store. Without
`SHOPPER_TRUSTED_PROXIES` nothing can be asked for. Each person, once:

1. Limites: choose a confirmation code, then the amounts, the stores and the
   hours. The first limits hold after one hour. Each agent may make five
   requests in a local day, counting cancelled ones, and the same question on
   a listing is refused after three times; asking the same thing again does not
   send a new notice.
2. Agentes: make one token for each agent. It is shown once.
3. In paapeOS, turn on the notice "Um pedido de um agente espera você". It says
   that something waits, not what.

A personal token given to an agent before still opens the pages of the shop,
except these. Make it a token of its own and revoke the old one.

## How long things are kept

| What | Kept | Then |
|---|---|---|
| Listings read with an account of the person, by a device | 24 hours; pictures, 3 days | deleted, unless a favorite, collection or monitor has them |
| Who sells a public listing | 30 days after it was last seen, or while somebody keeps it | the seller is taken out; price and day stay as long as the listing, 90 days |
| Content of a request refused, expired, cancelled, failed or not bought | 30 days | the line stays without it |
| Text that left in the name of the person | 180 days | the line stays without it |
| Purchases confirmed here | 365 days; the seller, 90 days | deleted |
| Drafts of what to sell, with their photos | 90 days after the last change | deleted |
| History | 180 days | deleted |
| Answers kept for idempotency keys | 7 days | deleted |

## Observability

- Structured logs via `tracing` to stderr: search task failures, storage
  failures (with correlation ids in API/MCP errors), watch ticks with
  evaluated/occurrences/failures counts, HTTP error details in logs never
  include raw secret values.
- `GET /api/v1/sources` exposes per-operation health: state, last success,
  last attempt, consecutive failures, circuit-open-until, last error code.
- `GET /api/v1/search/{id}` and MCP results expose per-source status, counts,
  latency and typed errors; excluded counters explain local filter removals.
- A Prometheus/OpenMetrics endpoint is **not** part of this build; the PRD
  metric names remain the target for that follow-up.

## Security notes

- Never commit the database, tokens, the paapeOS secret or real manifests
  with personal data. `.gitignore` excludes `data/`, `*.db`, `.env`.
- The collector never fetches private/loopback/link-local/metadata addresses
  and re-checks every redirect hop; images are referenced on the origin and
  never downloaded by the server in P0.
- Listing titles/descriptions/attributes are escaped by the web templates and
  treated as untrusted text by MCP; the web UI sends CSP, nosniff, frame-deny
  and same-origin referrer headers: no other site is told where a person comes
  from.


Explore searches enabled sources using the signed-in paapeOS person. The latest
run is shown for up to 30 minutes or until the daemon restarts. Reopen Explore
after the screen cache expires (10 seconds) to see slow sources. Product links
open the store. Loopback addresses are omitted from portal links.

That is Explore without a storefront address. With `SHOPPER_WEB_BASE_URL` set
to an address a browser can open, Explore is a short way into the storefront:
a button that opens it, the last searches and the last alerts.

In paapeOS, open Explorar again to refresh the current search. It shows up
to 100 offers and a status for each store. A store reporting zero offers
completed its search. A store requesting login or verification needs action
before it can return results.
