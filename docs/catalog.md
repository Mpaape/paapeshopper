# Catalog of origins

The **189** origins this program knows: the 112 of the PRD (issue
Mpaape/paapeos#151, section 11.1) and the ones added since. Being listed here
is **not** certification of access, availability, API, legality of collection
or current operation; `status` says what is known:

| Status | Origins | Meaning |
|---|---|---|
| `certified` | 70 | searched, with the evidence of the [certification matrix](certification-matrix.md) |
| `blocked` | 79 | the store refuses programs, closes the search in robots.txt or asks for a sign-in |
| `awaiting_authorization` | 1 | Mercado Livre: read by its official API only under a written permission (ADR 0011) |
| `candidate` | 39 | no readable answer was found, or nobody looked |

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

| Group | Searched | Not searched | Not known |
|---|---|---|---|
| Marketplaces e classificados | Amazon Brasil, AliExpress | Mercado Livre, Facebook Marketplace, OLX, SHEIN, eBay | Shopee, Temu, TikTok Shop, Enjoei, Elo7 |
| Varejo generalista | Americanas, Nagem, Kalunga, Quero-Quero, Lojas MM, Angeloni Eletro, Zema | Magazine Luiza, Casas Bahia, Ponto, Extra, Carrefour, Havan, Colombo, Polishop, Gazin, Berlanda, Schumann | Casa & Vídeo, Fast Shop, Bemol, Submarino, Shoptime, Girafa, Novo Mundo, Le Biscuit |
| Informática e eletrônicos | KaBuM!, Waz, Hardstore, Patoloco, BringIT, Trocafone, iPlace, Acer, Motorola, Intelbras, Multi, Positivo, Ibyte | Pichau, TerabyteShop, Guerra Digital, Oficina dos Bits, Samsung, LG, Dell, Lenovo, ASUS, Philips, JBL, Sony, Canon, Xiaomi, Gigantec | GK InfoStore, Brused, Miranda |
| Eletrônica maker e componentes | MakerHero | Eletrogate, UsinaInfo, Baú da Eletrônica, Curto Circuito, Soldafria, Mult Comercial, DigiKey | RoboCore, Mouser, LCSC |
| Ferramentas e construção | Dutra Máquinas, Ferramentas Kennedy, Telhanorte | Leroy Merlin, Loja do Mecânico, Palácio das Ferramentas, Obramax, Ferreira Costa, Cassol, Balaroti | Ferramentas Gerais, C&C |
| Climatização e eletrodomésticos | Frigelar, Leveros, PoloAr, Clima Rio, Friopeças, Webcontinental, Electrolux, Brastemp, Consul, Compra Certa, Oster, Cadence, Midea, Arno | CentralAr | Dufrio, Britânia, Philco |
| Leilões | Kwara | Superbid, Sodré Santoro, Milan Leilões | Sold, Freitas Leiloeiro, Sato Leilões, VIP Leilões |
| Casa e livros | MadeiraMadeira, Mobly, Tok&Stok, Livraria da Vila | Camicado, Westwing, Estante Virtual, Livraria da Travessa, Tramontina | Livrarias Leitura, Sebo do Messias |
| Moda, esporte e pets | Dafiti, C&A, Cobasi, Hering, Olympikus, Reserva, Track&Field, Mizuno, Under Armour, Vivara, Le Postiche, Asics | Netshoes, Centauro, Decathlon, Zattini, Renner, Riachuelo, Petlove, Petz, Adidas Brasil, Marisa, Nike, Farm, Osklen, Carter's, Bagaggio | Fila, Repassa, Troc |
| Internacional e B2B | — | DHgate, Global Sources | Alibaba, Made-in-China, Banggood |
| Comparadores | Buscapé, Zoom | — | — |
| Farmácias e beleza | Drogaria São Paulo, Drogarias Pacheco, Época Cosméticos | Droga Raia, Drogasil, Pague Menos, Panvel | — |
| Brinquedos e jogos | Ri Happy, Steam, LEGO | Nuuvem, PBKids, Brinquedos Estrela | PlayStation Store |
| Supermercados | Mambo, Covabra, Sam's Club, Atacadão | Pão de Açúcar | Zona Sul, Wine |
| Carros e pneus | DPaschoal | PneuStore | — |

The two synthetic origins used by the engine (`loja-exemplo` and
`classificados-exemplo`, on `example.invalid`) are fixtures and are not part of
this catalog.
