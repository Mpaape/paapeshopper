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
        use shopper_domain::search::SortOrder;
        use shopper_domain::source::SourceQuery;

        let sources_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sources");
        let fetcher = crate::fixture::shared(&fixtures_root()).unwrap();
        let mut registry = Registry::new();
        let count = registry.load_dir(&sources_root, fetcher, false).unwrap();
        assert!(count >= 2);
        let now = datetime!(2026-12-27 15:00 UTC);
        let ctx = ReadContext::public(now, "test");

        let carrefour = SourceId::parse("carrefour").unwrap();
        assert!(!registry.is_fixture(&carrefour));
        let adapter = registry.adapter(&carrefour).unwrap();
        let page = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "notebook".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert_eq!(page.listings.len(), 2);
        let first = &page.listings[0];
        assert_eq!(first.native_id, "notebook-exemplo-123");
        assert_eq!(first.title, "Notebook Exemplo 14 polegadas");
        assert_eq!(first.price.as_ref().unwrap().minor_units(), 129_990);
        assert_eq!(
            first.url.as_str(),
            "https://www.carrefour.com.br/produto/notebook-exemplo-123"
        );
        assert_eq!(
            first.image_url.as_ref().unwrap().as_str(),
            "https://carrefourbr.vtexassets.com/arquivos/ids/1/exemplo.jpg"
        );
        let detail = adapter.get_listing(&ctx, &first.native_id).await.unwrap();
        assert_eq!(detail.title, "Notebook Exemplo 14 polegadas");
        assert_eq!(detail.price.as_ref().unwrap().minor_units(), 129_990);
        assert_eq!(
            detail.description.as_deref(),
            Some("Processador Exemplo 8GB de memória")
        );
        assert_eq!(
            detail.image_url.as_ref().unwrap().as_str(),
            "https://carrefourbr.vtexassets.com/arquivos/ids/1/exemplo.jpg"
        );
        let resolved = adapter.resolve_url(&ctx, &first.url).await.unwrap();
        assert_eq!(resolved.native_id, first.native_id);

        let empty = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "zzzzzz".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert!(empty.listings.is_empty());
        assert!(empty.valid_empty);

        let kabum = SourceId::parse("kabum").unwrap();
        let adapter = registry.adapter(&kabum).unwrap();
        let page = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "notebook".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert_eq!(page.listings.len(), 2);
        let first = &page.listings[0];
        assert_eq!(first.native_id, "999001");
        assert_eq!(first.title, "Notebook Exemplo 14 polegadas");
        assert_eq!(first.price.as_ref().unwrap().minor_units(), 382_415);
        let installments = first.installments.as_ref().unwrap();
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 44_990);
        assert_eq!(
            first.url.as_str(),
            "https://www.kabum.com.br/produto/999001"
        );
        let detail = adapter.get_listing(&ctx, &first.native_id).await.unwrap();
        assert_eq!(detail.title, "Notebook Exemplo 14 polegadas");
        assert_eq!(detail.price.as_ref().unwrap().minor_units(), 382_415);
        assert_eq!(
            detail.url.as_str(),
            "https://www.kabum.com.br/produto/999001"
        );
        let resolved = adapter.resolve_url(&ctx, &first.url).await.unwrap();
        assert_eq!(resolved.native_id, "999001");

        let empty = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "zzzzzz".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert!(empty.listings.is_empty());
        assert!(empty.valid_empty);

        let havan = SourceId::parse("havan").unwrap();
        let adapter = registry.adapter(&havan).unwrap();
        let page = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "notebook".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert_eq!(page.listings.len(), 2);
        let first = &page.listings[0];
        assert_eq!(first.native_id, "notebook-exemplo-diversos");
        assert_eq!(first.title, "Notebook Exemplo 15 polegadas");
        assert_eq!(first.price.as_ref().unwrap().minor_units(), 499_990);
        let installments = first.installments.as_ref().unwrap();
        assert_eq!(installments.count, 10);
        assert_eq!(installments.amount.minor_units(), 49_999);
        assert_eq!(
            first.url.as_str(),
            "https://www.havan.com.br/notebook-exemplo-diversos/p"
        );
        let detail = adapter.get_listing(&ctx, &first.native_id).await.unwrap();
        assert_eq!(detail.title, "Notebook Exemplo 15 polegadas");
        assert_eq!(detail.price.as_ref().unwrap().minor_units(), 499_990);
        assert_eq!(
            detail.description.as_deref(),
            Some("Notebook Exemplo com 8GB de RAM e 256GB de SSD.")
        );
        let resolved = adapter.resolve_url(&ctx, &first.url).await.unwrap();
        assert_eq!(resolved.native_id, first.native_id);

        let empty = adapter
            .search(
                &ctx,
                &SourceQuery {
                    text: "zzzzzz".into(),
                    page: 1,
                    min_price: None,
                    max_price: None,
                    condition: None,
                    category: None,
                    location: None,
                    order: SortOrder::Relevance,
                    limit: 25,
                },
            )
            .await
            .unwrap();
        assert!(empty.listings.is_empty());
        assert!(empty.valid_empty);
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
