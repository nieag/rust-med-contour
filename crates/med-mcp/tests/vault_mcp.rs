use med_mcp::McpServer;
use serde_json::{Value, json};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn mcp_vault_commit_lock_fetch_and_status() -> TestResult {
    let vault_dir = TempDir::new()?;
    let export_dir = TempDir::new()?;
    let mut server = McpServer::new()?;

    let commit_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "vault_commit_session",
                    "arguments": {
                        "vault_dir": vault_dir.path().to_string_lossy(),
                        "case_id": "mcp-pelvis-01",
                        "message": "Initial MCP session snapshot"
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing commit response")?;
    assert_ne!(commit_resp["result"]["isError"], Value::Bool(true));
    let commit_text = commit_resp["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing commit text")?;
    let commit_json: Value = serde_json::from_str(commit_text)?;
    let commit_id = commit_json["commit_id"]
        .as_str()
        .ok_or("missing commit_id")?;

    let lock_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "vault_lock_commit",
                    "arguments": {
                        "vault_dir": vault_dir.path().to_string_lossy(),
                        "commit_id": commit_id,
                        "reason": "MCP QA lockdown",
                        "lock_id": "lock_mcp_v1"
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing lock response")?;
    assert_ne!(lock_resp["result"]["isError"], Value::Bool(true));

    let fetch_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "vault_fetch_lock",
                    "arguments": {
                        "vault_dir": vault_dir.path().to_string_lossy(),
                        "lock_id": "lock_mcp_v1",
                        "out_dir": export_dir.path().to_string_lossy()
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing fetch response")?;
    assert_ne!(fetch_resp["result"]["isError"], Value::Bool(true));
    assert!(export_dir.path().join("image.nii.gz").exists());
    assert!(export_dir.path().join("labels.nii.gz").exists());
    assert!(export_dir.path().join("manifest.json").exists());

    let status_resp = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "vault_status",
                    "arguments": {
                        "vault_dir": vault_dir.path().to_string_lossy()
                    }
                }
            })
            .to_string(),
        )
        .ok_or("missing status response")?;
    let status_text = status_resp["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing status text")?;
    let status_json: Value = serde_json::from_str(status_text)?;
    assert_eq!(status_json["locks"], 1);
    assert_eq!(status_json["audit_chain_valid"], Value::Bool(true));
    Ok(())
}
