//! opcore: 1Password access for Rust CLIs, through the 1Password SDK's core
//! WebAssembly run in wasmi (docs/adr/0001), with a sealed local copy of a
//! vault's items (docs/adr/0002), whose writes the vault cannot take wait
//! in a sealed factum log until a Sync pushes them (docs/adr/0003); on
//! demand every write is staged there until the tool pushes (docs/adr/0006).
//!
//! `Client::sign_in` signs in with a service account token; its calls
//! list, read, create, edit, archive and delete items, spending the least of
//! the Budget. Items are the SDK's model (`Item`), whose correspondence to
//! `op`'s JSON is on `item`. `Copy::open` keeps a tool's items sealed on
//! disk and answers them with no sign-in on demand (docs/adr/0005) or
//! within its Life, its pending writes applied; `Sealer` is its seal, offered for a tool's own state.
mod change;
mod client;
mod copy;
pub mod core;
mod http;
pub mod item;
mod kernel;
mod pending;
mod private;
mod sealed;

pub use client::{Client, Error};
pub use copy::{Copy, PendingWrite, Syncs};
pub use item::{Category, FieldType, Item, ItemField, ItemParams, ItemSection, Listed};
pub use sealed::Sealer;
