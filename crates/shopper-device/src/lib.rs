//! Reads the offers an application of a store shows on an Android device, for
//! the person who owns the device, and tells them to the shop.
//!
//! An application is a description (`apps/*.yaml`): what to open and how a
//! card is recognised. The program never writes in an application, never buys
//! and never passes a verification: it opens a search, scrolls, reads, and
//! opens an offer only to read its link.

pub mod adb;
pub mod amount;
pub mod apps;
pub mod config;
pub mod list;
pub mod picture;
pub mod proof;
pub mod screen;
pub mod shop;
pub mod visit;
pub mod work;
