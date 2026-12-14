use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use med_io::{
    PhantomKind, generate_phantom, read_nifti_bytes, read_nifti_mask_bytes, read_rtstruct_bytes,
    write_nifti_gz_bytes, write_rtstruct_bytes,
};
use med_roi::RepresentationKind;
use med_vault::{CommitInput, PushOutcome, RemoteVaultClient, Vault};
use med_vault_server::{ServerState, build_router};
use med_vault_types::{
    ActorId, BranchName, BranchRef, CaseId, CommitRecord, CreateLockRequest,
    CreatePhantomCaseRequest, CreateReleaseRequest, CreateTokenRequest, HubCatalogResponse, LockId,
    LockRecord, PhantomPreset, ReleaseId, Role, UploadCommitRequest, VaultError,
};
use tempfile::TempDir;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn spawn_test_server(
    rt: &tokio::runtime::Runtime,
    vault: Arc<Vault>,
) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let (base_url, handle) = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let app = build_router(ServerState::new(vault));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<_, std::io::Error>((format!("http://{addr}"), handle))
    })?;
    Ok((base_url, handle))
}

#[test]
fn end_to_end_sync_rbac_lock_release_and_remote_fetch() -> TestResult {
    let rt = tokio::runtime::Runtime::new()?;
    let server_dir = TempDir::new()?;
    let alice_dir = TempDir::new()?;
    let bob_dir = TempDir::new()?;
    let ml_cache_dir = TempDir::new()?;
    let export_dir = TempDir::new()?;

    let server_vault = Arc::new(Vault::open(server_dir.path())?);
    let admin_token = server_vault
        .ensure_bootstrap_admin(Some("admin-test-token"))?
        .ok_or("expected bootstrap token")?;
    let (base_url, handle) = spawn_test_server(&rt, Arc::clone(&server_vault))?;

    let admin_client = RemoteVaultClient::new(&base_url, Some(admin_token))?;
    let alice_tok = admin_client
        .create_token(&CreateTokenRequest {
            actor: ActorId::new("alice")?,
            role: Role::Editor,
            label: "alice-ws".into(),
        })?
        .token;
    let bob_tok = admin_client
        .create_token(&CreateTokenRequest {
            actor: ActorId::new("bob")?,
            role: Role::Editor,
            label: "bob-ws".into(),
        })?
        .token;
    let reviewer_tok = admin_client
        .create_token(&CreateTokenRequest {
            actor: ActorId::new("dr_jones")?,
            role: Role::Reviewer,
            label: "reviewer-ws".into(),
        })?
        .token;
    let ml_tok = admin_client
        .create_token(&CreateTokenRequest {
            actor: ActorId::new("ml_worker")?,
            role: Role::Viewer,
            label: "ml-cluster".into(),
        })?
        .token;

    let alice_client = RemoteVaultClient::new(&base_url, Some(alice_tok))?;
    let bob_client = RemoteVaultClient::new(&base_url, Some(bob_tok))?;
    let reviewer_client = RemoteVaultClient::new(&base_url, Some(reviewer_tok))?;
    let ml_client = RemoteVaultClient::new(&base_url, Some(ml_tok))?;

    let alice_vault = Vault::open(alice_dir.path())?;
    let bob_vault = Vault::open(bob_dir.path())?;
    let ml_cache = Vault::open(ml_cache_dir.path())?;

    let case_id = CaseId::new("pelvis-sync-01")?;
    let branch = BranchName::new("main")?;
    let alice = ActorId::new("alice")?;
    let bob = ActorId::new("bob")?;

    alice_vault.create_case(case_id.clone(), None, "CT", "Sync test case")?;
    let (volume, mut rois) = generate_phantom(PhantomKind::Pelvis)?;
    let contour_id = rois
        .rois
        .iter()
        .find(|r| r.authoritative == RepresentationKind::Contour)
        .map(|r| r.id)
        .ok_or("missing contour ROI")?;
    let mesh_id = rois
        .rois
        .iter()
        .find(|r| r.authoritative == RepresentationKind::Mesh)
        .map(|r| r.id)
        .ok_or("missing mesh ROI")?;

    let c1 = alice_vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: None,
        parents: vec![],
        volume: &volume,
        rois: &mut rois,
        edit_commands: &[],
        author: &alice,
        message: "Base phantom",
        initial_provenance: vec![],
    })?;

    let push1 = alice_client.push(&alice_vault, &case_id, &branch, &alice, true)?;
    assert!(matches!(push1, PushOutcome::Updated { .. }));

    bob_client.pull(&bob_vault, Some(&case_id))?;

    let mut alice_rois = alice_vault.checkout_commit(&c1.commit_id)?.rois;
    alice_rois.get_mut_or_err(contour_id)?.metadata.name = "Rectum_A".into();
    let _ca = alice_vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(c1.commit_id.clone()),
        parents: vec![c1.commit_id.clone()],
        volume: &volume,
        rois: &mut alice_rois,
        edit_commands: &[],
        author: &alice,
        message: "Alice contour rename",
        initial_provenance: vec![],
    })?;
    let push_a = alice_client.push(&alice_vault, &case_id, &branch, &alice, true)?;
    assert!(matches!(push_a, PushOutcome::Updated { .. }));

    let mut bob_rois = bob_vault.checkout_commit(&c1.commit_id)?.rois;
    bob_rois.get_mut_or_err(mesh_id)?.metadata.name = "Bladder_B".into();
    let _cb = bob_vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(c1.commit_id.clone()),
        parents: vec![c1.commit_id],
        volume: &volume,
        rois: &mut bob_rois,
        edit_commands: &[],
        author: &bob,
        message: "Bob mesh rename",
        initial_provenance: vec![],
    })?;
    let push_b = bob_client.push(&bob_vault, &case_id, &branch, &bob, true)?;
    let merged_id = match push_b {
        PushOutcome::AutoMerged {
            merge_commit_id, ..
        } => merge_commit_id,
        other => return Err(format!("expected AutoMerged, got {other:?}").into()),
    };

    let editor_lock_err = alice_client
        .create_lock(&CreateLockRequest {
            commit_id: merged_id.clone(),
            reason: "Should fail RBAC".into(),
            lock_id: None,
        })
        .err();
    assert!(matches!(editor_lock_err, Some(VaultError::Forbidden(_))));

    let viewer_branch = BranchName::new("draft/viewer_test")?;
    let _vc = alice_vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &viewer_branch,
        expected_branch_head: None,
        parents: vec![],
        volume: &volume,
        rois: &mut alice_rois,
        edit_commands: &[],
        author: &alice,
        message: "Viewer push forbidden check",
        initial_provenance: vec![],
    })?;
    let viewer_push_err = ml_client
        .push(&alice_vault, &case_id, &viewer_branch, &alice, false)
        .err();
    assert!(matches!(viewer_push_err, Some(VaultError::Forbidden(_))));

    let lock_id = LockId::new("lock_sync_v1")?;
    let lock = reviewer_client.create_lock(&CreateLockRequest {
        commit_id: merged_id.clone(),
        reason: "Reviewer signoff".into(),
        lock_id: Some(lock_id.clone()),
    })?;
    assert_eq!(lock.lock_id, lock_id);

    let release_id = ReleaseId::new("sync-ml-v1")?;
    let _rel = reviewer_client.create_release(&CreateReleaseRequest {
        release_id: release_id.clone(),
        description: "Remote release".into(),
        lock_ids: vec![lock_id],
    })?;

    let rel_manifest = ml_client.fetch_release_remote(&ml_cache, &release_id, export_dir.path())?;
    assert_eq!(rel_manifest.cases.len(), 1);
    let case_dir = export_dir.path().join(&rel_manifest.cases[0].relative_dir);
    let manifest_str = std::fs::read_to_string(case_dir.join("manifest.json"))?;
    let fetch_manifest: med_vault_types::FetchManifest = serde_json::from_str(&manifest_str)?;
    assert_eq!(fetch_manifest.commit_id, merged_id);
    for entry in &fetch_manifest.rois {
        let mask_bytes = std::fs::read(case_dir.join(&entry.file))?;
        let (mask, _) = read_nifti_mask_bytes(&mask_bytes)?;
        assert_eq!(mask.count_ones(), entry.voxel_count);
    }

    let status = ml_client.status()?;
    assert_eq!(status.locks, 1);
    assert_eq!(status.releases, 1);
    assert!(status.audit_chain_valid);

    handle.abort();
    Ok(())
}

#[test]
fn editor_upload_checkout_lock_and_nifti_download() -> TestResult {
    let rt = tokio::runtime::Runtime::new()?;
    let server_dir = TempDir::new()?;
    let server_vault = Arc::new(Vault::open(server_dir.path())?);
    let admin_token = server_vault
        .ensure_bootstrap_admin(Some("editor-test-token"))?
        .ok_or("expected bootstrap token")?;
    let (base_url, handle) = spawn_test_server(&rt, Arc::clone(&server_vault))?;

    let http = reqwest::blocking::Client::builder().no_proxy().build()?;
    let (volume, mut rois) = generate_phantom(PhantomKind::Pelvis)?;
    let nifti_bytes = write_nifti_gz_bytes(&volume)?;
    let rtstruct_bytes = write_rtstruct_bytes(&volume, &mut rois)?;

    let upload_1 = UploadCommitRequest {
        branch: BranchName::new("main")?,
        expected_branch_head: None,
        parents: vec![],
        message: "Initial web upload".into(),
        modality: Some("CT".into()),
        description: Some("Pelvis web demo".into()),
        reuse_volume_from_commit: None,
        nifti_gz_b64: Some(STANDARD.encode(&nifti_bytes)),
        rtstruct_b64: Some(STANDARD.encode(&rtstruct_bytes)),
        edit_commands: vec![serde_json::json!({"type": "load_phantom", "kind": "pelvis"})],
    };

    let resp_1 = http
        .post(format!("{base_url}/v1/cases/web-case-01/commits/upload"))
        .bearer_auth(&admin_token)
        .json(&upload_1)
        .send()?;
    assert_eq!(resp_1.status(), reqwest::StatusCode::CREATED);
    let commit_1: CommitRecord = resp_1.json()?;
    assert_eq!(commit_1.rois.len(), rois.rois.len());

    let branches: Vec<BranchRef> = http
        .get(format!("{base_url}/v1/cases/web-case-01/branches"))
        .bearer_auth(&admin_token)
        .send()?
        .json()?;
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].head_commit_id, commit_1.commit_id);

    let dl_nifti = http
        .get(format!(
            "{base_url}/v1/commits/{}/nifti",
            commit_1.commit_id
        ))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    let loaded_vol = read_nifti_bytes(&dl_nifti)?;
    assert_eq!(loaded_vol.geometry.dims, volume.geometry.dims);

    let dl_rt = http
        .get(format!(
            "{base_url}/v1/commits/{}/rtstruct",
            commit_1.commit_id
        ))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    let loaded_rois = read_rtstruct_bytes(&dl_rt, &loaded_vol.geometry)?;
    assert_eq!(loaded_rois.rois.len(), rois.rois.len());

    let upload_2 = UploadCommitRequest {
        branch: BranchName::new("main")?,
        expected_branch_head: Some(commit_1.commit_id.clone()),
        parents: vec![commit_1.commit_id.clone()],
        message: "Second edit reusing volume".into(),
        modality: None,
        description: None,
        reuse_volume_from_commit: Some(commit_1.commit_id.clone()),
        nifti_gz_b64: None,
        rtstruct_b64: Some(STANDARD.encode(&rtstruct_bytes)),
        edit_commands: vec![],
    };
    let resp_2 = http
        .post(format!("{base_url}/v1/cases/web-case-01/commits/upload"))
        .bearer_auth(&admin_token)
        .json(&upload_2)
        .send()?;
    assert_eq!(resp_2.status(), reqwest::StatusCode::CREATED);
    let commit_2: CommitRecord = resp_2.json()?;
    assert_eq!(commit_2.volume_id, commit_1.volume_id);

    let lock_req = CreateLockRequest {
        commit_id: commit_2.commit_id,
        reason: "Web lock test".into(),
        lock_id: Some(LockId::new("lock_web_01")?),
    };
    let lock_resp: LockRecord = http
        .post(format!("{base_url}/v1/locks"))
        .bearer_auth(&admin_token)
        .json(&lock_req)
        .send()?
        .json()?;
    assert_eq!(lock_resp.lock_id.as_str(), "lock_web_01");

    let lock_img = http
        .get(format!("{base_url}/v1/locks/lock_web_01/image.nii.gz"))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    assert_eq!(
        read_nifti_bytes(&lock_img)?.geometry.dims,
        volume.geometry.dims
    );

    let lock_labels = http
        .get(format!("{base_url}/v1/locks/lock_web_01/labels.nii.gz"))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    let labels_vol = read_nifti_bytes(&lock_labels)?;
    assert_eq!(labels_vol.geometry.dims, volume.geometry.dims);
    assert!(labels_vol.voxels.iter().any(|&v| v >= 1.0));

    handle.abort();
    Ok(())
}

#[test]
fn create_phantom_case_endpoint_persists_volume_and_rois() -> TestResult {
    let rt = tokio::runtime::Runtime::new()?;
    let server_dir = TempDir::new()?;
    let server_vault = Arc::new(Vault::open(server_dir.path())?);
    let admin_token = server_vault
        .ensure_bootstrap_admin(Some("phantom-admin-tok"))?
        .ok_or("expected bootstrap token")?;
    let (base_url, handle) = spawn_test_server(&rt, Arc::clone(&server_vault))?;

    let http = reqwest::blocking::Client::new();
    let payload = CreatePhantomCaseRequest {
        branch: BranchName::new("main")?,
        kind: PhantomPreset::Pelvis,
        description: Some("API Pelvis Phantom".into()),
        message: Some("Seeded via server phantom endpoint".into()),
    };
    let resp = http
        .post(format!("{base_url}/v1/cases/phantom-api-01/phantom"))
        .bearer_auth(&admin_token)
        .json(&payload)
        .send()?;
    assert_eq!(resp.status(), reqwest::StatusCode::CREATED);
    let commit: CommitRecord = resp.json()?;
    assert_eq!(commit.case_id.as_str(), "phantom-api-01");
    assert!(!commit.rois.is_empty());

    let hub: HubCatalogResponse = http
        .get(format!("{base_url}/v1/hub"))
        .bearer_auth(&admin_token)
        .send()?
        .json()?;
    assert_eq!(hub.cases.len(), 1);
    assert_eq!(hub.cases[0].case.case_id.as_str(), "phantom-api-01");
    assert_eq!(hub.cases[0].case.description, "API Pelvis Phantom");

    let nifti_bytes = http
        .get(format!("{base_url}/v1/commits/{}/nifti", commit.commit_id))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    let vol = read_nifti_bytes(&nifti_bytes)?;
    assert_eq!(vol.geometry.dims, [128, 128, 64]);

    let rt_bytes = http
        .get(format!(
            "{base_url}/v1/commits/{}/rtstruct",
            commit.commit_id
        ))
        .bearer_auth(&admin_token)
        .send()?
        .bytes()?;
    let rois = read_rtstruct_bytes(&rt_bytes, &vol.geometry)?;
    assert_eq!(rois.rois.len(), commit.rois.len());

    handle.abort();
    Ok(())
}

#[test]
fn static_hub_serves_index_assets_spa_fallback_and_blocks_traversal() -> TestResult {
    let rt = tokio::runtime::Runtime::new()?;
    let server_dir = TempDir::new()?;
    let hub_dir = TempDir::new()?;
    std::fs::create_dir_all(hub_dir.path().join("assets"))?;
    std::fs::write(
        hub_dir.path().join("index.html"),
        "<!doctype html><html><body>Hub Root</body></html>",
    )?;
    std::fs::write(hub_dir.path().join("assets/app.js"), "console.log('hub');")?;

    let server_vault = Arc::new(Vault::open(server_dir.path())?);
    let state = ServerState::new(server_vault).with_hub_dir(Some(hub_dir.path().to_path_buf()));
    let (base_url, handle) = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let app = build_router(state);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<_, std::io::Error>((format!("http://{addr}"), handle))
    })?;

    let http = reqwest::blocking::Client::new();

    let root_resp = http.get(format!("{base_url}/")).send()?;
    assert_eq!(root_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        root_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    assert!(root_resp.text()?.contains("Hub Root"));

    let asset_resp = http.get(format!("{base_url}/assets/app.js")).send()?;
    assert_eq!(asset_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        asset_resp
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(asset_resp.text()?, "console.log('hub');");

    let spa_resp = http.get(format!("{base_url}/cases/pelvis-01")).send()?;
    assert_eq!(spa_resp.status(), reqwest::StatusCode::OK);
    assert!(spa_resp.text()?.contains("Hub Root"));

    let missing_asset = http.get(format!("{base_url}/assets/missing.js")).send()?;
    assert_eq!(missing_asset.status(), reqwest::StatusCode::NOT_FOUND);

    let missing_api = http.get(format!("{base_url}/v1/nonexistent")).send()?;
    assert_eq!(missing_api.status(), reqwest::StatusCode::NOT_FOUND);
    let missing_api_json: serde_json::Value = missing_api.json()?;
    assert_eq!(missing_api_json["error"], "not found");

    let traversal = http.get(format!("{base_url}/../Cargo.toml")).send()?;
    assert!(
        traversal.status() == reqwest::StatusCode::BAD_REQUEST
            || traversal.status() == reqwest::StatusCode::NOT_FOUND
    );

    handle.abort();
    Ok(())
}
