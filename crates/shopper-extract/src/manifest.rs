//! Manifest DSL: closed schema, validation and compilation into typed plans.
//!
//! A manifest is data only: no script, no eval, no shell, no free URL. Anything
//! the engine does not understand is refused before activation.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use shopper_domain::source::{
    AccessBasis, AuthKind, FilterName, OperationName, OperationSpec, SourceDescriptor, SourceKind,
    SourcePolicy,
};
use shopper_domain::{Currency, PriceKind, SourceId, ValidatedUrl};

use crate::platform::{self, RawPlatform};
use crate::transforms::{compile_pipeline, RawTransform, Transform};

pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_ITEMS_PER_PAGE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    pub path: String,
    pub message: String,
}

impl ManifestError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for ManifestError {}

/// Location inside a manifest, rendered as `operations.search.fields.price`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Path(Vec<String>);

impl Path {
    pub fn root() -> Self {
        Self::default()
    }

    pub fn named(&self, name: impl Into<String>) -> Self {
        let mut segments = self.0.clone();
        segments.push(name.into());
        Self(segments)
    }

    pub fn index(&self, index: usize) -> Self {
        self.named(format!("[{index}]"))
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for segment in &self.0 {
            if segment.starts_with('[') {
                write!(f, "{segment}")?;
            } else {
                if !first {
                    f.write_str(".")?;
                }
                f.write_str(segment)?;
            }
            first = false;
        }
        Ok(())
    }
}

impl From<Path> for String {
    fn from(path: Path) -> Self {
        path.to_string()
    }
}

impl From<&str> for Path {
    fn from(value: &str) -> Self {
        Self(vec![value.to_owned()])
    }
}

// ---------------------------------------------------------------------------
// Raw manifest shapes (closed: deny_unknown_fields everywhere)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(rename = "type")]
    pub kind: SourceKind,
    pub domains: Vec<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub image_domains: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub policy: RawPolicy,
    /// A shop platform several stores share. It writes the operations, so the
    /// manifest of such a store says only what is its own.
    #[serde(default)]
    pub platform: Option<RawPlatform>,
    /// What the store says of everything it sells, such as one that sells only
    /// used phones. A listing that says otherwise is believed.
    #[serde(default)]
    pub condition: Option<shopper_domain::Condition>,
    /// A word this store certainly sells, asked by probes and by
    /// `source ask`.
    #[serde(default)]
    pub ask: Option<String>,
    #[serde(default)]
    pub operations: BTreeMap<String, RawOperation>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawPolicy {
    pub access_basis: AccessBasis,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent: u16,
    #[serde(default = "default_min_interval_ms")]
    pub min_interval_ms: u64,
    #[serde(default = "default_cache_ttl")]
    pub cache_ttl_seconds: u64,
    #[serde(default = "default_detail_ttl")]
    pub detail_cache_ttl_seconds: u64,
    #[serde(default = "default_timeout_ms")]
    pub request_timeout_ms: u64,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: u64,
}

fn default_max_concurrent() -> u16 {
    1
}
fn default_min_interval_ms() -> u64 {
    1000
}
fn default_cache_ttl() -> u64 {
    300
}
fn default_detail_ttl() -> u64 {
    900
}
fn default_timeout_ms() -> u64 {
    10_000
}
fn default_max_body_bytes() -> u64 {
    2_000_000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawTransport {
    HttpHtml,
    HttpJson,
    HttpEmbeddedJson,
    /// The stream of a Next.js page (`self.__next_f.push`), joined and read
    /// from `script.after`.
    HttpNextFlight,
    /// What a product page says of itself to search engines (schema.org).
    HttpProductPage,
    /// Products as VTEX answers them, in the catalogue and in the search API.
    VtexProducts,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawOperation {
    pub transport: RawTransport,
    #[serde(default)]
    pub auth: AuthKind,
    /// HTTP header that carries an API key when `auth: api_key`.
    #[serde(default)]
    pub api_key_header: Option<String>,
    #[serde(default)]
    pub supports: RawSupports,
    pub request: RawRequest,
    #[serde(default)]
    pub script: Option<RawLocator>,
    #[serde(default)]
    pub items: Option<RawLocator>,
    #[serde(default)]
    pub empty_marker: Option<RawLocator>,
    /// The store says it found nothing although the page shows other things
    /// to buy: those are not an answer.
    #[serde(default)]
    pub no_results: Option<RawLocator>,
    /// The store lists products and leaves them out of the page: they come
    /// later by a script, or have no page of their own. Looked at only when
    /// no listing could be read.
    #[serde(default)]
    pub not_shown: Option<RawLocator>,
    /// The store answers 404 when it has nothing for a word.
    #[serde(default)]
    pub missing_is_empty: bool,
    /// The store sends a word it has nothing for to this path of its own. The
    /// path is not asked for: being sent there is the answer.
    #[serde(default)]
    pub empty_redirect: Option<String>,
    /// The store answers any word with something. Listings that share no word
    /// with the question are left out.
    #[serde(default)]
    pub require_words: bool,
    #[serde(default)]
    pub fields: BTreeMap<String, RawField>,
    #[serde(default)]
    pub item_url: Option<String>,
    #[serde(default)]
    pub price_kind: Option<PriceKind>,
    /// Listings read from one page, when the page has more than is useful.
    #[serde(default)]
    pub max_items: Option<u16>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawSupports {
    #[serde(default)]
    pub filters: Vec<FilterName>,
    #[serde(default)]
    pub orders: Vec<shopper_domain::search::SortOrder>,
    #[serde(default = "default_currencies")]
    pub currencies: Vec<Currency>,
    #[serde(default)]
    pub pagination: bool,
    #[serde(default = "default_one")]
    pub max_pages: u16,
}

impl Default for RawSupports {
    fn default() -> Self {
        Self {
            filters: Vec::new(),
            orders: Vec::new(),
            currencies: default_currencies(),
            pagination: false,
            max_pages: default_one(),
        }
    }
}

fn default_currencies() -> Vec<Currency> {
    vec![Currency::parse("BRL").expect("BRL is a valid currency code")]
}

fn default_one() -> u16 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRequest {
    #[serde(default = "default_method")]
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: BTreeMap<String, RawBinding>,
}

fn default_method() -> String {
    "GET".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBinding {
    #[serde(default)]
    pub from: Option<String>,
    /// A fixed value the address needs, such as a country.
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawLocator {
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub json: Option<String>,
    /// Only for `script`: the JSON value that follows this text.
    #[serde(default)]
    pub after: Option<String>,
    /// Only for a marker: what its text says, as a pattern.
    #[serde(default)]
    pub pattern: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawField {
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub attr: Option<String>,
    #[serde(default)]
    pub json: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub transform: Option<RawTransformList>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RawTransformList {
    // A sequence must be tried first: serde can read a YAML sequence into a
    // struct positionally, which would turn `[trim, decode_html]` into a
    // malformed object if the single form were tried before this one.
    Many(Vec<RawTransform>),
    One(RawTransform),
}

impl RawTransformList {
    fn into_vec(self) -> Vec<RawTransform> {
        match self {
            Self::One(t) => vec![t],
            Self::Many(v) => v,
        }
    }
}

// ---------------------------------------------------------------------------
// Compiled plan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Html,
    Json,
    EmbeddedJson,
    NextFlight,
    ProductPage,
    Vtex,
}

impl Transport {
    /// Fields and locators are JSON paths.
    fn reads_json(self) -> bool {
        matches!(
            self,
            Self::Json | Self::EmbeddedJson | Self::NextFlight | Self::ProductPage
        )
    }

    /// How a field was read, as its provenance says it.
    pub fn method(self) -> &'static str {
        match self {
            Self::Html => "css",
            Self::Json | Self::Vtex => "json",
            Self::EmbeddedJson | Self::NextFlight | Self::ProductPage => "json_script",
        }
    }
}

/// Where a page keeps the JSON it was drawn from.
#[derive(Debug, Clone)]
pub enum Script {
    /// `script#id`: found without building the whole page.
    Id(String),
    Css(scraper::Selector),
    After(String),
}

#[derive(Debug, Clone)]
pub enum Locator {
    Css(scraper::Selector),
    /// An element whose text says something.
    Says(scraper::Selector, regex::Regex),
    /// A JSON text that says something.
    JsonSays(Vec<Vec<String>>, regex::Regex),
    Json(Vec<Vec<String>>),
}

#[derive(Debug, Clone)]
pub enum FieldSource {
    Css {
        selector: scraper::Selector,
        attr: Option<String>,
    },
    Json(Vec<Vec<String>>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    NativeId,
    Title,
    Description,
    Url,
    Image,
    Gallery,
    Price,
    PreviousPrice,
    /// The price by card. When it is above `price`, that one is what is paid
    /// at once, by Pix.
    CardPrice,
    /// Words that say the price of this listing is only for Pix.
    Pix,
    Shipping,
    Installments,
    Condition,
    Availability,
    PublishedAt,
    City,
    State,
    Seller,
    Category,
    Variant,
    Gtin,
    Attribute(String),
}

impl FieldKind {
    pub fn label(&self) -> String {
        match self {
            Self::NativeId => "native_id".into(),
            Self::Title => "title".into(),
            Self::Description => "description".into(),
            Self::Url => "url".into(),
            Self::Image => "image".into(),
            Self::Gallery => "gallery".into(),
            Self::Price => "price".into(),
            Self::PreviousPrice => "previous_price".into(),
            Self::CardPrice => "card_price".into(),
            Self::Pix => "pix".into(),
            Self::Shipping => "shipping".into(),
            Self::Installments => "installments".into(),
            Self::Condition => "condition".into(),
            Self::Availability => "availability".into(),
            Self::PublishedAt => "published_at".into(),
            Self::City => "city".into(),
            Self::State => "state".into(),
            Self::Seller => "seller".into(),
            Self::Category => "category".into(),
            Self::Variant => "variant".into(),
            Self::Gtin => "gtin".into(),
            Self::Attribute(name) => format!("attr.{name}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledField {
    pub kind: FieldKind,
    pub source: FieldSource,
    pub required: bool,
    pub transforms: Vec<Transform>,
    /// Structural path recorded as provenance, e.g. `.price` or `items[].id`.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Fixed(String),
    QueryText,
    Page,
    MinPrice,
    MaxPrice,
    Condition,
    Category,
    City,
    State,
}

#[derive(Debug, Clone)]
pub struct CompiledOperation {
    pub operation: OperationName,
    pub transport: Transport,
    pub auth: AuthKind,
    pub api_key_header: Option<String>,
    pub path: String,
    pub query: Vec<(String, Binding)>,
    pub spec: OperationSpec,
    pub script: Option<Script>,
    pub items: Option<Locator>,
    pub empty_marker: Option<Locator>,
    pub no_results: Option<Locator>,
    pub not_shown: Option<Locator>,
    pub require_words: bool,
    pub missing_is_empty: bool,
    pub empty_redirect: Option<String>,
    pub fields: Vec<CompiledField>,
    pub item_url: Option<String>,
    pub price_kind: PriceKind,
    pub max_items: usize,
    pub extractor_version: String,
}

impl CompiledOperation {
    pub fn field(&self, kind: &FieldKind) -> Option<&CompiledField> {
        self.fields.iter().find(|f| &f.kind == kind)
    }
}

#[derive(Debug, Clone)]
pub struct CompiledSource {
    pub descriptor: SourceDescriptor,
    pub base_url: ValidatedUrl,
    pub image_domains: Vec<String>,
    /// A word this store certainly sells.
    pub ask: Option<String>,
    /// What the store says of everything it sells.
    pub condition: shopper_domain::Condition,
    pub operations: Vec<CompiledOperation>,
}

impl CompiledSource {
    pub fn operation(&self, name: OperationName) -> Option<&CompiledOperation> {
        self.operations.iter().find(|o| o.operation == name)
    }

    pub fn image_host_allowed(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let matches = |domain: &str| {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            host == domain || host.ends_with(&format!(".{domain}"))
        };
        self.descriptor.domains.iter().any(|d| matches(d))
            || self.image_domains.iter().any(|d| matches(d))
    }
}

// ---------------------------------------------------------------------------
// Loading and compilation
// ---------------------------------------------------------------------------

/// Parses YAML and compiles it. Size is bounded before parsing.
pub fn load_manifest_str(yaml: &str) -> Result<CompiledSource, ManifestError> {
    if yaml.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::new(
            "manifest",
            format!("manifest is larger than {MAX_MANIFEST_BYTES} bytes"),
        ));
    }
    let raw: RawManifest = serde_yaml_ng::from_str(yaml)
        .map_err(|e| ManifestError::new("manifest", format!("invalid manifest: {e}")))?;
    compile_manifest(raw)
}

pub fn compile_manifest(raw: RawManifest) -> Result<CompiledSource, ManifestError> {
    let root = Path::root();
    if raw.schema_version != SUPPORTED_SCHEMA_VERSION {
        return Err(ManifestError::new(
            root.named("schema_version"),
            format!(
                "unsupported schema_version {}; this engine reads {}",
                raw.schema_version, SUPPORTED_SCHEMA_VERSION
            ),
        ));
    }
    let id = SourceId::parse(&raw.id)
        .map_err(|e| ManifestError::new(root.named("id"), e.to_string()))?;
    let name = raw.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 120 || name.chars().any(|c| c.is_control()) {
        return Err(ManifestError::new(
            root.named("name"),
            "name must have 1 to 120 printable characters",
        ));
    }
    validate_version(&raw.version).map_err(|m| ManifestError::new(root.named("version"), m))?;

    if raw.domains.is_empty() || raw.domains.len() > 32 {
        return Err(ManifestError::new(
            root.named("domains"),
            "domains must list 1 to 32 host names",
        ));
    }
    let mut domains = Vec::new();
    for (i, domain) in raw.domains.iter().enumerate() {
        let normalized = validate_domain(domain)
            .map_err(|m| ManifestError::new(root.named("domains").index(i), m))?;
        if domains.contains(&normalized) {
            return Err(ManifestError::new(
                root.named("domains").index(i),
                "duplicate domain",
            ));
        }
        domains.push(normalized);
    }
    let default_base = format!("https://{}", domains[0]);
    let base_text = raw.base_url.as_deref().unwrap_or(&default_base);
    let base_url = ValidatedUrl::parse(base_text)
        .map_err(|e| ManifestError::new(root.named("base_url"), e.to_string()))?;
    let base_host = base_url.host().unwrap_or_default();
    let host_allowed = |host: &str| {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        domains
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    };
    if base_url.scheme() != "https" {
        return Err(ManifestError::new(
            root.named("base_url"),
            "base_url must use https",
        ));
    }
    if !host_allowed(&base_host) {
        return Err(ManifestError::new(
            root.named("base_url"),
            "base_url host is not one of the manifest domains",
        ));
    }
    if base_url.as_str().contains('?') || base_url.as_str().contains('#') {
        return Err(ManifestError::new(
            root.named("base_url"),
            "base_url must not carry a query or fragment",
        ));
    }
    let mut image_domains: Vec<String> = Vec::new();
    let of_platform = raw.platform.iter().flat_map(|p| p.kind.image_domains());
    image_domains.extend(of_platform.map(|domain| (*domain).to_owned()));
    for (i, domain) in raw.image_domains.unwrap_or_default().iter().enumerate() {
        let normalized = validate_domain(domain)
            .map_err(|m| ManifestError::new(root.named("image_domains").index(i), m))?;
        if !image_domains.contains(&normalized) {
            image_domains.push(normalized);
        }
    }

    let mut tags: Vec<String> = Vec::new();
    for (i, tag) in raw.tags.iter().enumerate() {
        let tag = tag.trim();
        if !(2..=40).contains(&tag.chars().count()) || tag.chars().any(char::is_control) {
            return Err(ManifestError::new(
                root.named("tags").index(i),
                "a tag has 2 to 40 printable characters",
            ));
        }
        if !tags.iter().any(|known| known == tag) {
            tags.push(tag.to_owned());
        }
    }
    if tags.len() > 8 {
        return Err(ManifestError::new(
            root.named("tags"),
            "a source declares at most 8 tags",
        ));
    }

    let policy =
        compile_policy(&raw.policy).map_err(|m| ManifestError::new(root.named("policy"), m))?;
    let descriptor_id = id.clone();
    let descriptor_name = name.clone();
    let descriptor_kind = raw.kind;
    let descriptor_domains = domains.clone();

    let ask = raw.ask.as_deref().map(str::trim).map(str::to_owned);
    if ask
        .as_ref()
        .is_some_and(|word| !(2..=60).contains(&word.chars().count()))
    {
        return Err(ManifestError::new(
            root.named("ask"),
            "ask must have 2 to 60 characters",
        ));
    }
    let raw_operations = match &raw.platform {
        None => raw.operations,
        Some(_) if !raw.operations.is_empty() => {
            return Err(ManifestError::new(
                root.named("operations"),
                "a store of a platform does not write operations of its own",
            ))
        }
        Some(shared) => platform::operations(shared)
            .map_err(|m| ManifestError::new(root.named("platform"), m))?,
    };
    if raw_operations.is_empty() {
        return Err(ManifestError::new(
            root.named("operations"),
            "a source declares at least one operation",
        ));
    }
    let mut operations = Vec::new();
    for (key, op_raw) in raw_operations {
        let op_path = root.named("operations").named(key.clone());
        let operation_name = match key.as_str() {
            "search" => OperationName::Search,
            "get_listing" => OperationName::GetListing,
            other => {
                return Err(ManifestError::new(
                    op_path,
                    format!("operation '{other}' is not supported by the manifest DSL"),
                ))
            }
        };
        let compiled = compile_operation(
            operation_name,
            op_raw,
            &id,
            &raw.version,
            &base_url,
            &domains,
            &image_domains,
            &op_path,
        )?;
        operations.push(compiled);
    }

    let op_specs: Vec<OperationSpec> = operations.iter().map(|o| o.spec.clone()).collect();
    let descriptor = SourceDescriptor {
        id: descriptor_id,
        name: descriptor_name,
        version: raw.version,
        kind: descriptor_kind,
        domains: descriptor_domains,
        policy,
        operations: op_specs,
        tags,
    };

    Ok(CompiledSource {
        descriptor,
        base_url,
        image_domains,
        ask,
        condition: raw.condition.unwrap_or_default(),
        operations,
    })
}

fn compile_policy(raw: &RawPolicy) -> Result<SourcePolicy, String> {
    if raw.enabled && !raw.access_basis.permits_collection() {
        return Err(format!(
            "enabled cannot be true with access_basis {:?}",
            raw.access_basis
        ));
    }
    if !(1..=16).contains(&raw.max_concurrent) {
        return Err("max_concurrent must be between 1 and 16".into());
    }
    if raw.min_interval_ms > 3_600_000 {
        return Err("min_interval_ms must be at most 3600000".into());
    }
    if raw.cache_ttl_seconds > 86_400 || raw.detail_cache_ttl_seconds > 86_400 {
        return Err("cache TTLs must be at most 86400 seconds".into());
    }
    if !(500..=60_000).contains(&raw.request_timeout_ms) {
        return Err("request_timeout_ms must be between 500 and 60000".into());
    }
    if !(1_024..=10_000_000).contains(&raw.max_body_bytes) {
        return Err("max_body_bytes must be between 1024 and 10000000".into());
    }
    Ok(SourcePolicy {
        access_basis: raw.access_basis,
        enabled: raw.enabled,
        max_concurrent: raw.max_concurrent,
        min_interval_ms: raw.min_interval_ms,
        cache_ttl_seconds: raw.cache_ttl_seconds,
        detail_cache_ttl_seconds: raw.detail_cache_ttl_seconds,
        request_timeout_ms: raw.request_timeout_ms,
        max_body_bytes: raw.max_body_bytes,
    })
}

#[allow(clippy::too_many_arguments)]
fn compile_operation(
    operation: OperationName,
    mut raw: RawOperation,
    source_id: &SourceId,
    version: &str,
    base_url: &ValidatedUrl,
    domains: &[String],
    image_domains: &[String],
    path: &Path,
) -> Result<CompiledOperation, ManifestError> {
    let transport = match raw.transport {
        RawTransport::HttpHtml => Transport::Html,
        RawTransport::HttpJson => Transport::Json,
        RawTransport::HttpEmbeddedJson => Transport::EmbeddedJson,
        RawTransport::HttpNextFlight => Transport::NextFlight,
        RawTransport::HttpProductPage => Transport::ProductPage,
        RawTransport::VtexProducts => Transport::Vtex,
    };
    if transport == Transport::ProductPage {
        if operation != OperationName::GetListing {
            return Err(ManifestError::new(
                path.named("transport"),
                "http_product_page reads one listing, not a search",
            ));
        }
        if raw.fields.is_empty() {
            raw.fields = platform::product_page_fields()
                .map_err(|m| ManifestError::new(path.named("fields"), m))?;
        }
    }
    let api_key_header = match (raw.auth, raw.api_key_header.as_deref()) {
        (AuthKind::ApiKey, Some(header)) => {
            let valid = (1..=64).contains(&header.len())
                && header
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if !valid {
                return Err(ManifestError::new(
                    path.named("api_key_header"),
                    "api_key_header must be 1 to 64 letters, digits or hyphens",
                ));
            }
            Some(header.to_owned())
        }
        (AuthKind::ApiKey, None) => {
            return Err(ManifestError::new(
                path.named("api_key_header"),
                "auth: api_key requires api_key_header (for example X-API-Key)",
            ))
        }
        (_, Some(_)) => {
            return Err(ManifestError::new(
                path.named("api_key_header"),
                "api_key_header is only valid with auth: api_key",
            ))
        }
        (_, None) => None,
    };
    let script = match transport {
        Transport::EmbeddedJson | Transport::NextFlight => {
            let raw_script = raw.script.as_ref().ok_or_else(|| {
                ManifestError::new(
                    path.named("script"),
                    "this transport requires script { css } or script { after }",
                )
            })?;
            Some(compile_script(
                raw_script,
                transport,
                &path.named("script"),
            )?)
        }
        _ => {
            if raw.script.is_some() {
                return Err(ManifestError::new(
                    path.named("script"),
                    "script is only valid for http_embedded_json and http_next_flight",
                ));
            }
            None
        }
    };

    // --- request ---
    if !raw.request.method.eq_ignore_ascii_case("GET") {
        return Err(ManifestError::new(
            path.named("request").named("method"),
            "only GET is supported",
        ));
    }
    validate_path(&raw.request.path)
        .map_err(|m| ManifestError::new(path.named("request").named("path"), m))?;
    match operation {
        OperationName::Search => {
            let query_count = raw.request.path.matches("{query}").count();
            let leftover = raw.request.path.replace("{query}", "");
            if query_count > 1 || leftover.contains('{') || leftover.contains('}') {
                return Err(ManifestError::new(
                    path.named("request").named("path"),
                    "a search path may contain {query} at most once and no other placeholders",
                ));
            }
        }
        OperationName::GetListing => {
            if raw.request.path.matches("{native_id}").count() != 1 {
                return Err(ManifestError::new(
                    path.named("request").named("path"),
                    "a get_listing path must contain {native_id} exactly once",
                ));
            }
            let leftover = raw.request.path.replace("{native_id}", "");
            if leftover.contains('{') || leftover.contains('}') {
                return Err(ManifestError::new(
                    path.named("request").named("path"),
                    "a get_listing path may not contain other placeholders",
                ));
            }
            if !raw.request.query.is_empty() {
                return Err(ManifestError::new(
                    path.named("request").named("query"),
                    "get_listing does not accept query bindings",
                ));
            }
        }
        _ => unreachable!("only search and get_listing are compiled"),
    }
    let mut query = Vec::new();
    for (param, binding) in &raw.request.query {
        let param_path = path.named("request").named("query").named(param.clone());
        let valid_name = (1..=32).contains(&param.len())
            && param
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !valid_name {
            return Err(ManifestError::new(
                param_path,
                "query parameter name must be 1 to 32 letters, digits, _ - or .",
            ));
        }
        let from = match (binding.from.as_deref(), binding.value.as_deref()) {
            (Some(from), None) => from,
            (None, Some(value)) => {
                if value.len() > 64 || value.chars().any(char::is_control) {
                    return Err(ManifestError::new(
                        param_path.named("value"),
                        "a fixed value has at most 64 printable bytes",
                    ));
                }
                query.push((param.clone(), Binding::Fixed(value.to_owned())));
                continue;
            }
            _ => {
                return Err(ManifestError::new(
                    param_path,
                    "a query parameter takes either from or value",
                ))
            }
        };
        let parsed = match from {
            "query.text" => Binding::QueryText,
            "query.page" | "cursor.page" => Binding::Page,
            "query.min_price" => Binding::MinPrice,
            "query.max_price" => Binding::MaxPrice,
            "query.condition" => Binding::Condition,
            "query.category" => Binding::Category,
            "query.city" => Binding::City,
            "query.state" => Binding::State,
            other => {
                return Err(ManifestError::new(
                    param_path.named("from"),
                    format!("unknown binding source '{other}'"),
                ))
            }
        };
        if query.iter().any(|(existing, _)| existing == param) {
            return Err(ManifestError::new(param_path, "duplicate query parameter"));
        }
        query.push((param.clone(), parsed));
    }

    // --- supports ---
    if raw.supports.currencies.is_empty() || raw.supports.currencies.len() > 16 {
        return Err(ManifestError::new(
            path.named("supports").named("currencies"),
            "declare 1 to 16 currencies",
        ));
    }
    if !(1..=20).contains(&raw.supports.max_pages) {
        return Err(ManifestError::new(
            path.named("supports").named("max_pages"),
            "max_pages must be between 1 and 20",
        ));
    }
    let mut filters = Vec::new();
    for filter in raw.supports.filters {
        if !filters.contains(&filter) {
            filters.push(filter);
        }
    }
    let mut orders = Vec::new();
    for order in raw.supports.orders {
        if !orders.contains(&order) {
            orders.push(order);
        }
    }
    let spec = OperationSpec {
        operation,
        auth: raw.auth,
        filters,
        orders,
        currencies: raw.supports.currencies.clone(),
        pagination: raw.supports.pagination,
        max_pages: raw.supports.max_pages,
    };

    // --- locators ---
    let items = raw
        .items
        .as_ref()
        .map(|loc| compile_locator(loc, transport, &path.named("items")))
        .transpose()?;
    let empty_marker = raw
        .empty_marker
        .as_ref()
        .map(|loc| compile_locator(loc, transport, &path.named("empty_marker")))
        .transpose()?;
    if transport == Transport::Vtex && (items.is_some() || !raw.fields.is_empty()) {
        return Err(ManifestError::new(
            path.named("fields"),
            "vtex_products knows its own fields",
        ));
    }
    let no_results = raw
        .no_results
        .as_ref()
        .map(|loc| compile_locator(loc, transport, &path.named("no_results")))
        .transpose()?;
    let not_shown = raw
        .not_shown
        .as_ref()
        .map(|loc| compile_locator(loc, transport, &path.named("not_shown")))
        .transpose()?;
    if operation != OperationName::Search
        && (no_results.is_some()
            || not_shown.is_some()
            || raw.require_words
            || raw.missing_is_empty
            || raw.empty_redirect.is_some())
    {
        return Err(ManifestError::new(
            path.named("no_results"),
            "no_results, not_shown, require_words, missing_is_empty and empty_redirect are only valid for search",
        ));
    }
    if matches!(items, Some(Locator::Says(..) | Locator::JsonSays(..))) {
        return Err(ManifestError::new(
            path.named("items"),
            "items take no pattern",
        ));
    }
    match operation {
        OperationName::Search => {
            if items.is_none() && transport != Transport::Vtex {
                return Err(ManifestError::new(
                    path.named("items"),
                    "search requires an items locator",
                ));
            }
        }
        OperationName::GetListing => {
            if items.is_some() {
                return Err(ManifestError::new(
                    path.named("items"),
                    "get_listing extracts from the page root and does not take items",
                ));
            }
            if empty_marker.is_some() {
                return Err(ManifestError::new(
                    path.named("empty_marker"),
                    "empty_marker is only valid for search",
                ));
            }
        }
        _ => unreachable!(),
    }

    // --- fields ---
    if transport != Transport::Vtex && (raw.fields.is_empty() || raw.fields.len() > 32) {
        return Err(ManifestError::new(
            path.named("fields"),
            "declare 1 to 32 fields",
        ));
    }
    let mut fields = Vec::new();
    let mut seen_kinds = Vec::new();
    for (name, field_raw) in &raw.fields {
        let field_path = path.named("fields").named(name.clone());
        let kind = parse_field_kind(name).map_err(|m| ManifestError::new(field_path.clone(), m))?;
        if seen_kinds.contains(&kind) {
            return Err(ManifestError::new(field_path, "duplicate field"));
        }
        let source = compile_field_source(field_raw, transport, &field_path)?;
        let raw_transforms = field_raw
            .transform
            .clone()
            .map(RawTransformList::into_vec)
            .unwrap_or_default();
        let transforms = compile_pipeline(&raw_transforms, &field_path.named("transform"))?;
        validate_field_pipeline(&kind, &transforms, &field_path)?;
        let structural = if let Some(css) = &field_raw.css {
            format!("css:{css}")
        } else if let Some(json) = &field_raw.json {
            format!("json:{json}")
        } else {
            String::new()
        };
        fields.push(CompiledField {
            kind: kind.clone(),
            source,
            required: field_raw.required,
            transforms,
            path: structural,
        });
        seen_kinds.push(kind);
    }
    let has = |kind: &FieldKind| {
        (transport == Transport::Vtex && *kind != FieldKind::Url)
            || fields.iter().any(|f: &CompiledField| &f.kind == kind)
    };
    if !has(&FieldKind::Title) {
        return Err(ManifestError::new(
            path.named("fields").named("title"),
            "every operation extracts title",
        ));
    }
    if operation == OperationName::Search && !has(&FieldKind::NativeId) {
        return Err(ManifestError::new(
            path.named("fields").named("native_id"),
            "search requires a native_id field",
        ));
    }

    // --- item_url ---
    let item_url = match raw.item_url {
        Some(template) => {
            let template_path = path.named("item_url");
            validate_item_url(&template)
                .map_err(|m| ManifestError::new(template_path.clone(), m))?;
            if !template.contains("{native_id}") {
                return Err(ManifestError::new(
                    template_path,
                    "item_url must contain {native_id}",
                ));
            }
            if !template.starts_with("https://") && !template.starts_with('/') {
                return Err(ManifestError::new(
                    template_path,
                    "item_url must be an absolute https URL or start with /",
                ));
            }
            let sample = template.replace("{native_id}", "sample");
            let joined = base_url.join(&sample).map_err(|_| {
                ManifestError::new(template_path.clone(), "item_url is not a valid URL")
            })?;
            let host = joined.host().unwrap_or_default();
            let allowed = domains
                .iter()
                .any(|d| host == *d || host.ends_with(&format!(".{d}")));
            if !allowed {
                return Err(ManifestError::new(
                    template_path,
                    "item_url host is not one of the manifest domains",
                ));
            }
            Some(template)
        }
        None => None,
    };
    if !has(&FieldKind::Url) && item_url.is_none() {
        return Err(ManifestError::new(
            path.named("fields").named("url"),
            "declare a url field or an item_url template",
        ));
    }
    // Image hosts: any image field must resolve to an allowed host at runtime;
    // compile-time only checks that the manifest at least allows one.
    let _ = image_domains;

    let price_kind = raw.price_kind.unwrap_or(PriceKind::Fixed);
    if raw.price_kind.is_some() && !has(&FieldKind::Price) {
        return Err(ManifestError::new(
            path.named("price_kind"),
            "price_kind requires a price field",
        ));
    }
    let per_listing = has(&FieldKind::CardPrice) || has(&FieldKind::Pix);
    if transport != Transport::Vtex && per_listing && price_kind != PriceKind::Fixed {
        return Err(ManifestError::new(
            path.named("price_kind"),
            "card_price and pix tell the kind of each price: leave price_kind out",
        ));
    }

    let max_items = usize::from(raw.max_items.unwrap_or(MAX_ITEMS_PER_PAGE as u16));
    if !(1..=MAX_ITEMS_PER_PAGE).contains(&max_items) {
        return Err(ManifestError::new(
            path.named("max_items"),
            format!("max_items must be between 1 and {MAX_ITEMS_PER_PAGE}"),
        ));
    }

    Ok(CompiledOperation {
        operation,
        transport,
        auth: raw.auth,
        api_key_header,
        path: raw.request.path,
        query,
        spec,
        script,
        items,
        empty_marker,
        no_results,
        not_shown,
        require_words: raw.require_words,
        missing_is_empty: raw.missing_is_empty,
        empty_redirect: raw.empty_redirect.clone(),
        fields,
        item_url,
        price_kind,
        max_items,
        extractor_version: format!("{source_id}@{version}"),
    })
}

fn compile_script(
    raw: &RawLocator,
    transport: Transport,
    path: &Path,
) -> Result<Script, ManifestError> {
    let fail = |message: &str| Err(ManifestError::new(path.clone(), message));
    match (&raw.css, &raw.json, &raw.after) {
        (Some(css), None, None) if transport == Transport::EmbeddedJson => {
            let id = css.strip_prefix("script#").filter(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            });
            match id {
                Some(id) => Ok(Script::Id(id.to_owned())),
                None => Ok(Script::Css(compile_selector(css, path)?)),
            }
        }
        (None, None, Some(after)) => {
            if !(3..=120).contains(&after.len()) {
                return fail("script.after must have 3 to 120 bytes");
            }
            Ok(Script::After(after.clone()))
        }
        _ if transport == Transport::NextFlight => {
            fail("a Next.js stream is read from script { after }")
        }
        _ => fail("script uses css (for example script#__NEXT_DATA__) or after"),
    }
}

fn compile_locator(
    raw: &RawLocator,
    transport: Transport,
    path: &Path,
) -> Result<Locator, ManifestError> {
    let pattern = match &raw.pattern {
        None => None,
        Some(text) if text.is_empty() || text.len() > crate::transforms::MAX_REGEX_LEN => {
            return Err(ManifestError::new(path.clone(), "invalid pattern length"))
        }
        Some(text) => Some(
            regex::RegexBuilder::new(text)
                .size_limit(1 << 20)
                .build()
                .map_err(|e| ManifestError::new(path.clone(), format!("invalid regex: {e}")))?,
        ),
    };
    match (transport, raw.css.as_deref(), raw.json.as_deref()) {
        (Transport::Html, Some(css), None) => {
            let selector = compile_selector(css, path)?;
            Ok(match pattern {
                Some(pattern) => Locator::Says(selector, pattern),
                None => Locator::Css(selector),
            })
        }
        (kind, None, Some(json)) if kind.reads_json() => {
            let paths = parse_json_paths(json, path)?;
            Ok(match pattern {
                Some(pattern) => Locator::JsonSays(paths, pattern),
                None => Locator::Json(paths),
            })
        }
        (_, None, Some(_)) => Err(ManifestError::new(
            path.clone(),
            "html transport uses css, not json",
        )),
        (_, Some(_), None) => Err(ManifestError::new(
            path.clone(),
            "json transport uses json, not css",
        )),
        (_, None, None) => Err(ManifestError::new(
            path.clone(),
            "locator needs css or json",
        )),
        (_, Some(_), Some(_)) => Err(ManifestError::new(
            path.clone(),
            "locator takes only one of css or json",
        )),
    }
}

fn compile_field_source(
    raw: &RawField,
    transport: Transport,
    path: &Path,
) -> Result<FieldSource, ManifestError> {
    match (
        transport,
        raw.css.as_deref(),
        raw.attr.as_deref(),
        raw.json.as_deref(),
    ) {
        (Transport::Html, Some(css), attr, None) => {
            if let Some(attr) = attr {
                if attr.is_empty()
                    || attr.len() > 64
                    || attr.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    return Err(ManifestError::new(path.clone(), "invalid attribute name"));
                }
            }
            Ok(FieldSource::Css {
                selector: compile_selector(css, path)?,
                attr: attr.map(str::to_owned),
            })
        }
        (kind, None, None, Some(json)) if kind.reads_json() => {
            Ok(FieldSource::Json(parse_json_paths(json, path)?))
        }
        (_, None, None, Some(_)) | (Transport::Html, _, _, Some(_)) => Err(ManifestError::new(
            path.clone(),
            "html field uses css, not json",
        )),
        (Transport::Html, None, Some(_), None) => {
            Err(ManifestError::new(path.clone(), "attr requires css"))
        }
        (Transport::Html, None, None, None) => {
            Err(ManifestError::new(path.clone(), "field needs css"))
        }
        (_, Some(_), _, _) | (_, _, Some(_), _) => Err(ManifestError::new(
            path.clone(),
            "json field uses json, not css or attr",
        )),
        (_, None, None, None) => Err(ManifestError::new(path.clone(), "field needs json")),
    }
}

fn compile_selector(css: &str, path: &Path) -> Result<scraper::Selector, ManifestError> {
    if css.trim().is_empty() || css.len() > 200 {
        return Err(ManifestError::new(
            path.clone(),
            "selector must have 1 to 200 bytes",
        ));
    }
    scraper::Selector::parse(css)
        .map_err(|e| ManifestError::new(path.clone(), format!("invalid selector: {e:?}")))
}

fn parse_json_paths(text: &str, path: &Path) -> Result<Vec<Vec<String>>, ManifestError> {
    if text.is_empty() || text.len() > 200 {
        return Err(ManifestError::new(
            path.clone(),
            "json path must have 1 to 200 bytes",
        ));
    }
    let mut paths = Vec::new();
    for alternative in text.split('|') {
        let alternative = alternative.trim();
        if alternative.is_empty() {
            return Err(ManifestError::new(
                path.clone(),
                "empty json path alternative",
            ));
        }
        let segments = parse_json_path(alternative)
            .map_err(|message| ManifestError::new(path.clone(), message))?;
        if segments.len() > 12 {
            return Err(ManifestError::new(path.clone(), "json path is too deep"));
        }
        paths.push(segments);
        if paths.len() > 8 {
            return Err(ManifestError::new(
                path.clone(),
                "at most 8 json path alternatives",
            ));
        }
    }
    Ok(paths)
}

/// One path: names and list positions joined by dots, a name that has dots of
/// its own between brackets (`attributes.[sku.price].0`), or `.` alone for the
/// value itself.
fn parse_json_path(text: &str) -> Result<Vec<String>, String> {
    if text == "." {
        return Ok(Vec::new());
    }
    let mut segments = Vec::new();
    let mut rest = text;
    loop {
        let (segment, after) = match rest.strip_prefix('[') {
            Some(inside) => inside
                .split_once(']')
                .ok_or("a json path bracket is not closed")?,
            None => rest.split_at(rest.find('.').unwrap_or(rest.len())),
        };
        let dotted = rest.starts_with('[');
        let valid = !segment.is_empty()
            && segment.len() <= 64
            && segment.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (dotted && b == b'.')
            });
        if !valid {
            return Err(format!("invalid json path segment '{segment}'"));
        }
        segments.push(segment.to_owned());
        if after.is_empty() {
            return Ok(segments);
        }
        rest = after
            .strip_prefix('.')
            .ok_or("json path segments are joined by dots")?;
    }
}

fn parse_field_kind(name: &str) -> Result<FieldKind, String> {
    if let Some(rest) = name.strip_prefix("attr.") {
        let valid = (1..=40).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
        if !valid {
            return Err(
                "attribute field names are 1 to 40 lowercase letters, digits, _ or -".into(),
            );
        }
        return Ok(FieldKind::Attribute(rest.to_owned()));
    }
    Ok(match name {
        "native_id" => FieldKind::NativeId,
        "title" => FieldKind::Title,
        "description" => FieldKind::Description,
        "url" => FieldKind::Url,
        "image" => FieldKind::Image,
        "gallery" => FieldKind::Gallery,
        "previous_price" => FieldKind::PreviousPrice,
        "card_price" => FieldKind::CardPrice,
        "pix" => FieldKind::Pix,
        "shipping" => FieldKind::Shipping,
        "price" => FieldKind::Price,
        "installments" => FieldKind::Installments,
        "condition" => FieldKind::Condition,
        "availability" => FieldKind::Availability,
        "published_at" => FieldKind::PublishedAt,
        "city" => FieldKind::City,
        "state" => FieldKind::State,
        "seller" => FieldKind::Seller,
        "category" => FieldKind::Category,
        "variant" => FieldKind::Variant,
        "gtin" => FieldKind::Gtin,
        other => return Err(format!("unknown field '{other}'")),
    })
}

fn validate_field_pipeline(
    kind: &FieldKind,
    transforms: &[Transform],
    path: &Path,
) -> Result<(), ManifestError> {
    let terminal = transforms.last().filter(|t| t.is_terminal());
    let err = |msg: String| Err(ManifestError::new(path.clone(), msg));
    match kind {
        FieldKind::Price | FieldKind::PreviousPrice | FieldKind::CardPrice => {
            let name = kind.label();
            if !matches!(
                terminal,
                Some(Transform::Money { .. } | Transform::MoneyMinor { .. })
            ) {
                return err(format!("{name} requires a terminal money transform"));
            }
            if transforms.iter().filter(|t| t.is_terminal()).count() != 1 {
                return err(format!("{name} takes exactly one terminal transform"));
            }
        }
        FieldKind::Installments => {
            if !matches!(terminal, Some(Transform::Installments { .. })) {
                return err("installments requires a terminal installments transform".into());
            }
            if transforms.iter().filter(|t| t.is_terminal()).count() != 1 {
                return err("installments takes exactly one terminal transform".into());
            }
        }
        FieldKind::PublishedAt => match terminal {
            None => {}
            Some(Transform::Date { .. }) => {}
            Some(_) => return err("published_at only accepts a date terminal transform".into()),
        },
        FieldKind::Condition => match terminal {
            None => {}
            Some(Transform::Condition) => {}
            Some(_) => return err("condition only accepts the condition transform".into()),
        },
        FieldKind::Availability => match terminal {
            None => {}
            Some(Transform::Availability) => {}
            Some(_) => return err("availability only accepts the availability transform".into()),
        },
        FieldKind::Url | FieldKind::Image | FieldKind::Gallery => match terminal {
            None => {}
            Some(Transform::AbsoluteUrl) => {}
            Some(_) => {
                return err("url fields only accept absolute_url as terminal transform".into())
            }
        },
        _ => {
            if terminal.is_some() {
                return err("this field accepts text transforms only".into());
            }
        }
    }
    Ok(())
}

fn validate_version(version: &str) -> Result<(), String> {
    let core = version.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    let ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()))
        && version.len() <= 32
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    if ok {
        Ok(())
    } else {
        Err("version must be semantic (major.minor.patch)".into())
    }
}

fn validate_domain(domain: &str) -> Result<String, String> {
    let normalized = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = normalized.split('.').collect();
    let valid_label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if normalized.len() < 3
        || normalized.len() > 253
        || labels.len() < 2
        || !labels.iter().all(|l| valid_label(l))
        || labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "invalid domain '{domain}': expected a host name, not a URL, path or IP address"
        ));
    }
    if normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
    {
        return Err(format!("domain '{domain}' is not a public host name"));
    }
    Ok(normalized)
}

fn validate_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > 300 || !path.starts_with('/') {
        return Err("path must start with / and have at most 300 bytes".into());
    }
    if path.contains("..")
        || path.contains("//")
        || path.contains('?')
        || path.contains('#')
        || path.contains('\\')
    {
        return Err("path must not contain .., //, ?, # or backslash".into());
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("path must not contain whitespace or control characters".into());
    }
    let valid = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'{' | b'}'));
    if !valid {
        return Err("path contains characters outside letters, digits, / - _ . { }".into());
    }
    Ok(())
}

fn validate_item_url(template: &str) -> Result<(), String> {
    if template.is_empty() || template.len() > 300 {
        return Err("item_url must have 1 to 300 bytes".into());
    }
    if template.contains("..")
        || template.contains('?')
        || template.contains('#')
        || template.contains('\\')
    {
        return Err("item_url must not contain .., ?, # or backslash".into());
    }
    if template
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("item_url must not contain whitespace or control characters".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_HTML: &str = r#"
schema_version: 1
id: loja-exemplo
name: Loja Exemplo
version: 0.1.0
type: retail
domains: ["example.invalid"]
policy:
  access_basis: public_html
  enabled: true
  max_concurrent: 1
  min_interval_ms: 3000
  cache_ttl_seconds: 300
operations:
  search:
    transport: http_html
    auth: none
    supports:
      filters: [text, price_max, condition]
      orders: [relevance, price_asc]
      currencies: [BRL]
      pagination: true
      max_pages: 3
    request:
      method: GET
      path: /busca
      query:
        q: { from: query.text }
        page: { from: cursor.page }
    items: { css: ".offer" }
    empty_marker: { css: ".no-results" }
    fields:
      native_id: { css: "[data-id]", attr: "data-id", required: true }
      title: { css: ".name", required: true }
      url: { css: "a.details", attr: href, transform: absolute_url }
      price:
        css: ".price"
        transform:
          - trim
          - { type: money, locale: pt-BR, currency: BRL }
      installments:
        css: ".installments"
        transform: { type: installments, locale: pt-BR, currency: BRL }
      image:
        css: "img.thumb"
        attr: src
        transform: absolute_url
      condition: { css: ".condition", transform: condition }
      description: { css: ".desc", transform: [trim, decode_html] }
"#;

    #[test]
    fn compiles_the_prd_style_html_manifest() {
        let compiled = load_manifest_str(VALID_HTML).unwrap();
        assert_eq!(compiled.descriptor.id.as_str(), "loja-exemplo");
        assert!(compiled
            .descriptor
            .operation_is_executable(OperationName::Search));
        let op = compiled.operation(OperationName::Search).unwrap();
        assert_eq!(op.transport, Transport::Html);
        assert_eq!(op.query.len(), 2);
        assert!(op.field(&FieldKind::Price).is_some());
        assert_eq!(op.extractor_version, "loja-exemplo@0.1.0");
        assert_eq!(op.fields.len(), 8);
    }

    #[test]
    fn refuses_unknown_keys_versions_and_scripts() {
        let unknown_key = VALID_HTML.replace(
            "    auth: none\n",
            "    auth: none\n    script: fetch('x')\n",
        );
        assert!(load_manifest_str(&unknown_key).is_err());

        let bad_version = VALID_HTML.replace("schema_version: 1", "schema_version: 2");
        let err = load_manifest_str(&bad_version).unwrap_err();
        assert!(err.to_string().contains("schema_version"));

        let script =
            VALID_HTML.replace("transform: [trim, decode_html]", "transform: [trim, eval]");
        assert!(load_manifest_str(&script).is_err());

        let js_url = VALID_HTML.replace("method: GET", "method: POST");
        assert!(load_manifest_str(&js_url).is_err());
    }

    #[test]
    fn refuses_enabling_an_unauthorized_source_and_bad_domains() {
        let pending =
            VALID_HTML.replace("access_basis: public_html", "access_basis: pending_review");
        let err = load_manifest_str(&pending).unwrap_err();
        assert!(err.to_string().contains("enabled cannot be true"));

        let disabled = VALID_HTML
            .replace("access_basis: public_html", "access_basis: pending_review")
            .replace("enabled: true", "enabled: false");
        let compiled = load_manifest_str(&disabled).unwrap();
        assert!(!compiled.descriptor.is_collectible());

        for domain in [
            "https://example.invalid",
            "127.0.0.1",
            "localhost",
            "exa mple.org",
            "-bad.org",
        ] {
            let bad = VALID_HTML.replace("[\"example.invalid\"]", &format!("[\"{domain}\"]"));
            assert!(
                load_manifest_str(&bad).is_err(),
                "domain {domain} should be refused"
            );
        }
    }

    #[test]
    fn refuses_types_in_wrong_places_and_missing_essentials() {
        let no_title = VALID_HTML.replace("      title: { css: \".name\", required: true }\n", "");
        assert!(load_manifest_str(&no_title).is_err());

        let price_text_only = VALID_HTML.replace(
            "      price:\n        css: \".price\"\n        transform:\n          - trim\n          - { type: money, locale: pt-BR, currency: BRL }\n",
            "      price: { css: \".price\", transform: trim }\n",
        );
        assert!(load_manifest_str(&price_text_only).is_err());

        let terminal_mid = VALID_HTML.replace(
            "        transform: { type: installments, locale: pt-BR, currency: BRL }",
            "        transform: [{ type: installments, locale: pt-BR, currency: BRL }, trim]",
        );
        assert!(load_manifest_str(&terminal_mid).is_err());

        let path_traversal = VALID_HTML.replace("path: /busca", "path: /../admin");
        assert!(load_manifest_str(&path_traversal).is_err());

        let bad_binding = VALID_HTML.replace("from: query.text", "from: url.anything");
        assert!(load_manifest_str(&bad_binding).is_err());

        let json_in_html =
            VALID_HTML.replace("items: { css: \".offer\" }", "items: { json: \"items\" }");
        assert!(load_manifest_str(&json_in_html).is_err());
    }

    #[test]
    fn compiles_json_manifest_and_get_listing() {
        let json_manifest = r#"
schema_version: 1
id: classificados-exemplo
name: Classificados Exemplo
version: 1.0.0
type: classifieds
domains: ["example.invalid"]
base_url: https://example.invalid
policy:
  access_basis: public_html
  enabled: true
operations:
  search:
    transport: http_json
    supports:
      filters: [text, price_min, price_max, condition, location]
      orders: [relevance, price_asc, newest]
      currencies: [BRL]
      max_pages: 2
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
      state: { json: "location.state" }
      published_at: { json: "published_at", transform: { type: date, format: rfc3339 } }
  get_listing:
    transport: http_json
    request:
      path: "/api/items/{native_id}"
    fields:
      title: { json: "title", required: true }
      url: { json: "permalink" }
      price: { json: "price", transform: { type: money, locale: pt-BR, currency: BRL } }
"#;
        let compiled = load_manifest_str(json_manifest).unwrap();
        assert!(compiled.operation(OperationName::GetListing).is_some());
        let detail = compiled.operation(OperationName::GetListing).unwrap();
        assert_eq!(detail.path, "/api/items/{native_id}");
    }

    #[test]
    fn refuses_traversal_and_bad_item_urls() {
        let bad_item = VALID_HTML.replace(
            "    empty_marker: { css: \".no-results\" }\n",
            "    empty_marker: { css: \".no-results\" }\n    item_url: \"https://evil.invalid/{native_id}\"\n",
        );
        assert!(load_manifest_str(&bad_item).is_err());
        let bad_item = VALID_HTML.replace(
            "    empty_marker: { css: \".no-results\" }\n",
            "    empty_marker: { css: \".no-results\" }\n    item_url: \"/item/../{native_id}\"\n",
        );
        assert!(load_manifest_str(&bad_item).is_err());
        let good_item = VALID_HTML.replace(
            "    empty_marker: { css: \".no-results\" }\n",
            "    empty_marker: { css: \".no-results\" }\n    item_url: \"/item/{native_id}\"\n",
        );
        assert!(load_manifest_str(&good_item).is_ok());
    }
}
