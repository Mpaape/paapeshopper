# Catalog of origins

The **189** origins this program knows: the 112 of the PRD (issue
Mpaape/paapeos#151, section 11.1) and the ones added since. Being listed here
is **not** certification of access, availability, API, legality of collection
or current operation; `status` says what is known:

| Status | Origins | Meaning |
|---|---|---|
| `certified` | 85 | searched, with the evidence of the [certification matrix](certification-matrix.md) |
| `blocked` | 103 | not searched: the store refuses programs, closes the search in robots.txt, asks for a sign-in or a key, or is gone |
| `awaiting_authorization` | 1 | Mercado Livre: read by its official API only under a written permission (ADR 0011) |

Every origin was checked: none is left as `candidate`. A blocked one has
`needs_device: true` when the store's application, on a telephone signed in to
it, would show what the program cannot read (47 of them).

Machine-readable source: [`candidates.json`](../catalog/candidates.json).
`group` is how the page of the stores shows them, `tags` are the shopping
categories, and `reason` says in Portuguese, to the person who reads the page,
why a store is not searched or comes turned off. What each store answered the
last time it was asked is in [`answers.json`](../catalog/answers.json).

In Lojas a person who manages the stores turns them on and off one by one or
by group. The MCP tools `list_sources` and `search_listings` accept the tags in
`tags`, for example `["Games", "Informática"]`. A tagged search with no
eligible stores returns an error. Tags describe stores, independent of product
condition and adapter availability.

| Group | Searched | Not searched |
|---|---|---|
| Marketplaces e classificados | Amazon Brasil, AliExpress | Mercado Livre, Facebook Marketplace, OLX, Shopee, SHEIN, Temu, TikTok Shop, eBay, Enjoei, Elo7 |
| Varejo generalista | Americanas, Casa & Vídeo, Fast Shop, Nagem, Bemol, Kalunga, Quero-Quero, Lojas MM, Angeloni Eletro, Zema, Novo Mundo, Le Biscuit | Magazine Luiza, Casas Bahia, Ponto, Extra, Carrefour, Havan, Colombo, Submarino, Shoptime, Girafa, Polishop, Gazin, Berlanda, Schumann |
| Informática e eletrônicos | KaBuM!, Waz, Hardstore, Patoloco, BringIT, Trocafone, iPlace, Acer, Motorola, Intelbras, Multi, Positivo, Ibyte | Pichau, TerabyteShop, GK InfoStore, Guerra Digital, Oficina dos Bits, Brused, Samsung, LG, Dell, Lenovo, ASUS, Philips, JBL, Sony, Canon, Xiaomi, Miranda, Gigantec |
| Eletrônica maker e componentes | MakerHero, RoboCore | Eletrogate, UsinaInfo, Baú da Eletrônica, Curto Circuito, Soldafria, Mult Comercial, Mouser, DigiKey, LCSC |
| Ferramentas e construção | Dutra Máquinas, Ferramentas Kennedy, Telhanorte | Leroy Merlin, Loja do Mecânico, Palácio das Ferramentas, Ferramentas Gerais, Obramax, C&C, Ferreira Costa, Cassol, Balaroti |
| Climatização e eletrodomésticos | Frigelar, Leveros, PoloAr, Clima Rio, Friopeças, Webcontinental, Electrolux, Brastemp, Consul, Compra Certa, Oster, Cadence, Midea, Britânia, Philco, Arno | Dufrio, CentralAr |
| Leilões | Kwara, Sold, Freitas Leiloeiro | Superbid, Sodré Santoro, Sato Leilões, Milan Leilões, VIP Leilões |
| Casa e livros | MadeiraMadeira, Mobly, Tok&Stok, Sebo do Messias, Livraria da Vila | Camicado, Westwing, Estante Virtual, Livraria da Travessa, Livrarias Leitura, Tramontina |
| Moda, esporte e pets | Dafiti, C&A, Cobasi, Hering, Olympikus, Reserva, Track&Field, Mizuno, Under Armour, Vivara, Le Postiche, Asics, Fila, Repassa | Netshoes, Centauro, Decathlon, Zattini, Renner, Riachuelo, Petlove, Petz, Adidas Brasil, Marisa, Nike, Farm, Osklen, Carter's, Bagaggio, Troc |
| Internacional e B2B | Alibaba | Made-in-China, DHgate, Banggood, Global Sources |
| Comparadores | Buscapé, Zoom | — |
| Farmácias e beleza | Drogaria São Paulo, Drogarias Pacheco, Época Cosméticos | Droga Raia, Drogasil, Pague Menos, Panvel |
| Brinquedos e jogos | Ri Happy, Steam, LEGO | Nuuvem, PlayStation Store, PBKids, Brinquedos Estrela |
| Supermercados | Mambo, Covabra, Sam's Club, Atacadão, Wine | Pão de Açúcar, Zona Sul |
| Carros e pneus | DPaschoal | PneuStore |

The two synthetic origins used by the engine (`loja-exemplo` and
`classificados-exemplo`, on `example.invalid`) are fixtures and are not part of
this catalog.
