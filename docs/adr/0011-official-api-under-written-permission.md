# ADR 0011 — A store's official API is used only under its written permission

- Status: accepted
- Date: 2026-12-30
- Relates to: ADR 0004 (accounts), ADR 0005 (policy gates), ADR 0008 (Android),
  ADR 0010 (many stores)

## Context

Mercado Livre is the store people look for first, and it was never on. Its
official API was reviewed on 2026-12-30, by its documentation and by requests
to `api.mercadolibre.com` without a key.

What answered without a key:

| Path | Answer |
|---|---|
| `/sites/MLB` (country data) | 200 |
| `/sites/MLB/domain_discovery/search?q=` (names of categories) | 200 |
| `/sites/MLB/search?q=` (listings) | 403 `forbidden` |
| `/products/search?q=` (catalogue) | 403 `PA_UNAUTHORIZED_RESULT_FROM_POLICIES` |
| `/products/{id}/items` (listings of a product) | 403, the same |
| `/trends/MLB` | 403, the same |
| `/items/{id}`, `/items/{id}/prices` | 403, the same |
| `/sites/MLB/categories`, `/users/me` | 403, the same |
| `/highlights/MLB/category/{id}` | 401 `unspecified_token` |

What the documentation says of the same paths with a person's token:

- `/products/search` and `/products/{id}` are documented and open to the
  read-only permission "Publicação e sincronização". The second one states the
  offer that leads the product page (`buy_box_winner`).
- `/sites/{site}/search` is documented only for the listings of one seller.
- `/products/{id}/items` was not found in any page read.
- `/trends` needs the permission "Métricas do negócio" and brings words, not
  offers.
- An application is reviewed by Mercado Livre before it works, in up to three
  working days (page dated 2026-12-29).

What the terms of the developer programme say:

- 2.1: the API and its content may be used "exclusively" for applications that
  help manage the accounts of sellers, and for nothing else.
- 5.2: the content may not be combined with the content of third parties.
- 5.4: information about specific users needs express authorization.
- 7.6: no robot, spider or scraping to reach the site or its content.
- 5.1 and 5.4 name the way out: an express authorization in writing, which may
  be an e-mail.

A shop that compares prices for a buyer is outside 2.1 and 5.2.

## Decision

1. The reader of the official API exists, and makes no call until an operator
   records the written permission of the store: where the answer is, its date,
   and that it covers this use. The record is audited and can be taken back,
   which stops every call at once. The enable switch does not replace it, as
   ADR 0005 already says of any access basis.
2. The permission is a record of a fact, not a setting to try. Neither the
   code nor the documents suggest recording one that was not received. The
   approval of the application by the store is not that permission.
3. The page "Conectar Mercado Livre" says this first, gives a true description
   of the application and the text of the request, and only then goes through
   the application and the account.
4. One application serves the server; each person connects their own account by
   OAuth 2 with PKCE (S256), scopes `offline_access read`. The authorization is
   bound to the person, works once and lasts ten minutes. The secret key and
   the tokens are encrypted with the master key of ADR 0004.
5. A refresh token works once. A renewal runs one at a time and to its end even
   when the search that needed it is gone. A connection the store ended becomes
   `expired` and asks for the person; it is no failure of the store to others.
6. A search is one call to `/products/search`, up to ten to `/products/{id}`
   and one to `/users/bulk`, two at a time and 150 ms apart. A 429 stops every
   call until the time the store names, or for a minute.
7. A store that took no part in a search is named in the results with the
   reason, like one that failed.
8. The supervised browser of a person (`browser.rs`) is not used to search:
   reading result pages with it would be the automated access that 7.6 rules
   out. The results give a link to the same search at the store, which the
   person opens in their own browser.

## Consequences

- Without the permission Mercado Livre brings no offer, and the shop says so.
- With it, the shop shows products of the catalogue only. Listings outside the
  catalogue, which are most used goods, have no official path for a buyer.
- No real run was made: there is no application yet. The matrix keeps the
  store uncertified.
- The Android route of ADR 0008 stays off by default and was not reviewed here;
  whoever turns it on should read clause 7.6 and the general terms first.
