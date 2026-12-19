# Architecture (`rust-med-contour`)

Standalone medical image segmentation workstation built around a **single canonical persisted 3D source of truth**: a 2:1 balanced hashed octree narrow-band Signed Distance Field (`SparseSdfGrid`, `RoiKind::Sdf`) in continuous patient millimeters (DICOM **LPS**), alongside an explicit `RoiKind::MeshNative` exception for implants/cutting planes and zero server/vault backend dependencies.

## 1. Crate Dependency DAG (Enforced by `xtask` + Clippy)

Lower layers MUST NOT depend on higher or sibling layers:

- **L0 `med-core`**: `VolumeGeometry` (IJK ↔ LPS transforms, oblique `PlaneFrame`), `ImageVolume`, `SlicePlane`, `WindowLevel`, `MedError`.
- **L1 `med-roi`**: Canonical `SparseSdfGrid` (`8x8x8` interior + 1-voxel ghost apron `10x10x10` bricks in `HashMap<BrickKey, TileEntry>`, restriction/same-level/prolongation apron sync, upwind Godunov redistancing, lazy per-brick Dual Contouring `ensure_surface_mesh`, direct 2D Marching Squares `slice_on_plane_frame`, direct RGBA fill rasterization, brush/polygon/spline/nudge/sculpt/margin/boolean/curvature-smooth/prune-and-coarsen) and `RoiSet` (`RoiKind::Sdf | RoiKind::MeshNative`). Quarantined boundary DTOs (`VoxelMask`, `ContourSet`, `ContourPolygon`) live strictly here and in `med-io` for import/export conversion.
- **L2 `med-io`**: Analytic SDF synthetic phantoms (`Pelvis`, `Thorax`, `Calibration`), NIfTI-1 (`.nii` / `.nii.gz`), DICOM CT series, and boundary DICOM `RTSTRUCT` converters (`from_contours` / `export_to_contours`).
- **L3 `med-render`**: Headless & native/WASM `wgpu` rendering pipeline (`MprPass`, `MeshPass`, `ViewportRenderer`). Samples SDF directly on Axial/Coronal/Sagittal/Oblique planes (zero 3D meshing in 2D drag loops) with live `margin_preview_mm` iso-contours (`phi = d`), and triggers `roi.ensure_mesh()` lazily only when rendering 3D.
- **L4 `med-app`**: `WorkspaceSession`, serializable `EditCommand` dispatcher (`25` commands), undo/redo history (stripping transient mesh caches from snapshots, skipping snapshots on `FinishStroke`), headless GPU Visual QA suite (`qa.rs`), and latency/invariant suite (`perf.rs`).
- **L5 `med-mcp` / `med-wasm`**: Stdio JSON-RPC 2.0 MCP tool server (`med-mcp`) and browser WebGPU/WebGL2 `wasm-bindgen` canvas host (`med-wasm`).
- **L6 `med-cli`**: CLI entry point (`qa`, `perf`, `render`, `inspect`, `batch`, `mcp`).
- **Desktop Apps (`apps/desktop/src-tauri`, `apps/egui`)**: Standalone desktop hosts embedding `med-app` + `med-render`.

## 2. Live Editing & Mesh Lifecycle

1. **Per Drag Frame (`Brush2D`, `ObliqueBrush`, `Nudge3D`, `Deform3D`, `Sculpt3D`):**
   - Refine touched 2:1 balanced octree bricks to tool scale, stamp/nudge/warp/sculpt in `8x8x8` interiors, sync `10x10x10` ghost aprons (restriction -> same-level -> prolongation), and run local upwind Godunov redistancing.
   - Bumps `generation` and invalidates lazy 3D mesh caches (`is_mesh_fresh() == false`) **without** running 3D Dual Contouring in the interactive drag loop.
2. **2D MPR & Oblique Rendering (`MprPass`):**
   - Slices `roi.slice_on_plane_frame(&plane_frame, 0.0)` and optional preview `margin_preview_mm` (`[-4, 4]` mm) plus direct SDF RGBA overlays (`rasterize_orthogonal_fill_rgba` / `rasterize_oblique_fill_rgba`) directly from bricks.
3. **Stroke Release (`FinishStroke`):**
   - Runs far-field constant brick pruning and error-bounded smooth-wall coarsening (`<= 0.05 mm` respecting 2:1 balance) without bloating undo history.
4. **3D Render & Export (`MeshPass`, `export_rtstruct`):**
   - Calls `roi.ensure_mesh()` lazily on demand for 3D rendering or boundary export (`RTSTRUCT` / `VoxelMask`).

## 3. JS/TS Standalone Workspace DAG (Enforced by ESLint + `xtask`)

- **L0 `@medcontour/protocol`** (`packages/med-protocol`): 1:1 wire types (`EditCommand`, `PhantomKind`, `RoiKind`, `BooleanOp`, `RtRoiType`, `SessionSummary`).
- **L1 `@medcontour/editor-engine`** (`packages/med-editor-engine`): WASM / Tauri `EngineTransport` abstraction.
- **L1 `@medcontour/ui`** (`packages/med-ui`): Shared dark workstation tokens (`--sdf`, `--mesh`) and CSS primitives.
- **L2 `@medcontour/editor`** (`apps/editor`): `framework/` -> isolated `features/{chrome,structures,tools,viewport}/` -> `app/` composition. Zero comments anywhere in `.ts` / `.tsx`.

## 4. Coordinate System (DICOM LPS)

All voxel indices `(i, j, k)` map cleanly to right-handed patient coordinates `(x: Left+, y: Posterior+, z: Superior+)` via affine direction columns in `VolumeGeometry`, matching the SDF brick world space across axial, sagittal, coronal, oblique, and 3D views.
