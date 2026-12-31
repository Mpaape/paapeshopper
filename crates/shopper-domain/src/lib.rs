//! PaapeShopper domain: values, entities, rules and ports.
//!
//! This crate has no I/O, no clock of its own and no database. Time is always
//! passed in by the caller; identifiers are generated at the edges.

pub mod accounts;
pub mod auth;
pub mod contacts;
pub mod device_terms;
pub mod devices;
pub mod drafts;
pub mod error;
pub mod facets;
pub mod filters;
pub mod ids;
pub mod listing;
pub mod matching;
pub mod money;
pub mod normalize;
pub mod official;
pub mod ordering;
pub mod ports;
pub mod requests;
pub mod search;
pub mod source;
pub mod validated_url;
pub mod watch;

pub use error::{DomainError, ErrorCode, SourceError};
pub use ids::*;
pub use listing::{
    product_code, Availability, Condition, FieldProvenance, ListingDraft, ListingObservation,
    Location, Offer, PriceKind, Seller, Shipping, MAX_NATIVE_ID_CHARS,
};
pub use money::{parse_installments, parse_localized, Currency, Installments, Money};
pub use validated_url::ValidatedUrl;
