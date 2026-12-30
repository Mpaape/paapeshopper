# Seller accounts, authentication and publishing listings

This is a design analysis, not an implemented feature. P0 is a deterministic
reader of public listings; selling and seller accounts are a separate
capability that must not weaken the read-only guarantees, the no-LLM rule for
search/extraction, or the policy that blocks CAPTCHA, login-wall and rate-limit
bypass.

## 1. Where the code stands

- `source_accounts` and `account_secrets` exist in the schema, and the account
  state machine (`disconnected`, `connecting`, `active`, `action_required`,
  `expired`, `revoked`) is modelled in `shopper-domain`.
- API-key accounts are implemented (first block): `POST
  /api/v1/accounts/connect` stores an encrypted API key in `account_secrets`
  (XChaCha20-Poly1305, random nonce, AAD on person/source/account, key
  version), `POST /api/v1/accounts/{id}/verify` uses the source's declared
  `auth: api_key` operation with the header injected after ownership checks,
  and `DELETE /api/v1/accounts/{id}` revokes the account and removes its
  secret and private cache. The mobile portal is reached through a one-time
  ticket issued by the paapeOS adapter and keeps the secret in a POST body.
- OAuth flows, interactive browser sessions, Vaultwarden reference mode and
  marketplace publishing are still not implemented. Source manifests remain
  GET-only (`search`, `get_listing`); publishing needs POST/PUT and multipart
  uploads, which the generic DSL intentionally does not allow.
- The dedicated web UI and `/mcp` stay read/write for personal data
  (favorites, watches) but have no publish tool. A human-confirmed publishing
  flow needs its own scope, UI and audit trail.

## 2. What "vault of paapeOS" means

paapeOS does not expose a secret-store API and deliberately never reads,
lists or proxies secrets from the password vault. The vault in the homelab is
a Vaultwarden instance; paapeOS only reports its health and links to it.
Therefore "save in the paapeOS vault" means storing the credential in the
user's Vaultwarden collection (for example a dedicated collection `Compras`),
not calling a paapeOS endpoint.

Two viable integrations with that vault:

1. **Reference only (recommended first).** The operator saves each account as
   a Vaultwarden item (`marketplace:<source-id>:<label>`) in a dedicated
   collection. PaapeShopper stores only the item UUID/reference and the masked
   identity hint. At use time it reads the item through the Vaultwarden API
   with a dedicated service identity scoped to that collection (the same
   client-side Bitwarden crypto pattern already used by the homelab helper
   script, or a scoped organization API key). The Vaultwarden service
   credential lives in a Kubernetes Secret, never in SQLite or Git.
2. **Envelope encryption with optional vault backup.** PaapeShopper keeps
   encrypted account secrets/OAuth refresh tokens in its own store using a
   32-byte master key from a Kubernetes Secret (`SHOPPER_SECRET_KEY`),
   AES-256-GCM or XChaCha20-Poly1305 with a random nonce and AAD binding the
   source, account, person and purpose. A human can mirror a recoverable copy
   in Vaultwarden as backup, but normal runtime does not depend on the vault
   being up. This is simpler for rotating OAuth refresh tokens and browser
   cookie jars.

In both cases: never log secrets, never return them in API/MCP/screens, never
put them in backups or URLs, revoke deletes the secret row/ciphertext and any
account-scoped private cache, and the person who owns the account is the only
one who can trigger its use. A separate key from the database volume is
mandatory so a stolen PVC backup is not enough.

## 3. Authentication methods by marketplace

The list below separates mechanisms that can be implemented without bypassing
anything from sites that should remain manual. Every per-site availability
must be verified against current seller terms and a sandbox/draft before it is
claimed as certified.

| Marketplace | Preferred authentication | Publishing path | Notes |
|---|---|---|---|
| Mercado Livre | OAuth 2.0 authorization code + PKCE; client credentials from a developer application; refresh token rotation | Official seller items API (create/update item, pictures, categories, attributes) | Best first API target. The search of listings no longer answers a buyer, and reading the catalogue to compare prices needs a written permission (ADR 0010) |
| Shopee | Seller Open Platform authorization (partner onboarding) | Official seller API | Requires partner credentials/approval; verify eligibility before coding |
| Amazon Brasil | Selling Partner API: Login with Amazon OAuth + AWS SigV4/role | Listings Items / Feeds API | Heavy onboarding and IAM setup; separate regional requirements |
| AliExpress | Seller Open Platform OAuth | Official seller API | Verify seller eligibility and app review |
| Magazine Luiza, Casas Bahia, Ponto, Extra, Americanas, Carrefour, KaBuM!, Havan | Seller portal partner/ERP integration if the account has API credentials; otherwise browser session with supervised login | API when contracted, else browser automation on the owner's own account | Do not assume a public API exists; check each seller contract. Some portals may prohibit automation: keep manual handoff where they do |
| Facebook Marketplace | Meta login/session; Commerce API only with approved business integration | Browser session or manual handoff | Strong anti-automation and login challenges; no CAPTCHA/2FA bypass |
| OLX, Enjoei | Session login; no public seller API known | Supervised browser automation on the owner's account, or manual handoff | Review terms per origin; stop on challenge or expired session |
| Retailers, comparators, B2B, auctions from the 112 catalog | Not seller destinations for this product | Not applicable | The 112 catalog is a research backlog, not a list of 112 marketplaces where the owner can sell |

### OAuth flow (API-first sources)

- Operator registers an application per marketplace; client id/secret are
  configuration secrets in Kubernetes/Vaultwarden, never in Git.
- `POST /api/v1/accounts/connect` starts an authorization-code + PKCE flow for
  the person; the state and PKCE verifier are short-lived server-side values;
  the callback is bound to the same person session, validates state, exchanges
  the code server-to-server and stores access/refresh tokens encrypted.
- Refresh happens ahead of expiry with rotation; a failed refresh moves the
  account to `expired`/`action_required` without calling the origin again.
- Each operation declares required scopes; revocation deletes tokens and
  account-scoped private data immediately.
- No secret is accepted through a plain API body when a vault/OAuth flow is
  available; if an API-key source is needed, the write endpoint stores it
  encrypted and never returns it.

### Supervised browser session (no API available)

- One isolated Chromium profile per person + source account, run on demand
  with CPU/memory limits (Chromium is heavy for the small k3s nodes; a
  dedicated worker or on-demand pod is safer than embedding it in the API
  process).
- Login is interactive and supervised: the owner opens a view-only remote
  session, types credentials/2FA themselves (or completes the marketplace
  login), and the worker saves the resulting cookie/local storage jar
  encrypted. The application never automates CAPTCHA solving, 2FA bypass, or
  stealth fingerprint evasion.
- Session expiry, logout or a challenge sets the account to
  `action_required` and pauses dependent jobs; it never retries around a
  challenge. The worker uses conservative pacing and one concurrent job per
  account.
- Playwright/Chromium with a reviewed Rust/Python worker; captured HTML is
  untrusted data and never executed as instructions. Each publish action
  shows a final preview and asks for explicit human confirmation.
- If the site's terms forbid automation, the source stays read-only or
  `blocked` and publishing falls back to opening a prefilled manual page.

## 4. "Create listing with AI"

This is outside the deterministic P0 collector and must be opt-in and
auditable. It must not add an LLM to search, extraction, ranking or alerts.

Proposed flow:

1. **Draft**: the seller enters product facts, SKU, condition, quantity,
   optional photos and desired price; the engine supplies comparable public
   observations already collected. An optional configured LLM (provider and
   key in Kubernetes/Vaultwarden, never hardcoded) writes title/description,
   suggests category, required attributes and a price range.
2. **Validate**: deterministic marketplace schema checks (title length,
   required attributes, category, currency, image formats/dimensions) and
   blocks unsupported/forbidden combinations. AI output is a suggestion, not
   a fact; fields the seller did not state stay unverified.
3. **Preview and approve**: the UI shows the exact payload, images, price and
   destination account; publishing requires an authenticated human with a
   dedicated `listings:publish` scope and CSRF protection. MCP/agents may
   create and edit drafts but cannot publish or buy.
4. **Publish**: an official seller API adapter performs the request with the
   account credential; a browser worker may submit a human-approved draft
   where no API exists. Every request is idempotent, audited and rate-limited;
   the result receipt (marketplace item id/url) is stored.
5. **No financial actions**: no purchase, checkout, payment or price-change
   automation without a later separate approved design.

New pieces needed: `seller_listings` drafts, assets/photos metadata,
`publish_jobs`/receipts, a `MarketplacePublisher` capability (Rust adapters,
not arbitrary remote scripts), source manifest seller metadata for category
and attribute mappings, API endpoints with new scopes, a `Vender` place in
the paapeOS app, and UI for draft/preview/confirm. Tests must use a sandbox or
draft-only mode and never create real listings in CI.

## 5. Suggested implementation order

1. Secret key provider + encrypted `account_secrets` + `GET/DELETE
   /api/v1/accounts` for real; Vaultwarden reference mode behind config.
2. OAuth flow and account-authenticated GET operations for sources that
   publish official APIs (start with Mercado Livre in sandbox); verify search
   with the user token too.
3. Seller draft model + `MarketplacePublisher` trait + one API publisher
   (draft/sandbox first), then preview/confirm UI and audit.
4. Supervised browser worker for the few authorized no-API seller portals;
   resource limits, remote view, encrypted profile, challenge stop.
5. Optional AI drafting with configurable provider, redaction, deterministic
   validation and human confirmation; keep feature disabled if no provider
   is configured.
6. Only after per-site verification, mark seller operations certified in the
   matrix with evidence; everything else remains candidate or manual.
