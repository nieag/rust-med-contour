use std::io::{BufRead, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use med_app::{EditCommand, WorkspaceSession, run_visual_qa};
use med_core::{MedError, Result, SlicePlane};
use med_io::PhantomKind;
use med_render::{ViewportRenderer, ViewportTarget};
use med_roi::{BooleanOp, RepresentationKind, RoiId, RtRoiType};
use med_vault::{CommitInput, Vault, fetch_lock_to_dir};
use med_vault_types::{ActorId, BranchName, CaseId, CommitId, LockId};

use crate::tools::tool_definitions;

/// Stateful stdio MCP server wrapping a `WorkspaceSession` and lazy headless `ViewportRenderer`.
#[derive(Debug)]
pub struct McpServer {
    pub session: WorkspaceSession,
    renderer: Option<ViewportRenderer>,
}

impl McpServer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            session: WorkspaceSession::from_phantom(PhantomKind::Pelvis)?,
            renderer: None,
        })
    }

    /// Processes a single JSON-RPC 2.0 request line and returns an optional response JSON object.
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                }));
            }
        };

        let id = req.get("id").cloned()?;
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "med-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_definitions() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match self.call_tool(name, &args) {
                    Ok(v) => Ok(v),
                    Err(e) => Ok(json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": e.to_string() }]
                    })),
                }
            }
            other => Err((-32601, format!("Method not found: {other}"))),
        };

        Some(match result {
            Ok(val) => json!({ "jsonrpc": "2.0", "id": id, "result": val }),
            Err((code, msg)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": msg }
            }),
        })
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "load_phantom" => {
                let kind: PhantomKind =
                    serde_json::from_value(args.get("kind").cloned().unwrap_or(json!("pelvis")))
                        .map_err(|e| MedError::Command(format!("invalid phantom kind: {e}")))?;
                let summary = self.session.dispatch(EditCommand::LoadPhantom { kind })?;
                text_result(&summary)
            }
            "get_session_state" => {
                let summary = self.session.summary()?;
                text_result(&summary)
            }
            "dispatch_command" => {
                let cmd_val = args
                    .get("command")
                    .cloned()
                    .ok_or_else(|| MedError::Command("missing command object".into()))?;
                let cmd: EditCommand = serde_json::from_value(cmd_val)
                    .map_err(|e| MedError::Command(format!("invalid EditCommand: {e}")))?;
                let summary = self.session.dispatch(cmd)?;
                text_result(&summary)
            }
            "create_roi" => {
                let roi_name = args
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| MedError::Command("missing name".into()))?
                    .to_string();
                let color: [u8; 4] = args
                    .get("color")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| MedError::Command(format!("invalid color: {e}")))?
                    .unwrap_or([245, 76, 76, 255]);
                let rt_type: RtRoiType = args
                    .get("rt_type")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| MedError::Command(format!("invalid rt_type: {e}")))?
                    .unwrap_or(RtRoiType::Gtv);
                let backend: RepresentationKind =
                    serde_json::from_value(args.get("backend").cloned().unwrap_or(json!("voxel")))
                        .map_err(|e| MedError::Command(format!("invalid backend: {e}")))?;
                let summary = self.session.dispatch(EditCommand::CreateRoi {
                    name: roi_name,
                    color,
                    rt_type,
                    backend,
                })?;
                text_result(&summary)
            }
            "paint_brush" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let summary = self.session.dispatch(EditCommand::PaintBrush3D {
                    roi_id,
                    center_lps,
                    radius_mm,
                    erase,
                })?;
                text_result(&summary)
            }
            "threshold_roi" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let min_hu: f32 = parse_field(args, "min_hu")?;
                let max_hu: f32 = parse_field(args, "max_hu")?;
                let summary = self.session.dispatch(EditCommand::ThresholdRoi {
                    roi_id,
                    min_hu,
                    max_hu,
                    bounds_lps: None,
                })?;
                text_result(&summary)
            }
            "margin_roi" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let margin_mm: f64 = parse_field(args, "margin_mm")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::MarginRoi { roi_id, margin_mm })?;
                text_result(&summary)
            }
            "boolean_roi" => {
                let target_roi = parse_roi_id(args, "target_roi")?;
                let other_roi = parse_roi_id(args, "other_roi")?;
                let op: BooleanOp = parse_field(args, "op")?;
                let summary = self.session.dispatch(EditCommand::BooleanRoi {
                    target_roi,
                    other_roi,
                    op,
                })?;
                text_result(&summary)
            }
            "contour_brush" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let plane: SlicePlane = parse_field(args, "plane")?;
                let slice_index: usize = parse_field(args, "slice_index")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let prev_lps: Option<[f64; 3]> = args
                    .get("prev_lps")
                    .cloned()
                    .filter(|v| !v.is_null())
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| MedError::Command(format!("invalid prev_lps: {e}")))?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let summary = self.session.dispatch(EditCommand::ContourBrush2D {
                    roi_id,
                    plane,
                    slice_index,
                    center_lps,
                    prev_lps,
                    radius_mm,
                    erase,
                })?;
                text_result(&summary)
            }
            "add_contour_polygon" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let slice_index: i32 = parse_field(args, "slice_index")?;
                let points_lps: Vec<[f64; 3]> = parse_field(args, "points_lps")?;
                let summary = self.session.dispatch(EditCommand::AddContourPolygon {
                    roi_id,
                    slice_index,
                    points_lps,
                })?;
                text_result(&summary)
            }
            "interpolate_contours" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::InterpolateContours { roi_id })?;
                text_result(&summary)
            }
            "smooth_mesh" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let iterations =
                    args.get("iterations").and_then(Value::as_u64).unwrap_or(2) as usize;
                let lambda = args.get("lambda").and_then(Value::as_f64).unwrap_or(0.5) as f32;
                let summary = self.session.dispatch(EditCommand::SmoothMesh {
                    roi_id,
                    iterations,
                    lambda,
                })?;
                text_result(&summary)
            }
            "sculpt_mesh" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f32; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f32 = parse_field(args, "radius_mm")?;
                let displacement_mm: f32 = parse_field(args, "displacement_mm")?;
                let summary = self.session.dispatch(EditCommand::SculptMesh {
                    roi_id,
                    center_lps,
                    radius_mm,
                    displacement_mm,
                })?;
                text_result(&summary)
            }
            "deform_mesh" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f32; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f32 = parse_field(args, "radius_mm")?;
                let delta_lps: [f32; 3] = parse_field(args, "delta_lps")?;
                let summary = self.session.dispatch(EditCommand::DeformMesh {
                    roi_id,
                    center_lps,
                    radius_mm,
                    delta_lps,
                })?;
                text_result(&summary)
            }
            "convert_roi_backend" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let target: RepresentationKind = parse_field(args, "target")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::ConvertRoiBackend { roi_id, target })?;
                text_result(&summary)
            }
            "undo" => {
                let summary = self.session.dispatch(EditCommand::Undo)?;
                text_result(&summary)
            }
            "redo" => {
                let summary = self.session.dispatch(EditCommand::Redo)?;
                text_result(&summary)
            }
            "export_rtstruct" => {
                let path_str = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| MedError::Command("missing path".into()))?;
                let bytes = self.session.export_rtstruct_bytes()?;
                std::fs::write(path_str, &bytes)
                    .map_err(|e| MedError::Io(format!("write failed: {e}")))?;
                text_result(&json!({ "exported_rtstruct": path_str, "bytes": bytes.len() }))
            }
            "export_nifti" => {
                let path_str = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| MedError::Command("missing path".into()))?;
                let bytes = self.session.export_nifti_gz_bytes()?;
                std::fs::write(path_str, &bytes)
                    .map_err(|e| MedError::Io(format!("write failed: {e}")))?;
                text_result(&json!({ "exported_nifti_gz": path_str, "bytes": bytes.len() }))
            }
            "render_viewport" => {
                let view_str = args.get("view").and_then(Value::as_str).unwrap_or("quad");
                let target = match view_str {
                    "axial" => ViewportTarget::Mpr(SlicePlane::Axial),
                    "coronal" => ViewportTarget::Mpr(SlicePlane::Coronal),
                    "sagittal" => ViewportTarget::Mpr(SlicePlane::Sagittal),
                    "oblique" => ViewportTarget::Oblique,
                    "3d" => ViewportTarget::Mesh3D,
                    _ => ViewportTarget::Quad,
                };
                let width = args.get("width").and_then(Value::as_u64).unwrap_or(768) as u32;
                let height = args.get("height").and_then(Value::as_u64).unwrap_or(768) as u32;
                let out_path = args.get("out_path").and_then(Value::as_str);

                if self.renderer.is_none() {
                    self.renderer = Some(ViewportRenderer::new_headless()?);
                }
                let renderer = self
                    .renderer
                    .as_mut()
                    .ok_or_else(|| MedError::Render("renderer initialization failed".into()))?;
                let png = renderer.render_to_png(
                    width,
                    height,
                    target,
                    &self.session.volume,
                    &mut self.session.rois,
                    &self.session.view_state,
                )?;
                if let Some(p) = out_path {
                    std::fs::write(p, &png)
                        .map_err(|e| MedError::Io(format!("failed writing {p}: {e}")))?;
                }
                let b64 = STANDARD.encode(&png);
                Ok(json!({
                    "content": [
                        {
                            "type": "text",
                            "text": format!("Rendered {view_str} ({width}x{height}), {} bytes PNG", png.len())
                        },
                        {
                            "type": "image",
                            "data": b64,
                            "mimeType": "image/png"
                        }
                    ]
                }))
            }
            "set_oblique_plane" => {
                let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let vs = &self.session.view_state;
                let tilt_x_deg = args
                    .get("tilt_x_deg")
                    .and_then(Value::as_f64)
                    .unwrap_or(vs.oblique_tilt_x_deg);
                let tilt_y_deg = args
                    .get("tilt_y_deg")
                    .and_then(Value::as_f64)
                    .unwrap_or(vs.oblique_tilt_y_deg);
                let spin_z_deg = args
                    .get("spin_z_deg")
                    .and_then(Value::as_f64)
                    .unwrap_or(vs.oblique_spin_z_deg);
                let offset_mm = args
                    .get("offset_mm")
                    .and_then(Value::as_f64)
                    .unwrap_or(vs.oblique_offset_mm);
                let summary = self.session.dispatch(EditCommand::SetObliquePlane {
                    enabled,
                    tilt_x_deg,
                    tilt_y_deg,
                    spin_z_deg,
                    offset_mm,
                })?;
                text_result(&summary)
            }
            "oblique_contour_brush" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let prev_lps: Option<[f64; 3]> = args
                    .get("prev_lps")
                    .cloned()
                    .filter(|v| !v.is_null())
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| MedError::Command(format!("invalid prev_lps: {e}")))?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let frame = self
                    .session
                    .view_state
                    .active_oblique_frame(&self.session.volume.geometry);
                let summary = self.session.dispatch(EditCommand::ObliqueContourBrush {
                    roi_id,
                    frame,
                    center_lps,
                    prev_lps,
                    radius_mm,
                    erase,
                })?;
                text_result(&summary)
            }
            "run_visual_qa" => {
                let out_dir = args
                    .get("out_dir")
                    .and_then(Value::as_str)
                    .unwrap_or("artifacts/qa");
                let report = run_visual_qa(Path::new(out_dir))?;
                text_result(&report)
            }
            "vault_commit_session" => {
                let vault_dir = require_str(args, "vault_dir")?;
                let case_str = require_str(args, "case_id")?;
                let branch_str = args.get("branch").and_then(Value::as_str).unwrap_or("main");
                let author_str = args
                    .get("author")
                    .and_then(Value::as_str)
                    .unwrap_or("mcp-agent");
                let message = require_str(args, "message")?;

                let vault = Vault::open(vault_dir).map_err(map_vault_err)?;
                let case_id = CaseId::new(case_str).map_err(map_vault_err)?;
                let branch = BranchName::new(branch_str).map_err(map_vault_err)?;
                let author = ActorId::new(author_str).map_err(map_vault_err)?;

                if vault.get_case(&case_id).map_err(map_vault_err)?.is_none() {
                    vault
                        .create_case(
                            case_id.clone(),
                            None,
                            &self.session.volume.modality,
                            &self.session.volume.series_description,
                        )
                        .map_err(map_vault_err)?;
                }
                let expected_head = vault
                    .get_branch(&case_id, &branch)
                    .map_err(map_vault_err)?
                    .map(|b| b.head_commit_id);
                let parents = expected_head.iter().cloned().collect();
                let cmd_log: Vec<Value> = self
                    .session
                    .command_log
                    .iter()
                    .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
                    .collect();
                let commit = vault
                    .commit_state(CommitInput {
                        case_id: &case_id,
                        branch: &branch,
                        expected_branch_head: expected_head,
                        parents,
                        volume: &self.session.volume,
                        rois: &mut self.session.rois,
                        edit_commands: &cmd_log,
                        author: &author,
                        message,
                        initial_provenance: vec![],
                    })
                    .map_err(map_vault_err)?;
                text_result(&commit)
            }
            "vault_lock_commit" => {
                let vault_dir = require_str(args, "vault_dir")?;
                let commit_str = require_str(args, "commit_id")?;
                let actor_str = args
                    .get("actor")
                    .and_then(Value::as_str)
                    .unwrap_or("mcp-reviewer");
                let reason = require_str(args, "reason")?;
                let lock_id_opt = args
                    .get("lock_id")
                    .and_then(Value::as_str)
                    .map(LockId::new)
                    .transpose()
                    .map_err(map_vault_err)?;

                let vault = Vault::open(vault_dir).map_err(map_vault_err)?;
                let commit_id = CommitId::parse(commit_str).map_err(map_vault_err)?;
                let actor = ActorId::new(actor_str).map_err(map_vault_err)?;
                let lock = vault
                    .lock_commit(&commit_id, &actor, reason, lock_id_opt)
                    .map_err(map_vault_err)?;
                text_result(&lock)
            }
            "vault_fetch_lock" => {
                let vault_dir = require_str(args, "vault_dir")?;
                let lock_str = require_str(args, "lock_id")?;
                let out_dir = require_str(args, "out_dir")?;

                let vault = Vault::open(vault_dir).map_err(map_vault_err)?;
                let lock_id = LockId::new(lock_str).map_err(map_vault_err)?;
                let manifest =
                    fetch_lock_to_dir(&vault, &lock_id, out_dir).map_err(map_vault_err)?;
                text_result(&manifest)
            }
            "vault_status" => {
                let vault_dir = require_str(args, "vault_dir")?;
                let vault = Vault::open(vault_dir).map_err(map_vault_err)?;
                let status = vault.status().map_err(map_vault_err)?;
                text_result(&status)
            }
            other => Err(MedError::Command(format!("unknown tool: {other}"))),
        }
    }
}

/// Runs the blocking newline-delimited JSON-RPC 2.0 MCP loop on stdin/stdout.
pub fn run_stdio_server() -> Result<()> {
    let mut server = McpServer::new()?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| MedError::Io(format!("stdin read error: {e}")))?;
        if let Some(resp) = server.handle_line(&line) {
            let s = serde_json::to_string(&resp)
                .map_err(|e| MedError::Io(format!("json encode failed: {e}")))?;
            writeln!(out, "{s}").map_err(|e| MedError::Io(format!("stdout write error: {e}")))?;
            out.flush()
                .map_err(|e| MedError::Io(format!("stdout flush error: {e}")))?;
        }
    }
    Ok(())
}

fn text_result<T: serde::Serialize>(val: &T) -> Result<Value> {
    let text = serde_json::to_string_pretty(val)
        .map_err(|e| MedError::Command(format!("json serialize failed: {e}")))?;
    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

fn parse_roi_id(args: &Value, key: &str) -> Result<RoiId> {
    let raw = args
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| MedError::Command(format!("missing integer {key}")))?;
    Ok(RoiId(raw as u32))
}

fn parse_field<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<T> {
    let v = args
        .get(key)
        .cloned()
        .ok_or_else(|| MedError::Command(format!("missing {key}")))?;
    serde_json::from_value(v).map_err(|e| MedError::Command(format!("invalid {key}: {e}")))
}

fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| MedError::Command(format!("missing string {key}")))
}

fn map_vault_err(err: med_vault_types::VaultError) -> MedError {
    MedError::Command(err.to_string())
}
