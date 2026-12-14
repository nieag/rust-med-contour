use std::collections::HashSet;

use med_cas::{GcReport, ScrubReport};
use med_vault_types::{ActorId, Role, VaultError, VaultResult, VaultStatus};
use rand::RngCore;
use rand::rngs::OsRng;

use crate::codec::{collect_volume_objects, map_cas_err, to_cas_hash};
use crate::db::AuthPrincipal;

use super::{Vault, hex_encode, unix_now_secs};

impl Vault {
    /// Reclaims unreferenced hot blobs while keeping all active branches and WORM locks intact.
    pub fn gc_hot(&self) -> VaultResult<GcReport> {
        let root_objs = self.db.live_object_ids()?;
        let mut live_hashes = HashSet::new();
        for obj in root_objs {
            let hash = to_cas_hash(&obj)?;
            live_hashes.insert(hash);
            if let Ok(vol_objs) = collect_volume_objects(&self.cas, &obj) {
                for vo in vol_objs {
                    live_hashes.insert(to_cas_hash(&vo)?);
                }
            }
        }
        self.cas.gc_hot(&live_hashes).map_err(map_cas_err)
    }

    /// Scrubs all CAS blobs on disk for bit rot.
    pub fn scrub(&self) -> VaultResult<ScrubReport> {
        self.cas.scrub().map_err(map_cas_err)
    }

    /// Runs full verification: CAS scrub, audit hash chain check, and DB immutability triggers.
    pub fn verify_all(&self) -> VaultResult<ScrubReport> {
        let report = self.scrub()?;
        if !report.corrupted.is_empty() {
            return Err(VaultError::Corrupted(format!(
                "corrupted CAS blobs: {}",
                report.corrupted.join(", ")
            )));
        }
        if !self.db.verify_audit_chain()? {
            return Err(VaultError::Corrupted(
                "audit log hash chain verification failed".into(),
            ));
        }
        self.db.verify_immutability_triggers()?;
        Ok(report)
    }

    pub fn status(&self) -> VaultResult<VaultStatus> {
        let counts = self.db.counts()?;
        let cas_stats = self.cas.stats().map_err(map_cas_err)?;
        let audit_chain_valid = self.db.verify_audit_chain()?;
        Ok(VaultStatus {
            cases: counts.cases,
            commits: counts.commits,
            branches: counts.branches,
            locks: counts.locks,
            releases: counts.releases,
            hot_blobs: cas_stats.hot_blobs,
            worm_blobs: cas_stats.worm_blobs,
            hot_bytes: cas_stats.hot_bytes,
            worm_bytes: cas_stats.worm_bytes,
            audit_entries: counts.audit_entries,
            audit_chain_valid,
            signer_pubkey: Some(self.signer_pubkey_hex()),
        })
    }

    pub fn ensure_bootstrap_admin(
        &self,
        override_token: Option<&str>,
    ) -> VaultResult<Option<String>> {
        let admin = ActorId::new("admin")?;
        if let Some(tok) = override_token {
            self.db
                .store_token(tok, &admin, Role::Admin, "bootstrap", unix_now_secs())?;
            return Ok(Some(tok.to_string()));
        }
        if self.db.has_any_active_tokens()? {
            return Ok(None);
        }
        let generated = generate_bearer_token();
        self.db.store_token(
            &generated,
            &admin,
            Role::Admin,
            "bootstrap-auto",
            unix_now_secs(),
        )?;
        Ok(Some(generated))
    }

    pub fn create_api_token(
        &self,
        actor: &ActorId,
        role: Role,
        label: impl Into<String>,
    ) -> VaultResult<String> {
        let tok = generate_bearer_token();
        self.db
            .store_token(&tok, actor, role, &label.into(), unix_now_secs())?;
        Ok(tok)
    }

    pub fn store_specific_token(
        &self,
        raw_token: &str,
        actor: &ActorId,
        role: Role,
        label: impl Into<String>,
    ) -> VaultResult<()> {
        self.db
            .store_token(raw_token, actor, role, &label.into(), unix_now_secs())
    }

    pub fn authenticate_token(&self, raw_token: &str) -> VaultResult<AuthPrincipal> {
        self.db.authenticate_token(raw_token)
    }
}

fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    format!("mv1_{}", hex_encode(&bytes))
}
