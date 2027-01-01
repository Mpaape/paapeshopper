# REST API (`/api/v1`)

Every route below is served by `paapeshopperd serve` from the same process as
the web interface and MCP. JSON in, JSON out; UTF-8; timestamps in UTC
RFC 3339; money as `{ "currency": "BRL", "minor_units": 20000 }`.

## Authentication and scopes

Send `Authorization: Bearer <token>`. Tokens are created with
`paapeshopperd token create --person <key> --label <label> --scopes <list>`;
only their SHA-256 hash is stored and the plaintext is shown once. The
optional `SHOPPER_ADMIN_TOKEN` environment variable authenticates as the person
`operator` with every scope. Missing, malformed, unknown or revoked tokens
receive `401 unauthorized`.

| Scope | Grants |
|---|---|
| `sources:read` | list sources and the candidate catalog |
| `listings:read` | create searches, read status/results/events, resolve, read/refresh listings, prices and listing questions |
| `history:read` | read search history, and clear it with a token of the person; list/run saved searches |
| `favorites:read` | list favorites and collections |
| `favorites:write` | favorites, collections and saved-search changes |
| `watches:read` | list watches and alerts |
| `watches:write` | watch changes, run-now, mark alerts read |
| `admin:sources` | enable/disable/probe sources, audit log |
| `accounts:manage` | list accounts, connect (currently refused honestly), revoke |

The token of an agent (`--agent`) works here and in MCP, opens no page, ends in
90 days and holds neither `admin:sources` nor `accounts:manage`. Only it may hold
`requests:read`, `buy:request`, `ask:request` and the other scopes that will ask a person for
something; they open nothing in this API, where there is no route to ask, to
confirm or to change a limit. The contacts a seller wrote are covered in what it
reads about listings, and the letters nobody sees are left out. It reads the
search history with `history:read` and erases none of it.

A token without the required scope receives `403 forbidden` with the message
naming the missing scope, and nothing is changed.

## Devices

`POST /api/v1/devices/pair`, `/turn` and `/work/{id}` are for
`paapeshopper-aparelho` only (ADR 0012). `pair` takes the code shown in Lojas,
Aparelhos and returns a device token (`dvt_`), which opens nothing but the other
two. A search created by this API is not sent to a device.

## Errors

Non-2xx responses share one envelope:

```json
{
  "code": "invalid_cursor",
  "message": "cursor is invalid, expired or belongs to another query",
  "retryable": false,
  "retry_after_seconds": null,
  "correlation_id": "cor_18f3a2b91c4d"
}
```

Codes are the PRD typology (`unsupported_operation`, `unsupported_filter`,
`auth_required`, `auth_expired`, `challenge_required`, `policy_blocked`,
`rate_limited`, `upstream_timeout`, `upstream_unavailable`, `selector_drift`,
`invalid_payload`, `invalid_listing`, `not_found_confirmed`, `cancelled`,
`internal_error`) plus request codes (`invalid_request`, `unauthorized`,
`forbidden`, `not_found`, `conflict`, `idempotency_conflict`,
`invalid_cursor`, `payload_too_large`, `too_many_requests`). MCP adds the ones of
the requests to a person (`docs/mcp.md`). Internal errors
never carry storage details. `retry_after_seconds` is also sent as the
`Retry-After` header.

## Idempotent writes

Send `Idempotency-Key: <1..128 chars of [A-Za-z0-9._:-]>` on `POST`/`PATCH`
writes. Keys are scoped to the person and the operation and bound to the
SHA-256 of the request body:

- same key and same body → the original status and body are replayed, the
  operation does not run again;
- same key with a different body → `409 idempotency_conflict`.

## Pagination

`GET /searches/{id}/results` and `GET /searches/{id}/events` use opaque
cursors. A results cursor is HMAC-signed, bound to the person and the search
run and expires after 7 days; tampering, expiry or use by another person is
`400 invalid_cursor`. `limit` is 1..100 (default 25).

## Routes

### Health and catalog

| Method | Path | Scope | Notes |
|---|---|---|---|
| GET | `/api/v1/health/live` | none | `{"status":"ok","version":"..."}` |
| GET | `/api/v1/health/ready` | none | checks the store; `503` when not ready |
| GET | `/api/v1/catalog` | `sources:read` | every known origin with its status and the reason of the ones not searched, plus honest `coverage` counters computed from certified operations |

### Sources

| Method | Path | Scope |
|---|---|---|
| GET | `/api/v1/sources` | `sources:read` |
| GET | `/api/v1/sources/{id}` | `sources:read` |
| POST | `/api/v1/sources/{id}/enable` | `admin:sources` |
| POST | `/api/v1/sources/{id}/disable` | `admin:sources` |
| POST | `/api/v1/sources/{id}/probe` | `admin:sources` |

A source whose manifest `policy.access_basis` is `pending_review` or
`disallowed` cannot be enabled (`403 policy_blocked`); clicking cannot
override authorization. Enable/disable are audited.
`GET /api/v1/sources` returns `{ "sources": [SourceView] }` where each view
has the descriptor (`id`, `name`, `version`, `kind`, `domains`, `policy`,
`operations`), effective `enabled`, `authorized`, `executable_operations`,
`fixture` and recorded `health` per operation.

### Accounts

| Method | Path | Scope | Meaning |
|---|---|---|---|
| GET | `/api/v1/accounts` | `accounts:manage` | the caller's accounts with masked hints only |
| POST | `/api/v1/accounts/connect` | `accounts:manage` | connect an official API-key source: `{ "source_id", "api_key", "label"? }`; returns the masked account, never the secret |
| POST | `/api/v1/accounts/{id}/verify` | `accounts:manage` | use the account for the source's authorized operation (header injected and consumed by the origin) |
| DELETE | `/api/v1/accounts/{id}` | `accounts:manage` | revoke the account, delete its `account_secrets` row and account-scoped private cache |

Secrets are encrypted with XChaCha20-Poly1305, a random 24-byte nonce and AAD
binding person, source and account; the 32-byte master key comes from
`SHOPPER_MASTER_KEY`/`SHOPPER_MASTER_KEY_FILE` (Kubernetes Secret separate from
the PVC) and its version from `SHOPPER_MASTER_KEY_VERSION`, stored beside each
ciphertext. Without a master key, connect/use fail closed while public sources
keep working. OAuth flows and interactive browser sessions are still not part
of this delivery and answer `unsupported_operation`.

### Searches

`POST /api/v1/searches` — scope `listings:read`, 202 Accepted.

```json
{
  "query": "SNES original",
  "sources": ["loja-exemplo", "classificados-exemplo"],
  "filters": {
    "max_price": { "currency": "BRL", "minor_units": 25000 },
    "conditions": ["used"],
    "categories": [],
    "location": { "city": "Rio de Janeiro", "state": "RJ", "radius_km": 20 },
    "sellers": [],
    "currency": "BRL"
  },
  "order": "relevance",
  "limit": 25
}
```

- `sources` absent/empty consults every enabled source that executes
  `search`; an unknown source id is `400 invalid_request`.
- `order`: `relevance`, `price_asc`, `price_desc`, `newest`, `distance_asc`
  (no distance data exists in P0, so `distance_asc` falls back to relevance
  and is reported in `unsupported_filters` as `order:distance_asc`).
- Response: the `SearchRun` (`id`, `state`, `request`, `deadline_at`, ...).
  The run executes in the background.

| Method | Path | Scope | Notes |
|---|---|---|---|
| GET | `/api/v1/searches/{id}` | `listings:read` | status, per-source states, counters, applied/unsupported filters |
| GET | `/api/v1/searches/{id}/results?cursor=&limit=` | `listings:read` | page of `ListingCard`; results appear as sources finish and are replaced by the final ordering once terminal |
| GET | `/api/v1/searches/{id}/events` | `listings:read` | SSE (`text/event-stream`); `event: status` with JSON data on start and on every change; ends after the terminal state |
| POST | `/api/v1/searches/{id}/cancel` | `listings:read` | stops running sources, frees slots, marks them `cancelled` |

`status` is `queued`, `running`, `partial`, `complete`, `failed` or
`cancelled`. `partial` means at least one source answered and at least one
failed or was blocked. `failed` means no source answered; it is never shown as
"no listings". `excluded` counts items removed by local filters with a reason
(`excluded_unknown_price`, `excluded_price_out_of_range`,
`excluded_unknown_condition`, `excluded_condition_mismatch`,
`excluded_unconfirmed_location`, `excluded_location_mismatch`,
`excluded_unconfirmed_category`, `excluded_category_mismatch`,
`excluded_unconfirmed_seller`, `excluded_seller_mismatch`,
`excluded_invalid_listing`, and `excluded_other_words` for
listings with none of the words of the search). `applied_filters` lists requested filters that
at least one consulted source accepted server-side; anything else is in
`unsupported_filters` and was applied locally only over known fields.

### Listings

| Method | Path | Scope | Notes |
|---|---|---|---|
| POST | `/api/v1/listings/resolve` | `listings:read` | body `{"url": "https://..."}`; host must belong to an enabled authorized source, otherwise `404`/`403 policy_blocked` before any request |
| GET | `/api/v1/listings/{id}` | `listings:read` | `ListingDetail`: card, description, attributes, provenance, `stale`, last attempt/success |
| POST | `/api/v1/listings/{id}/refresh` | `listings:read` | revalidates inside quotas (minimum 5 s spacing → `429 too_many_requests` with `Retry-After`); on failure the last data stays and becomes `stale`, availability is unchanged |
| GET | `/api/v1/listings/{id}/prices` | `listings:read` | `{"listing_id": "...", "points": [Offer]}` oldest first, each with currency, price kind, context, variant |
| GET | `/api/v1/listings/{id}/questions?cursor=&limit=` | `listings:read` | public questions and answers of the listing, page by page (`limit` 1..50, default 20), with `third_party_text: true`, `next_cursor`, no asker and contacts covered; official API of a store only where written permission is recorded and the person is connected, otherwise `unsupported_operation` |

### Favorites and collections

| Method | Path | Scope |
|---|---|---|
| GET | `/api/v1/favorites` | `favorites:read` |
| POST | `/api/v1/favorites` | `favorites:write` |
| DELETE | `/api/v1/favorites/{listing_id}` | `favorites:write` |
| GET | `/api/v1/collections` | `favorites:read` |
| POST | `/api/v1/collections` | `favorites:write` |
| GET | `/api/v1/collections/{id}` | `favorites:read` |
| PATCH | `/api/v1/collections/{id}` | `favorites:write` |
| DELETE | `/api/v1/collections/{id}` | `favorites:write` |
| POST | `/api/v1/collections/{id}/items` | `favorites:write` |
| DELETE | `/api/v1/collections/{id}/items/{listing_id}` | `favorites:write` |

`POST /favorites` takes `{"listing_id": "...", "note": "optional", "collection_id": "optional"}`,
returns 201 with the favorite and is idempotent by `(person, listing)` and by
`Idempotency-Key`. `DELETE /favorites/{listing_id}` is 204 even when absent.
Collection titles are 1..80 printable characters; everything is personal and
another person's collection is `404`.

### History and saved searches

| Method | Path | Scope |
|---|---|---|
| GET | `/api/v1/history` | `history:read` |
| DELETE | `/api/v1/history/{id}` | `history:read` |
| DELETE | `/api/v1/history` | `history:read` (clears all, returns `{"cleared": n}`) |
| GET | `/api/v1/saved-searches` | `history:read` |
| POST | `/api/v1/saved-searches` | `favorites:write` |
| PATCH | `/api/v1/saved-searches/{id}` | `favorites:write` |
| DELETE | `/api/v1/saved-searches/{id}` | `favorites:write` |
| POST | `/api/v1/saved-searches/{id}/run` | `history:read` |

A paused saved search answers `409 conflict` when run.

### Watches and alerts

| Method | Path | Scope | Notes |
|---|---|---|---|
| GET | `/api/v1/watches` | `watches:read` | `{"watches": [Watch]}` |
| POST | `/api/v1/watches` | `watches:write` | body is `NewWatch`; 201 |
| GET | `/api/v1/watches/{id}` | `watches:read` | |
| PATCH | `/api/v1/watches/{id}` | `watches:write` | `WatchPatch`: optional `rule`, `interval_seconds`, `state` |
| DELETE | `/api/v1/watches/{id}` | `watches:write` | 204 |
| POST | `/api/v1/watches/{id}/run` | `watches:write` | evaluates now; returns `{"occurrences": [...]}` |
| GET | `/api/v1/alerts?unread=true|false&limit=` | `watches:read` | `{"alerts": [AlertView], "unread": n}` |
| POST | `/api/v1/alerts/{id}/read` | `watches:write` | 204, idempotent and owner-scoped |

`NewWatch`:

```json
{
  "kind": "listing",
  "listing_id": "lst_...",
  "rule": {
    "type": "price_below",
    "target": { "currency": "BRL", "minor_units": 25000 },
    "notify_first_below": true,
    "rearm_hysteresis_bps": 0
  },
  "interval_seconds": 3600
}
```

`kind` is `listing` (rules `price_below`, `price_dropped`, `lowest_price`, `back_in_stock`,
`availability_changed`) or `query` (requires `query` as a `SearchRequest`
and rule `{"type":"new_results","notify_existing":false}`). Allowed
intervals: 900, 1800, 3600, 21600, 86400 seconds; default 3600.
`price_dropped` takes `percent` (1 to 90), measured from the highest price since
the monitor began or last told; `lowest_price` fires below every price seen here.
A `price_below` watch fires once when the price crosses below the target, stays
silent while below, re-arms after the price rises above the target (plus the
optional hysteresis band in basis points) and then fires again with a new
cycle. A query watch's first successful run across all its sources creates a
baseline without alerts; a partial first run does not become the baseline.

### Drafts

| Method | Path | Scope | Notes |
|---|---|---|---|
| POST | `/api/v1/drafts/{id}/photos` | `drafts:write` (the token of an agent) | the body is the file, JPEG or PNG, up to 15 MB and 50 megapixels; `201` with `id`, `width`, `height`, `by_agent` and `origin`, which is `null` until the person says where it is from |

Drafts are made and read through MCP (`docs/mcp.md`) and on the page Vender.

### Export, audit and fallback

| Method | Path | Scope |
|---|---|---|
| GET | `/api/v1/export` | any personal token (own data only); not the token of an agent |
| GET | `/api/v1/admin/audit` | `admin:sources` |

`/export` returns favorites, collections, collection items, watches,
alerts, search history, saved searches, recent search runs and accounts of
the caller. It never includes tokens, token hashes, account secrets or
session cookies. Unknown `/api/...` paths answer `404` in the same error
envelope; unknown paths elsewhere get the rendered HTML 404 page.
