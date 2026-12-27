//! SQLite WAL persistence. This crate is the only place that names `sqlx`.

pub mod store;

pub use store::SqliteStore;
