//! opcore: 1Password access for Rust CLIs, through the 1Password SDK's core
//! WebAssembly run in wasmi (docs/adr/0001), with a sealed local copy of a
//! vault's items (docs/adr/0002).
//!
//! `Client::sign_in` signs in with a service account token; its calls
//! list, read, create, edit, archive and delete items, spending the least of
//! the Budget. Items are the SDK's model (`Item`), whose correspondence to
//! `op`'s JSON is on `item`.
mod client;
pub mod core;
mod http;
pub mod item;
mod kernel;

pub use client::{Client, Error};
pub use item::{Category, FieldType, Item, ItemField, ItemParams, ItemSection, Listed};
