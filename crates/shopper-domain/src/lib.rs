//! PaapeShopper domain: values, entities, rules and ports.
//!
//! This crate has no I/O, no clock of its own and no database. Time is always
//! passed in by the caller; identifiers are generated at the edges.

pub mod error;
pub mod ids;
pub mod money;

pub use error::{DomainError, ErrorCode};
pub use ids::*;
pub use money::{
    parse_installments, parse_localized, Currency, Installments, Money,
};
