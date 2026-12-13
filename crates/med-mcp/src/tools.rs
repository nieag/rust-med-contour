use serde_json::{Value, json};

/// Returns the MCP tool descriptors exposed by `med-mcp`.
pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "load_phantom",
            "description": "Load a built-in synthetic CT phantom (pelvis, thorax, or calibration).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["pelvis", "thorax", "calibration"] }
                },
                "required": ["kind"]
            }
        },
        {
            "name": "get_session_state",
            "description": "Return current volume metadata, view state, and all ROIs with metrics and backend cache status.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "dispatch_command",
            "description": "Execute any EditCommand JSON object directly against the WorkspaceSession.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "object" }
                },
                "required": ["command"]
            }
        },
        {
            "name": "create_roi",
            "description": "Create a new empty ROI with a chosen authoritative backend (voxel, contour, mesh).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "color": { "type": "array", "items": { "type": "integer" }, "minItems": 4, "maxItems": 4 },
                    "rt_type": { "type": "string", "enum": ["gtv", "ctv", "ptv", "oar", "external", "other"] },
                    "backend": { "type": "string", "enum": ["voxel", "contour", "mesh"] }
                },
                "required": ["name", "backend"]
            }
        },
        {
            "name": "paint_brush",
            "description": "Paint or erase a 3D spherical brush at LPS mm coordinates (promotes ROI to Voxel).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase": { "type": "boolean" }
                },
                "required": ["roi_id", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "threshold_roi",
            "description": "Populate an ROI by thresholding volume HU values within [min_hu, max_hu].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "min_hu": { "type": "number" },
                    "max_hu": { "type": "number" }
                },
                "required": ["roi_id", "min_hu", "max_hu"]
            }
        },
        {
            "name": "margin_roi",
            "description": "Expand (>0) or contract (<0) an ROI isotropically in mm.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "margin_mm": { "type": "number" }
                },
                "required": ["roi_id", "margin_mm"]
            }
        },
        {
            "name": "boolean_roi",
            "description": "Apply a boolean operation (union, intersect, subtract) onto target_roi using other_roi.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_roi": { "type": "integer" },
                    "other_roi": { "type": "integer" },
                    "op": { "type": "string", "enum": ["union", "intersect", "subtract"] }
                },
                "required": ["target_roi", "other_roi", "op"]
            }
        },
        {
            "name": "contour_brush",
            "description": "Paint or erase a 2D circular or capsule stroke directly onto planar contours (keeps/promotes ROI to Contour).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "plane": { "type": "string", "enum": ["axial", "coronal", "sagittal"] },
                    "slice_index": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prev_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase": { "type": "boolean" }
                },
                "required": ["roi_id", "plane", "slice_index", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "add_contour_polygon",
            "description": "Add a closed planar LPS polygon to an axial slice (promotes ROI to Contour).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "slice_index": { "type": "integer" },
                    "points_lps": {
                        "type": "array",
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                    }
                },
                "required": ["roi_id", "slice_index", "points_lps"]
            }
        },
        {
            "name": "interpolate_contours",
            "description": "Shape-based 2D SDF interpolation across empty slice gaps in a Contour ROI.",
            "inputSchema": {
                "type": "object",
                "properties": { "roi_id": { "type": "integer" } },
                "required": ["roi_id"]
            }
        },
        {
            "name": "smooth_mesh",
            "description": "Apply shrink-free Taubin smoothing to an ROI mesh (promotes ROI to Mesh).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "iterations": { "type": "integer" },
                    "lambda": { "type": "number" }
                },
                "required": ["roi_id"]
            }
        },
        {
            "name": "sculpt_mesh",
            "description": "Sculpt a 3D ROI mesh surface along vertex normals around center_lps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "displacement_mm": { "type": "number" }
                },
                "required": ["roi_id", "center_lps", "radius_mm", "displacement_mm"]
            }
        },
        {
            "name": "deform_mesh",
            "description": "Deform a 3D ROI mesh along delta_lps within radius_mm of center_lps (2D slice drag -> 3D mesh deformation).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "delta_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                },
                "required": ["roi_id", "center_lps", "radius_mm", "delta_lps"]
            }
        },
        {
            "name": "convert_roi_backend",
            "description": "Explicitly convert an ROI's authoritative backend to voxel, contour, or mesh.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "target": { "type": "string", "enum": ["voxel", "contour", "mesh"] }
                },
                "required": ["roi_id", "target"]
            }
        },
        {
            "name": "undo",
            "description": "Undo the most recent ROI edit.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "redo",
            "description": "Redo a previously undone ROI edit.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "export_rtstruct",
            "description": "Export all current ROIs to a DICOM Part 10 RTSTRUCT file.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "export_nifti",
            "description": "Export the current ImageVolume to a gzipped NIfTI-1 (.nii.gz) file.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "render_viewport",
            "description": "Render the current session via headless wgpu GPU and return a base64 PNG image + optional file output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view": { "type": "string", "enum": ["quad", "axial", "coronal", "sagittal", "oblique", "3d"] },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "out_path": { "type": "string" }
                }
            }
        },
        {
            "name": "set_oblique_plane",
            "description": "Configure the interactive generic oblique MPR slice plane orientation and offset in mm.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" },
                    "tilt_x_deg": { "type": "number" },
                    "tilt_y_deg": { "type": "number" },
                    "spin_z_deg": { "type": "number" },
                    "offset_mm": { "type": "number" }
                },
                "required": ["enabled"]
            }
        },
        {
            "name": "oblique_contour_brush",
            "description": "Apply a 2D contour brush or eraser stroke on the active oblique slice plane (auto-bridging through Mesh on axis re-alignment).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prev_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase": { "type": "boolean" }
                },
                "required": ["roi_id", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "run_visual_qa",
            "description": "Execute the full headless visual QA suite and write PNGs + qa_metrics.json + qa_report.html.",
            "inputSchema": {
                "type": "object",
                "properties": { "out_dir": { "type": "string" } }
            }
        },
        {
            "name": "vault_commit_session",
            "description": "Commit the active WorkspaceSession volume, ROIs, and EditCommand log into a versioned vault.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vault_dir": { "type": "string" },
                    "case_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "author": { "type": "string" },
                    "message": { "type": "string" }
                },
                "required": ["vault_dir", "case_id", "message"]
            }
        },
        {
            "name": "vault_lock_commit",
            "description": "Irreversibly lock a vault commit into WORM storage with pinned rasterized ROI masks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vault_dir": { "type": "string" },
                    "commit_id": { "type": "string" },
                    "actor": { "type": "string" },
                    "reason": { "type": "string" },
                    "lock_id": { "type": "string" }
                },
                "required": ["vault_dir", "commit_id", "reason"]
            }
        },
        {
            "name": "vault_fetch_lock",
            "description": "Export a locked vault version as rasterized NIfTI volumes and manifest.json.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vault_dir": { "type": "string" },
                    "lock_id": { "type": "string" },
                    "out_dir": { "type": "string" }
                },
                "required": ["vault_dir", "lock_id", "out_dir"]
            }
        },
        {
            "name": "vault_status",
            "description": "Inspect vault counts, CAS storage usage, and audit hash chain validity.",
            "inputSchema": {
                "type": "object",
                "properties": { "vault_dir": { "type": "string" } },
                "required": ["vault_dir"]
            }
        }
    ])
}
