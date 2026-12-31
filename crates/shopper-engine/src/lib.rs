//! PaapeShopper use cases. Every surface (REST, MCP, web, paapeOS adapter and
//! the background worker) calls these functions; none of them knows which
//! surface invoked it or which HTTP framework sits in front.

pub mod accounts;
pub mod activity;
pub mod auth;
pub mod browser;
pub mod capabilities;
pub mod clock;
pub mod cursor;
pub mod devices;
pub mod drafts;
pub mod error;
pub mod favorites;
pub mod idempotency;
pub mod listings;
pub mod market;
pub mod official;
pub mod photos;
pub mod portal;
pub mod requests;
pub mod retention;
pub mod search;
pub mod secrets;
pub mod sellers;
pub mod sources;
pub mod storefront;
pub mod watches;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use shopper_domain::device_terms::{StoreTerms, SHIPPED_TERMS};
use shopper_domain::official::OfficialApi;
use shopper_domain::ports::{ActionRunner, Repository};
use shopper_domain::source::SourceRegistry;
use shopper_domain::{Currency, SourceId};
use tokio::sync::{broadcast, watch, Mutex, Semaphore};

pub use clock::{Clock, FixedClock, SystemClock};
pub use error::EngineError;
pub use secrets::{AccountVault, MasterKey};

/// How long an opaque results cursor stays valid.
pub const CURSOR_TTL_SECONDS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// When a search stops asking. Results are shown as they come, so this
    /// only bounds the last stores of a long list.
    pub search_deadline_seconds: u64,
    /// How long one store may take to answer. It then gives its place to the
    /// next one.
    pub search_source_seconds: u64,
    /// How many stores are asked at the same time, by all searches together.
    pub search_source_concurrency: usize,
    /// Days a listing nobody kept is remembered after it was last seen.
    pub listing_days: i64,
    /// Maximum pages fetched per source in one search.
    pub search_max_pages_per_source: u16,
    /// Reference currency for price ordering when the request names none.
    pub default_currency: Currency,
    /// How long a worker owns a leased watch.
    pub watch_lease_seconds: u64,
    /// How many watches one scheduler tick evaluates at most.
    pub watch_batch_size: u32,
    /// Circuit-breaker cooldown recorded in source health.
    pub circuit_cooldown_seconds: u64,
    /// Optional operator bootstrap token (all scopes, person `operator`).
    pub admin_token: Option<String>,
    /// Internal URL of the supervised browser worker (no Ingress).
    pub browser_url: Option<String>,
    /// The store read through its own API, when this build has one.
    pub official_api: Option<Arc<dyn OfficialApi>>,
    /// Address people open this server at; a store sends them back to it.
    /// Without it, no picture of a device is kept: there would be no address
    /// to show it at.
    pub public_url: Option<String>,
    /// The terms of each store as they were read. A device reads no store
    /// that is not here.
    pub device_terms: &'static [StoreTerms],
    /// The pages know who a person is by the sign-in of paapeOS. Without it
    /// nobody could confirm, so nothing can be asked for.
    pub person_confirms: bool,
    /// What acts in a store after a yes. No release connects one.
    pub action_runner: Option<Arc<dyn ActionRunner>>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            search_deadline_seconds: 45,
            search_source_seconds: 12,
            search_source_concurrency: 8,
            listing_days: 90,
            search_max_pages_per_source: 10,
            default_currency: Currency::parse("BRL").expect("BRL is valid"),
            watch_lease_seconds: 120,
            watch_batch_size: 10,
            circuit_cooldown_seconds: 900,
            admin_token: None,
            browser_url: None,
            official_api: None,
            public_url: None,
            device_terms: SHIPPED_TERMS,
            person_confirms: false,
            action_runner: None,
        }
    }
}

/// Event broadcast for SSE subscribers of a search run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SearchEvent {
    pub search_id: shopper_domain::SearchId,
    pub state: shopper_domain::search::SearchState,
    pub sources: Vec<shopper_domain::search::SourceStatus>,
}

pub struct Engine {
    pub(crate) devices: devices::Devices,
    pub(crate) repo: Arc<dyn Repository>,
    pub(crate) registry: Arc<dyn SourceRegistry>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) config: EngineConfig,
    pub(crate) cursor_secret: [u8; 32],
    pub(crate) events: broadcast::Sender<SearchEvent>,
    /// Places of the stores being asked now, shared by every search.
    pub(crate) asking: Semaphore,
    /// Cancellation signals for searches running in this process.
    pub(crate) running: Mutex<HashMap<shopper_domain::SearchId, watch::Sender<bool>>>,
    /// Held while a search is looked up or started, so one page is one search.
    pub(crate) opening: Mutex<()>,
    pub(crate) vault: Arc<AccountVault>,
    pub(crate) portal: Mutex<portal::PortalState>,
    pub(crate) browser_logins: Mutex<browser::BrowserState>,
    pub(crate) official: official::OfficialState,
    pub(crate) desk: requests::Desk,
    /// Idempotency keys of the calls running in this process.
    pub(crate) keys_in_use: std::sync::Mutex<HashSet<String>>,
}

impl Engine {
    pub async fn new(
        repo: Arc<dyn Repository>,
        registry: Arc<dyn SourceRegistry>,
        clock: Arc<dyn Clock>,
        config: EngineConfig,
    ) -> Result<Arc<Self>, EngineError> {
        let vault = Arc::new(AccountVault::new(repo.clone(), None));
        Self::with_vault(repo, registry, clock, config, vault).await
    }

    pub async fn with_vault(
        repo: Arc<dyn Repository>,
        registry: Arc<dyn SourceRegistry>,
        clock: Arc<dyn Clock>,
        config: EngineConfig,
        vault: Arc<AccountVault>,
    ) -> Result<Arc<Self>, EngineError> {
        let secret = repo
            .get_or_init_secret("cursor_hmac_key", 32)
            .await
            .map_err(EngineError::from)?;
        let paired = repo.all_devices().await.map_err(EngineError::from)?;
        let mut consents = repo.all_consents().await.map_err(EngineError::from)?;
        consents.retain(|consent| {
            // A yes to an older reading of the terms is asked again.
            config.device_terms.iter().any(|terms| {
                terms.app == consent.app.as_str() && terms.read_on == consent.terms_read_on
            })
        });
        let mut cursor_secret = [0u8; 32];
        cursor_secret.copy_from_slice(&secret[..32]);
        let (events, _) = broadcast::channel(512);
        Ok(Arc::new(Self {
            devices: devices::Devices::new(paired, consents),
            repo,
            registry,
            clock,
            asking: Semaphore::new(config.search_source_concurrency.max(1)),
            config,
            cursor_secret,
            events,
            running: Mutex::new(HashMap::new()),
            opening: Mutex::new(()),
            vault,
            portal: Mutex::new(portal::PortalState::default()),
            browser_logins: Mutex::new(browser::BrowserState::default()),
            official: official::OfficialState::default(),
            desk: requests::Desk::default(),
            keys_in_use: std::sync::Mutex::default(),
        }))
    }

    pub fn account_vault(&self) -> Arc<AccountVault> {
        self.vault.clone()
    }

    pub fn now(&self) -> time::OffsetDateTime {
        self.clock.now()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SearchEvent> {
        self.events.subscribe()
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn repository(&self) -> Arc<dyn Repository> {
        self.repo.clone()
    }

    pub fn registry(&self) -> Arc<dyn SourceRegistry> {
        self.registry.clone()
    }

    pub(crate) fn emit(&self, event: SearchEvent) {
        // No subscriber is a normal situation (CLI, MCP).
        let _ = self.events.send(event);
    }

    pub(crate) fn default_reference_currency(
        &self,
        filters: &shopper_domain::search::SearchFilters,
    ) -> Currency {
        filters
            .currency
            .clone()
            .or_else(|| filters.max_price.as_ref().map(|m| m.currency().clone()))
            .or_else(|| filters.min_price.as_ref().map(|m| m.currency().clone()))
            .unwrap_or_else(|| self.config.default_currency.clone())
    }
}

pub(crate) fn source_not_found(id: &SourceId) -> EngineError {
    EngineError::coded(
        shopper_domain::ErrorCode::NotFound,
        format!("source '{id}' is not registered"),
    )
}
