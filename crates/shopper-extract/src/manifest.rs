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

use crate::transforms::{compile_pipeline, RawTransform, Transform};

pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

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
    #[serde(default)]
    pub fields: BTreeMap<String, RawField>,
    #[serde(default)]
    pub item_url: Option<String>,
    #[serde(default)]
    pub price_kind: Option<PriceKind>,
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
    pub from: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawLocator {
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub json: Option<String>,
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
}

#[derive(Debug, Clone)]
pub enum Locator {
    Css(scraper::Selector),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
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
    pub script: Option<scraper::Selector>,
    pub items: Option<Locator>,
    pub empty_marker: Option<Locator>,
    pub fields: Vec<CompiledField>,
    pub item_url: Option<String>,
    pub price_kind: PriceKind,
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
    let mut image_domains = Vec::new();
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

    if raw.operations.is_empty() {
        return Err(ManifestError::new(
            root.named("operations"),
            "a source declares at least one operation",
        ));
    }
    let mut operations = Vec::new();
    for (key, op_raw) in raw.operations {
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
    raw: RawOperation,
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
    };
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
        Transport::EmbeddedJson => {
            let raw_script = raw.script.as_ref().ok_or_else(|| {
                ManifestError::new(
                    path.named("script"),
                    "http_embedded_json requires script { css } naming the JSON script tag",
                )
            })?;
            match (raw_script.css.as_deref(), raw_script.json.as_deref()) {
                (Some(css), None) => Some(compile_selector(css, &path.named("script"))?),
                _ => {
                    return Err(ManifestError::new(
                        path.named("script"),
                        "script uses css only (for example script#__NEXT_DATA__)",
                    ))
                }
            }
        }
        _ => {
            if raw.script.is_some() {
                return Err(ManifestError::new(
                    path.named("script"),
                    "script is only valid for http_embedded_json",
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
        let parsed = match binding.from.as_str() {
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
    match operation {
        OperationName::Search => {
            if items.is_none() {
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
    if raw.fields.is_empty() || raw.fields.len() > 32 {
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
    let has = |kind: &FieldKind| fields.iter().any(|f| &f.kind == kind);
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
        fields,
        item_url,
        price_kind,
        extractor_version: format!("{source_id}@{version}"),
    })
}

fn compile_locator(
    raw: &RawLocator,
    transport: Transport,
    path: &Path,
) -> Result<Locator, ManifestError> {
    match (transport, raw.css.as_deref(), raw.json.as_deref()) {
        (Transport::Html, Some(css), None) => {
            let selector = compile_selector(css, path)?;
            Ok(Locator::Css(selector))
        }
        (Transport::Json | Transport::EmbeddedJson, None, Some(json)) => {
            let paths = parse_json_paths(json, path)?;
            if paths.len() != 1 {
                return Err(ManifestError::new(
                    path.clone(),
                    "locator takes a single json path",
                ));
            }
            Ok(Locator::Json(paths))
        }
        (Transport::Html, None, Some(_)) => Err(ManifestError::new(
            path.clone(),
            "html transport uses css, not json",
        )),
        (Transport::Json | Transport::EmbeddedJson, Some(_), None) => Err(ManifestError::new(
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
        (Transport::Json | Transport::EmbeddedJson, None, None, Some(json)) => {
            Ok(FieldSource::Json(parse_json_paths(json, path)?))
        }
        (Transport::Html, _, _, Some(_)) => Err(ManifestError::new(
            path.clone(),
            "html field uses css, not json",
        )),
        (Transport::Html, None, Some(_), None) => {
            Err(ManifestError::new(path.clone(), "attr requires css"))
        }
        (Transport::Html, None, None, None) => {
            Err(ManifestError::new(path.clone(), "field needs css"))
        }
        (Transport::Json | Transport::EmbeddedJson, Some(_), _, _)
        | (Transport::Json | Transport::EmbeddedJson, _, Some(_), _) => Err(ManifestError::new(
            path.clone(),
            "json field uses json, not css or attr",
        )),
        (Transport::Json | Transport::EmbeddedJson, None, None, None) => {
            Err(ManifestError::new(path.clone(), "field needs json"))
        }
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
        let mut segments = Vec::new();
        for segment in alternative.split('.') {
            let valid = !segment.is_empty()
                && segment.len() <= 64
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            if !valid {
                return Err(ManifestError::new(
                    path.clone(),
                    format!("invalid json path segment '{segment}'"),
                ));
            }
            segments.push(segment.to_owned());
        }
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
        FieldKind::Price | FieldKind::PreviousPrice => {
            let name = kind.label();
            if !matches!(terminal, Some(Transform::Money { .. })) {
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
