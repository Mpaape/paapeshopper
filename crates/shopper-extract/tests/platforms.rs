//! The rules of the shared platforms and of the ways a page keeps its data,
//! each on the smallest answer that shows it. What every store really
//! answered is in `fixtures/answers`, read by the tests of `shopper-sources`.

use shopper_domain::search::SortOrder;
use shopper_domain::source::{OperationName, SourcePage, SourceQuery};
use shopper_domain::{Availability, ErrorCode, ListingDraft, SourceError};
use shopper_extract::execute::{
    build_listing_request, build_search_request, extract_listing, extract_search_page,
    resolve_native_from_url,
};
use shopper_extract::{load_manifest_str, CompiledSource};

fn store(rest: &str) -> CompiledSource {
    load_manifest_str(&manifest(rest)).unwrap_or_else(|e| panic!("{e}"))
}

fn manifest(rest: &str) -> String {
    format!(
        "schema_version: 1\nid: loja\nname: Loja\nversion: 0.1.0\ntype: retail\n\
         domains: [\"loja.example.org\"]\npolicy: {{ access_basis: public_html, enabled: true }}\n{rest}"
    )
}

fn ask(text: &str) -> SourceQuery {
    SourceQuery {
        text: text.into(),
        page: 1,
        min_price: None,
        max_price: None,
        condition: None,
        category: None,
        location: None,
        order: SortOrder::Relevance,
        limit: 25,
    }
}

fn search(source: &CompiledSource, text: &str, body: &str) -> Result<SourcePage, SourceError> {
    let op = source.operation(OperationName::Search).unwrap();
    let query = ask(text);
    let url = build_search_request(source, op, &query).unwrap();
    extract_search_page(source, op, &url, &query, body)
}

fn listing(source: &CompiledSource, id: &str, body: &str) -> Result<ListingDraft, SourceError> {
    let op = source.operation(OperationName::GetListing).unwrap();
    let url = build_listing_request(source, op, id).unwrap();
    extract_listing(source, op, &url, id, body)
}

const VTEX: &str = "platform: { kind: vtex_catalog, root: /br, page_size: 6 }";

fn vtex_product(sellers: &str) -> String {
    format!(
        r#"[{{"productName":"SSD 1 TB","linkText":"ssd-1-tb","brand":"Não Disponível","link":"https://elsewhere.example/p",
        "items":[{{"ean":"7891129594487","images":[{{"imageUrl":"https://loja.vteximg.com.br/1.jpg"}}],"sellers":[{sellers}]}}]}}]"#
    )
}

fn seller(name: &str, default: bool, price: f64, stock: u32, plans: &str) -> String {
    format!(
        r#"{{"sellerName":"{name}","sellerDefault":{default},"commertialOffer":{{"Price":{price},"ListPrice":500.0,"AvailableQuantity":{stock},"Installments":[{plans}]}}}}"#
    )
}

#[test]
fn a_store_of_a_platform_says_only_what_is_its_own() {
    let source = store(VTEX);
    let op = source.operation(OperationName::Search).unwrap();
    let url = build_search_request(&source, op, &ask("cabo de força")).unwrap();
    assert_eq!(
        url.as_str(),
        "https://loja.example.org/br/api/catalog_system/pub/products/search?_from=0&_to=5&ft=cabo%20de%20for%C3%A7a"
    );
    let by_path = store("platform: { kind: vtex_catalog, words_in: path }");
    let op = by_path.operation(OperationName::Search).unwrap();
    let url = build_search_request(&by_path, op, &ask("lego star")).unwrap();
    assert_eq!(
        url.as_str(),
        "https://loja.example.org/api/catalog_system/pub/products/search/lego%20star?_from=0&_to=11"
    );
    let detail = source.operation(OperationName::GetListing).unwrap();
    let url = build_listing_request(&source, detail, "ssd-1-tb").unwrap();
    assert_eq!(
        url.as_str(),
        "https://loja.example.org/br/api/catalog_system/pub/products/search/ssd-1-tb/p"
    );
    // The page a person pastes is not the address that is read.
    let page =
        shopper_domain::ValidatedUrl::parse("https://loja.example.org/br/ssd-1-tb/p").unwrap();
    assert_eq!(
        resolve_native_from_url(&source, &page).unwrap().native_id,
        "ssd-1-tb"
    );
}

#[test]
fn a_platform_takes_no_operation_and_no_address_of_another_shape() {
    let refused = |rest: &str| load_manifest_str(&manifest(rest)).unwrap_err().path;
    let both = format!(
        "{VTEX}\noperations: {{ search: {{ transport: http_json, request: {{ path: /x }} }} }}"
    );
    assert_eq!(refused(&both), "operations");
    for wrong in ["br", "/br/", "/br?x=1", "/{native_id}"] {
        let rest = format!("platform: {{ kind: vtex_catalog, root: \"{wrong}\" }}");
        assert_eq!(refused(&rest), "platform", "{wrong}");
    }
    assert_eq!(
        refused("platform: { kind: vtex_catalog, page_size: 500 }"),
        "platform"
    );
}

#[test]
fn the_price_is_of_a_seller_that_has_it_and_the_plan_of_a_card_anybody_has() {
    let source = store(VTEX);
    let plan = |name: &str, count: u16, value: f64, interest: f64| {
        format!(
            r#"{{"Value":{value},"InterestRate":{interest},"NumberOfInstallments":{count},"PaymentSystemName":"{name}"}}"#
        )
    };
    let plans = [
        plan("Visa", 3, 100.0, 0.0),
        plan("Visa", 12, 33.0, 1.9),
        plan("Cartão da Loja", 24, 12.5, 0.0),
    ]
    .join(",");
    let sellers = [
        seller("Loja", true, 0.0, 0, ""),
        seller("Mais Cara", false, 350.0, 2, ""),
        seller("Parceira", false, 300.0, 5, &plans),
    ]
    .join(",");
    let page = search(&source, "ssd", &vtex_product(&sellers)).unwrap();
    let found = &page.listings[0];
    assert_eq!(found.price.as_ref().unwrap().minor_units(), 30_000);
    assert_eq!(found.previous_price.as_ref().unwrap().minor_units(), 50_000);
    assert_eq!(
        found.seller.as_ref().unwrap().name.as_deref(),
        Some("Parceira")
    );
    let plan = found.installments.as_ref().unwrap();
    assert_eq!((plan.count, plan.amount.minor_units()), (3, 10_000));
    assert_eq!(found.gtin.as_deref(), Some("07891129594487"));
    assert_eq!(found.availability, Availability::Available);
    assert_eq!(found.url.as_str(), "https://loja.example.org/br/ssd-1-tb/p");
    assert!(
        found.attributes.is_empty(),
        "a brand nobody states is not one"
    );

    // Sold out: there is no price to show, and zero is not one.
    let gone = vtex_product(&seller("Loja", true, 0.0, 0, ""));
    let page = search(&source, "ssd", &gone).unwrap();
    assert_eq!(page.listings[0].price, None);
    assert_eq!(page.listings[0].availability, Availability::OutOfStock);
}

#[test]
fn an_empty_answer_a_page_of_its_own_and_a_changed_one_are_three_things() {
    let source = store("platform: { kind: vtex_search }");
    assert!(
        search(&source, "x", r#"{"products":[]}"#)
            .unwrap()
            .valid_empty
    );
    let sent = search(&source, "x", r#"{"products":[],"redirect":"/colecao"}"#).unwrap_err();
    assert_eq!(sent.code, ErrorCode::UnsupportedOperation);
    let changed = search(&source, "x", r#"{"error":"x"}"#).unwrap_err();
    assert_eq!(changed.code, ErrorCode::InvalidPayload);
    let gone = listing(&source, "x", "[]").unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFoundConfirmed);
}

const FIELDS: &str = r#"
    fields:
      native_id: { json: "id", required: true }
      title: { json: "attributes.[product.name].0", required: true }
      price: { json: "cents", transform: { type: money_minor, currency: BRL } }
    item_url: "/{native_id}"
"#;

fn own(op: &str) -> CompiledSource {
    store(&format!("operations:\n  search:\n{op}{FIELDS}"))
}

#[test]
fn data_inside_a_page_is_read_from_after_its_mark() {
    let source = own(
        "    transport: http_embedded_json\n    script: { after: 'window.DATA = ' }\n    request: { path: \"/busca/{query}\" }\n    items: { json: \"other|list.0\" }",
    );
    let body = r#"<p>1</p><script>window.DATA = {"list":[[{"id":7,"attributes":{"product.name":["Mesa"]},"cents":1990}]]}; more();</script>"#;
    let page = search(&source, "mesa", body).unwrap();
    assert_eq!(page.listings[0].title, "Mesa");
    assert_eq!(
        page.listings[0].price.as_ref().unwrap().minor_units(),
        1_990
    );
    let drift = search(&source, "mesa", "<p>novo</p>").unwrap_err();
    assert_eq!(drift.code, ErrorCode::SelectorDrift);
}

#[test]
fn a_streamed_page_is_joined_before_it_is_read() {
    let source = own(
        "    transport: http_next_flight\n    script: { after: '\"products\":' }\n    request: { path: \"/busca/{query}\" }\n    items: { json: \".\" }",
    );
    // The stream is cut anywhere, also inside a word.
    let body = r#"<script>self.__next_f.push([0])</script><script>self.__next_f.push([1,"1:{\"products\":[{\"id\":7,\"attributes\":{\"product.na"])</script><script>self.__next_f.push([1,"me\":[\"Mesa\"]},\"cents\":0}],\"x\":1}"])</script>"#;
    let page = search(&source, "mesa", body).unwrap();
    assert_eq!(page.listings[0].native_id, "7");
    assert_eq!(page.listings[0].price, None, "zero is not a price");
}

#[test]
fn what_a_store_offers_instead_of_an_answer_is_not_an_answer() {
    let page = |rest: &str| {
        store(&format!(
            r#"operations:
  search:
    transport: http_html
    request: {{ path: "/busca/{{query}}" }}
    items: {{ css: "li" }}
{rest}
    fields:
      native_id: {{ css: "li", attr: id, required: true }}
      title: {{ css: "li", required: true }}
    item_url: "/{{native_id}}"
"#
        ))
    };
    let others = r#"<p class="n">0 produtos</p><ul><li id="1">Panela</li><li id="2">Mesas de jantar</li></ul>"#;
    let told = page(r#"    no_results: { css: "p.n", pattern: "^0 produtos$" }"#);
    assert!(search(&told, "mesa", others).unwrap().valid_empty);
    assert_eq!(
        search(&told, "mesa", &others.replace("0 produtos", "10 produtos"))
            .unwrap()
            .listings
            .len(),
        2
    );
    // One that never says so is held to the words that were asked.
    let silent = page("    require_words: true");
    let kept = search(&silent, "mesa de jantar", others).unwrap();
    assert_eq!(kept.listings.len(), 1);
    assert_eq!(kept.listings[0].native_id, "2");
    assert!(search(&silent, "bicicletas", others).unwrap().valid_empty);
}

#[test]
fn a_product_page_is_read_from_what_it_says_of_itself() {
    let source = store(
        r#"operations:
  get_listing:
    transport: http_product_page
    request: { path: "/{native_id}" }
    item_url: "/{native_id}"
"#,
    );
    let body = "<script type=\"application/ld+json\">{\"@type\":\"Organization\",\"name\":\"Loja\"}</script>\
        <script type='application/ld+json'>{\"@graph\":[{\"@type\":[\"Product\"],\"name\":\"Mesa &amp; banco\",\
        \"description\":\"<b>Pinus</b>\nmaciço\",\"image\":[\"/1.jpg\"],\"gtin13\":\"7891129594487\",\"brand\":{\"name\":\"Marca\"},\
        \"offers\":[{\"price\":\"1299.90\",\"availability\":\"https://schema.org/InStock\"}]}]}</script>";
    let found = listing(&source, "mesa", body).unwrap();
    assert_eq!(found.title, "Mesa & banco");
    assert_eq!(found.price.as_ref().unwrap().minor_units(), 129_990);
    assert_eq!(found.availability, Availability::Available);
    assert_eq!(found.description.as_deref(), Some("Pinus maciço"));
    assert_eq!(found.gtin.as_deref(), Some("07891129594487"));
    assert_eq!(found.attributes["marca"], "Marca");
    let nothing = listing(&source, "mesa", "<h1>Mesa</h1>").unwrap_err();
    assert_eq!(nothing.code, ErrorCode::SelectorDrift);
}

#[test]
fn a_price_only_for_pix_is_never_told_as_the_price_of_every_payment() {
    let json = store(
        "operations: { search: { transport: http_json, supports: { filters: [text] }, request: { path: /s }, items: { json: items }, item_url: '/{native_id}', fields: {
         native_id: { json: id, required: true }, title: { json: name, required: true },
         price: { json: now, transform: { type: money, locale: en-US, currency: BRL } },
         card_price: { json: card, transform: { type: money, locale: en-US, currency: BRL } } } } }",
    );
    let page = search(
        &json,
        "ssd",
        r#"{"items":[{"id":"1","name":"SSD 1","now":249.99,"card":277.77},{"id":"2","name":"SSD 2","now":605,"card":605},{"id":"3","name":"SSD 3","now":100}]}"#,
    )
    .unwrap();
    let kinds: Vec<_> = page.listings.iter().map(|item| item.price_kind).collect();
    use shopper_domain::PriceKind::{Fixed, Pix};
    assert_eq!(kinds, [Pix, Fixed, Fixed]);

    let html = "operations: { search: { transport: http_html, supports: { filters: [text] }, request: { path: /s }, items: { css: li }, item_url: '/{native_id}', fields: {
         native_id: { css: a, attr: id, required: true }, title: { css: a, required: true },
         price: { css: b, transform: { type: money, locale: pt-BR, currency: BRL } },
         pix: { css: i, transform: { type: regex_extract, pattern: '(no Pix)' } } } } }";
    let page = search(
        &store(html),
        "ssd",
        "<li><a id=1>SSD 1</a><b>R$ 10,00</b><i>à vista no Pix</i></li><li><a id=2>SSD 2</a><b>R$ 10,00</b><i>em até 2x</i></li>",
    )
    .unwrap();
    let kinds: Vec<_> = page.listings.iter().map(|item| item.price_kind).collect();
    assert_eq!(kinds, [Pix, Fixed]);
    // One way to tell the kind, not two that may disagree.
    let both = manifest(&html.replace("fields: {", "price_kind: pix, fields: {"));
    assert!(load_manifest_str(&both).is_err());
}

#[test]
fn a_product_with_variants_of_two_prices_starts_from_the_lowest() {
    let source = store("platform: { kind: vtex_catalog }");
    let product = |second: f64, stock: u32| {
        format!(
            r#"[{{"productName":"Perfume Alfa","linkText":"alfa","items":[
            {{"ean":"7891129594487","sellers":[{}]}},{{"ean":"7891129594494","sellers":[{}]}}]}}]"#,
            seller("Loja", true, 895.07, 3, ""),
            seller("Loja", true, second, stock, ""),
        )
    };
    let read = |body: String| {
        let item = search(&source, "perfume", &body)
            .unwrap()
            .listings
            .remove(0);
        (item.price.unwrap().minor_units(), item.price_kind)
    };
    use shopper_domain::PriceKind::{Fixed, From};
    assert_eq!(read(product(750.87, 3)), (75_087, From));
    assert_eq!(read(product(895.07, 3)), (89_507, Fixed));
    // One that is sold out has no price to start from.
    assert_eq!(read(product(750.87, 0)), (89_507, Fixed));
}

#[test]
fn a_store_that_lists_without_showing_is_neither_empty_nor_broken() {
    let source = store(
        "operations: { search: { transport: http_html, supports: { filters: [text] }, request: { path: /s }, items: { css: li }, not_shown: { css: 'p.later' }, item_url: '/{native_id}', fields: {
         native_id: { css: a, attr: id, required: true }, title: { css: a, required: true } } } }",
    );
    let code = |body: &str| search(&source, "ssd", body).unwrap_err().code;
    assert_eq!(code("<p class=later></p>"), ErrorCode::UnsupportedOperation);
    assert_eq!(
        code("<li>no name</li><p class=later></p>"),
        ErrorCode::UnsupportedOperation
    );
    assert_eq!(code("<p>another page</p>"), ErrorCode::SelectorDrift);
    let read = search(
        &source,
        "ssd",
        "<li><a id=1>SSD</a></li><p class=later></p>",
    )
    .unwrap();
    assert_eq!(read.listings.len(), 1);
}
