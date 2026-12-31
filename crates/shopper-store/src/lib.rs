//! SQLite WAL persistence. This crate is the only place that names `sqlx`.

mod devices;
mod drafts;
mod requests;
mod retention;
pub mod store;

pub use store::SqliteStore;
