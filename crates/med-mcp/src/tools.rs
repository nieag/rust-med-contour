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
            "description": "Return current volume metadata, view state, and all ROIs with canonical SDF/mesh metrics.",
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
            "description": "Create a new empty ROI with canonical representation kind (sdf or mesh_native).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "color": { "type": "array", "items": { "type": "integer" }, "minItems": 4, "maxItems": 4 },
                    "rt_type": { "type": "string", "enum": ["gtv", "ctv", "ptv", "oar", "external", "other"] },
                    "kind": { "type": "string", "enum": ["sdf", "mesh_native"] }
                },
                "required": ["name"]
            }
        },
        {
            "name": "delete_roi",
            "description": "Remove an ROI from the workspace by ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" }
                },
                "required": ["roi_id"]
            }
        },
        {
            "name": "set_roi_visibility",
            "description": "Toggle ROI viewport visibility.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "visible": { "type": "boolean" }
                },
                "required": ["roi_id", "visible"]
            }
        },
        {
            "name": "brush_2d",
            "description": "Stamp or erase a 2D capsule brush on an orthogonal MPR plane into the canonical SDF.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "plane": { "type": "string", "enum": ["axial", "coronal", "sagittal"] },
                    "slice_index": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prev_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase": { "type": "boolean" },
                    "slice_lock": { "type": "boolean" }
                },
                "required": ["roi_id", "plane", "slice_index", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "oblique_brush",
            "description": "Stamp or erase a brush stroke on the active oblique slice plane into the canonical SDF.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "prev_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase": { "type": "boolean" },
                    "slice_lock": { "type": "boolean" }
                },
                "required": ["roi_id", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "add_polygon",
            "description": "Rasterize a closed planar LPS polygon into the canonical SDF on an orthogonal or oblique slice.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "plane": { "type": "string", "enum": ["axial", "coronal", "sagittal"] },
                    "slice_index": { "type": "integer" },
                    "use_oblique": { "type": "boolean" },
                    "points_lps": {
                        "type": "array",
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                    },
                    "erase": { "type": "boolean" }
                },
                "required": ["roi_id", "points_lps"]
            }
        },
        {
            "name": "apply_spline",
            "description": "Fit and stamp a Catmull-Rom spline contour on an orthogonal or oblique plane into the canonical SDF.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "plane": { "type": "string", "enum": ["axial", "coronal", "sagittal"] },
                    "slice_index": { "type": "integer" },
                    "use_oblique": { "type": "boolean" },
                    "control_points_lps": {
                        "type": "array",
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                    }
                },
                "required": ["roi_id", "control_points_lps"]
            }
        },
        {
            "name": "nudge_3d",
            "description": "Nudge the SDF zero-crossing locally in 3D LPS space from prev_lps to center_lps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "prev_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "center_lps": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                    "radius_mm": { "type": "number" },
                    "erase_override": { "type": "boolean" }
                },
                "required": ["roi_id", "prev_lps", "center_lps", "radius_mm"]
            }
        },
        {
            "name": "deform_3d",
            "description": "Apply smooth directional 3D SDF warp/deformation around center_lps along delta_lps.",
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
            "name": "sculpt_3d",
            "description": "Apply a symmetric 3D normal displacement (+push / -pull) around center_lps in the canonical SDF.",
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
            "name": "finish_stroke",
            "description": "Prune far-field SDF bricks and coarsen smooth walls respecting 2:1 octree balance after stroke release.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" }
                },
                "required": ["roi_id"]
            }
        },
        {
            "name": "threshold_roi",
            "description": "Populate an SDF ROI by thresholding volume HU values within [min_hu, max_hu].",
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
            "description": "Expand (>0) or contract (<0) an SDF ROI isotropically in mm with Godunov redistancing.",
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
            "description": "Apply a boolean operation (union, intersect, subtract) onto target_id using other_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_id": { "type": "integer" },
                    "other_id": { "type": "integer" },
                    "op": { "type": "string", "enum": ["union", "intersect", "subtract"] }
                },
                "required": ["target_id", "other_id", "op"]
            }
        },
        {
            "name": "curvature_smooth_roi",
            "description": "Apply volume-preserving mean-curvature smoothing directly to the canonical SDF.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "roi_id": { "type": "integer" },
                    "iterations": { "type": "integer" }
                },
                "required": ["roi_id"]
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
            "name": "set_margin_preview",
            "description": "Set the live interactive SDF margin preview iso-contour offset in mm ([-4, 4]).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "margin_mm": { "type": "number" }
                },
                "required": ["margin_mm"]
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
            "description": "Export all current ROIs to a DICOM Part 10 RTSTRUCT file at the I/O boundary.",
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
            "name": "run_visual_qa",
            "description": "Execute the full headless visual QA suite and write PNGs + qa_metrics.json + qa_report.html.",
            "inputSchema": {
                "type": "object",
                "properties": { "out_dir": { "type": "string" } }
            }
        }
    ])
}
