# Catalog of candidate origins

This is the initial backlog of **112** distinct candidate origins from the PRD
(issue Mpaape/paapeos#151, section 11.1). Being listed here is **not**
certification of access, availability, API, legality of collection or current
operation. Every origin starts as `candidate` with `access_basis = unverified`.

Machine-readable source: [`candidates.json`](../catalog/candidates.json).
Each candidate has store tags for shopping categories and sales channels.
In Fontes, filter the catalog by a tag. In Explorar, choose one or more tags
to search the selected stores matching any of them. The MCP tools
`list_sources` and `search_listings` accept the same exact labels in
`tags`, for example `["Games", "Informática"]`. A tagged search with no
eligible stores returns an error. Tags describe stores, independent of
product condition and adapter availability.

The certification record for each origin is kept in
[`certification-matrix.md`](certification-matrix.md).

| Wave | Candidates |
|---|---|
| 1 | Mercado Livre, Facebook Marketplace, OLX, Shopee, Amazon Brasil, AliExpress, Enjoei, Americanas, Magazine Luiza, Casas Bahia, Ponto, Extra, Carrefour, Casa & Vídeo, KaBuM! |
| 2 | SHEIN, Temu, TikTok Shop, eBay, Elo7, Havan, Fast Shop, Colombo, Nagem, Bemol, Kalunga, Pichau, TerabyteShop, Frigelar, Dufrio, Leveros, Clima Rio, Kwara, Superbid |
| 3 | Waz, Hardstore, GK InfoStore, Patoloco, Guerra Digital, Oficina dos Bits, BringIT, Trocafone, Brused, iPlace, Samsung, LG, Dell, Lenovo, Acer, ASUS, Motorola, Intelbras, MakerHero, Eletrogate, UsinaInfo, RoboCore, Baú da Eletrônica, Curto Circuito, Soldafria, Mult Comercial, Mouser, DigiKey, LCSC, Leroy Merlin, Loja do Mecânico, Dutra Máquinas, Ferramentas Kennedy, Palácio das Ferramentas, Ferramentas Gerais, Telhanorte, Obramax, CentralAr, PoloAr, Friopeças, Webcontinental, Electrolux, Brastemp, Consul, Sold, Sodré Santoro, Freitas Leiloeiro, Sato Leilões, Milan Leilões, VIP Leilões, MadeiraMadeira, Mobly, Tok&Stok, Camicado, Westwing, Estante Virtual, Livraria da Travessa, Livrarias Leitura, Sebo do Messias, Netshoes, Centauro, Decathlon, Dafiti, Zattini, Renner, Riachuelo, C&A, Petlove, Cobasi, Petz, Adidas Brasil, Alibaba, Made-in-China, DHgate, Banggood, Global Sources, Buscapé, Zoom |

| Band | Group | Count | Candidates |
|---|---|---|---|
| A | Marketplaces e classificados | 12 | Mercado Livre, Facebook Marketplace, OLX, Shopee, Amazon Brasil, AliExpress, SHEIN, Temu, TikTok Shop, eBay, Enjoei, Elo7 |
| A | Varejo generalista | 13 | Americanas, Magazine Luiza, Casas Bahia, Ponto, Extra, Carrefour, Casa & Vídeo, Havan, Fast Shop, Colombo, Nagem, Bemol, Kalunga |
| B | Informática e eletrônicos | 21 | KaBuM!, Pichau, TerabyteShop, Waz, Hardstore, GK InfoStore, Patoloco, Guerra Digital, Oficina dos Bits, BringIT, Trocafone, Brused, iPlace, Samsung, LG, Dell, Lenovo, Acer, ASUS, Motorola, Intelbras |
| B | Eletrônica maker e componentes | 11 | MakerHero, Eletrogate, UsinaInfo, RoboCore, Baú da Eletrônica, Curto Circuito, Soldafria, Mult Comercial, Mouser, DigiKey, LCSC |
| B | Ferramentas e construção | 8 | Leroy Merlin, Loja do Mecânico, Dutra Máquinas, Ferramentas Kennedy, Palácio das Ferramentas, Ferramentas Gerais, Telhanorte, Obramax |
| B | Climatização e eletrodomésticos | 11 | Frigelar, Dufrio, Leveros, CentralAr, PoloAr, Clima Rio, Friopeças, Webcontinental, Electrolux, Brastemp, Consul |
| B | Leilões | 8 | Kwara, Superbid, Sold, Sodré Santoro, Freitas Leiloeiro, Sato Leilões, Milan Leilões, VIP Leilões |
| C | Casa e livros | 9 | MadeiraMadeira, Mobly, Tok&Stok, Camicado, Westwing, Estante Virtual, Livraria da Travessa, Livrarias Leitura, Sebo do Messias |
| C | Moda, esporte e pets | 12 | Netshoes, Centauro, Decathlon, Dafiti, Zattini, Renner, Riachuelo, C&A, Petlove, Cobasi, Petz, Adidas Brasil |
| C | Internacional e B2B | 5 | Alibaba, Made-in-China, DHgate, Banggood, Global Sources |
| C | Comparadores | 2 | Buscapé, Zoom |

Wave 1 is the first product wave of 15 targets named by the PRD. Wave 2
completes band A and adds the named hardware, climate, maker and auction
targets. Wave 3 is the eligible remainder. Wave assignment is planning, not
authorization; a wave 1 origin without an authorized access basis stays
blocked and is reported as a coverage deficit.

## State of every candidate

Three candidates are `certified` for `search` and `get_listing` with reviewed
public HTML access, manifest, sanitized fixtures and live execution evidence
on 2026-12-27: **Carrefour** (`carrefour`), **KaBuM!** (`kabum`) and
**Havan** (`havan`). Their manifests ship in `sources/`. The other 109
candidates remain `candidate` with access basis `unverified` and no certified
operations. The two synthetic origins used by the engine (`loja-exemplo` and
`classificados-exemplo`, on `example.invalid`) are fixtures and are not part
of this catalog.

