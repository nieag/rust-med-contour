//! Pure-Rust BLAKE3 content-addressed binary store with hot and WORM tiers.
//!
//! Layer 0: zero medical domain dependencies.

mod error;
mod hash;
mod store;

pub use error::{CasError, CasResult};
pub use hash::{CasHash, hash_blob};
pub use store::{CasStats, CasStore, CasTier, GcReport, ScrubReport};
