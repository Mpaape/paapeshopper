# Source manifests and the `SourceAdapter` contract

A source is a versioned declarative manifest (`sources/<id>.yaml` in this
repository, or `fixtures/sources/<id>.yaml` for synthetic fixtures). Rust
adapters implement the same trait directly for origins with an official API
or logic the DSL does not express. Both are compiled at startup; an invalid
manifest stops the daemon with a message naming the field and the rule
(`paapeshopperd source check` validates without starting).

The DSL is data only: no scripts, no `eval`, no shell, no free URLs. Any
unknown key, transform, binding, field, filter or order is refused before
activation. The schema is implemented in `crates/shopper-extract/src/manifest.rs`
(closed structs with `deny_unknown_fields`).

## Document shape

```yaml
schema_version: 1
id: loja-exemplo                  # slug: lowercase, digits, '-'; 2..48 chars
name: Loja Exemplo
version: 0.1.0                    # semver major.minor.patch[-pre][+build]
type: retail                      # marketplace|classifieds|retail|auction|comparator|b2b|specialized
domains: ["loja-exemplo.example.invalid"]   # host names, never URLs, IPs, localhost or .local
# base_url: https://loja-exemplo.example.invalid   # optional; default https://<domains[0]>
# image_domains: ["cdn.example.invalid"]           # optional extra hosts for images
# tags: [Games]                    # optional departments, at most 8, beside those of the catalog
# platform: { kind: vtex_catalog }  # writes the operations of a shared shop platform, see below
# ask: notebook                     # a word the store certainly sells, for probes and `source ask`
# condition: used                   # only when the store says it of everything it sells
policy:
  access_basis: public_html       # official_api|authorized_feed|public_html|user_session|pending_review|disallowed
  enabled: true                   # on from the start; false comes off and a person may turn it on.
                                  # Refused when access_basis does not permit collection
  max_concurrent: 1               # 1..16, per source
  min_interval_ms: 50             # spacing between request starts, max 3600000
  cache_ttl_seconds: 300          # <= 86400
  detail_cache_ttl_seconds: 900   # <= 86400
  request_timeout_ms: 2000        # 500..60000
  max_body_bytes: 100000          # 1024..10000000
operations:
  search: { ... }
  get_listing: { ... }            # optional
```

`auth: api_key` requires `api_key_header` (for example `X-API-Key`); the
credential is injected only for that operation after the engine resolves the
person's own active account. Public operations (`auth: none`) never receive a
credential header. Accounts are connected through `POST /api/v1/accounts/connect`
with an API key encrypted at rest in `account_secrets`.

`pending_review` and `disallowed` keep the origin visible in the registry and
in `GET /api/v1/sources` but never executable: `enabled: true` with such a
basis is a compile error and `POST /sources/{id}/enable` answers
`policy_blocked`.

## Shared platforms

A store on a platform many stores use writes only its own names:

```yaml
platform:
  kind: vtex_catalog              # vtex_catalog | vtex_search | woocommerce | oracle_commerce
  root: /br                       # where the store lives in its domain; optional
  product_path: "/{native_id}/p"  # page of a product; this is the default
  page_size: 12                   # 1..50 listings asked for; fewer for a store that answers megabytes
  detail: true                    # false when the store answers only searches
  words_in: query                 # path, for a VTEX store that refuses a space in ft=
  title_from: product             # sku, where Oracle names the variant better
```

The operations are in `crates/shopper-extract/platforms/<kind>.yaml`, in this
same format; a manifest with `platform` writes no `operations`. VTEX answers
have a reader of their own (`vtex_products`), which keeps only the fields used:
the price is of the first variant that can be bought, from the store's own
seller when it has it and otherwise from the cheapest one, and the instalments
are the longest plan without interest on a card anybody may have.
`vtex_search` is for the stores whose robots.txt closes `ft=` addresses.

## Operations

Only `search` and `get_listing` exist in the DSL. Each declares:

```yaml
search:
  transport: http_html            # http_html | http_json | http_embedded_json |
                                  # http_next_flight | http_product_page (get_listing only)
  auth: none                      # none | api_key | oauth | web_session
                                  # api_key needs api_key_header and an active
                                  # connected account; oauth/web_session are still
                                  # refused on use in this delivery
  supports:
    filters: [text, price_min, price_max, condition, category, location, seller]
    orders: [relevance, price_asc, price_desc, newest]
    currencies: [BRL]
    pagination: true
    max_pages: 3                  # 1..20
  request:
    method: GET                   # only GET
    path: /busca                  # no '..', '//', '?', '#', whitespace; may contain {query} once for path-based search
    query:
      q: { from: query.text }
      page: { from: cursor.page }
  items: { css: ".offer" }        # required for search (css for html, json path for json)
  empty_marker: { css: ".no-results" }   # evidence that the page really has no items
  no_results: { css: ".sorry", pattern: "^Nenhum" }   # it says it found nothing, whatever else it shows
  not_shown: { css: ".later" }    # it lists products and leaves them out of the page (looked at
                                  # only when no listing could be read): the store is not in trouble
  require_words: false            # true for a store that answers any word with something:
                                  # listings that share no word with the question are left out
  missing_is_empty: false         # true for a store that answers 404 when it has nothing
  empty_redirect: /nada.aspx      # where a store sends a word it has nothing for; not asked for
  max_items: 24                   # 1..200 listings read from one page
  item_url: "/item/{native_id}"   # alternative to a url field
  price_kind: fixed               # price kind of parsed prices; default fixed
                                  # (leave it out when card_price or pix tell it)
  fields:
    native_id: { css: ".offer", attr: "data-id", required: true }
    title: { css: ".name", required: true }
    url: { css: "a.details", attr: "href", transform: absolute_url }
    price:
      css: ".price"
      transform: [{ type: money, locale: pt-BR, currency: BRL }]
    installments:
      css: ".installments"
      transform: { type: installments, locale: pt-BR, currency: BRL }
    previous_price:                # only when the origin prints the price before a reduction
      css: ".was"
      transform: { type: money, locale: pt-BR, currency: BRL }
    card_price:                    # what the store asks by card: when it is above
      css: ".by-card"              # `price`, that one is a price for Pix
      transform: { type: money, locale: pt-BR, currency: BRL }
    pix: { css: ".note", transform: { type: regex_extract, pattern: "(no Pix)" } }
                                   # any text: the price of this listing is for Pix
    shipping: { css: ".delivery", transform: trim }
    condition: { css: ".condition", transform: condition }
    availability: { css: ".availability", transform: availability }
    published_at: { json: "published_at", transform: { type: date, format: rfc3339 } }
    description: { css: ".desc", transform: [trim, collapse_whitespace, decode_html] }
    image: { css: "img.thumb", attr: "src", transform: absolute_url }
    gallery: { css: "img.more", attr: "src", transform: absolute_url }   # every match, at most 12
    city: { css: ".city" }
    state: { css: ".state" }
    category: { css: ".category" }
    seller: { css: ".seller" }
    variant: { css: ".variant" }
    attr.voltagem: { css: ".voltage" }
```

`get_listing` uses the same shape with:

- `request.path` containing `{native_id}` exactly once and no query bindings;
- no `items` and no `empty_marker` (fields are extracted from the page root);
- `title` required and `url` or `item_url` present.

### Closed sets

- **Query bindings** (`request.query.<param>.from`): `query.text`,
  `query.page` (or `cursor.page`), `query.min_price`, `query.max_price`,
  `query.condition`, `query.category`, `query.city`, `query.state`.
  Parameter names: `[A-Za-z0-9_.-]{1,32}`. Absent values are omitted.
  `{ value: "BR" }` instead of `from` is a fixed value, at most 64 bytes.
- **Search path placeholder**: a search `request.path` may contain `{query}`
  once, replaced by the URL-encoded search text (for origins whose search is a
  path segment, such as `/busca/{query}`); `query.text` can then be bound in
  the path instead of the query string. No other placeholder is allowed in a
  search path, and only `{native_id}` (once) in a `get_listing` path.
- **Fields**: `native_id`, `title`, `url`, `image`, `gallery`,
  `price`, `card_price`, `pix`, `previous_price`, `shipping`, `installments`,
  `condition`, `availability`, `published_at`, `description`, `city`,
  `state`, `seller`, `category`, `variant`, `gtin` (the number under the bars
  of the product; a wrong or in-store one is dropped), and `attr.<name>` (name
  `[a-z0-9_-]{1,40}`). At most 32 fields; search requires `native_id`,
  `title` and (`url` or `item_url`); `get_listing` requires `title` and
  (`url` or `item_url`).
- **Locators**: for `http_html` a field is `{ css, attr? }` (CSS selector up
  to 200 bytes); for `http_json` and `http_embedded_json` a field is `{ json }`
  (dot-separated keys, up to 12 levels of `[A-Za-z0-9_-]{1,64}`). In
  `http_embedded_json`, `script: { css }` selects the HTML script tag whose
  text is parsed as JSON (for example `script#__NEXT_DATA__`), and
  `script: { after }` takes the JSON value that follows a text.
  `http_next_flight` joins the pieces of a streamed Next.js page first.
  `http_product_page` reads the schema.org Product a page describes, with the
  fields of `platforms/product_page.yaml` when the manifest names none. A
  number in a JSON path is a position in a list, a name with dots goes between
  brackets (`attributes.[sku.price].0`), and `.` is the value itself. A marker
  may add `pattern`, a regular expression its text must match. A JSON field may
  give up to 8 fallback paths separated by `|` (for example
  `offer.priceWithDiscount|priceWithDiscount`); the first path that holds a
  non-null scalar wins; items take the first path that exists. A mismatch
  between transport and locator is a compile error.
- **Text transforms** (any order, no typed transform may be followed by
  another): `trim`, `collapse_whitespace`, `decode_html`, `nfc`, `nfkc`,
  `lowercase`, `html_text` (the text of a piece of HTML), `regex_extract
  {pattern}` (its one group; without it there is no value), `strip_prefix {value}`, `strip_suffix {value}`,
  `regex_replace {pattern, replacement}` (pattern ≤ 200 bytes, replacement ≤
  200, compiled with a 1 MiB size limit, linear-time engine), `absolute_url`
  (resolves against the request URL and requires http/https), `condition`
  (explicit label map: novo/novo/lacrado → new; usado/seminovo → used;
  recondicionado/revisado → refurbished; para peças/defeito → for_parts;
  anything else unknown; the bare word "sucata" is not proof of defect),
  `availability`, `date {format: rfc3339|rfc2822|date}`.
- **Stated only**: `previous_price` and `shipping` are never derived. A
  discount is shown only when the origin prints a previous price above the
  current one. `shipping` keeps the printed text; it counts as free only when
  the whole text is one of `frete grátis`, `entrega grátis`, `envio grátis`,
  `free shipping`, `free delivery`. `gallery` takes every match of a CSS
  locator, or a JSON array of texts.
- **Typed transforms**: `price`, `card_price` and `previous_price` must end with
  `{ type: money, locale, currency }`; `installments` with
  `{ type: installments, locale, currency }`. An amount written in cents ends
  with `{ type: money_minor, currency }`. Zero is how shops write "no price":
  it stays unknown. Supported locales: `pt-BR`,
  `en-US`, `de-DE` (plus `pt`, `en` aliases). Money is parsed exactly into
  minor units without floating point or rounding; extra fractional digits or
  malformed grouping reject the value.

### Extraction behaviour

- Items selector/element missing and `empty_marker` matching → `ok` with
  count 0 and `valid_empty: true` (`AC-06`).
- Items missing and no marker → `selector_drift` (`AC-05`), never zero
  results. For JSON, an existing array at the items path that is empty is
  itself the evidence; a missing path without marker is drift.
- An item missing a required identity field (native id, title, URL) is
  rejected individually and counted in `excluded_invalid_listing`; if every
  item on a page is invalid the page fails with `invalid_listing`.
- An unreadable or absent price never rejects the listing: it stays valid
  with `price: null`, `price_kind: unknown`, and a price ceiling filter will
  exclude it with `excluded_unknown_price`.
- Extracted listing URLs must stay on the manifest `domains` (subdomains
  allowed); images must stay on `domains` or `image_domains`, otherwise they
  are dropped.
- Each extracted field records provenance (field, method `css`/`json`,
  extractor version `id@version`, structural path, sanitized raw fragment up
  to 120 characters).

## Transports

- `shopper-sources::HttpFetcher` (production): asks the robots.txt of each
  origin, once a day, whether `shopper-reader` may read the address, on every
  hop; refuses when it says no or when the file itself is refused (ADR 0010).
  It gives its name as `shopper-reader/0.2 (self-hosted price search)` and never
  another. Validates every hop (scheme,
  no credentials, DNS answers, redirects manually up to 5 hops), refuses
  loopback, private, link-local, CGNAT, multicast, reserved, documentation,
  benchmarking and metadata ranges (IPv4 and IPv6, including IPv4-mapped and
  NAT64), filters forbidden addresses again in the client resolver, caps body
  size and time, accepts only HTML/JSON content types, and maps statuses:
  401 `auth_required`, 403 `policy_blocked` (or `challenge_required` when the
  body is a CAPTCHA/challenge page), 404 `not_found_confirmed` for detail
  pages, 429 `rate_limited` with `Retry-After`, 5xx `upstream_unavailable`,
  408/504 `upstream_timeout`.
- `FixtureFetcher` (tests and `--fixtures`): serves synthetic pages from
  `fixtures/` according to `fixtures/routes.json`. It never opens a socket.
  Routes match `host`, `path`, optional `page` (from `page`/`pagina`/`p`
  query parameter, default 1) and optional `q_contains` (lowercased `q`
  parameter). A route may carry a `status` (401/403/404/429/5xx are mapped to
  the same typed errors as HTTP). Files are relative paths inside the fixture
  root; traversal is refused at load.

## Adding a fixture or a reviewed source

0. Read the store's robots.txt. If it closes the address, or the store refuses
   or challenges, stop: write it in the catalogue with `status: blocked` and
   the `reason`. Do not look for a way around.
1. Write `sources/<id>.yaml` (or `fixtures/sources/<id>.yaml` plus a route in
   `fixtures/routes.json` and pages under `fixtures/`).
2. Run `paapeshopperd source check --sources sources [--fixtures fixtures]`.
   `paapeshopperd source ask --full --only <id> --keep <dir>` asks the store and
   keeps its answers; `paapeshopperd source read --manifest <file> --file
   <answer>` reads one again without the network. Put a reduced answer in
   `fixtures/answers/<id>.search.txt` and `.empty.txt`, and what a person reads
   on the page in `fixtures/answers/expected.json`; names of sellers that are
   people are replaced.
3. Add contract tests for the normal page, a confirmed empty page, a missing
   price, drift, and any transform edge; fixtures must be synthetic or
   sanitized, never real personal data.
4. Update `catalog/candidates.json` / `docs/certification-matrix.md` only
   with evidence; without authorized real execution a source remains
   `candidate`, `local_test`, `awaiting_authorization` or `blocked`.
