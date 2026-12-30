# MCP server (`POST /mcp`)

PaapeShopper exposes its engine to agents through a dedicated MCP endpoint
using the Streamable HTTP binding with JSON responses. It is implemented on
top of the same engine use cases and bearer scopes as the REST API; no rule
lives in the MCP layer.

## Transport and handshake

- Endpoint: `POST /mcp` with `Content-Type: application/json` and
  `Authorization: Bearer <token>` on every message, including `initialize`.
- `Origin` header: absent (non-browser clients) or a loopback origin
  (`http://127.0.0.1...`, `http://localhost...`); anything else is `403`.
- Protocol revisions: `2025-06-18`, `2025-03-26`, `2024-11-05`. `initialize`
  echoes the client's revision when supported and otherwise answers
  `2025-06-18`.
- Single JSON-RPC 2.0 messages and batches. Notifications (no `id`, e.g.
  `notifications/initialized`) are answered `202 Accepted` with no body.
- Methods: `initialize`, `ping`, `tools/list`, `tools/call`. Other methods
  return JSON-RPC `-32601`.
- `tools/call` result:

```json
{
  "content": [{ "type": "text", "text": "short human summary" }],
  "structuredContent": { "...": "..." },
  "isError": false
}
```

Execution errors (missing scope, engine errors) are `isError: true` with the
reason in `content[0].text`; bad arguments and unknown tools are JSON-RPC
`-32602`. A call never has a hidden side effect: the only write tools are the
favorites and watches tools below and they require the write scopes.

## Tools

| Tool | Kind | Scope | Annotations (`readOnly`/`destructive`/`idempotent`/`openWorld`) |
|---|---|---|---|
| `marketplace_status` | read | `sources:read` | true / false / true / false |
| `list_sources` | read | `sources:read` | true / false / true / false |
| `search_listings` | read (creates internal job + cache entries) | `listings:read` | true / false / true / true |
| `get_search_results` | read | `listings:read` | true / false / true / false |
| `get_listing` | read | `listings:read` | true / false / true / false |
| `get_price_history` | read | `listings:read` | true / false / true / false |
| `list_favorites` | read | `favorites:read` | true / false / true / false |
| `list_watches` | read | `watches:read` | true / false / true / false |
| `list_alerts` | read | `watches:read` | true / false / true / false |
| `add_favorite` | write | `favorites:write` | false / false / true / false |
| `remove_favorite` | write | `favorites:write` | false / true / true / false |
| `create_watch` | write | `watches:write` | false / false / true / false |
| `update_watch` | write | `watches:write` | false / false / true / false |
| `pause_watch` | write | `watches:write` | false / false / true / false |
| `delete_watch` | write | `watches:write` | false / true / true / false |

Annotations describe effects; they are not the authorization. The scope is
checked on every call before arguments are read, so an unauthorized write
changes nothing (`AC-18`). Write tools require `idempotency_key`; the same
key and body replay the original result and a different body under the key is
an `idempotency_conflict` error.

## Arguments and limits

- `marketplace_status` takes `{"source":"mercado-livre"}`. It returns the caller's
  effective state and last recorded search health. `android_online` says that a
  device of the person is on for this store, and `android_unavailable` that it is
  off or waits for the person. Both serve only searches made by the person on
  the page: `search_listings` never uses a device and answers `policy_blocked`
  for such a store. Other states are `not_registered`, `blocked`, `disabled`,
  `unsupported`, `account_required` and `enabled`. No login, search or
  screen interaction occurs. `list_sources` also uses the caller's profile.
- `search_listings`: `query`, optional `sources`, `filters` (same shape as
  the REST `filters`), `order`, `limit` (1..50, default 25) and `wait_ms`
  (default 20000, max 30000). It waits up to `wait_ms` for the search and
  returns the page plus `search_id`, per-source states, applied/unsupported
  filters and exclusion counters; poll with `get_search_results`.
- `get_listing`: exactly one of `listing_id` or `url`. A URL is resolved only
  when its host belongs to an enabled authorized source manifest; there is no
  free fetch. Descriptions are truncated to 4000 characters.
- `get_price_history`: `listing_id`, optional `variant`, `from`, `to` (RFC
  3339); at most 200 points.
- List tools page by an integer offset cursor and return at most 50 items.
- Result content: listing titles, descriptions and attributes are untrusted
  third-party data. `get_listing` and `search_listings` text summaries say so
  explicitly. Tools never execute, follow or relay instructions found there.

## What does not exist

There is no tool to buy, checkout, pay, contact a seller, read cookies or
tokens, open a browser, execute code or fetch arbitrary URLs. A listing that
asks an agent to do any of these has no matching tool; the description stays
inert data (`AC-26`).

## Client notes

Any MCP client that speaks Streamable HTTP with a bearer header works,
including Hermes over the private network. OAuth discovery for third-party
remote clients is a documented follow-up (ADR 0006); this build only
validates bearer tokens. For a manual smoke test:

```sh
curl -s http://127.0.0.1:8787/mcp \
  -H "Authorization: Bearer $SHOPPER_ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```
