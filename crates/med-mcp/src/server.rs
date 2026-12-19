use std::io::{BufRead, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use med_app::{EditCommand, WorkspaceSession, run_visual_qa};
use med_core::{MedError, PlaneFrame, Result, SlicePlane};
use med_io::PhantomKind;
use med_render::{ViewportRenderer, ViewportTarget};
use med_roi::{BooleanOp, RoiId, RoiKind, RtRoiType};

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
                let color: [u8; 4] = parse_opt(args, "color")?.unwrap_or([245, 76, 76, 255]);
                let rt_type: RtRoiType = parse_opt(args, "rt_type")?.unwrap_or(RtRoiType::Gtv);
                let kind: RoiKind = parse_opt(args, "kind")?.unwrap_or(RoiKind::Sdf);
                let summary = self.session.dispatch(EditCommand::CreateRoi {
                    name: roi_name,
                    color,
                    rt_type,
                    kind,
                })?;
                text_result(&summary)
            }
            "delete_roi" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let summary = self.session.dispatch(EditCommand::DeleteRoi { roi_id })?;
                text_result(&summary)
            }
            "set_roi_visibility" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let visible: bool = parse_field(args, "visible")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::SetRoiVisibility { roi_id, visible })?;
                text_result(&summary)
            }
            "brush_2d" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let plane: SlicePlane = parse_field(args, "plane")?;
                let slice_index: usize = parse_field(args, "slice_index")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let prev_lps: Option<[f64; 3]> = parse_opt(args, "prev_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let slice_lock = args
                    .get("slice_lock")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let summary = self.session.dispatch(EditCommand::Brush2D {
                    roi_id,
                    plane,
                    slice_index,
                    center_lps,
                    prev_lps,
                    radius_mm,
                    erase,
                    slice_lock,
                })?;
                text_result(&summary)
            }
            "oblique_brush" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let prev_lps: Option<[f64; 3]> = parse_opt(args, "prev_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let slice_lock = args
                    .get("slice_lock")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let frame = self
                    .session
                    .view_state
                    .active_oblique_frame(&self.session.volume.geometry);
                let summary = self.session.dispatch(EditCommand::ObliqueBrush {
                    roi_id,
                    frame,
                    center_lps,
                    prev_lps,
                    radius_mm,
                    erase,
                    slice_lock,
                })?;
                text_result(&summary)
            }
            "add_polygon" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let plane: SlicePlane = parse_opt(args, "plane")?.unwrap_or(SlicePlane::Axial);
                let slice_index: usize = parse_opt(args, "slice_index")?
                    .unwrap_or(self.session.view_state.crosshair_ijk[2]);
                let use_oblique = args
                    .get("use_oblique")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let points_lps: Vec<[f64; 3]> = parse_field(args, "points_lps")?;
                let erase = args.get("erase").and_then(Value::as_bool).unwrap_or(false);
                let frame = if use_oblique {
                    self.session
                        .view_state
                        .active_oblique_frame(&self.session.volume.geometry)
                } else {
                    PlaneFrame::from_orthogonal(&self.session.volume.geometry, plane, slice_index)
                };
                let summary = self.session.dispatch(EditCommand::AddPolygon {
                    roi_id,
                    frame,
                    points_lps,
                    erase,
                })?;
                text_result(&summary)
            }
            "apply_spline" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let plane: SlicePlane = parse_opt(args, "plane")?.unwrap_or(SlicePlane::Axial);
                let slice_index: usize = parse_opt(args, "slice_index")?
                    .unwrap_or(self.session.view_state.crosshair_ijk[2]);
                let use_oblique = args
                    .get("use_oblique")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let control_points_lps: Vec<[f64; 3]> = parse_field(args, "control_points_lps")?;
                let frame = use_oblique.then(|| {
                    self.session
                        .view_state
                        .active_oblique_frame(&self.session.volume.geometry)
                });
                let summary = self.session.dispatch(EditCommand::ApplySpline {
                    roi_id,
                    frame,
                    plane,
                    slice_index,
                    control_points_lps,
                })?;
                text_result(&summary)
            }
            "nudge_3d" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let prev_lps: [f64; 3] = parse_field(args, "prev_lps")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let erase_override: Option<bool> = parse_opt(args, "erase_override")?;
                let summary = self.session.dispatch(EditCommand::Nudge3D {
                    roi_id,
                    center_lps,
                    prev_lps,
                    radius_mm,
                    erase_override,
                })?;
                text_result(&summary)
            }
            "deform_3d" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let delta_lps: [f64; 3] = parse_field(args, "delta_lps")?;
                let summary = self.session.dispatch(EditCommand::Deform3D {
                    roi_id,
                    center_lps,
                    radius_mm,
                    delta_lps,
                })?;
                text_result(&summary)
            }
            "sculpt_3d" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let center_lps: [f64; 3] = parse_field(args, "center_lps")?;
                let radius_mm: f64 = parse_field(args, "radius_mm")?;
                let displacement_mm: f64 = parse_field(args, "displacement_mm")?;
                let summary = self.session.dispatch(EditCommand::Sculpt3D {
                    roi_id,
                    center_lps,
                    radius_mm,
                    displacement_mm,
                })?;
                text_result(&summary)
            }
            "finish_stroke" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::FinishStroke { roi_id })?;
                text_result(&summary)
            }
            "threshold_roi" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let min_hu: f32 = parse_field(args, "min_hu")?;
                let max_hu: f32 = parse_field(args, "max_hu")?;
                let bounds_lps: Option<([f64; 3], [f64; 3])> = parse_opt(args, "bounds_lps")?;
                let summary = self.session.dispatch(EditCommand::ThresholdRoi {
                    roi_id,
                    min_hu,
                    max_hu,
                    bounds_lps,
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
                let target_id = parse_roi_id(args, "target_id")?;
                let other_id = parse_roi_id(args, "other_id")?;
                let op: BooleanOp = parse_field(args, "op")?;
                let summary = self.session.dispatch(EditCommand::BooleanRoi {
                    target_id,
                    other_id,
                    op,
                })?;
                text_result(&summary)
            }
            "curvature_smooth_roi" => {
                let roi_id = parse_roi_id(args, "roi_id")?;
                let iterations =
                    args.get("iterations").and_then(Value::as_u64).unwrap_or(2) as usize;
                let summary = self
                    .session
                    .dispatch(EditCommand::CurvatureSmoothRoi { roi_id, iterations })?;
                text_result(&summary)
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
            "set_margin_preview" => {
                let margin_mm: f32 = parse_field(args, "margin_mm")?;
                let summary = self
                    .session
                    .dispatch(EditCommand::SetMarginPreview { margin_mm })?;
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
            "run_visual_qa" => {
                let out_dir = args
                    .get("out_dir")
                    .and_then(Value::as_str)
                    .unwrap_or("artifacts/qa");
                let report = run_visual_qa(Path::new(out_dir))?;
                text_result(&report)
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

fn parse_opt<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<Option<T>> {
    args.get(key)
        .cloned()
        .filter(|v| !v.is_null())
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| MedError::Command(format!("invalid {key}: {e}")))
}
