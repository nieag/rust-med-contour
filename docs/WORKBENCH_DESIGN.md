# rust-med-contour — Workbench, ML & Composable Viewport Notes

Informal scratchpad of where the workbench stands and the feature ideas we’ve been kicking around (see [BACKEND_DESIGN.md](BACKEND_DESIGN.md) for the companion backend/vault project, sentinel, POI, and active-learning architecture).

---

## 1. Core Principles (Already Working)

- **GUI-agnostic core:** Layers 0–5 (`med-core`, `med-cas`, `med-roi`, `med-io`, `med-render`, `med-vault`, `med-app`, `med-mcp`, `med-cli`) have zero UI framework dependencies. Multiple thin frontends (`apps/hub`, `apps/editor`, `apps/desktop`, `apps/egui`) can sit on top of the exact same engine.
- **No manual voxel tools:** Contouring runs through 2D contours (`i_overlay`), closed polygons, smooth cross-plane mesh slicing, 3D Deform, and arbitrary oblique planes. Voxels (`VoxelMask`) are mainly an ingestion/export format (e.g. ML model predictions or NIfTI masks) that always render smoothly as contours + 3D mesh.
- **Mesh-primary + Sparse `8×8×8` Narrow-Band SDF (`SparseSdfGrid`):** Single-axis contouring can stay contour-native, while cross-plane editing, oblique slices, brushes, margins, and booleans operate on an authoritative continuous-LPS `TriangleMesh` backed by an ephemeral in-RAM `8×8×8` narrow-band brick SDF (`detail_mm`: `0.75 mm` default, `0.25–3.0 mm` range). Untouched bricks have `0.0000 mm` drift, `3D Deform` locally subdivides stretched triangles without voxelizing, and `ContourSet` / `VoxelMask` act as clean I/O adapters (DICOM RTSTRUCT / ML tensors).
- **Guarded + verified:** Poteto-style static guardrails (`cargo run -p xtask -- guardrails`), `proptest`, headless GPU Visual QA (`medcontour qa`), Vault QA, and release-mode latency/cache gates (`medcontour perf`) run locally and in CI.

---

## 2. ROI Geometry Engine & Next-Gen Surface Pipeline

### Shipped Baseline (v1)
- **Authoritative `TriangleMesh` (disk / Vault / undo):** Lives purely in continuous patient LPS mm, completely decoupled from CT/MR voxel spacing. All 2D viewports (Axial, Coronal, Sagittal, Oblique) slice this mesh live against the viewing plane—so edits in Sagittal are never quantized onto coarse Axial slices.
- **Ephemeral `SparseSdfGrid` (`#[serde(skip)]` in RAM):** Splits LPS space into `8×8×8` bricks with three states: `SolidOutside` (absent, 0 B), `SolidInside` (tag only, no `f32` array), and `NarrowBand` (`512 × f32` signed distances + cached Surface Nets `BrickVertChunk` / `BrickQuadChunk`). Edits only recompute dirty overlapping bricks (`~0.3–0.9 ms` per brush drag).
- **Direct mesh sculpting (`3D Deform`):** Edits continuous vertices directly with watertight local edge subdivision on stretched regions.

### Next-Gen Upgrades (Removing Resolution Knobs & Large-Mesh Lag)
1. **AABB Spatial Culling & Chunked GPU Uploads:**
   - Add brick/node AABB culling inside `slice_mesh_on_plane_frame` so ~90–95% of triangles are skipped immediately when scrolling slices or tilting oblique views—killing the linear `O(V + T)` view-switch lag on large or fine-detail meshes.
   - Upload/update dirty brick GPU chunks in `MeshPass` instead of re-uploading one monolithic vertex/index buffer on every drag tick.
2. **SVD-Regularized Dual Contouring (Hermite Sparse SDF):**
   - Store exact surface-crossing positions + unit normals (Hermite data) on crossed brick edges and solve a regularized `3×3` QEF per cell using **truncated SVD**.
   - Dropping small singular values (`< ~0.1`) collapses near-parallel normals back to smooth Surface Nets behavior (so curved organs stay organic and spike-free), while preserving intentional sharp features (boolean avoidance cuts) and providing a clean foundation for watertight octree seams.
   - Prefer Dual Contouring / Surface Nets over Marching Cubes to avoid 2–3× triangle bloat, sliver triangles that break `3D Deform`, and complex Transvoxel transition tables.
3. **2:1 Balanced Adaptive Octree Bricks (`~1.6 mm → 0.8 mm → 0.4 / 0.2 mm`):**
   - Eliminates the manual `detail_mm` slider and avoids the global quadratic ($\propto 1/\text{detail}^2$) brick/triangle blowup on large anatomy (e.g. 350 mm body contours).
   - Flat/gentle walls stay coarse (`L0`/`L1`), while high curvature, sharp cuts, ambiguous thin sheets, and small brushes refine locally (`3–8×` fewer leaves & triangles). A 2:1 neighbor balance pass + Dual Contouring `edgeProc` keeps all coarse↔fine seams 100% watertight.
4. **Interactive Sculpting & Brush Upgrades:**
   - **3D spherical & smooth-union (`smin`) brushes** (plus optional HU-gradient-aware "smart" brush) alongside planar 2D slabs.
   - **Full dynamic local remeshing (`split + collapse + flip`)** inside `3D Deform` for clean triangle quality during large freehand drags.

### Incremental Rollout Order
1. **Milestone 1:** AABB-culled 2D slicing + `apps/egui` per-pane 2D zoom/pan & discrete wheel scrolling.
2. **Milestone 2:** SVD-regularized Dual Contouring on the existing single-level sparse bricks (verified with `proptest` manifold/spike bounds + Visual QA).
3. **Milestone 3:** 2:1 Balanced Adaptive Octree bricks + remove manual `detail_mm` slider.

---

## 3. Frontends & Responsiveness

- **Why React/Tauri felt slightly behind the mouse:** The Tauri shell was doing Retina GPU->CPU readback (~13.6 MB/frame) over IPC into a 2D `<canvas>`, plus multiple round-trips per drag tick.
- **Pure-Rust `apps/egui` POC:** Uses `GpuContext::from_external(...)` to share `eframe`/`egui_wgpu`’s native Metal/Vulkan `wgpu::Device` directly — zero readback, zero IPC, GPU-resident texture + `egui::Painter` cursor/crosshair overlay.
- **`apps/egui` ergonomic follow-ups:** Add per-pane 2D zoom + pan (`Cmd/Ctrl + wheel` and middle-drag, keeping `MprPass` + `quad_pick` + crosshair/brush ring synced) and switch slice scrolling from multi-frame-decaying `smooth_scroll_delta.y` to discrete/accumulated wheel stepping so mouse wheels don't jump slices.
- **Future path:** Keep both `apps/egui` (fast native / WASM workstation) and `apps/hub` + `apps/editor` (browser / team collab) supported cleanly from `med-render` + `med-app`. If we keep polishing Tauri, swapping `render_quad_rgba` for direct native surface or cutting readback DPR + doing local picking + SVG crosshair closes most of that gap too.

---

## 4. Interactive ML (`crates/med-ml` + nnInteractive)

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

## 5. Composable Viewports & Large Cohort / Mesh Gallery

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

## 6. Spatial Annotations, Metadata Tagging & Classifier / Decision Models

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

## 7. Data-Centric ML & Dataset Ops ("Cursor for Medical Datasets")

- **Active learning / failure-mining queue:** Score 1,000 vault cases by ensemble disagreement, classifier uncertainty, or surface diff -> step through the worst cases -> refine contours/tags -> commit straight into a locked WORM `train_v2` dataset release.
- **Multi-rater consensus & uncertainty:** Synthesize STAPLE / Mean-SDF consensus meshes across 3–5 raters or models, and shade the 3D mesh surface by inter-observer disagreement (mm).
- **`PyO3` Python bindings:** Expose fast Rust `med-roi` metrics/meshing, `med-vault` commit/query, and headless `med-render` to PyTorch & Jupyter so training pipelines push predictions and classifier scores directly into the Vault + Gallery.

---

## 8. Clinical & Quantitative Imaging

- **Live parametric / derived ROIs:** Non-destructive Blender-style recipes (`PTV = Margin(CTV, +5mm) - Margin(Rectum, +2mm)`) that recompute live whenever base contours are edited.
- **Automated contour linting / QA guardrails:** Deterministic commit-time / MCP checks for floating islands, skipped slices, laterality swaps, impossible OAR overlaps, or anomalous volumes before data enters training or planning.
- **RTDOSE & live DVH curves:** Overlay DICOM RTDOSE isodose contours/colorwash on MPR + Oblique planes and update `D95` / `V20` / `Mean` metrics in real time as you deform ROIs.
- **4D / longitudinal tracking:** Scrub 4D breathing phases or follow-up timepoints, track lesion/finding volume trajectories, and propagate contours via deformable registration.
- **Pure-Rust radiomics:** Batch-compute shape, HU histogram, and texture features across vault cohorts to plot/sort alongside classifier scores inside the composable gallery.

---

## 9. Next-Level 3D Visualization & Geometry

- **GPU Direct Volume Rendering (DVR / MIP) + clipping planes:** Real-time `wgpu` raymarching in the 3D pane paired with oblique cut planes, translucent ROI meshes, and spatial pins.
- **Curved Planar Reformation (CPR) / centerline contouring:** Trace vessel, airway, spinal cord, or rectum centerlines and unwrap a straightened plane for clean tubular contouring.
- **Synthetic perturbation / augmentation lab:** Programmatically apply smooth anatomical deformations (organ filling, shifts, tumor shrinkage) to existing meshes for deterministic ML stress-testing.

---

## 10. Other Longer-Term Ideas

- **Multi-modality fusion:** overlay CT + MR/PET with linked registration/windowing.
- **Clinical series browser & polish:** drag-and-drop DICOM directory scanning, zero-server static WASM review bundles, and visual polish pass across `apps/egui`, `apps/hub`, and `apps/editor`.
