//! Versioned medical image & ROI provenance vault, WORM lockdown, sync client, and NIfTI exporter.
//!
//! Layer 3: depends on `med-core`, `med-roi`, `med-io`, `med-cas`, and `med-vault-types`.

mod codec;
mod db;
mod export;
mod qa;
mod remote;
mod vault;

pub use codec::{
    collect_volume_objects, ensure_rasterized_mask_blob, load_edit_log, load_json, load_roi_set,
    load_volume, load_voxel_mask, map_cas_err, store_edit_log, store_json, store_roi_set,
    store_volume, to_cas_hash, to_object_id,
};
pub use db::{AuthPrincipal, DbCounts, MetadataDb};
pub use export::{fetch_lock_to_dir, fetch_release_to_dir};
pub use qa::{VaultQaCheck, VaultQaReport, run_vault_qa};
pub use remote::{PushOutcome, RemoteVaultClient};
pub use vault::{CheckedOutCommit, CommitInput, MergeOutcome, Vault};
