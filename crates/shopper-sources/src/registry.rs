//! Registry of loaded sources. Manifests are compiled once at startup and
//! become immutable adapters; duplicate identifiers are refused.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use shopper_domain::source::{
    AccountSecretResolver, SourceAdapter, SourceDescriptor, SourceRegistry,
};
use shopper_domain::{ErrorCode, SourceError, SourceId};
use shopper_extract::{load_manifest_str, CompiledSource};

use crate::manifest_adapter::ManifestAdapter;
use crate::transport::Fetcher;

pub struct Registry {
    entries: BTreeMap<SourceId, Entry>,
    credentials: Option<Arc<dyn AccountSecretResolver>>,
}

struct Entry {
    adapter: Arc<dyn SourceAdapter>,
    fixture: bool,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            credentials: None,
        }
    }

    /// Shares the account credential resolver with every manifest adapter
    /// loaded after this call.
    pub fn with_credentials(mut self, resolver: Arc<dyn AccountSecretResolver>) -> Self {
        self.credentials = Some(resolver);
        self
    }

    /// Inserts one compiled source. Returns `invalid_manifest` on duplicates.
    pub fn insert(
        &mut self,
        compiled: CompiledSource,
        fetcher: Arc<dyn Fetcher>,
        fixture: bool,
    ) -> Result<SourceId, SourceError> {
        let id = compiled.descriptor.id.clone();
        if self.entries.contains_key(&id) {
            return Err(SourceError::new(
                ErrorCode::InvalidManifest,
                format!("duplicate source id '{id}'"),
            ));
        }
        let adapter: Arc<dyn SourceAdapter> = Arc::new(ManifestAdapter::with_credentials(
            compiled,
            fetcher,
            self.credentials.clone(),
        ));
        self.entries.insert(id.clone(), Entry { adapter, fixture });
        Ok(id)
    }

    /// Loads every `*.yaml` / `*.yml` manifest in `dir` in sorted order.
    pub fn load_dir(
        &mut self,
        dir: &Path,
        fetcher: Arc<dyn Fetcher>,
        fixture: bool,
    ) -> Result<usize, SourceError> {
        let mut files = Vec::new();
        let entries = fs::read_dir(dir).map_err(|e| {
            SourceError::new(
                ErrorCode::InvalidManifest,
                format!(
                    "source directory '{}' could not be read: {e}",
                    dir.display()
                ),
            )
        })?;
        for entry in entries {
            let path = entry
                .map_err(|e| {
                    SourceError::new(
                        ErrorCode::InvalidManifest,
                        format!("directory entry error: {e}"),
                    )
                })?
                .path();
            let is_manifest = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                });
            if path.is_file() && is_manifest {
                files.push(path);
            }
        }
        files.sort();
        let mut count = 0usize;
        for path in files {
            let text = fs::read_to_string(&path).map_err(|e| {
                SourceError::new(
                    ErrorCode::InvalidManifest,
                    format!("manifest '{}' could not be read: {e}", path.display()),
                )
            })?;
            let compiled = load_manifest_str(&text).map_err(|e| {
                SourceError::new(
                    ErrorCode::InvalidManifest,
                    format!("manifest '{}' is invalid: {e}", path.display()),
                )
            })?;
            self.insert(compiled, fetcher.clone(), fixture)
                .map_err(|e| {
                    SourceError::new(
                        ErrorCode::InvalidManifest,
                        format!("manifest '{}': {}", path.display(), e.message),
                    )
                })?;
            count += 1;
        }
        Ok(count)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl SourceRegistry for Registry {
    fn descriptors(&self) -> Vec<SourceDescriptor> {
        self.entries
            .values()
            .map(|entry| entry.adapter.descriptor().clone())
            .collect()
    }

    fn descriptor(&self, id: &SourceId) -> Option<SourceDescriptor> {
        self.entries
            .get(id)
            .map(|entry| entry.adapter.descriptor().clone())
    }

    fn adapter(&self, id: &SourceId) -> Option<Arc<dyn SourceAdapter>> {
        self.entries.get(id).map(|entry| entry.adapter.clone())
    }

    fn is_fixture(&self, id: &SourceId) -> bool {
        self.entries.get(id).is_some_and(|entry| entry.fixture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{FetchRequest, FetchResponse};
    use shopper_domain::source::{OperationName, ReadContext};
    use time::macros::datetime;

    fn fixtures_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
    }

    fn registry() -> Registry {
        let fetcher = crate::fixture::shared(&fixtures_root()).unwrap();
        let mut registry = Registry::new();
        // Fixture manifests live under fixtures/sources.
        let count = registry
            .load_dir(&fixtures_root().join("sources"), fetcher, true)
            .unwrap();
        assert!(count >= 2);
        registry
    }

    #[tokio::test]
    async fn loads_fixture_sources_and_searches() {
        use shopper_domain::search::SortOrder;
        use shopper_domain::source::SourceQuery;

        let registry = registry();
        let id = SourceId::parse("loja-exemplo").unwrap();
        assert!(registry.is_fixture(&id));
        assert_eq!(
            SourceRegistry::descriptor(&registry, &id).unwrap().name,
            "Loja Exemplo"
        );
        let adapter = registry.adapter(&id).unwrap();
        let now = datetime!(2026-12-27 15:00 UTC);
        let ctx = ReadContext::public(now, "test");
        let page = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "snes".into(),
                    page: 1,
                    min_price: None,
                    max_price: Some(
                        shopper_domain::Money::new(
                            shopper_domain::Currency::parse("BRL").unwrap(),
                            25_000,
                        )
                        .unwrap(),
                    ),
                    condition: Some(shopper_domain::Condition::Used),
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert!(!page.listings.is_empty());
        assert_eq!(page.extractor_version, "loja-exemplo@0.1.0");
        let detail = adapter
            .get_listing(&ctx, &page.listings[0].native_id)
            .await
            .unwrap();
        assert_eq!(detail.native_id, page.listings[0].native_id);
        let resolved = adapter
            .resolve_url(&ctx, &page.listings[0].url)
            .await
            .unwrap();
        assert_eq!(resolved.native_id, page.listings[0].native_id);
    }

    #[tokio::test]
    async fn reviewed_real_manifests_extract_search_and_detail_from_fixtures() {
        let sources_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sources");
        let fetcher = crate::fixture::shared(&fixtures_root()).unwrap();
        let mut registry = Registry::new();
        registry.load_dir(&sources_root, fetcher, false).unwrap();
        let ctx = ReadContext::public(datetime!(2026-12-27 15:00 UTC), "test");

        let kabum = registry
            .adapter(&SourceId::parse("kabum").unwrap())
            .unwrap();
        let page = kabum.search(&ctx, &ask("notebook")).await.unwrap();
        assert_eq!(page.listings.len(), 2);
        let first = &page.listings[0];
        assert_eq!(first.native_id, "999001");
        assert_eq!(first.title, "Notebook Exemplo 14 polegadas");
        assert_eq!(first.price.as_ref().unwrap().minor_units(), 382_415);
        let installments = first.installments.as_ref().unwrap();
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 44_990);
        let empty = kabum.search(&ctx, &ask("zzzzzz")).await.unwrap();
        assert!(empty.listings.is_empty() && empty.valid_empty);

        for (id, native_id, title, cents, description, url) in [
            (
                "kabum",
                "999001",
                "Notebook Exemplo 14 polegadas",
                382_415,
                None,
                "https://www.kabum.com.br/produto/999001",
            ),
            (
                "carrefour",
                "notebook-exemplo-123",
                "Notebook Exemplo 14 polegadas",
                129_990,
                Some("Processador Exemplo 8GB de memória"),
                "https://www.carrefour.com.br/produto/notebook-exemplo-123",
            ),
            (
                "havan",
                "notebook-exemplo-diversos",
                "Notebook Exemplo 15 polegadas",
                499_990,
                Some("Notebook Exemplo com 8GB de RAM e 256GB de SSD."),
                "https://www.havan.com.br/notebook-exemplo-diversos/p",
            ),
        ] {
            let adapter = registry.adapter(&SourceId::parse(id).unwrap()).unwrap();
            let detail = adapter.get_listing(&ctx, native_id).await.unwrap();
            assert_eq!(detail.title, title, "{id}");
            assert_eq!(detail.price.as_ref().unwrap().minor_units(), cents, "{id}");
            if description.is_some() {
                assert_eq!(detail.description.as_deref(), description, "{id}");
            }
            let url = shopper_domain::ValidatedUrl::parse(url).unwrap();
            let resolved = adapter.resolve_url(&ctx, &url).await.unwrap();
            assert_eq!(resolved.native_id, native_id, "{id}");
        }
    }

    #[test]
    fn a_store_whose_robots_txt_closes_its_search_declares_none() {
        let registry = real_registry();
        for id in ["carrefour", "havan"] {
            let store =
                SourceRegistry::descriptor(&registry, &SourceId::parse(id).unwrap()).unwrap();
            assert!(!store.supports(OperationName::Search), "{id}");
            assert!(store.supports(OperationName::GetListing), "{id}");
        }
    }

    /// The catalogue is what people read; the manifests are what runs.
    #[test]
    fn the_catalogue_says_what_the_manifests_do() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog/candidates.json");
        let catalog: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
        let entries = catalog["candidates"].as_array().unwrap();
        let mut certified: Vec<&str> = entries
            .iter()
            .filter(|entry| entry["status"] == "certified")
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        let manifests = real_manifests();
        for source in &manifests {
            let id = source.descriptor.id.as_str();
            let entry = entries
                .iter()
                .find(|entry| entry["id"] == id)
                .unwrap_or_else(|| panic!("{id} is not in the catalogue"));
            let open = source
                .descriptor
                .operation(OperationName::Search)
                .is_some_and(|op| op.auth == shopper_domain::source::AuthKind::None);
            assert_eq!(entry["status"] == "certified", open, "{id}");
            // One that comes turned off tells people why.
            if open && !source.descriptor.policy.enabled {
                assert!(!entry["reason"].as_str().unwrap().is_empty(), "{id}");
            }
            certified.retain(|known| *known != id);
        }
        assert!(certified.is_empty(), "without a manifest: {certified:?}");
    }

    /// Nothing stays half checked, a store that is not searched says why, and
    /// only one of those asks for a telephone.
    #[test]
    fn every_store_of_the_catalogue_was_checked() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog/candidates.json");
        let catalog: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
        for entry in catalog["candidates"].as_array().unwrap() {
            let id = entry["id"].as_str().unwrap();
            let status = entry["status"].as_str().unwrap();
            assert!(
                ["certified", "blocked", "awaiting_authorization"].contains(&status),
                "{id}: {status}"
            );
            if status != "certified" {
                assert!(!entry["reason"].as_str().unwrap().is_empty(), "{id}");
            }
            if entry["needs_device"] == true {
                assert_eq!(status, "blocked", "{id}");
            }
        }
    }

    fn ask(text: &str) -> shopper_domain::source::SourceQuery {
        shopper_domain::source::SourceQuery {
            text: text.to_owned(),
            page: 1,
            min_price: None,
            max_price: None,
            condition: None,
            category: None,
            location: None,
            order: shopper_domain::search::SortOrder::Relevance,
            limit: 25,
        }
    }

    /// Answers every address of a store with what it answered once, kept
    /// small in `fixtures/answers`.
    struct Recorded;

    #[async_trait::async_trait]
    impl Fetcher for Recorded {
        async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, SourceError> {
            let url = request.url.as_str();
            let id = request.headers[0].1.clone();
            let kind = if url.contains(NONSENSE) {
                "empty"
            } else {
                "search"
            };
            let file = fixtures_root().join(format!("answers/{id}.{kind}.txt"));
            let missing = !file.exists();
            Ok(FetchResponse {
                status: if missing { 404 } else { 200 },
                body: fs::read_to_string(file).unwrap_or_default(),
                content_type: None,
                final_url: request.url,
            })
        }
    }

    /// Names the store in the request, so one fetcher serves all of them.
    struct OfStore(String);

    #[async_trait::async_trait]
    impl Fetcher for OfStore {
        async fn fetch(&self, mut request: FetchRequest) -> Result<FetchResponse, SourceError> {
            request.headers = vec![("store".into(), self.0.clone())];
            Recorded.fetch(request).await
        }
    }

    const NONSENSE: &str = "zzqxjvkwy";

    fn real_manifests() -> Vec<CompiledSource> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sources");
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "yaml"))
            .collect();
        files.sort();
        files
            .iter()
            .map(|path| load_manifest_str(&fs::read_to_string(path).unwrap()).unwrap())
            .collect()
    }

    fn real_registry() -> Registry {
        let mut registry = Registry::new();
        for mut source in real_manifests() {
            // The pause between two requests is for the store, not for a file.
            source.descriptor.policy.min_interval_ms = 0;
            let fetcher = Arc::new(OfStore(source.descriptor.id.to_string()));
            registry.insert(source, fetcher, false).unwrap();
        }
        registry
    }

    /// Every store that is searched has a recorded answer, and what is read
    /// from it is what a person read on the page: the certification asks it.
    #[tokio::test]
    async fn every_searched_store_reads_its_recorded_answer_and_its_empty_one() {
        let expected: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(fixtures_root().join("answers/expected.json")).unwrap(),
        )
        .unwrap();
        let registry = real_registry();
        let ctx = ReadContext::public(datetime!(2026-12-30 15:00 UTC), "test");
        let mut searched = 0;
        for source in real_manifests() {
            let id = source.descriptor.id.clone();
            let Some(op) = source.descriptor.operation(OperationName::Search) else {
                continue;
            };
            if op.auth != shopper_domain::source::AuthKind::None {
                continue;
            }
            searched += 1;
            let word = source
                .ask
                .unwrap_or_else(|| panic!("{id} names no word to ask"));
            let adapter = registry.adapter(&id).unwrap();
            let page = adapter
                .search(&ctx, &ask(&word))
                .await
                .unwrap_or_else(|e| panic!("{id}: {e:?}"));
            let first = &page.listings[0];
            let seen = serde_json::json!({
                "listings": page.listings.len(),
                "native_id": first.native_id,
                "title": first.title,
                "url": first.url.as_str(),
                "price": first.price.as_ref().map(|m| m.minor_units()),
                "price_kind": first.price_kind,
                "previous_price": first.previous_price.as_ref().map(|m| m.minor_units()),
                "installments": first
                    .installments
                    .as_ref()
                    .map(|i| format!("{}x{}", i.count, i.amount.minor_units())),
                "picture": first.image_url.as_ref().map(|url| url.as_str()),
                "code": first.gtin,
                "availability": first.availability.as_str(),
            });
            assert_eq!(seen, expected[id.as_str()], "{id}");
            assert!(first.price.is_some() && first.image_url.is_some(), "{id}");
            let empty = adapter
                .search(&ctx, &ask(NONSENSE))
                .await
                .unwrap_or_else(|e| panic!("{id}, nothing found: {e:?}"));
            assert!(empty.listings.is_empty() && empty.valid_empty, "{id}");
        }
        assert_eq!(searched, expected.as_object().unwrap().len());
    }

    #[tokio::test]
    async fn policy_blocked_source_cannot_be_enabled_or_called() {
        // AC-25: an unauthorized origin is visible in the registry but any
        // execution is refused before touching a transport.
        let manifest = r#"
schema_version: 1
id: origem-bloqueada
name: Origem Bloqueada
version: 0.1.0
type: marketplace
domains: ["example.invalid"]
policy:
  access_basis: disallowed
  enabled: false
operations:
  search:
    transport: http_html
    request:
      path: /busca
      query:
        q: { from: query.text }
    items: { css: ".item" }
    fields:
      native_id: { css: ".id", required: true }
      title: { css: ".title", required: true }
      url: { css: "a", attr: href, transform: absolute_url }
"#;
        let compiled = load_manifest_str(manifest).unwrap();
        assert!(!compiled
            .descriptor
            .operation_is_executable(OperationName::Search));
        let fetcher = crate::fixture::shared(&fixtures_root()).unwrap();
        let mut registry = Registry::new();
        registry.insert(compiled, fetcher, false).unwrap();
        let id = SourceId::parse("origem-bloqueada").unwrap();
        assert_eq!(
            SourceRegistry::descriptor(&registry, &id)
                .unwrap()
                .policy
                .access_basis,
            shopper_domain::source::AccessBasis::Disallowed
        );
        let adapter = registry.adapter(&id).unwrap();
        let ctx = ReadContext::public(datetime!(2026-12-27 15:00 UTC), "test");
        let err = adapter
            .search(
                &ctx,
                &shopper_domain::source::SourceQuery {
                    text: "x".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: shopper_domain::search::SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::PolicyBlocked);
        let err = adapter.probe(&ctx).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::PolicyBlocked);

        // Duplicate ids are refused.
        let dup = load_manifest_str(manifest).unwrap();
        let err = Registry::insert(
            &mut registry,
            dup,
            crate::fixture::shared(&fixtures_root()).unwrap(),
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidManifest);
    }
}
