//! Deterministic execution of a compiled manifest: request URL building,
//! HTML/JSON field extraction and the evidence rule for empty pages.

use std::collections::BTreeMap;

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

/// Everything except RFC 3986 unreserved characters is encoded in a path
/// segment, so `snes-1` stays `snes-1` while spaces and slashes are escaped.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
use scraper::{ElementRef, Html};
use serde_json::Value as Json;
use shopper_domain::normalize::{matching_key, sanitize_text, terms};
use shopper_domain::source::{ResolvedNativeKey, SourcePage, SourceQuery};
use shopper_domain::{
    Availability, Condition, ErrorCode, FieldProvenance, Installments, ListingDraft, Location,
    Money, PriceKind, Seller, Shipping, SourceError, ValidatedUrl, MAX_NATIVE_ID_CHARS,
};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::manifest::{
    Binding, CompiledField, CompiledOperation, CompiledSource, FieldKind, FieldSource, Locator,
    Script, Transport,
};
use crate::money::plain_decimal;
use crate::transforms::{apply_pipeline, ExtractedValue};
use crate::vtex;

fn source_err(code: ErrorCode, message: impl Into<String>) -> SourceError {
    SourceError::new(code, message)
}

fn binding_value(binding: &Binding, query: &SourceQuery) -> Option<String> {
    match binding {
        Binding::Fixed(value) => Some(value.clone()),
        Binding::QueryText => Some(query.text.clone()),
        Binding::Page => Some(query.page.to_string()),
        Binding::MinPrice => query
            .min_price
            .as_ref()
            .map(|m| plain_decimal(m.minor_units(), m.currency().exponent())),
        Binding::MaxPrice => query
            .max_price
            .as_ref()
            .map(|m| plain_decimal(m.minor_units(), m.currency().exponent())),
        Binding::Condition => query.condition.map(|c| c.as_str().to_owned()),
        Binding::Category => query.category.clone(),
        Binding::City => query.location.as_ref().and_then(|l| l.city.clone()),
        Binding::State => query.location.as_ref().and_then(|l| l.state.clone()),
    }
}

fn allowed_request_url(
    source: &CompiledSource,
    url: ValidatedUrl,
) -> Result<ValidatedUrl, SourceError> {
    let host = url.host().unwrap_or_default();
    if source.descriptor.host_allowed(&host) {
        Ok(url)
    } else {
        Err(source_err(
            ErrorCode::PolicyBlocked,
            "request host is outside the domains declared by the source",
        ))
    }
}

/// Builds the page URL for a search page. Absent bindings are omitted from
/// the query string; values are percent-encoded by the URL library.
pub fn build_search_request(
    source: &CompiledSource,
    op: &CompiledOperation,
    query: &SourceQuery,
) -> Result<ValidatedUrl, SourceError> {
    let request_path = if op.path.contains("{query}") {
        let text = query.text.trim();
        if text.is_empty() {
            return Err(source_err(
                ErrorCode::InvalidRequest,
                "search path needs a query text",
            ));
        }
        let encoded = utf8_percent_encode(text, PATH_SEGMENT).to_string();
        op.path.replace("{query}", &encoded)
    } else {
        op.path.clone()
    };
    let joined = source
        .base_url
        .join(&request_path)
        .map_err(|_| source_err(ErrorCode::InvalidRequest, "search path cannot be resolved"))?;
    let mut parsed = url::Url::parse(joined.as_str())
        .map_err(|_| source_err(ErrorCode::InternalError, "invalid compiled request URL"))?;
    // A space is %20, which every server reads; some refuse the `+` of forms.
    // Without a value there is no `?` either: robots.txt tells `/busca/ssd`
    // from `/busca/ssd?`.
    let pairs: Vec<String> = op
        .query
        .iter()
        .filter_map(|(name, binding)| {
            let value = binding_value(binding, query)?;
            Some(format!(
                "{name}={}",
                utf8_percent_encode(&value, PATH_SEGMENT)
            ))
        })
        .collect();
    if !pairs.is_empty() {
        parsed.set_query(Some(&pairs.join("&")));
    }
    allowed_request_url(
        source,
        ValidatedUrl::parse(parsed.as_str())
            .map_err(|_| source_err(ErrorCode::InvalidRequest, "search request URL is invalid"))?,
    )
}

/// Builds the URL of one listing page, encoding `native_id` as a path segment.
pub fn build_listing_request(
    source: &CompiledSource,
    op: &CompiledOperation,
    native_id: &str,
) -> Result<ValidatedUrl, SourceError> {
    let native_id = native_id.trim();
    if native_id.is_empty()
        || native_id.chars().count() > MAX_NATIVE_ID_CHARS
        || native_id.chars().any(|c| c.is_control())
    {
        return Err(source_err(ErrorCode::InvalidRequest, "invalid native id"));
    }
    let encoded = utf8_percent_encode(native_id, PATH_SEGMENT).to_string();
    let path = op.path.replace("{native_id}", &encoded);
    let joined = source
        .base_url
        .join(&path)
        .map_err(|_| source_err(ErrorCode::InvalidRequest, "listing path cannot be resolved"))?;
    allowed_request_url(source, joined)
}

/// Resolves a listing URL to a native key when its host belongs to the source
/// and its path matches the get_listing template. No network involved.
pub fn resolve_native_from_url(
    source: &CompiledSource,
    url: &ValidatedUrl,
) -> Option<ResolvedNativeKey> {
    let host = url.host()?;
    if !source.descriptor.host_allowed(&host) {
        return None;
    }
    let op = source.operation(shopper_domain::source::OperationName::GetListing)?;
    let parsed = url::Url::parse(url.as_str()).ok()?;
    let path = parsed.path();
    // The page a person sees is told by item_url; the one that is read may be
    // another.
    let raw_native = [op.item_url.as_ref(), Some(&op.path)]
        .into_iter()
        .flatten()
        .filter_map(|template| {
            let page = match template.strip_prefix("https://") {
                Some(rest) => rest.find('/').map(|at| &rest[at..])?,
                None => template.as_str(),
            };
            let (prefix, suffix) = page.split_once("{native_id}")?;
            path.strip_prefix(prefix)?.strip_suffix(suffix)
        })
        .find(|raw| !raw.is_empty() && !raw.contains('/'))?;
    let native_id = percent_decode_str(raw_native)
        .decode_utf8()
        .ok()?
        .to_string();
    if native_id.is_empty()
        || native_id.chars().count() > MAX_NATIVE_ID_CHARS
        || native_id.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some(ResolvedNativeKey {
        native_id,
        canonical_url: url.clone(),
    })
}

fn truncate_chars(text: &str, max: usize) -> String {
    sanitize_text(text, max)
}

/// The JSON value that starts right after `marker`. What follows the value is
/// left alone, so a page of megabytes costs only what is read.
fn json_after(text: &str, marker: &str) -> Result<Json, SourceError> {
    let start = text.find(marker).ok_or_else(|| {
        source_err(
            ErrorCode::SelectorDrift,
            "the text before the page's data was not found",
        )
    })? + marker.len();
    serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<Json>()
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| {
            source_err(
                ErrorCode::InvalidPayload,
                "the page's data is not valid JSON",
            )
        })
}

/// The product a page describes to search engines in its JSON-LD.
fn product_of_page(body: &str) -> Result<Json, SourceError> {
    let mut rest = body;
    while let Some(at) = rest.find("<script") {
        let tag = &rest[at + "<script".len()..];
        let Some((head, content)) = tag.split_once('>') else {
            break;
        };
        let Some(close) = content.find("</script") else {
            break;
        };
        if head.contains("application/ld+json") {
            let text = &content[..close];
            // Some shops leave the line breaks of a description as they are.
            let data = serde_json::from_str::<Json>(text.trim()).or_else(|_| {
                let clean: String = text
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                serde_json::from_str(clean.trim())
            });
            if let Some(product) = data.ok().and_then(find_product) {
                return Ok(product);
            }
        }
        rest = &content[close..];
    }
    Err(source_err(
        ErrorCode::SelectorDrift,
        "the page does not describe a product",
    ))
}

fn find_product(data: Json) -> Option<Json> {
    let is = |fields: &serde_json::Map<String, Json>, wanted: &str| match fields.get("@type") {
        Some(Json::String(kind)) => kind == wanted,
        Some(Json::Array(kinds)) => kinds.iter().any(|kind| kind == wanted),
        _ => false,
    };
    match data {
        Json::Array(items) => items.into_iter().find_map(find_product),
        Json::Object(mut fields) => {
            if is(&fields, "Product") {
                return Some(Json::Object(fields));
            }
            ["@graph", "hasVariant", "mainEntity"]
                .iter()
                .filter_map(|inside| fields.remove(*inside))
                .find_map(find_product)
        }
        _ => None,
    }
}

/// The text of `<script id="...">`. A script ends at its closing tag whatever
/// is inside, so the page around it does not have to be built.
fn script_by_id<'a>(body: &'a str, id: &str) -> Option<&'a str> {
    let mut rest = body;
    while let Some(at) = rest.find("<script") {
        let tag = &rest[at + "<script".len()..];
        let end = tag.find('>')?;
        let (head, content) = (&tag[..end], &tag[end + 1..]);
        let close = content.find("</script")?;
        if [
            format!("id=\"{id}\""),
            format!("id='{id}'"),
            format!("id={id}"),
        ]
        .iter()
        .any(|wanted| head.contains(wanted.as_str()))
        {
            return Some(&content[..close]);
        }
        rest = &content[close..];
    }
    None
}

/// The text a Next.js page streams in pieces: `self.__next_f.push([1,"..."])`.
fn next_flight(body: &str) -> String {
    const PUSH: &str = "self.__next_f.push(";
    let mut joined = String::new();
    for piece in body.split(PUSH).skip(1) {
        let value = serde_json::Deserializer::from_str(piece)
            .into_iter::<(u8, String)>()
            .next();
        if let Some(Ok((_, text))) = value {
            joined.push_str(&text);
        }
    }
    joined
}

/// Text of a fragment of HTML, without its tags.
pub(crate) fn html_text(fragment: &str) -> String {
    let parsed = Html::parse_fragment(fragment);
    let words: Vec<&str> = parsed
        .root_element()
        .text()
        .flat_map(str::split_whitespace)
        .collect();
    words.join(" ")
}

fn read_document(op: &CompiledOperation, body: &str) -> Result<Json, SourceError> {
    match op.transport {
        Transport::Json => serde_json::from_str(body)
            .map_err(|_| source_err(ErrorCode::InvalidPayload, "response is not valid JSON")),
        Transport::NextFlight | Transport::EmbeddedJson => extract_embedded_json(op, body),
        Transport::ProductPage => product_of_page(body),
        Transport::Html | Transport::Vtex => Err(source_err(
            ErrorCode::InternalError,
            "this transport does not read a JSON document",
        )),
    }
}

/// Address of a listing built from the manifest's template.
pub(crate) fn item_url(
    source: &CompiledSource,
    op: &CompiledOperation,
    native_id: &str,
) -> Option<ValidatedUrl> {
    let encoded = utf8_percent_encode(native_id.trim(), PATH_SEGMENT).to_string();
    let path = op.item_url.as_ref()?.replace("{native_id}", &encoded);
    source.base_url.join(&path).ok()
}

fn extract_embedded_json(op: &CompiledOperation, body: &str) -> Result<Json, SourceError> {
    let not_found = || {
        source_err(
            ErrorCode::SelectorDrift,
            "embedded JSON script tag was not found",
        )
    };
    let parse = |text: &str| {
        serde_json::from_str(text.trim()).map_err(|_| {
            source_err(
                ErrorCode::InvalidPayload,
                "embedded script is not valid JSON",
            )
        })
    };
    match &op.script {
        Some(Script::After(marker)) if op.transport == Transport::NextFlight => {
            json_after(&next_flight(body), marker)
        }
        Some(Script::After(marker)) => json_after(body, marker),
        Some(Script::Id(id)) => parse(script_by_id(body, id).ok_or_else(not_found)?),
        Some(Script::Css(selector)) => {
            let document = Html::parse_document(body);
            let script = document.select(selector).next().ok_or_else(not_found)?;
            parse(&script.text().collect::<String>())
        }
        None => Err(source_err(
            ErrorCode::InternalError,
            "compiled plan has no script selector",
        )),
    }
}

/// Extracts a search page. Returns `selector_drift` when zero items are found
/// without structural evidence of an empty page (`AC-05`, `AC-06`).
pub fn extract_search_page(
    source: &CompiledSource,
    op: &CompiledOperation,
    request_url: &ValidatedUrl,
    query: &SourceQuery,
    body: &str,
) -> Result<SourcePage, SourceError> {
    if op.transport == Transport::Vtex {
        let products = vtex::read(body)?;
        if products.is_empty() {
            return Ok(empty_page(op));
        }
        let (listings, rejected) = products.drafts(source, op, request_url, false);
        return finish_search_page(op, query, listings, rejected);
    }
    if op.transport == Transport::Html {
        let document = Html::parse_document(body);
        let Some(Locator::Css(items_selector)) = &op.items else {
            return Err(source_err(
                ErrorCode::InternalError,
                "compiled plan has no items locator",
            ));
        };
        if marked(&op.no_results, &Page::Html(&document)) {
            return Ok(empty_page(op));
        }
        let elements: Vec<ElementRef<'_>> = document.select(items_selector).collect();
        if elements.is_empty() {
            if marked(&op.empty_marker, &Page::Html(&document)) {
                return Ok(empty_page(op));
            }
            if marked(&op.not_shown, &Page::Html(&document)) {
                return Err(not_shown());
            }
            return Err(source_err(
                ErrorCode::SelectorDrift,
                "items selector matched nothing and no empty marker was present",
            ));
        }
        let mut listings = Vec::new();
        let mut rejected = 0u32;
        for element in elements.iter().take(op.max_items) {
            let raw_of = |field: &CompiledField| extract_html_field(element, field);
            match build_draft(source, op, request_url, None, &raw_of) {
                Ok(draft) => listings.push(draft),
                Err(_) => rejected += 1,
            }
        }
        if listings.is_empty() && marked(&op.not_shown, &Page::Html(&document)) {
            return Err(not_shown());
        }
        return finish_search_page(op, query, listings, rejected);
    }
    let document = read_document(op, body)?;
    let Some(Locator::Json(paths)) = &op.items else {
        return Err(source_err(
            ErrorCode::InternalError,
            "compiled plan has no items locator",
        ));
    };
    if marked(&op.no_results, &Page::Json(&document)) {
        return Ok(empty_page(op));
    }
    // A word can lead to a page of another kind, which keeps its products in
    // another place.
    let found = paths.iter().find_map(|path| json_path(&document, path));
    let items = match found {
        Some(Json::Array(items)) => items,
        Some(_) => {
            return Err(source_err(
                ErrorCode::SelectorDrift,
                "items path is not an array",
            ))
        }
        None => {
            if marked(&op.empty_marker, &Page::Json(&document)) {
                return Ok(empty_page(op));
            }
            return Err(source_err(
                ErrorCode::SelectorDrift,
                "items path matched nothing and the payload has no empty marker",
            ));
        }
    };
    if items.is_empty() {
        // A structured empty array at the declared path is explicit evidence.
        return Ok(empty_page(op));
    }
    let mut listings = Vec::new();
    let mut rejected = 0u32;
    for item in items.iter().take(op.max_items) {
        let raw_of = |field: &CompiledField| extract_json_field(item, field);
        match build_draft(source, op, request_url, None, &raw_of) {
            Ok(draft) => listings.push(draft),
            Err(_) => rejected += 1,
        }
    }
    if listings.is_empty() && marked(&op.not_shown, &Page::Json(&document)) {
        return Err(not_shown());
    }
    finish_search_page(op, query, listings, rejected)
}

/// This word is not answered to a reader of pages; the store is well.
fn not_shown() -> SourceError {
    source_err(
        ErrorCode::UnsupportedOperation,
        "the store lists products for these words without showing them in the page",
    )
}

/// The store said it has nothing for these words.
pub fn empty_page(op: &CompiledOperation) -> SourcePage {
    SourcePage {
        listings: Vec::new(),
        next_page: None,
        valid_empty: true,
        total_reported: None,
        extractor_version: op.extractor_version.clone(),
        rejected: 0,
    }
}

enum Page<'a> {
    Html(&'a Html),
    Json(&'a Json),
}

/// Whether the page carries the sign the manifest describes.
fn marked(sign: &Option<Locator>, page: &Page<'_>) -> bool {
    match (sign, page) {
        (Some(Locator::Css(selector)), Page::Html(document)) => {
            document.select(selector).next().is_some()
        }
        (Some(Locator::Says(selector, pattern)), Page::Html(document)) => {
            document.select(selector).any(|element| {
                let words: Vec<&str> = element.text().flat_map(str::split_whitespace).collect();
                pattern.is_match(&words.join(" "))
            })
        }
        (Some(Locator::Json(paths)), Page::Json(document)) => {
            paths.iter().any(|path| json_truthy(document, path))
        }
        (Some(Locator::JsonSays(paths, pattern)), Page::Json(document)) => paths
            .iter()
            .filter_map(|path| json_path(document, path)?.as_str())
            .any(|text| pattern.is_match(text)),
        _ => false,
    }
}

/// Whether a title has one of the words asked, in the singular or not.
fn shares_a_word(title: &str, asked: &[String]) -> bool {
    let title = matching_key(title);
    asked.is_empty() || asked.iter().any(|word| title.contains(word.as_str()))
}

fn finish_search_page(
    op: &CompiledOperation,
    query: &SourceQuery,
    mut listings: Vec<ListingDraft>,
    rejected: u32,
) -> Result<SourcePage, SourceError> {
    if op.require_words && !listings.is_empty() {
        let asked: Vec<String> = terms(&query.text)
            .into_iter()
            .filter(|word| word.chars().count() > 2)
            .map(|word| word.strip_suffix('s').map(str::to_owned).unwrap_or(word))
            .collect();
        listings.retain(|draft| shares_a_word(&draft.title, &asked));
        if listings.is_empty() {
            return Ok(empty_page(op));
        }
    }
    if listings.is_empty() && rejected > 0 {
        return Err(source_err(
            ErrorCode::InvalidListing,
            format!("{rejected} items were returned but none was a valid listing"),
        ));
    }
    let next_page =
        if op.spec.pagination && !listings.is_empty() && query.page < op.spec.max_pages as u32 {
            Some(query.page + 1)
        } else {
            None
        };
    Ok(SourcePage {
        listings,
        next_page,
        valid_empty: false,
        total_reported: None,
        extractor_version: op.extractor_version.clone(),
        rejected,
    })
}

/// Extracts one listing from its page.
pub fn extract_listing(
    source: &CompiledSource,
    op: &CompiledOperation,
    request_url: &ValidatedUrl,
    native_id: &str,
    body: &str,
) -> Result<ListingDraft, SourceError> {
    if op.transport == Transport::Vtex {
        let (mut drafts, _) = vtex::read(body)?.drafts(source, op, request_url, true);
        return match drafts.is_empty() {
            false => Ok(drafts.swap_remove(0)),
            true => Err(source_err(
                ErrorCode::NotFoundConfirmed,
                "the store no longer has this listing",
            )),
        };
    }
    if op.transport == Transport::Html {
        let document = Html::parse_document(body);
        let root = document.root_element();
        let raw_of = |field: &CompiledField| extract_html_field_from(root, field);
        return build_draft(source, op, request_url, Some(native_id), &raw_of).map_err(|reason| {
            source_err(
                ErrorCode::InvalidListing,
                format!("listing page is invalid: {reason}"),
            )
        });
    }
    let document = read_document(op, body)?;
    let raw_of = |field: &CompiledField| extract_json_field(&document, field);
    build_draft(source, op, request_url, Some(native_id), &raw_of).map_err(|reason| {
        source_err(
            ErrorCode::InvalidListing,
            format!("listing page is invalid: {reason}"),
        )
    })
}

fn extract_html_field(element: &ElementRef<'_>, field: &CompiledField) -> Option<String> {
    extract_html_field_from(*element, field)
}

fn extract_html_field_from(element: ElementRef<'_>, field: &CompiledField) -> Option<String> {
    let FieldSource::Css { selector, attr } = &field.source else {
        return None;
    };
    if field.kind == FieldKind::Gallery {
        let photos: Vec<String> = element
            .select(selector)
            .filter_map(|found| match attr {
                Some(attr) => found.value().attr(attr).map(str::to_owned),
                None => Some(found.text().collect::<String>()),
            })
            .map(|text| text.trim().to_owned())
            .collect();
        return (!photos.is_empty()).then(|| photos.join("\n"));
    }
    // The item element itself can carry the field (for example `data-id` on
    // the item node), so it is checked before its descendants.
    let found = if selector.matches(&element) {
        element
    } else {
        element.select(selector).next()?
    };
    match attr {
        Some(attr) => found.value().attr(attr).map(str::to_owned),
        None => Some(found.text().collect::<String>()),
    }
}

fn extract_json_field(value: &Json, field: &CompiledField) -> Option<String> {
    let FieldSource::Json(paths) = &field.source else {
        return None;
    };
    for path in paths {
        let Some(found) = json_path(value, path) else {
            continue;
        };
        match found {
            Json::String(text) => return Some(text.clone()),
            Json::Number(number) => return Some(number.to_string()),
            Json::Bool(flag) => return Some(flag.to_string()),
            Json::Null => continue,
            Json::Array(items) if field.kind == FieldKind::Gallery => {
                let photos: Vec<&str> = items.iter().filter_map(Json::as_str).collect();
                return (!photos.is_empty()).then(|| photos.join("\n"));
            }
            // The next path may be the one that leads to the value itself.
            _ => continue,
        }
    }
    None
}

fn json_path<'a>(root: &'a Json, path: &[String]) -> Option<&'a Json> {
    let mut current = root;
    for segment in path {
        current = match current {
            Json::Object(fields) => fields.get(segment)?,
            Json::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn json_truthy(root: &Json, path: &[String]) -> bool {
    match json_path(root, path) {
        Some(Json::Bool(flag)) => *flag,
        Some(Json::String(text)) => !text.trim().is_empty(),
        Some(Json::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Json::Array(items)) => !items.is_empty(),
        _ => false,
    }
}

/// Builds a validated draft from raw field strings. `Err(reason)` means the
/// item was rejected individually (missing identity/origin/title, unsafe URL).
fn build_draft(
    source: &CompiledSource,
    op: &CompiledOperation,
    request_url: &ValidatedUrl,
    native_id_hint: Option<&str>,
    raw_of: &dyn Fn(&CompiledField) -> Option<String>,
) -> Result<ListingDraft, String> {
    let mut native_id: Option<String> = native_id_hint.map(str::to_owned);
    let mut title: Option<String> = None;
    let mut description: Option<String> = None;
    let mut url: Option<ValidatedUrl> = None;
    let mut image_url: Option<ValidatedUrl> = None;
    let mut gallery: Vec<ValidatedUrl> = Vec::new();
    let mut previous_price: Option<Money> = None;
    let mut card_price: Option<Money> = None;
    let mut only_pix = false;
    let mut shipping: Option<Shipping> = None;
    let mut price: Option<Money> = None;
    let mut price_kind = PriceKind::Unknown;
    let mut installments: Option<Installments> = None;
    let mut condition = source.condition;
    let mut condition_raw: Option<String> = None;
    let mut availability = Availability::Unknown;
    let mut availability_raw: Option<String> = None;
    let mut published_at: Option<OffsetDateTime> = None;
    let mut city: Option<String> = None;
    let mut state: Option<String> = None;
    let mut seller: Option<String> = None;
    let mut category: Option<String> = None;
    let mut variant_key: Option<String> = None;
    let mut gtin: Option<String> = None;
    let mut attributes = BTreeMap::new();
    let mut provenance = Vec::new();

    for field in &op.fields {
        let label = field.kind.label();
        let Some(raw) = raw_of(field) else {
            if field.required && rejects_when_missing(&field.kind) {
                return Err(format!("required field '{label}' is missing"));
            }
            continue;
        };
        if raw.trim().is_empty() {
            if field.required && rejects_when_missing(&field.kind) {
                return Err(format!("required field '{label}' is empty"));
            }
            continue;
        }
        let method = op.transport.method();
        provenance.push(FieldProvenance {
            field: label.clone(),
            method: method.to_owned(),
            extractor_version: op.extractor_version.clone(),
            path: Some(field.path.clone()),
            raw: Some(truncate_chars(&raw, 120)),
        });
        if field.kind == FieldKind::Gallery {
            // One photo per line; a photo that cannot be read, or on a host
            // the manifest does not allow, is dropped by itself.
            gallery = raw
                .lines()
                .filter_map(
                    |line| match apply_pipeline(line, &field.transforms, request_url) {
                        Ok(ExtractedValue::Url(parsed)) => Some(parsed),
                        Ok(ExtractedValue::Text(text)) => ValidatedUrl::parse(&text).ok(),
                        _ => None,
                    },
                )
                .filter(|url| url.host().is_some_and(|h| source.image_host_allowed(&h)))
                .collect();
            continue;
        }
        let value = match apply_pipeline(&raw, &field.transforms, request_url) {
            Ok(value) => value,
            Err(_) => {
                // A price that cannot be read stays unknown; other optional
                // fields stay absent. A required identity field rejects.
                if field.required && rejects_when_missing(&field.kind) {
                    return Err(format!("required field '{label}' could not be parsed"));
                }
                continue;
            }
        };
        match &field.kind {
            FieldKind::NativeId => {
                if let ExtractedValue::Text(text) = value {
                    native_id = Some(text);
                }
            }
            FieldKind::Title => {
                if let ExtractedValue::Text(text) = value {
                    title = Some(text);
                }
            }
            FieldKind::Description => {
                if let ExtractedValue::Text(text) = value {
                    description = Some(text);
                }
            }
            FieldKind::Url => match value {
                ExtractedValue::Url(parsed) => url = Some(parsed),
                ExtractedValue::Text(text) => {
                    if let Ok(parsed) = ValidatedUrl::parse(&text) {
                        url = Some(parsed);
                    } else if field.required {
                        return Err("url field is not a valid http(s) URL".into());
                    }
                }
                _ => {}
            },
            FieldKind::Image => {
                let parsed = match value {
                    ExtractedValue::Url(parsed) => Some(parsed),
                    ExtractedValue::Text(text) => ValidatedUrl::parse(&text).ok(),
                    _ => None,
                };
                if let Some(parsed) = parsed {
                    // Only images on hosts allowed by the manifest are kept;
                    // anything else is dropped rather than fetched.
                    if parsed.host().is_some_and(|h| source.image_host_allowed(&h)) {
                        image_url = Some(parsed);
                    }
                }
            }
            FieldKind::Price => {
                // Zero is how shops write "no price": it stays unknown.
                if let ExtractedValue::Money(money) = value {
                    if money.minor_units() > 0 {
                        price = Some(money);
                        price_kind = op.price_kind;
                    }
                }
            }
            FieldKind::CardPrice => {
                if let ExtractedValue::Money(money) = value {
                    card_price = Some(money);
                }
            }
            FieldKind::Pix => {
                only_pix = matches!(value, ExtractedValue::Text(text) if !text.trim().is_empty());
            }
            FieldKind::PreviousPrice => {
                if let ExtractedValue::Money(money) = value {
                    previous_price = Some(money);
                }
            }
            FieldKind::Shipping => {
                if let ExtractedValue::Text(text) = value {
                    shipping = Shipping::from_raw_label(&text);
                }
            }
            // Handled above: it is the only field with several values.
            FieldKind::Gallery => {}
            FieldKind::Installments => {
                if let ExtractedValue::Installments(value) = value {
                    installments = Some(value);
                }
            }
            FieldKind::Condition => {
                let raw_trimmed = truncate_chars(&raw, 60);
                condition_raw = (!raw_trimmed.is_empty()).then_some(raw_trimmed);
                let stated = match value {
                    ExtractedValue::Condition(c) => c,
                    ExtractedValue::Text(text) => crate::transforms::parse_condition(&text),
                    _ => Condition::Unknown,
                };
                if stated != Condition::Unknown {
                    condition = stated;
                }
            }
            FieldKind::Availability => {
                let raw_trimmed = truncate_chars(&raw, 60);
                availability_raw = (!raw_trimmed.is_empty()).then_some(raw_trimmed);
                availability = match value {
                    ExtractedValue::Availability(a) => a,
                    ExtractedValue::Text(text) => crate::transforms::parse_availability(&text),
                    _ => Availability::Unknown,
                };
            }
            FieldKind::PublishedAt => {
                published_at = match value {
                    ExtractedValue::Date(date) => Some(date),
                    ExtractedValue::Text(text) => OffsetDateTime::parse(text.trim(), &Rfc3339).ok(),
                    _ => None,
                };
            }
            FieldKind::City => set_text(&value, &mut city),
            FieldKind::State => set_text(&value, &mut state),
            FieldKind::Seller => set_text(&value, &mut seller),
            FieldKind::Category => set_text(&value, &mut category),
            FieldKind::Variant => set_text(&value, &mut variant_key),
            FieldKind::Gtin => set_text(&value, &mut gtin),
            FieldKind::Attribute(name) => {
                if let ExtractedValue::Text(text) = value {
                    if !text.trim().is_empty() {
                        attributes.insert(name.clone(), text.trim().to_owned());
                    }
                }
            }
        }
    }

    let native_id = native_id.ok_or("listing has no native id")?;
    let title = title.ok_or("listing has no title")?;

    // URL: extracted, otherwise built from the manifest template.
    if url.is_none() && op.item_url.is_some() {
        url = Some(item_url(source, op, &native_id).ok_or("item URL template cannot be resolved")?);
    }
    let url = url.ok_or("listing has no URL")?;
    if !url
        .host()
        .is_some_and(|h| source.descriptor.host_allowed(&h))
    {
        return Err("listing URL host is outside the declared domains".into());
    }
    provenance.push(FieldProvenance {
        field: "url".into(),
        method: op.transport.method().into(),
        extractor_version: op.extractor_version.clone(),
        path: op.item_url.clone(),
        raw: None,
    });

    let location = {
        let loc = Location {
            city,
            state,
            country: None,
            postal_code: None,
        };
        (!loc.is_empty()).then_some(loc)
    };
    // A price for Pix is never told as the price of every payment.
    if let Some(now) = &price {
        let by_card_is_more = card_price.is_some_and(|by_card| {
            by_card.currency() == now.currency() && by_card.minor_units() > now.minor_units()
        });
        if only_pix || by_card_is_more {
            price_kind = PriceKind::Pix;
        }
    }
    // A price "before" that is not above the current one is not a reduction.
    let previous_price = previous_price.filter(|before| {
        price
            .as_ref()
            .is_some_and(|now| before.minor_units() > now.minor_units())
    });
    let draft = ListingDraft {
        native_id,
        title,
        url,
        price,
        price_kind,
        previous_price,
        shipping,
        installments,
        condition,
        condition_raw,
        availability,
        availability_raw,
        description,
        image_url,
        gallery,
        seller: seller.map(|name| Seller {
            name: Some(name),
            public_id: None,
        }),
        location,
        category,
        published_at,
        attributes,
        variant_key,
        gtin,
        provenance,
    };
    draft.validated().map_err(|e| e.message)
}

fn set_text(value: &ExtractedValue, slot: &mut Option<String>) {
    if let ExtractedValue::Text(text) = value {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            *slot = Some(trimmed.to_owned());
        }
    }
}

/// Whether an absent/required value rejects the whole item. Price, condition
/// and availability never reject a listing whose identity is valid.
fn rejects_when_missing(kind: &FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::NativeId | FieldKind::Title | FieldKind::Url | FieldKind::Description
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use shopper_domain::search::{LocationFilter, SortOrder};
    use shopper_domain::source::OperationName;

    const HTML_MANIFEST: &str = r#"
schema_version: 1
id: loja-exemplo
name: Loja Exemplo
version: 0.1.0
type: retail
domains: ["example.invalid"]
policy:
  access_basis: public_html
  enabled: true
operations:
  search:
    transport: http_html
    supports:
      filters: [text, price_max, condition]
      orders: [relevance, price_asc]
      currencies: [BRL]
      pagination: true
      max_pages: 2
    request:
      path: /busca
      query:
        q: { from: query.text }
        page: { from: cursor.page }
    items: { css: ".offer" }
    empty_marker: { css: ".no-results" }
    item_url: "/item/{native_id}"
    fields:
      native_id: { css: "[data-id]", attr: "data-id", required: true }
      title: { css: ".name", required: true }
      url: { css: "a.details", attr: href, transform: absolute_url }
      price:
        css: ".price"
        transform: [{ type: money, locale: pt-BR, currency: BRL }]
      installments:
        css: ".installments"
        transform: { type: installments, locale: pt-BR, currency: BRL }
      image: { css: "img.thumb", attr: src, transform: absolute_url }
      gallery: { css: "img.more", attr: src, transform: absolute_url }
      shipping: { css: ".delivery", transform: trim }
      previous_price:
        css: ".was"
        transform: { type: money, locale: pt-BR, currency: BRL }
      condition: { css: ".condition", transform: condition }
      description: { css: ".desc", transform: [trim, decode_html] }
      city: { css: ".city" }
      state: { css: ".state" }
  get_listing:
    transport: http_html
    request:
      path: "/item/{native_id}"
    fields:
      title: { css: "h1", required: true }
      url: { css: "link[rel=canonical]", attr: href, transform: absolute_url }
      price:
        css: ".price"
        transform: [{ type: money, locale: pt-BR, currency: BRL }]
      condition: { css: ".condition", transform: condition }
      description: { css: ".desc", transform: [trim, decode_html] }
"#;

    const PATH_SEARCH_MANIFEST: &str = r#"
schema_version: 1
id: busca-caminho
name: Busca por caminho
version: 0.1.0
type: retail
domains: ["www.example.invalid"]
policy:
  access_basis: public_html
  enabled: true
  max_concurrent: 1
  min_interval_ms: 50
  cache_ttl_seconds: 60
  detail_cache_ttl_seconds: 60
  request_timeout_ms: 2000
  max_body_bytes: 100000
operations:
  search:
    transport: http_html
    auth: none
    supports: { filters: [text], currencies: [BRL], pagination: true, max_pages: 2 }
    request:
      method: GET
      path: "/busca/{query}"
      query:
        page: { from: query.page }
    items: { css: ".offer" }
    item_url: "/item/{native_id}"
    fields:
      native_id: { css: ".offer", attr: "data-id", required: true }
      title: { css: ".name", required: true }
  get_listing:
    transport: http_html
    auth: none
    supports: { currencies: [BRL] }
    request:
      method: GET
      path: "/item/{native_id}"
    fields:
      title: { css: "h1", required: true }
      url: { css: "link[rel=canonical]", attr: href, transform: absolute_url }
"#;

    fn compiled() -> CompiledSource {
        crate::load_manifest_str(HTML_MANIFEST).unwrap()
    }

    #[test]
    fn builds_search_requests_with_a_query_path_placeholder() {
        let source = crate::load_manifest_str(PATH_SEARCH_MANIFEST).unwrap();
        let op = source.operation(OperationName::Search).unwrap();
        let url = build_search_request(&source, op, &query("snes original", 2)).unwrap();
        assert_eq!(
            url.as_str(),
            "https://www.example.invalid/busca/snes%20original?page=2"
        );
        let mut blank = query("   ", 1);
        blank.text = "   ".into();
        let err = build_search_request(&source, op, &blank).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn rejects_extra_search_path_placeholders() {
        let broken = PATH_SEARCH_MANIFEST.replace(
            "path: \"/busca/{query}\"",
            "path: \"/busca/{query}/{other}\"",
        );
        assert!(crate::load_manifest_str(&broken).is_err());
        let twice = PATH_SEARCH_MANIFEST.replace(
            "path: \"/busca/{query}\"",
            "path: \"/busca/{query}/{query}\"",
        );
        assert!(crate::load_manifest_str(&twice).is_err());
    }

    fn query(text: &str, page: u32) -> SourceQuery {
        SourceQuery {
            text: text.into(),
            page,
            min_price: None,
            max_price: Some(
                Money::new(shopper_domain::Currency::parse("BRL").unwrap(), 25_000).unwrap(),
            ),
            condition: Some(Condition::Used),
            category: None,
            location: Some(LocationFilter {
                city: Some("Rio de Janeiro".into()),
                ..Default::default()
            }),
            order: SortOrder::Relevance,
            limit: 25,
        }
    }

    const PAGE: &str = r#"
    <html><body>
      <div class="offer" data-id="snes-1">
        <a class="details" href="/item/snes-1"><span class="name">SNES Original &amp; caixa</span></a>
        <span class="price">R$ 1.099,90</span>
        <span class="installments">10x de R$ 109,99</span>
        <span class="was">R$ 1.299,90</span>
        <span class="delivery">Frete grátis</span>
        <img class="thumb" src="/img/snes.jpg">
        <img class="more" src="/img/snes-2.jpg"><img class="more" src="https://other.invalid/x.jpg">
        <span class="condition">Usado</span>
        <p class="desc">  Console &amp; dois controles  </p>
        <span class="city">Rio de Janeiro</span><span class="state">RJ</span>
      </div>
      <div class="offer" data-id="snes-sem-preco">
        <a class="details" href="https://example.invalid/item/snes-sem-preco"><span class="name">SNES sem preço</span></a>
        <span class="condition">Para peças</span>
      </div>
    </body></html>
    "#;

    #[test]
    fn builds_requests_from_closed_bindings() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let url = build_search_request(&source, op, &query("snes original", 2)).unwrap();
        assert_eq!(
            url.as_str(),
            "https://example.invalid/busca?page=2&q=snes%20original"
        );
        let detail = source.operation(OperationName::GetListing).unwrap();
        let listing = build_listing_request(&source, detail, "snes 1/2").unwrap();
        assert_eq!(
            listing.as_str(),
            "https://example.invalid/item/snes%201%2F2"
        );
        assert_eq!(
            resolve_native_from_url(
                &source,
                &ValidatedUrl::parse("https://example.invalid/item/snes%201%2F2").unwrap()
            )
            .unwrap()
            .native_id,
            "snes 1/2"
        );
        assert!(resolve_native_from_url(
            &source,
            &ValidatedUrl::parse("https://other.invalid/item/1").unwrap()
        )
        .is_none());
    }

    #[test]
    fn extracts_items_with_money_installments_and_provenance() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        let page = extract_search_page(&source, op, &request, &query("snes", 1), PAGE).unwrap();
        assert_eq!(page.listings.len(), 2);
        assert_eq!(page.rejected, 0);
        assert_eq!(page.next_page, Some(2));
        assert_eq!(page.extractor_version, "loja-exemplo@0.1.0");

        let first = &page.listings[0];
        assert_eq!(first.native_id, "snes-1");
        assert_eq!(first.title, "SNES Original & caixa");
        assert_eq!(first.url.as_str(), "https://example.invalid/item/snes-1");
        let price = first.price.as_ref().unwrap();
        assert_eq!(price.minor_units(), 109_990);
        assert_eq!(first.price_kind, PriceKind::Fixed);
        let installments = first.installments.as_ref().unwrap();
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 10_999);
        assert_eq!(
            first.previous_price.as_ref().unwrap().minor_units(),
            129_990
        );
        assert!(first.shipping.as_ref().unwrap().free);
        // The photo on a host the manifest does not allow is dropped.
        assert_eq!(first.gallery.len(), 1);
        assert_eq!(first.condition, Condition::Used);
        assert_eq!(
            first.description.as_deref(),
            Some("Console & dois controles")
        );
        assert_eq!(
            first.image_url.as_ref().unwrap().as_str(),
            "https://example.invalid/img/snes.jpg"
        );
        let location = first.location.as_ref().unwrap();
        assert_eq!(location.city.as_deref(), Some("Rio de Janeiro"));
        assert_eq!(location.state.as_deref(), Some("RJ"));
        assert!(first
            .provenance
            .iter()
            .any(|p| p.field == "price" && p.method == "css"));

        // The second listing has no price: it stays valid with price unknown.
        let second = &page.listings[1];
        assert!(second.price.is_none());
        assert!(second.previous_price.is_none());
        assert!(second.shipping.is_none());
        assert_eq!(second.price_kind, PriceKind::Unknown);
        assert_eq!(second.condition, Condition::ForParts);
    }

    #[test]
    fn missing_selector_without_empty_marker_is_drift() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        let err = extract_search_page(
            &source,
            op,
            &request,
            &query("snes", 1),
            "<html><body><div class=\"layout-changed\">nada</div></body></html>",
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::SelectorDrift);
    }

    #[test]
    fn empty_marker_confirms_zero_results() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        let page = extract_search_page(
            &source,
            op,
            &request,
            &query("snes", 1),
            "<html><body><p class=\"no-results\">Nenhum anúncio encontrado</p></body></html>",
        )
        .unwrap();
        assert!(page.valid_empty);
        assert!(page.listings.is_empty());
        assert_eq!(page.next_page, None);
    }

    #[test]
    fn items_without_identity_are_rejected_and_not_counted() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        // One item has no data-id, the other is fine.
        let body = r#"
          <div class="offer"><span class="name">Sem id</span></div>
          <div class="offer" data-id="ok"><span class="name">Com id</span></div>
        "#;
        let page = extract_search_page(&source, op, &request, &query("snes", 1), body).unwrap();
        assert_eq!(page.listings.len(), 1);
        assert_eq!(page.rejected, 1);
        assert_eq!(page.listings[0].native_id, "ok");

        // Only invalid items -> typed invalid_listing error, never empty success.
        let body = r#"<div class="offer"><span class="name">Sem id</span></div>"#;
        let err = extract_search_page(&source, op, &request, &query("snes", 1), body).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidListing);
    }

    #[test]
    fn unsafe_listing_urls_are_rejected() {
        let source = compiled();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        let body = r#"
          <div class="offer" data-id="evil">
            <a class="details" href="https://evil.invalid/item/1"><span class="name">Fora do domínio</span></a>
          </div>
        "#;
        let err = extract_search_page(&source, op, &request, &query("snes", 1), body).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidListing);
    }

    #[test]
    fn extracts_a_detail_page() {
        let source = compiled();
        let op = source.operation(OperationName::GetListing).unwrap();
        let request = build_listing_request(&source, op, "snes-1").unwrap();
        let body = r#"
        <html><head><link rel="canonical" href="/item/snes-1"></head><body>
          <h1>SNES Original</h1>
          <span class="price">R$ 1.099,90</span>
          <span class="condition">Usado</span>
          <p class="desc">Descrição &amp; detalhes</p>
        </body></html>"#;
        let draft = extract_listing(&source, op, &request, "snes-1", body).unwrap();
        assert_eq!(draft.native_id, "snes-1");
        assert_eq!(draft.title, "SNES Original");
        assert_eq!(draft.price.as_ref().unwrap().minor_units(), 109_990);
        assert_eq!(draft.description.as_deref(), Some("Descrição & detalhes"));
    }

    #[test]
    fn json_pages_and_details_extract_and_detect_empty_evidence() {
        let manifest = r#"
schema_version: 1
id: classificados-exemplo
name: Classificados Exemplo
version: 1.0.0
type: classifieds
domains: ["example.invalid"]
policy:
  access_basis: public_html
  enabled: true
operations:
  search:
    transport: http_json
    request:
      path: /api/search
      query:
        q: { from: query.text }
        page: { from: query.page }
    items: { json: "data.results" }
    fields:
      native_id: { json: "id", required: true }
      title: { json: "title", required: true }
      url: { json: "permalink", transform: absolute_url }
      price: { json: "price", transform: { type: money, locale: pt-BR, currency: BRL } }
      condition: { json: "condition", transform: condition }
      city: { json: "location.city" }
  get_listing:
    transport: http_json
    request:
      path: "/api/items/{native_id}"
    fields:
      title: { json: "title", required: true }
      url: { json: "permalink", transform: absolute_url }
      price: { json: "price", transform: { type: money, locale: pt-BR, currency: BRL } }
      seller: { json: "seller.name" }
"#;
        let source = crate::load_manifest_str(manifest).unwrap();
        let op = source.operation(OperationName::Search).unwrap();
        let request = build_search_request(&source, op, &query("snes", 1)).unwrap();
        let page = extract_search_page(
            &source,
            op,
            &request,
            &query("snes", 1),
            r#"{"data":{"results":[{"id":"42","title":"Console","permalink":"/p/42","price":"R$ 900,00","condition":"Usado","location":{"city":"Niterói"}}]}}"#,
        )
        .unwrap();
        assert_eq!(page.listings.len(), 1);
        assert_eq!(
            page.listings[0].price.as_ref().unwrap().minor_units(),
            90_000
        );
        assert_eq!(
            page.listings[0].location.as_ref().unwrap().city.as_deref(),
            Some("Niterói")
        );

        // Empty array at declared path is explicit JSON evidence.
        let empty = extract_search_page(
            &source,
            op,
            &request,
            &query("snes", 1),
            r#"{"data":{"results":[]}}"#,
        )
        .unwrap();
        assert!(empty.valid_empty);
        // Missing path is drift.
        let drift =
            extract_search_page(&source, op, &request, &query("snes", 1), r#"{"other":[]}"#)
                .unwrap_err();
        assert_eq!(drift.code, ErrorCode::SelectorDrift);
        // Invalid payload is typed.
        let bad =
            extract_search_page(&source, op, &request, &query("snes", 1), "not json").unwrap_err();
        assert_eq!(bad.code, ErrorCode::InvalidPayload);

        let detail = source.operation(OperationName::GetListing).unwrap();
        let req = build_listing_request(&source, detail, "42").unwrap();
        let draft = extract_listing(
            &source,
            detail,
            &req,
            "42",
            r#"{"title":"Console","permalink":"/p/42","price":"R$ 900,00","seller":{"name":"Ana"}}"#,
        )
        .unwrap();
        assert_eq!(draft.native_id, "42");
        assert_eq!(draft.seller.unwrap().name.as_deref(), Some("Ana"));
    }
}
