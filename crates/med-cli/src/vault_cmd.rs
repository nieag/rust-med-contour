use std::path::PathBuf;

use clap::{Subcommand, ValueEnum};
use med_io::{generate_phantom, read_nifti_file};
use med_roi::RoiSet;
use med_vault::{
    CommitInput, RemoteVaultClient, Vault, fetch_lock_to_dir, fetch_release_to_dir, run_vault_qa,
};
use med_vault_types::{
    ActorId, BranchName, CaseId, CommitId, LockId, ProvenanceEdgeKind, ReleaseId, Role,
};

use crate::CliPhantom;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliRole {
    Viewer,
    Editor,
    Reviewer,
    Admin,
}

impl From<CliRole> for Role {
    fn from(v: CliRole) -> Self {
        match v {
            CliRole::Viewer => Self::Viewer,
            CliRole::Editor => Self::Editor,
            CliRole::Reviewer => Self::Reviewer,
            CliRole::Admin => Self::Admin,
        }
    }
}

/// Subcommands for versioned provenance storage, lockdown, sync, and rasterized export.
#[derive(Debug, Subcommand)]
pub enum VaultCommands {
    /// Initialize a local vault directory and print status.
    Init {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
    },
    /// Show counts, CAS storage usage, and audit chain status.
    Status {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
    },
    /// Import a synthetic phantom into a vault case and commit it.
    ImportPhantom {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        case: String,
        #[arg(long, value_enum, default_value_t = CliPhantom::Pelvis)]
        phantom: CliPhantom,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long, default_value = "cli-user")]
        author: String,
        #[arg(long, default_value = "Imported synthetic phantom")]
        message: String,
    },
    /// Import a NIfTI volume into a vault case and commit it.
    ImportNifti {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        case: String,
        #[arg(long)]
        nifti: PathBuf,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long, default_value = "cli-user")]
        author: String,
        #[arg(long, default_value = "Imported NIfTI volume")]
        message: String,
    },
    /// List commits for a case (or all cases).
    Log {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        case: Option<String>,
    },
    /// Irreversibly lock a commit into WORM storage with rasterized ROI masks.
    Lock {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        actor: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        lock_id: Option<String>,
    },
    /// Create a named immutable release over one or more locked versions.
    Release {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        release_id: String,
        #[arg(long)]
        description: String,
        #[arg(long)]
        actor: String,
        #[arg(long = "lock", required = true)]
        locks: Vec<String>,
    },
    /// Fetch a locked version locally as rasterized NIfTI volumes and manifest.json.
    Fetch {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        lock_id: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        remote: Option<String>,
        #[arg(long, env = "MED_VAULT_TOKEN")]
        token: Option<String>,
    },
    /// Fetch an entire locked release locally as rasterized NIfTI volumes.
    FetchRelease {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        release_id: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        remote: Option<String>,
        #[arg(long, env = "MED_VAULT_TOKEN")]
        token: Option<String>,
    },
    /// Push a local case branch to a remote med-vault-server.
    Push {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        remote: String,
        #[arg(long)]
        case: String,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long, default_value = "cli-user")]
        actor: String,
        #[arg(long, env = "MED_VAULT_TOKEN")]
        token: Option<String>,
        #[arg(long, default_value_t = true)]
        auto_merge: bool,
    },
    /// Pull missing commits, locks, releases, and CAS blobs from a remote med-vault-server.
    Pull {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        remote: String,
        #[arg(long)]
        case: Option<String>,
        #[arg(long, env = "MED_VAULT_TOKEN")]
        token: Option<String>,
    },
    /// Mint an API bearer token directly in a local vault database.
    CreateToken {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
        #[arg(long)]
        actor: String,
        #[arg(long, value_enum)]
        role: CliRole,
        #[arg(long, default_value = "cli-token")]
        label: String,
    },
    /// Verify CAS hashes, audit log hash chain, and SQLite immutability triggers.
    Verify {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
    },
    /// Reclaim unreferenced draft blobs from the hot tier (never touches WORM locks).
    Gc {
        #[arg(long, default_value = ".med-vault")]
        vault: PathBuf,
    },
    /// Run the automated Vault Provenance & Sync QA suite.
    Qa {
        #[arg(long, default_value = "artifacts/vault_qa")]
        out: PathBuf,
    },
}

pub fn run_vault_command(cmd: VaultCommands) -> Result<bool, Box<dyn std::error::Error>> {
    match cmd {
        VaultCommands::Init { vault } => {
            let v = Vault::open(&vault)?;
            println!("{}", serde_json::to_string_pretty(&v.status()?)?);
            Ok(true)
        }
        VaultCommands::Status { vault } => {
            let v = Vault::open(&vault)?;
            println!("{}", serde_json::to_string_pretty(&v.status()?)?);
            Ok(true)
        }
        VaultCommands::ImportPhantom {
            vault,
            case,
            phantom,
            branch,
            author,
            message,
        } => {
            let v = Vault::open(&vault)?;
            let case_id = CaseId::new(case)?;
            let branch_name = BranchName::new(branch)?;
            let actor = ActorId::new(author)?;
            let (vol, mut rois) = generate_phantom(phantom.into())?;
            if v.get_case(&case_id)?.is_none() {
                v.create_case(
                    case_id.clone(),
                    None,
                    &vol.modality,
                    &vol.series_description,
                )?;
            }
            let expected_head = v
                .get_branch(&case_id, &branch_name)?
                .map(|b| b.head_commit_id);
            let parents = expected_head.iter().cloned().collect();
            let commit = v.commit_state(CommitInput {
                case_id: &case_id,
                branch: &branch_name,
                expected_branch_head: expected_head,
                parents,
                volume: &vol,
                rois: &mut rois,
                edit_commands: &[],
                author: &actor,
                message: &message,
                initial_provenance: vec![(
                    ProvenanceEdgeKind::ImportedFrom,
                    format!("phantom:{phantom:?}"),
                    serde_json::json!({}),
                )],
            })?;
            println!("{}", serde_json::to_string_pretty(&commit)?);
            Ok(true)
        }
        VaultCommands::ImportNifti {
            vault,
            case,
            nifti,
            branch,
            author,
            message,
        } => {
            let v = Vault::open(&vault)?;
            let case_id = CaseId::new(case)?;
            let branch_name = BranchName::new(branch)?;
            let actor = ActorId::new(author)?;
            let vol = read_nifti_file(&nifti)?;
            let mut rois = RoiSet::new();
            if v.get_case(&case_id)?.is_none() {
                v.create_case(
                    case_id.clone(),
                    None,
                    &vol.modality,
                    &vol.series_description,
                )?;
            }
            let expected_head = v
                .get_branch(&case_id, &branch_name)?
                .map(|b| b.head_commit_id);
            let parents = expected_head.iter().cloned().collect();
            let commit = v.commit_state(CommitInput {
                case_id: &case_id,
                branch: &branch_name,
                expected_branch_head: expected_head,
                parents,
                volume: &vol,
                rois: &mut rois,
                edit_commands: &[],
                author: &actor,
                message: &message,
                initial_provenance: vec![(
                    ProvenanceEdgeKind::ImportedFrom,
                    format!("nifti:{}", nifti.display()),
                    serde_json::json!({}),
                )],
            })?;
            println!("{}", serde_json::to_string_pretty(&commit)?);
            Ok(true)
        }
        VaultCommands::Log { vault, case } => {
            let v = Vault::open(&vault)?;
            let cid = case.map(CaseId::new).transpose()?;
            let commits = v.list_commits(cid.as_ref())?;
            println!("{}", serde_json::to_string_pretty(&commits)?);
            Ok(true)
        }
        VaultCommands::Lock {
            vault,
            commit,
            actor,
            reason,
            lock_id,
        } => {
            let v = Vault::open(&vault)?;
            let commit_id = CommitId::parse(commit)?;
            let actor_id = ActorId::new(actor)?;
            let explicit = lock_id.map(LockId::new).transpose()?;
            let lock = v.lock_commit(&commit_id, &actor_id, reason, explicit)?;
            println!("{}", serde_json::to_string_pretty(&lock)?);
            Ok(true)
        }
        VaultCommands::Release {
            vault,
            release_id,
            description,
            actor,
            locks,
        } => {
            let v = Vault::open(&vault)?;
            let rid = ReleaseId::new(release_id)?;
            let actor_id = ActorId::new(actor)?;
            let lock_ids = locks
                .into_iter()
                .map(LockId::new)
                .collect::<Result<Vec<_>, _>>()?;
            let rel = v.create_release(rid, description, lock_ids, &actor_id)?;
            println!("{}", serde_json::to_string_pretty(&rel)?);
            Ok(true)
        }
        VaultCommands::Fetch {
            vault,
            lock_id,
            out,
            remote,
            token,
        } => {
            let v = Vault::open(&vault)?;
            let lid = LockId::new(lock_id)?;
            let manifest = match remote {
                Some(url) => {
                    RemoteVaultClient::new(url, token)?.fetch_lock_remote(&v, &lid, &out)?
                }
                None => fetch_lock_to_dir(&v, &lid, &out)?,
            };
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(true)
        }
        VaultCommands::FetchRelease {
            vault,
            release_id,
            out,
            remote,
            token,
        } => {
            let v = Vault::open(&vault)?;
            let rid = ReleaseId::new(release_id)?;
            let manifest = match remote {
                Some(url) => {
                    RemoteVaultClient::new(url, token)?.fetch_release_remote(&v, &rid, &out)?
                }
                None => fetch_release_to_dir(&v, &rid, &out)?,
            };
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(true)
        }
        VaultCommands::Push {
            vault,
            remote,
            case,
            branch,
            actor,
            token,
            auto_merge,
        } => {
            let v = Vault::open(&vault)?;
            let client = RemoteVaultClient::new(remote, token)?;
            let case_id = CaseId::new(case)?;
            let branch_name = BranchName::new(branch)?;
            let actor_id = ActorId::new(actor)?;
            let outcome = client.push(&v, &case_id, &branch_name, &actor_id, auto_merge)?;
            println!("{outcome:?}");
            Ok(true)
        }
        VaultCommands::Pull {
            vault,
            remote,
            case,
            token,
        } => {
            let v = Vault::open(&vault)?;
            let client = RemoteVaultClient::new(remote, token)?;
            let cid = case.map(CaseId::new).transpose()?;
            let resp = client.pull(&v, cid.as_ref())?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
            Ok(true)
        }
        VaultCommands::CreateToken {
            vault,
            actor,
            role,
            label,
        } => {
            let v = Vault::open(&vault)?;
            let actor_id = ActorId::new(actor)?;
            let token = v.create_api_token(&actor_id, role.into(), label)?;
            println!("{token}");
            Ok(true)
        }
        VaultCommands::Verify { vault } => {
            let v = Vault::open(&vault)?;
            let report = v.verify_all()?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(report.corrupted.is_empty())
        }
        VaultCommands::Gc { vault } => {
            let v = Vault::open(&vault)?;
            let report = v.gc_hot()?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(true)
        }
        VaultCommands::Qa { out } => {
            let report = run_vault_qa(&out)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(report.all_passed)
        }
    }
}
