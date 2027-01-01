# Changelog

All notable changes to PaapeShopper are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `list_listing_questions` reads the public questions and answers of a listing page by page through the official API where written permission is recorded and the person is connected. Each question and answer is marked as third-party data, the asker is never returned, and contacts are covered. The same page is available at `GET /api/v1/listings/{id}/questions`.

## [0.8.0] - 2026-12-31

### Added

- `request_ask_question`: an agent asks the person to put a question to the seller; the person copies the text and opens the offer in the store, and nothing is sent to a store. A fourth equal question, a sixth request by the same agent in a day and a question with personal data are refused.

### Changed

- An agent may make at most five requests a day; the limit stands beside the others on Limites, and asking the same thing again does not notify again.
- The history and price history show times in the reader's time zone and fit a phone without dragging sideways.

### Fixed

- Portuguese texts in PaapeShopper and the app screens no longer show `(s)`, `(es)` or test terms; empty Monitores says what to do and links to creating a monitor.

## [0.7.0] - 2026-12-31

### Added

- Vender: drafts of what the person wants to sell. An agent writes the words;
  the person confirms each fact it said and says where each photo is from. The
  page says what is missing and, when nothing is, gives the texts to copy and
  the photos to download. Nothing is sent to a store. ADR 0014.
- `create_listing_draft`, `update_listing_draft`, `get_listing_draft`,
  `list_listing_drafts` and `delete_listing_draft`, and
  `POST /api/v1/drafts/{id}/photos` for the photos. A photo is kept without the
  place and the other data the camera had put in it.
- What others ask, on the page of a draft and in `suggest_price`: how many offers
  are comparable, the lowest, the highest, the middle half and the median, with
  examples. With fewer than five offers no median is said.
- `get_seller` and `get_delivery`: what the store says of who sells and of the
  delivery, and by name what it does not say. The page of an offer shows other
  offers of the same seller.
- Monitors tell when a price falls by a part (`price_dropped`) and when it is the
  lowest seen (`lowest_price`). The page of an offer has these and "Voltar ao
  estoque"; an alert says what the price was.

### Changed

- The agent profile Assistente also prepares drafts. An agent made before needs a
  new token for it.
- What a store allows, read more than 180 days ago, is said to be not verified.
- A monitor asked for without a valid price says so instead of not appearing.

## [0.6.0] - 2026-12-31

### Added

- Every store still waiting in the catalogue was checked. The catalogue says, with `needs_device`, when only the store's application on
  a signed-in telephone would show what it sells.
- Alibaba is searched. Its prices come in euros, wholesale, from the least
  quantity.
- RoboCore is searched; Bemol, Casa & Vídeo and Fast Shop too, and come turned
  off.
- Sold, Freitas Leiloeiro and Sebo do Messias are searched. A manifest may name
  with `empty_redirect` where a store sends a word it has nothing for.
- Le Biscuit, Britânia, Philco and Fila are searched and come turned off; Novo
  Mundo, Wine and Repassa are searched. 85 stores are searched in all.

### Fixed

- A long page whose scripts only name the elements of a challenge was taken for
  a challenge.

## [0.5.0] - 2026-12-31

### Security

- The token of an agent opens no page. `POST /login` accepted any token and gave
  back a browser session; a token made for an agent (`token create --agent`, or
  the page Agentes) works only for REST and MCP and ends in 90 days. A session
  opened with a token, of whatever kind, sees no request, limit or agent, and
  behind paapeOS it signs in to no store. Personal tokens given to agents before
  should be revoked and made again.
- Two equal calls with one idempotency key at the same moment ran twice. The key
  is now written before the operation runs, and a call that was cut in the
  middle is not repeated.

- Letters nobody sees and marks that turn the order of a line are left out of
  what a store or a seller wrote. They could carry orders to an agent that the
  person would not notice, or hide a telephone.
- An agent erases no search history, and takes back only the requests it made.
- A request of an offer whose title changed waits again with the new one, and an
  offer that became a bid is no longer said to have its price checked.

### Added

- An agent asks the person to buy an offer (`request_purchase`), and only the
  person confirms, on a page opened with the sign-in of paapeOS. The page says
  what, where, in whose name and for how much, reads the price again, and shows
  apart what the agent says and had read. The yes gives the link; the person
  pays in the store. Nothing here buys, publishes or writes to a seller. ADR
  0013.
- Limites: how much per purchase and per month, in which stores, at which hours,
  and which sellers are refused. Everything starts closed. A wider limit asks for
  a confirmation code and holds after one hour. "Parar tudo" cancels what waits.
- Agentes: a token for each agent, shown once, with what it may do.
- Histórico, `list_activity` and an export: one line for each fact, of that person
  only, with which agent did it.
- `get_request`, `list_requests`, `cancel_request` and `get_limits` for agents.
- `get_store_capabilities`: what each store allows for each action, with the
  clause and the day it was read. `list_sources` and `marketplace_status` say
  when a store answers only on the page.
- Notices in paapeOS when a request waits, without what it is about, and when the
  limits were widened.
- `paapeshopperd code remove`, for somebody who forgot their code.

### Changed

- Telephones, e-mails and documents written by a seller are covered in what an
  agent reads.
- What is kept has an end, by date: listings read with an account, who sells a
  listing, requests, the history and the answers of idempotency keys. A seller
  who asks is erased under Administração, also from a copy restored later. The
  export of a person has no seller in it.
- The skill for agents said that a device answers a tool. It answers only a
  search made by the person on the page.
- `GET /api/v1/export` refuses the token of an agent.

### Fixed

- A device with Android 10 or newer opens each search anew. The address an
  application was started with, opened again, only brought it to the front as it
  was: with the error of a network that had been out, or with the list where it
  was left, and then no link was read.
- A device without a network, as one that has just started, waits for it before
  it opens the application of a store. The error the application shows would be
  taken for a screen not known, and the store would stop until a person came.
- A price cut to a few pixels by the edge of the screen no longer leaves out the
  offers of the row below it.
- `paapeshopper-aparelho --registro` writes in its file why it ended. Started by
  Windows, without a window, it said so nowhere and left the file empty.

## [0.4.0] - 2026-12-30

### Added

- Android devices that call the shop (`paapeshopper-aparelho`, Windows and
  Linux), paired by a code in Lojas, Aparelhos. They read whole lists of offers
  in the application of a store: price, price before, instalments, rating,
  sold, official store, delivery, advertisement, picture and link. Only their
  owner sees what they read. They replace the HTTP bridge in Python and its
  `SHOPPER_DEVICE_*` settings. ADR 0012.
- Every store is off for a device until the owner of the account says yes on a
  page with its terms and the risk. A device answers only a search made on the
  page, never a monitor or a tool, and a verification or a sign-in stops it
  until the person says it is solved.
- A guide in Portuguese from a spare telephone to its first search
  (`deploy/device-host/GUIA.md`), an installer for Windows and a systemd unit for
  Linux, in the same download as the program. The page has the same steps, and
  says when a device has no application of a store or waits for a decision.

## [0.3.0] - 2026-12-30

### Added

- Sixty-nine more stores are searched, 70 in all, 57 of them on from the start:
  among them Americanas, Amazon Brasil, AliExpress, MadeiraMadeira, Kalunga,
  Sam's Club, Atacadão, Buscapé, Dafiti, Cobasi, Steam, Electrolux and
  Brastemp. Each has a recorded answer in the tests and a live run in the
  certification matrix.
- Shared platforms in the manifest format (`platform: { kind: vtex_catalog }`,
  `vtex_search`, `woocommerce`, `oracle_commerce`), so a store on one of them
  writes only its names; streamed Next.js pages, data after a text, product
  pages read from schema.org, list positions in JSON paths, `no_results`,
  `require_words`, `missing_is_empty`, `max_items`, `gtin`, `condition`,
  `money_minor`, `regex_extract` and `html_text`.
- The robots.txt of each store is asked, once a day, before any address of it.
- Offers of one product in several stores share one place in the results, told
  by the code printed on the product, led by the best price.
- Lojas shows the stores by group, with a switch for each and one for the
  group, how each one is answering, and why the others are not searched. Fontes
  in paapeOS has one line for each group.
- `paapeshopperd source ask` puts one real search to every store and says which
  ones changed; `source read` reads a kept answer again without the network.
- The catalogue has 189 origins, with the reason of each one not searched.
- "Conectar Mercado Livre", step by step: what the store allows, the
  application, the request for a written permission, the keys and the person's
  own account, with a button to copy each text. The reader of the official API
  (OAuth 2 with PKCE, renewal, encrypted tokens) brings products of the
  catalogue into the results with picture, price, condition, seller, delivery
  and link. The terms of the store allow its API only for managing sellers'
  accounts, so no call is made until an operator records the written permission
  of Mercado Livre. ADR 0011.
- The results say in one line which stores answered, which did not and why, and
  which were not asked. A store that only misses a connection is named there,
  on the home page, under Lojas and in Fontes of paapeOS, with the button to
  connect it and, in the results, a link to the same search at the store.
- Results answer the words that were typed. Words are compared whole, a number
  and its unit are one word (`1 TB` and `1TB`), and a few products have two
  names (`geladeira`, `refrigerador`). What has none of the words is left out
  and counted (`excluded_other_words`); what has only part of them is one touch
  away; when no store has any of them, the page says so and shows what the
  stores answered. Monitors tell only of listings with every word.
- By relevance the stores take turns, and first comes what can be bought, what
  the title names as the product, and what has a picture. In an order by price
  a lamp for a refrigerator is not the cheapest refrigerator, and the page says
  what stands at the end of the list.
- Filters by kind of product, as each store names it, and by kind of price.
- `card_price` and `pix` in the manifest format tell a price that is only for
  Pix, listing by listing.
- A storefront. Results have a column of filters with the count of each
  (store, category, condition, price, delivery, place, seller, availability),
  a sheet on a phone, active filters that come off with one touch, order, grid
  or list. Filters live in the address, apply at once without moving the page,
  and work without a script. One search answers them all: the stores are not
  asked again. A group of filters whose every choice would leave the same
  offers is not offered, and a search that found no offer at all shows no
  filter, order or layout control. On a phone, closing the sheet after a change shows the
  new list from its start.
- Home shelves from what the app knows: past searches, what the monitors
  found, price drops, favorites, stores by category. Empty ones are not drawn.
- The offer page: gallery, a price block that stays in sight, price history,
  the same title in other stores, the seller and the link to the origin. Each
  offer of the same title says how much more or less it costs than the one on
  the page, when both prices are stated alike; the page says that an equal
  title is not proof of an equal product.
- Saved searches in the web interface, and a monitor from any search with its
  filters.
- Twelve themes of liquid glass (Cyberpunk by default, Claro, Oceano, Aurora,
  Rubi, Grafite, Ametista, Âmbar, Meia-noite, Poente, Gelo, Areia), all from
  the variables of one file, with a solid fallback. A theme may change the
  material too: Meia-noite is a clearer pane, Gelo a frosted one. The page
  wears a chosen theme at once, and a test holds every theme's text at a
  contrast of 4.5 or more on its own surfaces.
- The home tiles and the panel of the stores' progress are panes of glass.
- A monitor says how long until it checks again, not an hour in UTC.
- The storefront opens with the sign-in of paapeOS behind a reverse proxy that
  proves itself (`SHOPPER_TRUSTED_PROXIES`, `SHOPPER_PROXY_SECRET`,
  `SHOPPER_PAAPEOS_URL`). Off by default; ADR 0009.

- A product of a VTEX store whose variants have different prices is told as
  "a partir de" the lowest, and so is every listing of AliExpress.
- When no store was reached in a whole search, the network of the server is to
  blame and no store is left alone for it afterwards.

- Source manifests may state a previous price, delivery, a gallery and their
  own tags. Nothing is derived: a discount needs a printed previous price, and
  delivery is free only with an explicit label.

- Store tags across the 112-site catalog, with web and MCP filtering and labels in paapeOS.

- PaapeOS Explore shows per-store search progress and up to 100 offers.

- Expose marketplace readiness per caller through MCP and ship a Codex skill for agent searches.

- Opt-in Mercado Livre search through a dedicated Android profile, scoped to one paapeOS person. The first product includes its shared link and the selected price when available.

### Changed

- **Carrefour and Havan are no longer searched.** Their robots.txt closes the
  addresses that were being read. Listings already known can still be read and
  watched.
- At most eight stores are asked at a time by all searches together, each for at
  most 12 seconds; a search ends after 45. A store that failed goes last.
- Pages are read one at a time, and the results page is drawn again only when
  another store answered.
- A monitor of every store starts with the stores that answer, and each store
  has its own baseline.
- An answer equal to the last two is not written again, and listings nobody
  kept are forgotten 90 days after they were last seen.
- `enabled: false` in a manifest whose access basis permits collection means off
  from the start; a person may turn the store on.
- Requests carry the name `shopper-reader/0.2 (self-hosted price search)`.
- A price monitor is offered only for stores that let one listing be read by
  itself; the page of an offer says so for the others.

- Inside paapeOS the first place is a short way into the storefront when
  `SHOPPER_WEB_BASE_URL` is an address a browser can open. The direct card to
  connect a store account moved out of it; it stays under Sources and in the
  storefront's account menu.
- `/search/{id}` leads to the address of the search by its words, and
  `POST /ui/search` is gone.

### Fixed

- A space in a search is sent as `%20`; some stores refuse a `+`. An address
  without a query no longer ends in `?`, which robots.txt tells apart.
- A long page that merely uses reCAPTCHA in a form is not taken for a challenge.
- Pages in ISO-8859-1 keep their accents. A price of zero is no price.
- Broken accents in the paapeOS manifest and in the names of store states, and
  a column of the Monitors table that belonged to Sources.

- Keep the current search page when progressive results refresh.

- Search across enabled stores from Explore inside paapeOS. Results show the store, price and a personal favourite button. Private deployments no longer send a phone to its own loopback address.

### Added

- Initial repository rules, roadmap and architecture decision records for
  PaapeShopper, the deterministic marketplace aggregator of paapeOS.
- Domain model: exact money and installments, listings, offers, conditions,
  availability and price kinds, the source capability contract, validated
  URLs, search requests, filters, deterministic ordering, watch rules with
  hysteresis and fingerprints, accounts and the error typology of the PRD.
- Declarative source manifests: closed-schema validation, whitelisted
  transforms, HTML (CSS) and JSON extraction, typed errors, selector-drift
  and explicit empty-page evidence.
- Sources: registry, generic manifest adapter with per-source rate gates and
  deadlines, guarded HTTP transport (address allow checks, DNS filtering,
  manual hop validation, size and time limits) and synthetic fixture
  origins `loja-exemplo` and `classificados-exemplo`.
- Store: SQLite WAL schema and migrations for sources, health, listings,
  observations, offers, search runs and results, history, saved searches,
  favorites, collections, watches, occurrences, outbox, accounts, tokens,
  idempotency and audit; online backup and restore.
- Engine use cases: federated search with per-source states, progressive
  results, local filtering over known fields only, deterministic ordering,
  signed cursors, history and saved searches; listing resolution, detail,
  prices and stale-on-failure refresh; favorites and collections; watches
  with leases, idempotent occurrences, baseline rules and outbox delivery;
  scoped tokens, idempotent writes, accounts and personal export.
- REST API under `/api/v1`: health live/ready, catalog with coverage,
  sources and admin actions, accounts, searches with cursor results and SSE
  progress, listing resolve/detail/refresh/prices, favorites, collections,
  history, saved searches, watches, alerts, export and audit, with bearer
  scopes, idempotency keys and a uniform error envelope.
- MCP server at `POST /mcp` over Streamable HTTP with JSON-RPC handshake,
  `tools/list`, `tools/call`, batches and notifications; 14 scoped tools
  (8 read, 6 write) with truthful annotations, `structuredContent`,
  idempotency keys, result limits and untrusted-content warnings; no
  purchase, contact, browser or free-fetch tool exists.
- Server-rendered web interface in Brazilian Portuguese: login with an
  HttpOnly SameSite=Strict session cookie and per-session CSRF token,
  Explore with progressive search fragments, listing detail with provenance
  and price history, favorites and collections, monitors, alerts, sources
  with catalog, accounts and administration; Maud escapes all listing text
  and a strict CSP plus nosniff/frame/referrer headers cover every page.
- paapeOS app adapter: `paapeos-app.toml` manifest (validated with
  `paapeos-app-sdk` 0.18.1) and protocol routes for the manifest, health,
  four screens (Explorar, Favoritos, Monitores, Fontes), personal member
  actions (favorite_add/remove with undo or confirm, watch_pause/resume),
  personal alert events paged by cursor and only for cores >= 0.17.0, and
  local text search over the person's favorites.
- `paapeshopperd` daemon and CLI: `serve` composing the REST API, MCP, web
  interface and paapeOS adapter with the background watch/outbox worker,
  plus `migrate`, `token create|list|revoke`, `backup`, `source check` and a
  one-shot `search` command; migration, backup and end-to-end tests cover
  all four surfaces over a real TCP listener with the worker creating an
  alert.
- Documentation set (architecture, REST API, MCP tools, source manifest
  DSL, operations/runbook, test plan with acceptance trace, implementation
  status, seller authentication and publishing analysis), CI workflow (fmt,
  clippy, tests, docs, release build) and container files (Dockerfile,
  compose example).
- k3s deployment matching the homelab pattern of the other paapeOS apps
  (`deploy/k8s/paapeshopper.yaml`, optional `ingress.example.yaml`,
  `deploy/paapeos/config.additions.toml` with the `shopping` section and
  `allowed_hosts` entry, and an install/update/backup README), plus a
  personal action button (pause/resume monitor) on the paapeOS monitors
  table. Verified against the real paapeOS 0.18.1 binary with
  `paapeos app validate .` and `paapeos app check ... --expect-buttons`,
  and installed in a live paapeOS 0.18.1 instance (listed under installed
  apps in section `shopping`, all four screens served).
- Real marketplace manifests for **Carrefour**, **KaBuM!** and **Havan** in
  `sources/`, certified for search and detail with public HTML access
  reviewed on 2026-12-27, sanitized fixtures under `fixtures/real/`, routes
  and contract tests; live search (including empty evidence) and detail
  verified against the three sites.
- Listing cards keep the validated `image_url` returned by extraction,
  persisted through migration `0002_listing_image.sql`.
- Source manifest DSL: `{query}` path placeholder for path-based search,
  `http_embedded_json` transport reading JSON from a declared HTML script tag
  (such as `script#__NEXT_DATA__`), and JSON field fallback paths separated
  by `|` (the first non-null scalar wins).

- API-key source accounts: encrypted `account_secrets` (XChaCha20-Poly1305,
  random nonce, AAD binding person/source/account, key version from
  `SHOPPER_MASTER_KEY_VERSION`), `POST /api/v1/accounts/connect`,
  `POST /api/v1/accounts/{id}/verify`, manifest `api_key_header` injection for
  authorized operations only, and revoke cleanup; mobile account portal with
  one-time paapeOS tickets, masked list, connect/test/revoke forms and loopback
  link refusal; fixture API-key source and two-person acceptance tests.

### Fixed

- The container runtime image uses `useradd --home-dir` (GNU passwd) instead
  of the invalid `--home-directory` flag; the multi-stage linux/amd64 build
  and the resulting image were verified with Docker.
- Money parsing accepts ungrouped integer parts with more than three digits
  (for example `3824.15` or `R$ 1234,56`) while still rejecting malformed
  grouping when separators are present.
