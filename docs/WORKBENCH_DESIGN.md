# rust-med-contour — Workbench, ML & Composable Viewport Notes

Informal scratchpad of where the workbench stands and the feature ideas we’ve been kicking around (see [BACKEND_DESIGN.md](BACKEND_DESIGN.md) for the companion backend/vault project, sentinel, POI, and active-learning architecture).

---

## 1. Core Principles (Already Working)

- **GUI-agnostic core:** Layers 0–5 (`med-core`, `med-cas`, `med-roi`, `med-io`, `med-render`, `med-vault`, `med-app`, `med-mcp`, `med-cli`) have zero UI framework dependencies. Multiple thin frontends (`apps/hub`, `apps/editor`, `apps/desktop`, `apps/egui`) can sit on top of the exact same engine.
- **No manual voxel tools:** Contouring runs through 2D contours (`i_overlay`), closed polygons, smooth cross-plane mesh slicing, 3D Deform, and arbitrary oblique planes. Voxels (`VoxelMask`) are mainly an ingestion/export format (e.g. ML model predictions or NIfTI masks) that always render smoothly as contours + 3D mesh.
- **Mesh as the universal bridge:** Contouring along a single axis (axial or oblique) stays contour-native. Switching planes/axes promotes smoothly via ROI-local SDF Surface Nets (`SdfGridCache`) so cross-plane edits don’t lose slices or degrade untouched lobes.
- **Guarded + verified:** Poteto-style static guardrails (`cargo run -p xtask -- guardrails`), `proptest`, headless GPU Visual QA (`medcontour qa`), Vault QA, and release-mode latency/cache gates (`medcontour perf`) run locally and in CI.

---

## 2. Frontends & Responsiveness

- **Why React/Tauri felt slightly behind the mouse:** The Tauri shell was doing Retina GPU->CPU readback (~13.6 MB/frame) over IPC into a 2D `<canvas>`, plus multiple round-trips per drag tick.
- **Pure-Rust `apps/egui` POC:** Uses `GpuContext::from_external(...)` to share `eframe`/`egui_wgpu`’s native Metal/Vulkan `wgpu::Device` directly — zero readback, zero IPC, GPU-resident texture + `egui::Painter` cursor/crosshair overlay.
- **Future path:** Keep both `apps/egui` (fast native / WASM workstation) and `apps/hub` + `apps/editor` (browser / team collab) supported cleanly from `med-render` + `med-app`. If we keep polishing Tauri, swapping `render_quad_rgba` for direct native surface or cutting readback DPR + doing local picking + SVG crosshair closes most of that gap too.

---

## 3. Interactive ML (`crates/med-ml` + nnInteractive)

Let ML models run seamlessly against arbitrary volumes and output straight into `RoiStructure` (displayed immediately as smooth contours + 3D mesh for manual polish):

- **LPS prompt protocol:** `Point (+/-)`, 2D/Oblique `Bounding Box`, `Scribble`, `Lasso` polygon, and `InitialMask` refinement — completely decoupled from pixels/voxels in the UI.
- **Pluggable `InteractiveSegBackend` trait:**
  1. **`NnInteractiveHttpBackend`** — talks to official `nninteractive-server` (volume uploaded/encoded once per scan; tiny prompt payloads sent per click -> 3D volumetric mask back). Works identically from `egui`, Tauri, Web, CLI, and MCP.
  2. **`LocalOnnxBackend` (`ort`)** — optional in-process ONNX Runtime using CoreML/Metal on Mac or CUDA elsewhere (no Python server needed).
  3. **`Geodesic3dBackend` (pure Rust)** — fast deterministic seeded 3D solver implementing the same prompt API so offline work, unit tests, Visual QA PNGs, and CI work with zero GPU/weights.
- **Agent + Vault tie-in:**
  - `med-mcp` tools (`ml_prompt`, `ml_predict`) so agents can delineate structures interactively via clicks/boxes.
  - Record `(model_id, weights_hash, prompts)` in `med-vault` commits for reproducible ML provenance.

---

## 4. Composable Viewports & Large Cohort / Mesh Gallery

Instead of hardcoding fixed modes (`Quad`, `Gallery`, `Diff`), turn the viewport into **small composable building blocks** that either a user or an MCP agent can assemble on demand — **without needing image volumes loaded**:

### A. Flexible `DataSource` Abstraction
Users (or an agent prompt) can feed a view from anywhere:
- **Local disk artifacts:** directory of meshes (`.obj`/`.stl`/`.glb`), NIfTI masks / DICOM RTSTRUCTs, or a cohort manifest JSON.
- **Remote links:** HTTP / presigned S3 URLs to mesh cohorts or vault bundles.
- **Vault queries:** prompt-driven queries against `med-vault` (e.g., *"worst 24 Prostate cases comparing `nninteractive_v2` vs `gt` sorted by HD95"*).

### B. Image-Optional Mesh Cohort Engine
- Pure ROI meshes skip multi-GB CT RAM (~50–200 KB per mesh).
- Precomputed lightweight metric index in SQLite/JSON (**Dice**, **HD95 (mm)**, **Mean Surface Distance**, **Volume delta**) allows sub-millisecond filtering and sorting across 1,000+ samples.
- Render only the visible virtualized window (e.g. `4×4` to `8×6`) in a single `wgpu` pass (`set_viewport` / `set_scissor_rect`), backed by a bounded GPU LRU buffer cache (< 150 MB VRAM).

### C. Declarative Layout & Comparison Building Blocks (`WorkspaceLayoutSpec`)
- **Layout tree:** `Split (H | V)`, `Grid (cols × rows, data_source, cell_template)`, `MeshView3D`, and optional `SliceView2D (show_image: bool)`.
- **Comparison / Layer ops:**
  - `Overlap` (solid + translucent/wireframe)
  - `Side-by-Side` (`[Model A | Model B]`)
  - `SurfaceDiffHeatmap` (per-vertex signed mm distance in `mesh.wgsl`: under-seg / near-zero / over-seg)
- **Sync & ergonomics:** named `camera_group` for lockstep 3D orbit/zoom across cells, `auto_center` to normalize arbitrary patient coordinates, metric overlay badges, and click-to-drilldown into full Workbench mode.
- **Agentic assembly (`med-mcp`):** `query_cohort_metrics`, `set_workspace_layout(spec)`, and `render_layout(spec, w, h) -> PNG` so natural-language prompts build custom multi-view setups live (or spit out headless QA contact sheets in CI).

---

## 5. Spatial Annotations, Metadata Tagging & Classifier / Decision Models

Keep non-segmentation findings ("interesting stuff in the image"), structured tags, and classifier outputs in the **same Vault backend** right alongside volumes and ROIs:

- **Anchored spatial findings & measurements:**
  - 3D LPS pins/markers, 2D/oblique bounding boxes, RECIST-style length/angle rulers, and ROI-attached notes.
  - Clicking any finding jumps Axial/Coronal/Sagittal/Oblique crosshairs and focuses the 3D camera straight onto that coordinate.
- **Structured metadata & tag schemas:**
  - Lightweight optional tag taxonomies / checklists per project (e.g. `quality: [clean, motion_artifact, metal_streak]`, PI-RADS / RECIST scores, anatomy present, dataset split `train/val/test`, custom free-text notes & key/value tags).
  - Indexed in `med-vault` SQLite + stored in CAS blobs as part of the commit snapshot so composable 1,000-case galleries and MCP prompts can query or filter by any note/tag (`"show all metal_artifact Prostate cases"`).
- **Classifier, detector & decision models (`med-ml`):**
  - **Whole-volume / ROI-cropped classifiers & regressors:** run classification or risk scoring on full scans or per-ROI crops; display class probabilities + optional 3D Grad-CAM / saliency heatmap overlays.
  - **Lesion / finding detectors:** emit scored bounding boxes or clickable spatial pins that clinicians/agents can verify or feed straight into `nnInteractive` as prompts to auto-contour.
  - **Rule & triage decision models:** flag outlier volumes, image artifacts, missing organs, or low-confidence cases automatically into review queues — all stored with `(model_id, weights_hash, threshold)` provenance inside `med-vault`.

---

## 6. Data-Centric ML & Dataset Ops ("Cursor for Medical Datasets")

- **Active learning / failure-mining queue:** Score 1,000 vault cases by ensemble disagreement, classifier uncertainty, or surface diff -> step through the worst cases -> refine contours/tags -> commit straight into a locked WORM `train_v2` dataset release.
- **Multi-rater consensus & uncertainty:** Synthesize STAPLE / Mean-SDF consensus meshes across 3–5 raters or models, and shade the 3D mesh surface by inter-observer disagreement (mm).
- **`PyO3` Python bindings:** Expose fast Rust `med-roi` metrics/meshing, `med-vault` commit/query, and headless `med-render` to PyTorch & Jupyter so training pipelines push predictions and classifier scores directly into the Vault + Gallery.

---

## 7. Clinical & Quantitative Imaging

- **Live parametric / derived ROIs:** Non-destructive Blender-style recipes (`PTV = Margin(CTV, +5mm) - Margin(Rectum, +2mm)`) that recompute live whenever base contours are edited.
- **Automated contour linting / QA guardrails:** Deterministic commit-time / MCP checks for floating islands, skipped slices, laterality swaps, impossible OAR overlaps, or anomalous volumes before data enters training or planning.
- **RTDOSE & live DVH curves:** Overlay DICOM RTDOSE isodose contours/colorwash on MPR + Oblique planes and update `D95` / `V20` / `Mean` metrics in real time as you deform ROIs.
- **4D / longitudinal tracking:** Scrub 4D breathing phases or follow-up timepoints, track lesion/finding volume trajectories, and propagate contours via deformable registration.
- **Pure-Rust radiomics:** Batch-compute shape, HU histogram, and texture features across vault cohorts to plot/sort alongside classifier scores inside the composable gallery.

---

## 8. Next-Level 3D Visualization & Geometry

- **GPU Direct Volume Rendering (DVR / MIP) + clipping planes:** Real-time `wgpu` raymarching in the 3D pane paired with oblique cut planes, translucent ROI meshes, and spatial pins.
- **Curved Planar Reformation (CPR) / centerline contouring:** Trace vessel, airway, spinal cord, or rectum centerlines and unwrap a straightened plane for clean tubular contouring.
- **Synthetic perturbation / augmentation lab:** Programmatically apply smooth anatomical deformations (organ filling, shifts, tumor shrinkage) to existing meshes for deterministic ML stress-testing.

---

## 9. Other Longer-Term Ideas

- **Multi-modality fusion:** overlay CT + MR/PET with linked registration/windowing.
- **Clinical series browser & polish:** drag-and-drop DICOM directory scanning, zero-server static WASM review bundles, and visual polish pass across `apps/egui`, `apps/hub`, and `apps/editor`.
