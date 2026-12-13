use std::collections::HashSet;
use std::path::Path;

use med_vault_types::{
    ActorId, BranchName, CaseId, CommitId, CreateLockRequest, CreateReleaseRequest,
    CreateTokenRequest, CreateTokenResponse, FetchManifest, LockId, LockRecord, ObjectId,
    ReleaseFetchManifest, ReleaseId, ReleaseRecord, SyncMissingBlobsRequest,
    SyncMissingBlobsResponse, SyncNegotiateRequest, SyncNegotiateResponse, SyncPushRequest,
    SyncPushResponse, SyncPushStatus, VaultError, VaultResult, VaultStatus,
};
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::de::DeserializeOwned;

use crate::codec::{map_cas_err, to_cas_hash};
use crate::export::{fetch_lock_to_dir, fetch_release_to_dir};
use crate::vault::{MergeOutcome, Vault};

/// Outcome of pushing a local branch to a remote `med-vault-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Updated {
        head_commit_id: CommitId,
        uploaded_blobs: usize,
        uploaded_commits: usize,
    },
    AutoMerged {
        merge_commit_id: CommitId,
        uploaded_blobs: usize,
    },
    ConflictBranched {
        conflict_branch: BranchName,
        local_commit_id: CommitId,
        remote_head: CommitId,
    },
    RejectedConflict {
        server_head: Option<CommitId>,
    },
}

/// Blocking HTTP client for synchronizing local vaults with `med-vault-server`.
#[derive(Debug, Clone)]
pub struct RemoteVaultClient {
    base_url: String,
    token: Option<String>,
    http: Client,
}

impl RemoteVaultClient {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> VaultResult<Self> {
        let raw = base_url.into();
        let trimmed = raw.trim().trim_end_matches('/').to_string();
        if trimmed.is_empty() {
            return Err(VaultError::InvalidInput(
                "remote base_url must not be empty".into(),
            ));
        }
        let http = Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| VaultError::Transport(format!("{e:?}")))?;
        Ok(Self {
            base_url: trimmed,
            token,
            http,
        })
    }

    pub fn status(&self) -> VaultResult<VaultStatus> {
        let req = self.http.get(format!("{}/v1/status", self.base_url));
        send_json(self.with_auth(req))
    }

    pub fn get_lock(&self, lock_id: &LockId) -> VaultResult<LockRecord> {
        let req = self
            .http
            .get(format!("{}/v1/locks/{}", self.base_url, lock_id.as_str()));
        send_json(self.with_auth(req))
    }

    pub fn create_lock(&self, payload: &CreateLockRequest) -> VaultResult<LockRecord> {
        let req = self
            .http
            .post(format!("{}/v1/locks", self.base_url))
            .json(payload);
        send_json(self.with_auth(req))
    }

    pub fn create_release(&self, payload: &CreateReleaseRequest) -> VaultResult<ReleaseRecord> {
        let req = self
            .http
            .post(format!("{}/v1/releases", self.base_url))
            .json(payload);
        send_json(self.with_auth(req))
    }

    pub fn create_token(&self, payload: &CreateTokenRequest) -> VaultResult<CreateTokenResponse> {
        let req = self
            .http
            .post(format!("{}/v1/admin/tokens", self.base_url))
            .json(payload);
        send_json(self.with_auth(req))
    }

    /// Pulls missing commits, locks, releases, branches, and CAS blobs from remote into `local`.
    pub fn pull(
        &self,
        local: &Vault,
        case_id: Option<&CaseId>,
    ) -> VaultResult<SyncNegotiateResponse> {
        let known_commits: Vec<CommitId> = local
            .list_commits(case_id)?
            .into_iter()
            .map(|c| c.commit_id)
            .collect();
        let known_locks: Vec<LockId> = local
            .list_locks(case_id)?
            .into_iter()
            .map(|l| l.lock_id)
            .collect();
        let known_releases: Vec<ReleaseId> = local
            .list_releases()?
            .into_iter()
            .map(|r| r.release_id)
            .collect();

        let neg_req = SyncNegotiateRequest {
            case_id: case_id.cloned(),
            known_commits,
            known_locks,
            known_releases,
        };
        let neg_resp: SyncNegotiateResponse = send_json(
            self.with_auth(
                self.http
                    .post(format!("{}/v1/sync/negotiate", self.base_url))
                    .json(&neg_req),
            ),
        )?;

        let mut needed = HashSet::new();
        for c in &neg_resp.missing_commits {
            needed.insert(c.volume_id.clone());
            needed.insert(c.roi_set_id.clone());
            if let Some(ref eid) = c.edit_log_id {
                needed.insert(eid.clone());
            }
            for r in &c.rois {
                needed.insert(r.authoritative_blob.clone());
            }
        }
        for l in &neg_resp.missing_locks {
            for p in &l.pinned_rois {
                needed.insert(p.authoritative_blob.clone());
                needed.insert(p.rasterized_mask_blob.clone());
            }
        }

        let mut downloaded = HashSet::new();
        for obj in &needed {
            self.download_blob_if_missing(local, obj, &mut downloaded)?;
        }
        for c in &neg_resp.missing_commits {
            self.download_volume_chunks(local, &c.volume_id, &mut downloaded)?;
        }

        local.import_pulled_metadata(&neg_resp, case_id)?;
        Ok(neg_resp)
    }

    /// Pushes local branch commits and missing CAS blobs to remote, with optional conflict merge.
    pub fn push(
        &self,
        local: &Vault,
        case_id: &CaseId,
        branch: &BranchName,
        actor: &ActorId,
        auto_merge: bool,
    ) -> VaultResult<PushOutcome> {
        let local_branch = local
            .get_branch(case_id, branch)?
            .ok_or_else(|| VaultError::NotFound(format!("local branch '{case_id}/{branch}'")))?;
        let local_head = local_branch.head_commit_id;

        let neg = self.negotiate_case(case_id, &[], &[], &[])?;
        let remote_head = neg
            .branches
            .iter()
            .find(|b| &b.case_id == case_id && &b.name == branch)
            .map(|b| b.head_commit_id.clone());

        if remote_head.as_ref() == Some(&local_head) {
            return Ok(PushOutcome::Updated {
                head_commit_id: local_head,
                uploaded_blobs: 0,
                uploaded_commits: 0,
            });
        }

        let is_fast_forward = match &remote_head {
            None => true,
            Some(rh) => local.is_ancestor(rh, &local_head)?,
        };

        let mut uploaded_blobs = 0usize;
        let server_head = if is_fast_forward {
            let (resp, uploaded, uploaded_commits) =
                self.try_push_head(local, case_id, branch, remote_head.clone(), &local_head)?;
            uploaded_blobs += uploaded;
            if resp.status == SyncPushStatus::Updated {
                return Ok(PushOutcome::Updated {
                    head_commit_id: local_head,
                    uploaded_blobs,
                    uploaded_commits,
                });
            }
            resp.server_head
        } else {
            remote_head
        };

        if !auto_merge {
            return Ok(PushOutcome::RejectedConflict { server_head });
        }

        let Some(server_head) = server_head else {
            return Ok(PushOutcome::RejectedConflict { server_head: None });
        };

        let _ = self.pull(local, Some(case_id))?;
        match local.merge_commits(case_id, branch, &local_head, &server_head, actor)? {
            MergeOutcome::CleanMerge {
                merge_commit_id, ..
            } => {
                let (retry_resp, retry_blobs, _) = self.try_push_head(
                    local,
                    case_id,
                    branch,
                    Some(server_head.clone()),
                    &merge_commit_id,
                )?;
                if retry_resp.status == SyncPushStatus::Updated {
                    Ok(PushOutcome::AutoMerged {
                        merge_commit_id,
                        uploaded_blobs: uploaded_blobs + retry_blobs,
                    })
                } else {
                    Ok(PushOutcome::RejectedConflict {
                        server_head: retry_resp.server_head,
                    })
                }
            }
            MergeOutcome::ConflictBranch {
                conflict_branch,
                local_commit_id,
                remote_commit_id,
            } => {
                let _ =
                    self.try_push_head(local, case_id, &conflict_branch, None, &local_commit_id)?;
                Ok(PushOutcome::ConflictBranched {
                    conflict_branch,
                    local_commit_id,
                    remote_head: remote_commit_id,
                })
            }
        }
    }

    /// Pulls a lock and all required CAS blobs into `local_cache`, then writes NIfTI files to `out_dir`.
    pub fn fetch_lock_remote(
        &self,
        local_cache: &Vault,
        lock_id: &LockId,
        out_dir: impl AsRef<Path>,
    ) -> VaultResult<FetchManifest> {
        let lock = self.get_lock(lock_id)?;
        let _ = self.pull(local_cache, Some(&lock.case_id))?;
        fetch_lock_to_dir(local_cache, lock_id, out_dir)
    }

    /// Pulls a release and all member locks into `local_cache`, then exports NIfTI files to `out_dir`.
    pub fn fetch_release_remote(
        &self,
        local_cache: &Vault,
        release_id: &ReleaseId,
        out_dir: impl AsRef<Path>,
    ) -> VaultResult<ReleaseFetchManifest> {
        let _ = self.pull(local_cache, None)?;
        fetch_release_to_dir(local_cache, release_id, out_dir)
    }

    fn try_push_head(
        &self,
        local: &Vault,
        case_id: &CaseId,
        branch: &BranchName,
        expected_head: Option<CommitId>,
        new_head: &CommitId,
    ) -> VaultResult<(SyncPushResponse, usize, usize)> {
        let case = local
            .get_case(case_id)?
            .ok_or_else(|| VaultError::NotFound(format!("case '{case_id}'")))?;
        let commits = local.list_commits(Some(case_id))?;

        let mut all_objs = HashSet::new();
        for c in &commits {
            for obj in local.collect_commit_objects(c)? {
                all_objs.insert(obj);
            }
        }
        let obj_list: Vec<ObjectId> = all_objs.into_iter().collect();
        let missing_resp: SyncMissingBlobsResponse = send_json(
            self.with_auth(
                self.http
                    .post(format!("{}/v1/sync/missing-blobs", self.base_url))
                    .json(&SyncMissingBlobsRequest {
                        object_ids: obj_list,
                    }),
            ),
        )?;

        let mut uploaded = 0usize;
        for obj in &missing_resp.missing {
            let hash = to_cas_hash(obj)?;
            let frame = local.cas().get_raw_frame(&hash).map_err(map_cas_err)?;
            let req = self
                .http
                .put(format!("{}/v1/blobs/{}", self.base_url, obj.as_str()))
                .body(frame);
            let resp = self.with_auth(req).send().map_err(map_reqwest_err)?;
            check_status(&resp)?;
            uploaded += 1;
        }

        let provenance_edges = local.provenance_for(new_head.as_str())?;
        let push_req = SyncPushRequest {
            case,
            branch: branch.clone(),
            expected_head,
            new_head: new_head.clone(),
            commits: commits.clone(),
            provenance_edges,
        };
        let push_resp: SyncPushResponse = send_json(
            self.with_auth(
                self.http
                    .post(format!("{}/v1/sync/push", self.base_url))
                    .json(&push_req),
            ),
        )?;
        Ok((push_resp, uploaded, commits.len()))
    }

    fn negotiate_case(
        &self,
        case_id: &CaseId,
        known_commits: &[CommitId],
        known_locks: &[LockId],
        known_releases: &[ReleaseId],
    ) -> VaultResult<SyncNegotiateResponse> {
        let req = SyncNegotiateRequest {
            case_id: Some(case_id.clone()),
            known_commits: known_commits.to_vec(),
            known_locks: known_locks.to_vec(),
            known_releases: known_releases.to_vec(),
        };
        send_json(
            self.with_auth(
                self.http
                    .post(format!("{}/v1/sync/negotiate", self.base_url))
                    .json(&req),
            ),
        )
    }

    fn download_blob_if_missing(
        &self,
        local: &Vault,
        obj: &ObjectId,
        downloaded: &mut HashSet<ObjectId>,
    ) -> VaultResult<()> {
        if !downloaded.insert(obj.clone()) {
            return Ok(());
        }
        let hash = to_cas_hash(obj)?;
        if local.cas().contains(&hash) {
            return Ok(());
        }
        let req = self
            .http
            .get(format!("{}/v1/blobs/{}", self.base_url, obj.as_str()));
        let resp = self.with_auth(req).send().map_err(map_reqwest_err)?;
        check_status(&resp)?;
        let bytes = resp.bytes().map_err(map_reqwest_err)?;
        local
            .cas()
            .put_raw_frame(&hash, &bytes)
            .map_err(map_cas_err)?;
        Ok(())
    }

    fn download_volume_chunks(
        &self,
        local: &Vault,
        volume_id: &ObjectId,
        downloaded: &mut HashSet<ObjectId>,
    ) -> VaultResult<()> {
        self.download_blob_if_missing(local, volume_id, downloaded)?;
        let manifest: med_vault_types::VolumeManifest = crate::codec::load_json(
            local.cas(),
            med_vault_types::BlobKind::VolumeManifest,
            volume_id,
        )?;
        for cid in &manifest.chunk_ids {
            self.download_blob_if_missing(local, cid, downloaded)?;
        }
        Ok(())
    }

    fn with_auth(&self, req: RequestBuilder) -> RequestBuilder {
        match &self.token {
            Some(tok) => req.bearer_auth(tok),
            None => req,
        }
    }
}

fn send_json<T: DeserializeOwned>(req: RequestBuilder) -> VaultResult<T> {
    let resp = req.send().map_err(map_reqwest_err)?;
    check_status(&resp)?;
    resp.json::<T>()
        .map_err(|e| VaultError::Serialization(e.to_string()))
}

fn check_status(resp: &Response) -> VaultResult<()> {
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    match status {
        StatusCode::UNAUTHORIZED => Err(VaultError::Unauthorized("unauthorized".into())),
        StatusCode::FORBIDDEN => Err(VaultError::Forbidden("forbidden".into())),
        StatusCode::NOT_FOUND => Err(VaultError::NotFound("remote resource not found".into())),
        StatusCode::CONFLICT => Err(VaultError::Conflict {
            branch: "remote".into(),
            expected: None,
            actual: None,
        }),
        other => Err(VaultError::Transport(format!("HTTP {other}"))),
    }
}

fn map_reqwest_err(err: reqwest::Error) -> VaultError {
    VaultError::Transport(format!("{err:?}"))
}
