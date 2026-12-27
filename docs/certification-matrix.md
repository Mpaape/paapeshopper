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
| Mercado Livre | `mercado-livre` | pending | pending | pending | pending | pending | `candidate` |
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
| Carrefour | `carrefour` | pending | pending | pending | pending | pending | `candidate` |
| Casa & Vídeo | `casa-e-video` | pending | pending | pending | pending | pending | `candidate` |
| KaBuM! | `kabum` | pending | pending | pending | pending | pending | `candidate` |
| Enjoei | `enjoei` | pending | pending | pending | pending | pending | `candidate` |

Coverage counters shown by the catalog: candidates (112), eligible,
certified in search, certified in detail, certified in watch, degraded and
blocked. Currently: 112 candidates, 0 certified in any operation.

## Synthetic origins (not part of the 112)

`loja-exemplo` and `classificados-exemplo` live on `example.invalid` and are
fixtures for the engine, contract tests and local exploration. They are
labelled as fixtures in every response and never count toward coverage.
