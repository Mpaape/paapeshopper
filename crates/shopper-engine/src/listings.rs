//! Listing detail, URL resolution and refresh.

use shopper_domain::auth::Principal;
use shopper_domain::ports::SourceOutcome;
use shopper_domain::search::ListingDetail;
use shopper_domain::source::{OperationName, ReadContext, SourceDescriptor};
use shopper_domain::{ErrorCode, ListingId, Offer, SourceId, ValidatedUrl};

use crate::error::EngineError;
use crate::{source_not_found, Engine};

/// Minimum spacing between refreshes of the same listing, on top of source
/// policy; protects origins from refresh loops.
pub const MIN_REFRESH_INTERVAL_SECONDS: i64 = 5;

impl Engine {
    pub async fn get_listing(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<ListingDetail, EngineError> {
        self.require_visible(&principal.person_id, id).await?;
        self.repo
            .get_listing_detail(id)
            .await
            .map_err(EngineError::from)?
            .ok_or_else(|| EngineError::coded(ErrorCode::NotFound, "listing not found"))
    }

    pub async fn listing_prices(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<Vec<Offer>, EngineError> {
        self.require_visible(&principal.person_id, id).await?;
        self.repo
            .listing_prices(id)
            .await
            .map_err(EngineError::from)
    }

    /// Finds the registered source that owns a listing URL. Returns the
    /// first authorized match, or the first match when none is authorized so
    /// the caller can report `policy_blocked` honestly.
    fn source_for_host(&self, url: &ValidatedUrl) -> Option<SourceDescriptor> {
        let host = url.host()?;
        let candidates: Vec<SourceDescriptor> = self
            .registry
            .descriptors()
            .into_iter()
            .filter(|descriptor| descriptor.host_allowed(&host))
            .collect();
        candidates
            .iter()
            .find(|descriptor| {
                descriptor.policy.access_basis.permits_collection()
                    && descriptor.supports(OperationName::GetListing)
            })
            .or_else(|| candidates.first())
            .cloned()
    }

    async fn read_and_record(
        &self,
        descriptor: &SourceDescriptor,
        url: &ValidatedUrl,
        person: &shopper_domain::PersonId,
    ) -> Result<ListingDetail, (shopper_domain::SourceError, Option<ListingId>)> {
        let source_id: SourceId = descriptor.id.clone();
        let adapter = self.registry.adapter(&source_id).ok_or_else(|| {
            (
                shopper_domain::SourceError::new(
                    ErrorCode::InternalError,
                    "source adapter is not available",
                ),
                None,
            )
        })?;
        let now = self.now();
        let ctx = ReadContext {
            now,
            person_id: Some(person.clone()),
            account_id: None,
            correlation_id: format!("listing:{source_id}"),
            deadline: Some(now + time::Duration::seconds(20)),
        };
        let started = std::time::Instant::now();
        let result = async {
            let resolved = adapter.resolve_url(&ctx, url).await?;
            adapter.get_listing(&ctx, &resolved.native_id).await
        }
        .await;
        let outcome_at = self.now();
        match result {
            Ok(draft) => {
                let version = format!("{}@{}", descriptor.id, descriptor.version);
                let recorded = self
                    .repo
                    .record_listing(&source_id, "public", &draft, outcome_at, &version)
                    .await
                    .map_err(|e| {
                        (
                            shopper_domain::SourceError::new(
                                ErrorCode::InternalError,
                                "listing could not be stored",
                            ),
                            {
                                let _ = e;
                                None
                            },
                        )
                    })?;
                let outcome = SourceOutcome {
                    at: outcome_at,
                    ok: true,
                    error: None,
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let _ = self
                    .repo
                    .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                    .await;
                let detail = self
                    .repo
                    .get_listing_detail(&recorded.listing_id)
                    .await
                    .map_err(|_| {
                        (
                            shopper_domain::SourceError::new(
                                ErrorCode::InternalError,
                                "listing could not be read back",
                            ),
                            None,
                        )
                    })?
                    .ok_or_else(|| {
                        (
                            shopper_domain::SourceError::new(
                                ErrorCode::InternalError,
                                "listing could not be read back",
                            ),
                            None,
                        )
                    })?;
                Ok(detail)
            }
            Err(error) => {
                let outcome = SourceOutcome {
                    at: outcome_at,
                    ok: false,
                    error: Some(error.clone()),
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let _ = self
                    .repo
                    .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                    .await;
                Err((error, None))
            }
        }
    }

    /// Resolves a listing URL of a registered source and reads it. URLs of
    /// hosts outside every manifest, or on private addresses, are refused
    /// before any request (`AC-17`).
    pub async fn resolve_url(
        &self,
        principal: &Principal,
        url: &str,
    ) -> Result<ListingDetail, EngineError> {
        let parsed = ValidatedUrl::parse(url).map_err(|e| {
            EngineError::coded(
                ErrorCode::InvalidRequest,
                format!("invalid listing URL: {e}"),
            )
        })?;
        let host = parsed
            .host()
            .ok_or_else(|| EngineError::coded(ErrorCode::InvalidRequest, "invalid listing URL"))?;
        // Refuse local and private hosts before even looking at sources or
        // opening a connection.
        if matches!(
            host.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "169.254.169.254"
        ) || host.ends_with(".local")
            || host.ends_with(".localhost")
            || host.ends_with(".internal")
        {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "this host is not reachable by the collector",
            ));
        }
        let Some(descriptor) = self.source_for_host(&parsed) else {
            return Err(EngineError::coded(
                ErrorCode::NotFound,
                "URL does not belong to any registered source",
            ));
        };
        if !self.effective_enabled(&descriptor).await? {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "the source of this URL is not authorized or is disabled",
            ));
        }
        if !descriptor.supports(OperationName::GetListing) {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "the source of this URL does not support reading a listing from a URL",
            ));
        }
        match self
            .read_and_record(&descriptor, &parsed, &principal.person_id)
            .await
        {
            Ok(detail) => Ok(detail),
            Err((error, _)) => Err(EngineError::Source(error)),
        }
    }

    /// Revalidates a listing inside quotas. On failure the last known data
    /// stays and is marked `stale`; availability is never changed by a
    /// network failure (`AC-14`).
    pub async fn refresh_listing(
        &self,
        principal: &Principal,
        id: &ListingId,
    ) -> Result<ListingDetail, EngineError> {
        let detail = self.get_listing(principal, id).await?;
        if self.read_by_device(id).await {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "this listing was read in an application; search again to see it as it is now",
            ));
        }
        let now = self.now();
        if let Some(last_attempt) = detail.last_attempt_at {
            let elapsed = (now - last_attempt).whole_seconds();
            if elapsed < MIN_REFRESH_INTERVAL_SECONDS {
                return Err(EngineError::Coded {
                    code: ErrorCode::TooManyRequests,
                    message: "listing was refreshed too recently; wait before refreshing again"
                        .into(),
                    retryable: true,
                    retry_after_seconds: Some((MIN_REFRESH_INTERVAL_SECONDS - elapsed) as u64),
                });
            }
        }
        let source_id = detail.card.source_id.clone();
        let descriptor = self
            .registry
            .descriptor(&source_id)
            .ok_or_else(|| source_not_found(&source_id))?;
        let official = self.official_ready(&principal.person_id, &source_id).await;
        if !official && !self.reads_openly(&descriptor).await? {
            return Err(EngineError::coded(
                ErrorCode::PolicyBlocked,
                "the source of this listing is not authorized or is disabled",
            ));
        }
        if !official && !descriptor.supports(OperationName::GetListing) {
            return Err(EngineError::coded(
                ErrorCode::UnsupportedOperation,
                "the source does not support refreshing a listing",
            ));
        }
        let Some(adapter) = self.registry.adapter(&source_id) else {
            return Err(source_not_found(&source_id));
        };
        let ctx = ReadContext {
            now,
            person_id: Some(principal.person_id.clone()),
            account_id: None,
            correlation_id: format!("refresh:{id}"),
            deadline: Some(now + time::Duration::seconds(20)),
        };
        let started = std::time::Instant::now();
        let read = if official {
            self.official_listing(&principal.person_id, &source_id, &detail.card.native_id)
                .await
        } else {
            adapter.get_listing(&ctx, &detail.card.native_id).await
        };
        match read {
            Ok(draft) => {
                let version = format!("{}@{}", descriptor.id, descriptor.version);
                match self
                    .repo
                    .record_listing(&source_id, "public", &draft, now, &version)
                    .await
                {
                    Ok(recorded) => {
                        let outcome = SourceOutcome {
                            at: now,
                            ok: true,
                            error: None,
                            latency_ms: Some(started.elapsed().as_millis() as u64),
                            circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                        };
                        let _ = self
                            .repo
                            .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                            .await;
                        self.get_listing(principal, &recorded.listing_id).await
                    }
                    Err(error) => Err(error.into()),
                }
            }
            Err(error) => {
                let _ = self.repo.mark_listing_refresh_failed(id, now).await;
                let outcome = SourceOutcome {
                    at: now,
                    ok: false,
                    error: Some(error.clone()),
                    latency_ms: Some(started.elapsed().as_millis() as u64),
                    circuit_cooldown_seconds: self.config.circuit_cooldown_seconds,
                };
                let _ = self
                    .repo
                    .record_source_outcome(&source_id, OperationName::GetListing, &outcome)
                    .await;
                Err(EngineError::Source(error))
            }
        }
    }
}
