# Certification matrix

Certification is per operation, never per brand. An operation is certified
only with **reviewed authorization + implemented adapter + contract tests +
recent authorized real execution with verifiable result (including a
recognized empty case) + correct critical fields**. Authentication and
monitoring have their own gates.

No real origin has been certified yet. Nothing below is an integration claim.

## Status legend

| State | Meaning |
|---|---|
| `candidate` | listed in the backlog; nothing verified |
| `investigating` | domain, ownership and public documentation being reviewed |
| `awaiting_authorization` | access basis needs terms/contract/owner approval |
| `implementing` | manifest or adapter being written with fixtures |
| `local_test` | fixtures pass; no real authorized run yet |
| `certified` | all gates met, with evidence and date |
| `degraded` | was working; recent failures or drift |
| `blocked` | access not authorized or actively refused |
| `retired` | no longer operated |

## Required record per origin

| Field | Required |
|---|---|
| ID and current domain, official URLs | yes, verified |
| Commercial status and type | yes |
| Official API / buyer scope, feed, documentation | evidence or verified absence |
| Access basis, terms/policies, limitations, review date | yes |
| Public/authenticated search | tested separately |
| Item/variant detail | tested separately |
| Photos, price, condition, seller, location, availability | field-by-field matrix |
| Filters, pagination, shipping, auction | verified, partial or unavailable |
| Account requirement, method and expired session | tested when applicable |
| Watch listing / watch query | repeated run inside policy |
| Collection method, adapter version, fixtures, last probe | yes |
| Known errors, rate limits and owner | yes |

## First wave (15 targets)

Every field below is `pending` until a review with evidence is recorded in
this table. A `blocked` origin stays visible in the catalog and cannot be
enabled for collection.

| Origin | Catalog ID | Domain verified | Access basis | Search | Detail | Watch | State |
|---|---|---|---|---|---|---|---|
| Mercado Livre | `mercado-livre` | verified: `www.mercadolivre.com.br`, `api.mercadolibre.com` | `official_api`, only under a written permission nobody has yet (terms 2.1 and 5.2; reviewed 2026-12-30, ADR 0010) | recorded answers only | recorded answers only | recorded answers only | `awaiting_authorization` |
| OLX | `olx` | pending | pending | pending | pending | pending | `candidate` |
| Facebook Marketplace | `facebook-marketplace` | pending | pending | pending | pending | pending | `candidate` |
| Shopee | `shopee` | pending | pending | pending | pending | pending | `candidate` |
| Amazon Brasil | `amazon-brasil` | pending | pending | pending | pending | pending | `candidate` |
| AliExpress | `aliexpress` | pending | pending | pending | pending | pending | `candidate` |
| Americanas | `americanas` | pending | pending | pending | pending | pending | `candidate` |
| Magazine Luiza | `magazine-luiza` | pending | pending | pending | pending | pending | `candidate` |
| Casas Bahia | `casas-bahia` | pending | pending | pending | pending | pending | `candidate` |
| Ponto | `ponto` | pending | pending | pending | pending | pending | `candidate` |
| Extra | `extra` | pending | pending | pending | pending | pending | `candidate` |
| Carrefour | `carrefour` | verified: `www.carrefour.com.br` | `public_html` (robots.txt allows `/busca` and `/produto`; reviewed 2026-12-27) | `certified` | `certified` | pending | `certified` |
| Casa & Vídeo | `casa-e-video` | pending | pending | pending | pending | pending | `candidate` |
| KaBuM! | `kabum` | verified: `www.kabum.com.br` | `public_html` (robots.txt allows `/busca` and `/produto`; reviewed 2026-12-27) | `certified` | `certified` | pending | `certified` |
| Enjoei | `enjoei` | pending | pending | pending | pending | pending | `candidate` |

Coverage counters shown by the catalog: candidates (112), eligible,
certified in search, certified in detail, certified in watch, degraded and
blocked. Currently: 112 candidates, 3 certified in search and detail, 0
certified in watch, 0 degraded, 0 blocked; Mercado Livre is
`awaiting_authorization` and 108 origins remain `candidate` with unverified
access.

## Additional certified origins

| Origin | Catalog ID | Domain verified | Access basis | Search | Detail | Watch | State |
|---|---|---|---|---|---|---|---|
| Havan | `havan` | verified: `www.havan.com.br` | `public_html` (robots.txt allows `/catalogsearch/result/` and product pages; reviewed 2026-12-27) | `certified` | `certified` | pending | `certified` |

Live evidence recorded on 2026-12-27 for the three certified origins:
Carrefour (`notebook`: 45 results over 3 pages, detail parsed, `zzzzzzzzz`
confirmed empty); KaBuM! (`notebook`: 60 results from `__NEXT_DATA__`, detail
parsed, `zzzzzzzzz` confirmed empty); Havan (`notebook`: 16 results after the
category redirect, detail parsed, `zzzzzzzzz` confirmed empty). Each adapter
has sanitized fixture pages under `fixtures/real/`, routes in
`fixtures/routes.json` and contract tests in `shopper-sources`. Origins that
answered with access refusal, a challenge or a blocked detail page during the
same investigation (for example Mercado Livre API, OLX, Magazine Luiza and
Amazon detail) were not bypassed and stay uncertified.

## Synthetic origins (not part of the 112)

`loja-exemplo` and `classificados-exemplo` live on `example.invalid` and are
fixtures for the engine, contract tests and local exploration. They are
labelled as fixtures in every response and never count toward coverage.
