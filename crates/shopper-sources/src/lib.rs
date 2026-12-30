//! Sources: the registry, the generic manifest adapter, the policy gate and
//! the two transports (guarded HTTP and synthetic fixtures).

pub mod fixture;
pub mod manifest_adapter;
pub mod mercado_livre;
pub mod policy;
pub mod registry;
pub mod robots;
pub mod transport;

pub use manifest_adapter::ManifestAdapter;
pub use mercado_livre::MercadoLivre;
pub use policy::{backoff_ms, circuit_should_open, SourceGate};
pub use registry::Registry;
pub use transport::{FetchRequest, FetchResponse, Fetcher, HttpFetcher};
