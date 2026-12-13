use std::path::Path;
use std::sync::Mutex;

use serde::Serialize;
use tauri::State;

use med_app::{EditCommand, SessionSummary, WorkspaceSession, run_visual_qa as run_qa_suite};
use med_core::{PlaneFrame, SlicePlane};
use med_io::PhantomKind;
use med_render::{QuadPick, ViewportRenderer, ViewportTarget};

struct AppState {
    session: Mutex<WorkspaceSession>,
    renderer: Mutex<ViewportRenderer>,
}

#[derive(Serialize)]
struct PickResult {
    hit: bool,
    plane: Option<SlicePlane>,
    slice_index: Option<usize>,
    ijk: Option<[f64; 3]>,
    lps: Option<[f64; 3]>,
    is_oblique: bool,
    oblique_frame: Option<PlaneFrame>,
}

#[tauri::command]
fn gpu_info(state: State<'_, AppState>) -> Result<String, String> {
    let r = state.renderer.lock().map_err(|e| e.to_string())?;
    Ok(format!("{} ({})", r.ctx.adapter_name, r.ctx.backend_name))
}

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> Result<SessionSummary, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    s.summary().map_err(|e| e.to_string())
}

#[tauri::command]
fn dispatch_command(
    state: State<'_, AppState>,
    command: EditCommand,
) -> Result<SessionSummary, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    s.dispatch(command).map_err(|e| e.to_string())
}

#[tauri::command]
fn screen_to_lps(
    state: State<'_, AppState>,
    norm_x: f64,
    norm_y: f64,
    width: u32,
    height: u32,
) -> Result<PickResult, String> {
    let s = state.session.lock().map_err(|e| e.to_string())?;
    let pick = ViewportRenderer::quad_pick(
        &s.volume,
        &s.view_state,
        norm_x,
        norm_y,
        width.max(2),
        height.max(2),
    );
    Ok(match pick {
        Some(QuadPick {
            plane,
            slice_index,
            ijk,
            lps,
            is_oblique,
            oblique_frame,
        }) => PickResult {
            hit: true,
            plane: Some(plane),
            slice_index: Some(slice_index),
            ijk: Some(ijk),
            lps: Some(lps),
            is_oblique,
            oblique_frame,
        },
        None => PickResult {
            hit: false,
            plane: None,
            slice_index: None,
            ijk: None,
            lps: None,
            is_oblique: false,
            oblique_frame: None,
        },
    })
}

#[tauri::command]
fn render_quad_rgba(
    state: State<'_, AppState>,
    width: u32,
    height: u32,
) -> Result<tauri::ipc::Response, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    let mut r = state.renderer.lock().map_err(|e| e.to_string())?;
    let s_ref = &mut *s;
    let rgba = r
        .render_to_rgba(
            width.max(2),
            height.max(2),
            ViewportTarget::Quad,
            &s_ref.volume,
            &mut s_ref.rois,
            &s_ref.view_state,
        )
        .map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(rgba))
}

#[tauri::command]
fn load_nifti_bytes(state: State<'_, AppState>, bytes: Vec<u8>) -> Result<SessionSummary, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    s.load_nifti_bytes(&bytes).map_err(|e| e.to_string())
}

#[tauri::command]
fn load_rtstruct_bytes(
    state: State<'_, AppState>,
    bytes: Vec<u8>,
) -> Result<SessionSummary, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    s.load_rtstruct_bytes(&bytes).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_rtstruct_bytes(state: State<'_, AppState>) -> Result<tauri::ipc::Response, String> {
    let mut s = state.session.lock().map_err(|e| e.to_string())?;
    let bytes = s.export_rtstruct_bytes().map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
fn export_nifti_bytes(state: State<'_, AppState>) -> Result<tauri::ipc::Response, String> {
    let s = state.session.lock().map_err(|e| e.to_string())?;
    let bytes = s.export_nifti_gz_bytes().map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
fn run_visual_qa() -> Result<String, String> {
    let report = run_qa_suite(Path::new("artifacts/qa")).map_err(|e| e.to_string())?;
    Ok(format!(
        "QA {}: {} checks passed -> artifacts/qa/qa_report.html",
        if report.all_passed {
            "PASSED"
        } else {
            "FAILED"
        },
        report.checks.iter().filter(|c| c.passed).count()
    ))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let session = match WorkspaceSession::from_phantom(PhantomKind::Pelvis) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed initializing phantom session: {err}");
            return;
        }
    };
    let renderer = match ViewportRenderer::new_headless() {
        Ok(r) => r,
        Err(err) => {
            eprintln!("failed initializing native wgpu renderer: {err}");
            return;
        }
    };

    if let Err(err) = tauri::Builder::default()
        .manage(AppState {
            session: Mutex::new(session),
            renderer: Mutex::new(renderer),
        })
        .invoke_handler(tauri::generate_handler![
            gpu_info,
            get_state,
            dispatch_command,
            screen_to_lps,
            render_quad_rgba,
            load_nifti_bytes,
            load_rtstruct_bytes,
            export_rtstruct_bytes,
            export_nifti_bytes,
            run_visual_qa,
        ])
        .run(tauri::generate_context!())
    {
        eprintln!("error while running tauri application: {err}");
    }
}
