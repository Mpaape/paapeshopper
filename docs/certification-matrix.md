# Certification matrix

Certification is per operation, never per brand. An operation is certified
only with **reviewed authorization + implemented adapter + contract tests +
recent authorized real execution with verifiable result (including a
recognized empty case) + correct critical fields**. Authentication and
monitoring have their own gates.

85 origins are certified for search and 57 for one listing, on the evidence below.
65 of them are on from the start; the others say on the page of the stores why they
come turned off. Nothing here is a promise that a store will answer tomorrow:
`paapeshopperd source ask` puts the same questions again and says what changed.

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

## Certified origins

Asked for real on 2026-12-30 with `paapeshopperd source ask --full`, from one
home connection in Brazil: one search, one word nobody sells, one listing by
itself, its link and its picture. Every one of them recognised the word nobody
sells as an empty answer. The whole record is `catalog/answers.json`; a reduced
recording of each answer is in `fixtures/answers/`, and
`every_searched_store_reads_its_recorded_answer_and_its_empty_one` reads all of
them.

- **Access basis**: `public_html` for all. The robots.txt of each allows the
  address that is read, and `HttpFetcher` asks it again every day before it
  asks anything else. **Terms of use were not reviewed**, notably those of
  Amazon and Steam; whoever runs this decides whether that is enough.
- **One listing**: "same price" is the price of the search. "not read" is a
  store whose product page is not read, or whose product page states another
  price (the price in Pix, for example); its listings can be kept as favorites
  but not watched.
- **Link**: `policy_blocked` is a link robots.txt closes to programs; it opens
  for a person.
- **Watch**: no origin has a recorded repeated run yet; certified in watch: 0.
- **Off from the start**: the robots.txt closes the search pages, or `ft=`
  addresses, and says nothing of the interface that is read (Acer, Arno,
  Asics, C&A, Frigelar, iPlace, LEGO, PoloAr, Reserva, Trocafone, Zema); the
  letter of the rule is met and a person decides about the rest. Zoom shows
  the offers of Buscapé, and Leveros takes about 20 seconds.

| Origin | ID | Reader | Asked | Listings | Price | Picture | Product code | One listing | Link | From the start |
|---|---|---|---|---|---|---|---|---|---|---|
| Amazon Brasil | `amazon-brasil` | own manifest | "ssd" | 24 | 24/24 | 24/24 | 0/24 | not read | opens | on |
| AliExpress | `aliexpress` | own manifest | "ssd" | 23 | 23/23 | 23/23 | 0/23 | not read | opens | on |
| Americanas | `americanas` | VTEX catalogue | "notebook" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Nagem | `nagem` | own manifest | "ssd" | 12 | 9/12 | 12/12 | 0/12 | not read | opens | on |
| Kalunga | `kalunga` | own manifest | "caderno" | 24 | 24/24 | 24/24 | 0/24 | not read | opens | on |
| KaBuM! | `kabum` | own manifest | "ssd" | 60 | 60/60 | 60/60 | 0/60 | same price | opens | on |
| Waz | `waz` | VTEX catalogue | "ssd" | 12 | 12/12 | 12/12 | 8/12 | same price | opens | on |
| Hardstore | `hardstore` | own manifest | "ssd" | 24 | 24/24 | 24/24 | 0/24 | same price | opens | on |
| Patoloco | `patoloco` | own manifest | "ssd" | 24 | 10/24 | 24/24 | 0/24 | same price | opens | on |
| BringIT | `bringit` | own manifest | "bateria" | 9 | 9/9 | 9/9 | 0/9 | same price | opens | on |
| Trocafone | `trocafone` | VTEX search API | "iphone" | 8 | 8/8 | 8/8 | 7/8 | same price | opens | off |
| iPlace | `iplace` | Oracle Commerce Cloud | "iphone" | 12 | 12/12 | 12/12 | 0/12 | not read | opens | off |
| Acer | `acer` | VTEX search API | "notebook" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | off |
| Motorola | `motorola` | VTEX catalogue | "moto" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | on |
| Intelbras | `intelbras` | VTEX catalogue | "camera" | 12 | 12/12 | 12/12 | 9/12 | same price | opens | on |
| MakerHero | `makerhero` | WooCommerce Store API | "arduino" | 20 | 20/20 | 20/20 | 0/20 | same price | opens | on |
| Dutra Máquinas | `dutra-maquinas` | own manifest | "furadeira" | 24 | 24/24 | 24/24 | 0/24 | same price | opens | on |
| Ferramentas Kennedy | `ferramentas-kennedy` | own manifest | "furadeira" | 24 | 24/24 | 24/24 | 0/24 | not read | opens | on |
| Telhanorte | `telhanorte` | VTEX catalogue | "furadeira" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Frigelar | `frigelar` | Oracle Commerce Cloud | "split" | 12 | 12/12 | 12/12 | 0/12 | not read | opens | off |
| Leveros | `leveros` | own manifest | "split" | 24 | 24/24 | 24/24 | 0/24 | same price | opens | off |
| PoloAr | `poloar` | VTEX search API | "split" | 12 | 12/12 | 12/12 | 7/12 | same price | opens | off |
| Clima Rio | `clima-rio` | VTEX catalogue | "split" | 12 | 12/12 | 12/12 | 11/12 | same price | opens | on |
| Friopeças | `friopecas` | VTEX catalogue | "split" | 12 | 11/12 | 12/12 | 10/12 | same price | opens | on |
| Webcontinental | `webcontinental` | VTEX catalogue | "split" | 12 | 12/12 | 12/12 | 6/12 | same price | opens | on |
| Electrolux | `electrolux` | VTEX catalogue | "geladeira" | 12 | 12/12 | 12/12 | 11/12 | same price | opens | on |
| Brastemp | `brastemp` | VTEX catalogue | "geladeira" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | on |
| Consul | `consul` | VTEX catalogue | "geladeira" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | on |
| Kwara | `kwara` | own manifest | "notebook" | 23 | 23/23 | 23/23 | 0/23 | not read | opens | on |
| MadeiraMadeira | `madeiramadeira` | own manifest | "cadeira" | 24 | 24/24 | 24/24 | 21/24 | not read | opens | on |
| Mobly | `mobly` | own manifest | "cadeira" | 24 | 24/24 | 24/24 | 0/24 | not read | opens | on |
| Tok&Stok | `tok-e-stok` | own manifest | "mesa" | 20 | 20/20 | 20/20 | 0/20 | same price | opens | on |
| Dafiti | `dafiti` | own manifest | "tenis" | 12 | 12/12 | 12/12 | 0/12 | same price | opens | on |
| C&A | `c-e-a` | VTEX search API | "vestido" | 12 | 12/12 | 12/12 | 0/12 | same price | opens | off |
| Cobasi | `cobasi` | own manifest | "racao" | 20 | 20/20 | 20/20 | 0/20 | same price | opens | on |
| Buscapé | `buscape` | own manifest | "ssd" | 19 | 19/19 | 19/19 | 0/19 | not read | policy_blocked | on |
| Zoom | `zoom` | own manifest | "ssd" | 19 | 19/19 | 19/19 | 0/19 | not read | policy_blocked | off |
| Multi | `multi` | VTEX catalogue | "tablet" | 12 | 12/12 | 12/12 | 8/12 | same price | opens | on |
| Positivo | `positivo` | VTEX catalogue | "notebook" | 8 | 7/8 | 8/8 | 8/8 | same price | opens | on |
| Ibyte | `ibyte` | VTEX catalogue | "ssd" | 12 | 12/12 | 12/12 | 11/12 | same price | opens | on |
| Livraria da Vila | `livraria-da-vila` | VTEX catalogue | "harry potter" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Drogaria São Paulo | `drogaria-sao-paulo` | VTEX catalogue | "dipirona" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Drogarias Pacheco | `drogarias-pacheco` | VTEX catalogue | "dipirona" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Época Cosméticos | `epoca-cosmeticos` | VTEX catalogue | "perfume" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Ri Happy | `ri-happy` | VTEX catalogue | "lego star" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Steam | `steam` | own manifest | "portal" | 10 | 8/10 | 10/10 | 0/10 | not read | opens | on |
| Hering | `hering` | VTEX catalogue | "camiseta" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Olympikus | `olympikus` | VTEX catalogue | "tenis" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | on |
| Reserva | `reserva` | VTEX search API | "polo" | 12 | 12/12 | 12/12 | 1/12 | same price | opens | off |
| Track&Field | `track-e-field` | VTEX catalogue | "camiseta" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Mizuno | `mizuno` | VTEX catalogue | "tenis" | 6 | 6/6 | 6/6 | 6/6 | same price | opens | on |
| Under Armour | `under-armour` | VTEX catalogue | "tenis" | 6 | 6/6 | 6/6 | 6/6 | same price | opens | on |
| Vivara | `vivara` | VTEX catalogue | "anel" | 8 | 8/8 | 8/8 | 0/8 | same price | opens | on |
| Le Postiche | `le-postiche` | VTEX catalogue | "mala media" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Compra Certa | `compra-certa` | VTEX catalogue | "geladeira" | 12 | 12/12 | 12/12 | 11/12 | same price | opens | on |
| Oster | `oster` | VTEX catalogue | "cafeteira" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Cadence | `cadence` | VTEX catalogue | "cafeteira" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Midea | `midea` | VTEX catalogue | "split" | 12 | 4/12 | 12/12 | 12/12 | same price | opens | on |
| Quero-Quero | `quero-quero` | VTEX catalogue | "furadeira" | 12 | 12/12 | 12/12 | 10/12 | same price | opens | on |
| Lojas MM | `lojas-mm` | VTEX catalogue | "notebook" | 3 | 3/3 | 3/3 | 3/3 | same price | opens | on |
| Angeloni Eletro | `angeloni-eletro` | VTEX catalogue | "notebook" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | on |
| Zema | `zema` | Oracle Commerce Cloud | "geladeira" | 12 | 12/12 | 12/12 | 0/12 | not read | opens | off |
| Mambo | `mambo` | VTEX catalogue | "cafe" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Covabra | `covabra` | VTEX catalogue | "cafe" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| Sam's Club | `sams-club` | VTEX catalogue | "cafe" | 12 | 12/12 | 12/12 | 12/12 | not read | opens | on |
| Atacadão | `atacadao` | VTEX catalogue | "cafe" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | on |
| DPaschoal | `dpaschoal` | VTEX catalogue | "pneu" | 12 | 12/12 | 12/12 | 1/12 | same price | opens | on |
| Arno | `arno` | VTEX search API | "ventilador" | 12 | 12/12 | 12/12 | 12/12 | same price | opens | off |
| Asics | `asics` | VTEX search API | "tenis" | 8 | 8/8 | 8/8 | 8/8 | same price | opens | off |
| LEGO | `lego` | VTEX search API | "star" | 12 | 11/12 | 12/12 | 9/12 | same price | opens | off |

## Origins that are not searched

Read on 2026-12-30 with the program's own name and no disguise. Nothing was
asked again after a refusal, and no challenge was answered.

| What was seen | Origins |
|---|---|
| robots.txt closes the search addresses | Facebook Marketplace, OLX, Colombo, Pichau, Guerra Digital, Oficina dos Bits, LG, Dell, Lenovo, Eletrogate, UsinaInfo, Baú da Eletrônica, Curto Circuito, Soldafria, Mult Comercial, Palácio das Ferramentas, CentralAr, Camicado, Westwing, Livraria da Travessa, Decathlon, DHgate, Polishop, Balaroti, Tramontina, Farm, Osklen, Bagaggio, Pague Menos, Pão de Açúcar, Nuuvem, Brinquedos Estrela |
| refused the request for robots.txt itself (403 or a block page) | Magazine Luiza, Casas Bahia, Ponto, Extra, Samsung, ASUS, Superbid, Milan Leilões, Estante Virtual, Netshoes, Centauro, Zattini, Riachuelo, Petz, Adidas Brasil, Global Sources, Philips, Sony, Canon, Xiaomi, Gazin, Berlanda, Schumann, Ferreira Costa, Marisa, Nike, Carter's, Droga Raia, Drogasil, Panvel, PneuStore |
| a challenge on robots.txt itself | TerabyteShop, Leroy Merlin, Obramax, Petlove |
| answered with a block | DigiKey, Sodré Santoro, Gigantec, Cassol |
| a challenge before the search is shown | SHEIN, Loja do Mecânico |
| robots.txt closes the search; product pages are open, so a known listing can still be read | Carrefour, Havan |
| `awaiting_authorization`: read only by the official API, under a written permission nobody has yet (terms 2.1 and 5.2, ADR 0011); its reader was tested with recorded answers only | Mercado Livre |
| robots.txt closes the search; the official API needs a developer key | eBay |
| the search page has no products and robots.txt closes the address they come from | Renner |
| a challenge on the home page | JBL |
| robots.txt closes the whole site | PBKids |

**Correction.** The record of 2026-12-27 said that the robots.txt of Carrefour
allows `/busca` and that of Havan `/catalogsearch/result/`. Read on 2026-12-30
both close them (`Disallow: /busca/`, `Disallow: /catalogsearch/`), so neither
is searched any more. KaBuM! closes `/busca/*?`; its search is read without a
query string, which is open.

**Added on 2026-12-31.** These were asked with a few plain requests under the
program's name, not with `source ask`: one search, one word nobody sells and,
where marked, the link. The reduced answers are read by the same test as the
others. One listing was not asked. Alibaba's prices are in euros, wholesale;
Sold and Freitas Leiloeiro show the current bid; Sebo do Messias searches books
and sends a word it has nothing for to a page its robots.txt closes, which is
taken as "nothing found" without being asked. Off from the start: Bemol, Casa &
Vídeo, Fast Shop, Le Biscuit, Britânia, Philco and Fila, whose robots.txt
closes the search pages or `/api/` and says nothing of the address that is read.

| Origin | ID | Reader | Asked | Listings | Price | Picture | Product code | One listing | Link | From the start |
|---|---|---|---|---|---|---|---|---|---|---|
| Alibaba | `alibaba` | own manifest | "ssd" | 24 | 24/24 | 20/24 | 0/24 | not asked | opens | on |
| Bemol | `bemol` | VTEX search API | "notebook" | 12 | 12/12 | 12/12 | 11/12 | not asked | not asked | off |
| Casa & Vídeo | `casa-e-video` | VTEX search API | "panela" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Fast Shop | `fast-shop` | VTEX search API | "geladeira" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Le Biscuit | `le-biscuit` | VTEX search API | "panela" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Britânia | `britania` | VTEX search API | "liquidificador" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Philco | `philco` | VTEX search API | "liquidificador" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Fila | `fila` | VTEX search API | "tenis" | 12 | 12/12 | 12/12 | 12/12 | not asked | not asked | off |
| Novo Mundo | `novo-mundo` | own manifest | "geladeira" | 14 | 14/14 | 14/14 | 0/14 | not asked | opens | on |
| Wine | `wine` | own manifest | "malbec" | 12 | 12/12 | 12/12 | 0/12 | not asked | opens | on |
| Repassa | `repassa` | own manifest | "vestido" | 24 | 24/24 | 24/24 | 0/24 | not asked | not asked | on |
| RoboCore | `robocore` | own manifest | "arduino" | 24 | 24/24 | 24/24 | 0/24 | not asked | opens | on |
| Sebo do Messias | `sebo-do-messias` | own manifest | "tolkien" | 16 | 16/16 | 16/16 | 0/16 | not asked | opens | on |
| Sold | `sold` | own manifest | "notebook" | 12 | 12/12 | 12/12 | 0/12 | not asked | not asked | on |
| Freitas Leiloeiro | `freitas-leiloeiro` | own manifest | "notebook" | 12 | 12/12 | 12/12 | 0/12 | not asked | opens | on |

No origin is left as `candidate`: the ones not searched are `blocked`, each with
its reason in `catalog/candidates.json`.

## Synthetic origins (not part of the catalogue)

`loja-exemplo` and `classificados-exemplo` live on `example.invalid` and are
fixtures for the engine, contract tests and local exploration. They are
labelled as fixtures in every response and never count toward coverage.
