//! Keeps the accounts that the assistant signs in with. The formats are in `specs/vault-contract.md`.

#[cfg(target_os = "linux")]
pub mod doors;
pub mod link;
pub mod service;
pub mod sites;
pub mod vault;
