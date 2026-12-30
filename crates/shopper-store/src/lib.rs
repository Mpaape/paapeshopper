//! SQLite WAL persistence. This crate is the only place that names `sqlx`.

mod devices;
pub mod store;

pub use store::SqliteStore;
