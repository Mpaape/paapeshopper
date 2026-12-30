//! Generic adapter driven by a compiled manifest. Every DSL source is one of
//! these; Rust adapters implement the same trait directly.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use shopper_domain::source::{
    AccountSecretResolver, AuthKind, HealthState, OperationName, ReadContext, ResolvedNativeKey,
    SourceAdapter, SourceDescriptor, SourceHealth, SourcePage, SourceQuery,
};
use shopper_domain::{ErrorCode, ListingDraft, SourceError, ValidatedUrl};
use shopper_extract::execute::{
    build_listing_request, build_search_request, empty_page, extract_listing, extract_search_page,
    resolve_native_from_url,
};
use shopper_extract::{CompiledOperation, CompiledSource};
use tokio::sync::Semaphore;

use crate::policy::SourceGate;
use crate::transport::{FetchRequest, Fetcher};

/// Pages are read one at a time in the whole process: a page of megabytes
/// takes many times its size while it is read, and a search asks dozens of
/// stores.
static READING: Semaphore = Semaphore::const_new(1);

/// Word asked by a probe when the manifest names none.
const PROBE_WORD: &str = "teste";

pub struct ManifestAdapter {
    source: Arc<CompiledSource>,
    fetcher: Arc<dyn Fetcher>,
    gate: SourceGate,
    credentials: Option<Arc<dyn AccountSecretResolver>>,
}

impl ManifestAdapter {
    pub fn new(source: CompiledSource, fetcher: Arc<dyn Fetcher>) -> Self {
        Self::with_credentials(source, fetcher, None)
    }

    pub fn with_credentials(
        source: CompiledSource,
        fetcher: Arc<dyn Fetcher>,
        credentials: Option<Arc<dyn AccountSecretResolver>>,
    ) -> Self {
        let policy = &source.descriptor.policy;
        let gate = SourceGate::new(policy.max_concurrent, policy.min_interval_ms);
        Self {
            source: Arc::new(source),
            fetcher,
            gate,
            credentials,
        }
    }

    pub fn compiled(&self) -> &CompiledSource {
        &self.source
    }

    fn require_collectible(&self) -> Result<(), SourceError> {
        // Whether the store is on is for who runs this to say, and the engine
        // asks before it calls. Whether it may be read at all is settled here.
        if self
            .source
            .descriptor
            .policy
            .access_basis
            .permits_collection()
        {
            Ok(())
        } else {
            Err(SourceError::new(
                ErrorCode::PolicyBlocked,
                "source is not authorized for collection (access basis under review or forbidden)",
            ))
        }
    }

    fn timeout_for(&self, ctx: &ReadContext) -> Result<u64, SourceError> {
        let policy = &self.source.descriptor.policy;
        let mut timeout = policy.request_timeout_ms;
        if let Some(deadline) = ctx.deadline {
            let remaining = (deadline - ctx.now).whole_milliseconds();
            if remaining <= 0 {
                return Err(SourceError::new(
                    ErrorCode::UpstreamTimeout,
                    "the search deadline ended before this source was called",
                ));
            }
            timeout = timeout.min(remaining as u64);
        }
        Ok(timeout.max(100))
    }

    async fn credential_headers(
        &self,
        ctx: &ReadContext,
        op: &CompiledOperation,
    ) -> Result<Vec<(String, String)>, SourceError> {
        if op.auth == AuthKind::None {
            // Public operations never touch the credential store, even if a
            // caller presents an account id.
            return Ok(Vec::new());
        }
        if op.auth != AuthKind::ApiKey {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "only api_key source operations are supported in this delivery",
            ));
        }
        let Some(header_name) = op.api_key_header.as_deref() else {
            return Err(SourceError::new(
                ErrorCode::InvalidManifest,
                "api_key operation has no header configured",
            ));
        };
        if ctx.person_id.is_none() || ctx.account_id.is_none() {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "this operation needs an authenticated person and an authorized account",
            ));
        }
        let Some(resolver) = &self.credentials else {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "account credentials are not configured",
            ));
        };
        resolver
            .resolve_headers(ctx, &self.source.descriptor.id, op.operation, header_name)
            .await
    }

    /// Reads what a page says, away from the threads that answer requests.
    async fn extract<T: Send + 'static>(
        &self,
        read: impl FnOnce(&CompiledSource) -> Result<T, SourceError> + Send + 'static,
    ) -> Result<T, SourceError> {
        let turn = READING.acquire().await;
        let source = self.source.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            read(&source)
        });
        result.await.unwrap_or_else(|_| {
            Err(SourceError::new(
                ErrorCode::InternalError,
                "reading the page failed",
            ))
        })
    }

    /// The body of a page, or nothing when a 404 is how this store says so.
    async fn read_page(
        &self,
        ctx: &ReadContext,
        op: &CompiledOperation,
        url: &ValidatedUrl,
    ) -> Result<Option<String>, SourceError> {
        let policy = &self.source.descriptor.policy;
        let timeout_ms = self.timeout_for(ctx)?;
        let request = FetchRequest {
            url: url.clone(),
            timeout_ms,
            max_body_bytes: policy.max_body_bytes,
            missing_is_answer: op.missing_is_empty,
            headers: self.credential_headers(ctx, op).await?,
        };
        let _permit = self.gate.acquire().await;
        let future = self.fetcher.fetch(request);
        match tokio::time::timeout(Duration::from_millis(timeout_ms + 250), future).await {
            Err(_) => Err(SourceError::new(
                ErrorCode::UpstreamTimeout,
                "the source did not answer before the deadline",
            )),
            Ok(result) => result.map(|response| (response.status != 404).then_some(response.body)),
        }
    }
}

fn operation(
    source: &CompiledSource,
    name: OperationName,
) -> Result<&CompiledOperation, SourceError> {
    source.operation(name).ok_or_else(|| {
        SourceError::new(
            ErrorCode::UnsupportedOperation,
            "this source does not declare the operation",
        )
    })
}

#[async_trait]
impl SourceAdapter for ManifestAdapter {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.source.descriptor
    }

    async fn search(
        &self,
        ctx: &ReadContext,
        query: &SourceQuery,
    ) -> Result<SourcePage, SourceError> {
        self.require_collectible()?;
        let Some(op) = self.source.operation(OperationName::Search) else {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "this source does not declare a search operation",
            ));
        };
        if op.auth.requires_account() && ctx.account_id.is_none() {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "this search operation needs a connected account",
            ));
        }
        let url = build_search_request(&self.source, op, query)?;
        let Some(body) = self.read_page(ctx, op, &url).await? else {
            return Ok(empty_page(op));
        };
        let query = query.clone();
        self.extract(move |source| {
            let op = operation(source, OperationName::Search)?;
            extract_search_page(source, op, &url, &query, &body)
        })
        .await
    }

    async fn get_listing(
        &self,
        ctx: &ReadContext,
        native_id: &str,
    ) -> Result<ListingDraft, SourceError> {
        self.require_collectible()?;
        let Some(op) = self.source.operation(OperationName::GetListing) else {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "this source does not declare a get_listing operation",
            ));
        };
        if op.auth.requires_account() && ctx.account_id.is_none() {
            return Err(SourceError::new(
                ErrorCode::AuthRequired,
                "this listing operation needs a connected account",
            ));
        }
        let url = build_listing_request(&self.source, op, native_id)?;
        let body = self.read_page(ctx, op, &url).await?.unwrap_or_default();
        let wanted = native_id.trim().to_owned();
        let draft = self
            .extract(move |source| {
                let op = operation(source, OperationName::GetListing)?;
                extract_listing(source, op, &url, &wanted, &body)
            })
            .await?;
        if draft.native_id.trim() != native_id.trim() {
            return Err(SourceError::new(
                ErrorCode::InvalidPayload,
                "the detail page identified another listing than the one requested",
            ));
        }
        Ok(draft)
    }

    async fn resolve_url(
        &self,
        ctx: &ReadContext,
        url: &ValidatedUrl,
    ) -> Result<ResolvedNativeKey, SourceError> {
        self.require_collectible()?;
        if !self
            .source
            .descriptor
            .operation_is_executable(OperationName::GetListing)
            && !self
                .source
                .descriptor
                .operation_is_executable(OperationName::Search)
        {
            return Err(SourceError::new(
                ErrorCode::UnsupportedOperation,
                "this source does not resolve listing URLs",
            ));
        }
        let _ = ctx;
        resolve_native_from_url(&self.source, url).ok_or_else(|| {
            SourceError::new(
                ErrorCode::NotFoundConfirmed,
                "URL does not match a listing path of this source",
            )
        })
    }

    async fn probe(&self, ctx: &ReadContext) -> Result<SourceHealth, SourceError> {
        self.require_collectible()?;
        let query = SourceQuery {
            text: self
                .source
                .ask
                .clone()
                .unwrap_or_else(|| PROBE_WORD.to_owned()),
            page: 1,
            min_price: None,
            max_price: None,
            condition: None,
            category: None,
            location: None,
            order: shopper_domain::search::SortOrder::Relevance,
            limit: 1,
        };
        let _ = self.search(ctx, &query).await?;
        Ok(SourceHealth {
            source_id: self.source.descriptor.id.clone(),
            operation: OperationName::Search,
            state: HealthState::Healthy,
            last_success_at: Some(ctx.now),
            last_attempt_at: Some(ctx.now),
            consecutive_failures: 0,
            circuit_open_until: None,
            last_error_code: None,
            message: None,
        })
    }
}
