# Medical Image Editor Architecture & Agentic Engineering Handover

Living technical blueprint for redesigning a 170k+ LOC Rust medical image editing codebase into a **pure-Rust `egui` + `wgpu`** workspace built for high-trust agentic development (Claude Code / coding agents), fast incremental compiles, deterministic guardrails, and a resolution-independent 3D geometry engine.

---

## 1. Intended Use Cases

This architecture is designed around three first-class workflows built on one shared Rust core—so clinical editing, AI-agent automation, and custom dataset/ML inspection tools never diverge into separate stacks:

1. **Clinical & Expert Contouring Editor (`egui` + `wgpu`):**
   - High-responsiveness native 4-pane workbench (Axial, Coronal, Sagittal, arbitrary Oblique, and 3D) with lossless cross-plane precision.
   - Smooth brushes, splines, `3D Deform`, exact `±d mm` clinical margins, booleans, OAR protection, and standard DICOM RTSTRUCT / NIfTI import & export.
2. **Agentic Medical Imaging Workbench (Headless CLI + MCP):**
   - First-class programmable environment where AI agents inspect volumes and ROIs, execute edits via typed `EditCommand` / MCP tools, compute quantitative metrics (volume, Dice, HD95, surface area), and render headless `wgpu` PNGs from any slice or 3D viewpoint to verify their own work visually—zero GUI required.
3. **Composable Toolbox for Custom Workflows & ML Dataset Inspection:**
   - Core crates (`core-geom`, `roi-engine`, `med-render`, `cas`, composable viewports) double as reusable building blocks for specialized data/ML apps on top of the engine:
     - **ROI / Mesh Gallery for ML Training Artifacts:** Load and inspect hundreds or thousands of extracted ROI meshes directly from disk artifacts, remote URLs, or Vault queries *without* loading multi-GB CT volumes—supporting overlap, side-by-side, and surface-diff heatmaps sorted by outlier metrics to audit training data before training.
     - **Model Comparison & Active-Learning Loops:** Compare Model A vs. Model B vs. Ground Truth across cohorts, click straight into the full editor on failure cases to polish contours, and lock reproducible dataset releases (`LockRecord` / `ReleaseRecord`).
     - **Spatial Findings & Triage:** Attach 3D LPS pins, quality/artifact tags, and classifier/detector scores alongside ROIs for cohort filtering and review queues.

---

## 2. Goals & High-Level Principles

1. **GUI-agnostic, headless-first core (`Layers 0–4`):** Every editing operation, slice renderer, and geometric metric runs identically from CLI, MCP (AI agents), and native `egui`—zero UI framework dependencies inside core crates.
2. **Single serializable command protocol (`EditCommand`):** User interactions and agent tool calls dispatch through one typed enum on `WorkspaceSession`, unifying undo/redo, batch replay, MCP tooling, and `egui` panel outputs.
3. **Poteto high-trust autonomy:** Invest engineering leverage top-down:
   - **Codebase & API design** (deep modules, strict DAG boundaries, eliminate nuance)
   - **Deterministic static analysis** (`xtask` guardrails, Clippy `-D warnings`, `cargo-semver-checks`)
   - **Automated verification** (`proptest`, headless GPU Visual QA PNGs, `egui_kittest`, release Perf budgets)
   - **Minimal prose** (`AGENTS.md` / `CLAUDE.md` kept under ~45 lines)
   - **Visual artifact review** instead of manual line-by-line diff review
4. **Fast incremental compiles by construction:** Keep the dependency graph wide and shallow so inner-loop edit→test cycles stay at 2–5 seconds (and ~1–2s for UI panel tweaks) even as features grow.

---

## 3. Layered Architecture & Pure-Rust `egui` Frontend

### Pure-Rust Crate DAG (Strict Acyclic Layers)

Lower layers **never** depend on higher layers. Every crate's `lib.rs` exposes explicit named re-exports (`pub use mod::{SymbolA, SymbolB};`)—wildcard imports (`*`) and `unsafe` code are forbidden workspace-wide.

```mermaid
flowchart TD
    L0a["Layer 0: core-geom (LPS/IJK, Volume, PlaneFrame, Errors)"]
    L0b["Layer 0: app-protocol (EditCommand, SessionSummary, UiState DTOs)"]
    L0c["Layer 0: cas (Pure-Rust BLAKE3 Hot/WORM store)"]
    L1["Layer 1: roi-engine (TriangleMesh, SparseSdfGrid, ContourSet, VoxelMask)"]
    L2["Layer 2: med-io (DICOM CT/MR/RTSTRUCT, NIfTI-1, Synthetic Phantoms)"]
    L3["Layer 3: med-render (Unified wgpu: 2D MPR/Oblique, Ribbons, 3D Mesh, Headless PNG)"]
    L4["Layer 4: app-session (WorkspaceSession, Undo/Redo, Visual QA, Perf Suite)"]
    L5a["Layer 5: mcp-server (Stdio JSON-RPC + Base64 PNGs)"]
    L5b["Layer 5: ui-kit (Pure egui theme tokens & widgets; zero app/wgpu deps)"]
    L5c["Layer 5: ui-viewport (wgpu texture share, 2D zoom/pan, discrete scroll, gizmos)"]
    L5d["Layer 5: ui-roi-tree (Read-only ROI list -> Vec EditCommand)"]
    L5e["Layer 5: ui-tools (Tool palette, oblique controls -> Vec EditCommand)"]
    L5f["Layer 5: ui-inspector (Metrics, metadata, QA panels -> Vec EditCommand)"]
    L6a["Layer 6: cli (qa, perf, render, batch, mcp)"]
    L6b["Layer 6: app-desktop (Native eframe + SQLite/CAS)"]
    L6c["Layer 6: app-web (WASM eframe + IndexedDB/OPFS)"]

    L0a --> L0b
    L0a --> L1
    L0a --> L2
    L1 --> L2
    L0a --> L3
    L1 --> L3
    L0a --> L4
    L0b --> L4
    L1 --> L4
    L2 --> L4
    L3 --> L4
    L4 --> L5a
    L0b --> L5a
    L0b --> L5b
    L5b --> L5c
    L0b --> L5c
    L3 --> L5c
    L5b --> L5d
    L0b --> L5d
    L5b --> L5e
    L0b --> L5e
    L5b --> L5f
    L0b --> L5f
    L0c --> L6a
    L4 --> L6a
    L0c --> L6b
    L4 --> L6b
    L5c --> L6b
    L5d --> L6b
    L5e --> L6b
    L5f --> L6b
    L4 --> L6c
    L5c --> L6c
    L5d --> L6c
    L5e --> L6c
    L5f --> L6c
```

*(Note: With `eframe` + `egui` + `wgpu` on top of `wasm32`-clean `Layers 0–5`, ~95% of the codebase is shared verbatim across Native (`app-desktop`) and Browser/WASM (`app-web`).)*

> [!IMPORTANT]
> **LPS Coordinate Invariant:** All internal math, ROI coordinates, slice planes, and rendering use **DICOM Patient LPS in millimeters** (`+X` Left, `+Y` Posterior, `+Z` Superior). Format quirks (such as NIfTI RAS `sform`) are converted strictly at the `Layer 2` I/O boundary so geometry and UI code never branch on coordinate systems.

### Pure-Rust `egui` Frontend Rules (Avoiding the 170k LOC Traps)

1. **Command-emitting pure panels (no "God `App::update`"):**
   - UI panels (`ui-roi-tree`, `ui-tools`, `ui-inspector`) receive **read-only view models** (`&SessionSummary`, `&UiState`) and emit **`Vec<EditCommand>`** into a command buffer.
   - Panels **never** hold `&mut WorkspaceSession`, `&mut RoiStructure`, or mutate geometry directly inside `if ui.button(...).clicked()`. All state mutations flow uniformly through `WorkspaceSession::dispatch`, keeping GUI, CLI, MCP, and undo/redo identical.
2. **Horizontal `ui-*` leaf slices (1–2s rebuilds):**
   - `egui` and `eframe` are strictly forbidden in `Layers 0–4`.
   - Split UI panels into thin sibling crates (`ui-roi-tree`, `ui-tools`, `ui-inspector`) that depend **only** on `ui-kit` + thin `app-protocol` (`EditCommand` + `SessionSummary`), **not** on `roi-engine`, `med-io`, or `wgpu`.
   - Sibling `ui-*` crates **cannot import one another**—top-level layout composition lives solely in `app-desktop` and `app-web`.
3. **Isolated `ui-viewport` adapter:**
   - Uses `GpuContext::from_external(...)` to share `eframe`/`egui_wgpu`'s native Metal/Vulkan/DX12 `wgpu::Device` directly (zero GPU→CPU readback, zero IPC cursor lag).
   - Centralizes DPI (`pixels_per_point`), per-pane 2D zoom/pan, and **discrete `egui::Event::MouseWheel` accumulation** (banning raw `smooth_scroll_delta.y` decay for slice stepping, which causes mouse-wheel slice jumping).
   - Direct `wgpu` calls and raw scroll-delta access are banned outside `ui-viewport` and `med-render`.
4. **Two-layer headless visual & UI testing:**
   - **Viewport/Geometry QA:** `med-render` offscreen `wgpu` renders labeled PNGs (`artifacts/qa/`).
   - **Panel/Interaction QA (`egui_kittest`):** Headless `egui` tests click buttons by label, drag sliders, assert emitted `Vec<EditCommand>`, and capture UI snapshot PNGs without launching a window.

### What `egui` IS vs. What `egui` IS NOT (Hard Rendering Boundary)

**Core rule:** `egui` is **UI chrome, layout, widgets, and input routing**—it is **NOT** a medical image, crosshair, or segmentation geometry renderer.

Agents frequently reach for `egui::Painter` because it takes 5 lines with no shaders. Left unchecked, that causes two failures: (1) CPU per-frame polyline tessellation of contours across 4 panes kills FPS as meshes grow, and (2) drawing a pointer-aligned `egui::Painter` guide over a voxel/world-anchored `wgpu` crosshair produces mismatched double lines.

| Always `wgpu` (`med-render`) — Zero Exceptions | Allowed in `egui::Painter` (Strictly Quarantined) |
|---|---|
| CT/MR/PET slices, MPR, Oblique planes, DVR/MIP, fusion | HUD text badges (`AXIAL K=32`, W/L, `L/R/A/P/S/I`, zoom `%`, scale bar) |
| **All ROI visuals:** 2D contour ribbons, fills, 3D lit meshes, diff heatmaps, isodose lines | **1 active-tool cursor gizmo** (e.g., brush circle ring or zoom marquee box) |
| **Single authoritative slice crosshairs & oblique cut-plane lines** (locked to world LPS + slice transform + 2D zoom/pan) | **Active uncommitted draft tool handles** (the 6–20 control knots of a spline *while drawing*, before commit) |
| Anything looping over ROIs, contours, slices, or triangles | **Never** loops over ROIs, contours, or meshes |

**Highest-leverage enforcement:** `app-protocol::SessionSummary` exposes ROI metadata and scalar metrics **only** (`name`, `color`, `visible`, `volume_cc`, `triangle_count`)—never `ContourSet`, `VoxelMask`, `TriangleMesh`, or vertex/polygon arrays. Only `med-render` receives `&RoiSet`, so `ui-*` crates physically cannot draw contours in `egui::Painter` even if an agent tries.

### Dual Native + WASM Shared-Codebase Boundary

Supporting both native workstation builds (`app-desktop`) and zero-install browser builds (`app-web`) with ~95% shared Rust code requires four thin boundaries enforced from Day 1:

1. **Keep `Layers 0–5` strictly `wasm32`-clean:**
   - `core-geom`, `app-protocol`, `roi-engine`, `med-io` (byte-slice `&[u8]` I/O APIs, not `std::fs::Path`), `med-render` (`wgpu` targeting Metal/Vulkan/DX12 + WebGPU/WebGL2), `app-session`, `ui-kit`, and all `ui-*` crates forbid OS-only dependencies (`rusqlite`, `std::fs`, `std::thread`, blocking HTTP).
   - Use `web-time` instead of `std::time::Instant` across shared crates, verified continuously via `cargo check --target wasm32-unknown-unknown`.
2. **Swap storage & sync behind thin `Layer 6` traits (`DraftStore` + `VaultTransport`):**
   - **Native (`app-desktop`):** Local filesystem BLAKE3 CAS + SQLite WAL + native HTTP delta sync + optional `#[cfg(not(target_arch = "wasm32"))]` multi-threading for batch/gallery workloads.
   - **Browser (`app-web`):** `IndexedDB` (plus optional `OPFS` Web Worker slab tier) + browser `fetch` delta sync.
3. **Synchronous core dispatch, asynchronous persistence:**
   - `WorkspaceSession::dispatch(EditCommand)` stays strictly synchronous fast CPU (`< 2 ms`) so browser main threads never stall. Disk, network, and auto-draft writes run asynchronously (`std::thread` on native vs. `wasm_bindgen_futures::spawn_local` on WASM).
4. **Browser constraints aligned with architecture:**
   - Default WASM runs single-threaded (avoiding COOP/COEP `SharedArrayBuffer` deployment friction) under a ~2–4 GB browser RAM ceiling—which pairs cleanly with single-threaded `< 1 ms` sparse SDF bricks and 32-slice chunked volumes.

---

## 4. ROI & Geometry Engine (Mesh-Primary + Sparse Narrow-Band SDF → Dual Contouring & Adaptive Octree)

### Why This Architecture vs. Traditional Contouring Engines

Traditional clinical and research editors juggle three competing representations (`Axial ContourSet ↔ CT VoxelMask ↔ TriangleMesh`), creating cross-plane quantization, staircasing, and whole-organ drift. Meanwhile, pure mesh-only B-Rep booleans struggle with coplanar brush drags, slivers, and exact 3D offsets:

| Approach | Cross-Plane (Sagittal → Axial) | Surface Quality & Precision | Margins, Hole-Closing & Smoothing | Topology Changes & Live Speed |
|---|---|---|---|---|
| **Traditional Multi-Backend** (`Axial Contour ↔ CT VoxelMask ↔ Mesh`) | Quantizes Sagittal/Oblique edits onto coarse `3–5 mm` axial CT slices | Binary `0/1` staircasing & volume drift on conversions | Drops to blocky CT voxels (`±1–2 mm` error) | Whole-organ resampling lag + competing authorities |
| **Exact Mesh-Only Booleans** (Path A — zero grid anywhere) | Preserved cleanly | Vector-exact | Very hard (self-intersections on offsets, brittle hole-closing) | Coplanar drag instability + heavy sliver remeshing |
| **Mesh-Primary + Sparse Narrow-Band SDF** (Path B — Recommended) | **Lossless:** isotropic LPS mm; 2D views slice live `TriangleMesh` | Continuous `f32` SDF (`< 0.05 mm` sub-voxel) + `0.0000 mm` untouched drift | **Bulletproof:** exact `±d mm` offsets, opening/closing, volume-preserving smooth | **Arbitrary splits/merges in `< 1 ms` dirty-brick updates** |

> [!NOTE]
> **Honest Trade-Off:** SDF-backed ops (`Brush`, `Spline`, `Margin`, `Boolean`) *do* sample onto a continuous isotropic/adaptive 3D distance lattice (so `3D Deform ↔ Brush` crosses one local `Mesh → SDF → Mesh` re-seed on touched bricks). The difference from legacy multi-backend engines is eliminating the 3-way split completely: **one** 3D surface authority (`TriangleMesh` + ephemeral distance shell) in isotropic LPS mm, while `ContourSet` (RTSTRUCT) and `VoxelMask` (NIfTI/ML) stay strictly at the import/export edges. That is why ZBrush, Houdini, 3DCoat, and nTop all converged on this model for organic 3D geometry.

### Why Not Edit the Mesh Directly? (And How the Narrow-Band SDF Solves It)

A `TriangleMesh` behaves like a closed rubber sheet—ideal for viewing, live 2D slicing, storage, and smooth stretching (`3D Deform`), but fragile whenever you cut, merge, punch holes, or offset surfaces directly:

| Direct-Mesh Failure Mode | How the Narrow-Band SDF Solves It |
|---|---|
| **Topology changes** (merging lymph-node islands, splitting bridges, punching holes) require cutting open triangles and re-stitching manifold handles | Update scalar distances via `min(d_old, d_stroke)` (add) or `max(d_old, -d_stroke)` (erase); Surface Nets / Dual Contouring re-wraps `d = 0` automatically with zero edge cases |
| **Coplanar brush drags & slivers** along the same slice plane crack naive booleans and accumulate razor-thin sliver triangles | Updates `f32` distances on fixed `8³` lattice points with at most 1 vertex per sign-changing cell—100 overlapping drags yield the same clean quad mesh as 1 drag |
| **3D clinical margins (`±d mm`)** pushing vertices along normals fold concave regions inside-out into self-intersecting bow-ties | Shift true Euclidean distance (`d' = d - margin`); colliding walls fuse cleanly on expansion and thin shells pinch off cleanly on erosion with zero self-intersections |
| **Cleanup & OAR protection** (internal holes, slice gaps, tumor shrinkage from Laplacian smooth, PTV painting into spinal cord) | Local narrow-band ops: morphological closing (`+r → -r`), opening (`-r → +r`), volume-preserving mean-curvature smoothing, and OAR clamping (`max(d_ptv, -d_oar)` / bitmask `ANDNOT`) |

Because only the ~5–30 dirty `8³` bricks under an edit re-mesh (`< 1 ms`), untouched regions keep their cached triangles verbatim with `0.0000 mm` drift.

### Base Architecture (Already Proven)
- **Authoritative `TriangleMesh` (persisted to disk/DB/undo):**
  - Stored in continuous patient **LPS mm**, independent of CT/MR voxel spacing or slice thickness.
  - All 2D viewports (Axial, Coronal, Sagittal, arbitrary Oblique) render live **plane-vs-mesh intersections**—editing in Sagittal or Oblique and switching back to Axial never quantizes or degrades contours onto coarse axial slices.
  - Direct mesh sculpting (`3D Deform`, `Smooth`) acts straight on continuous mesh vertices with adaptive local edge splitting—zero grid resampling.
- **Ephemeral `SparseSdfGrid` (`8×8×8` narrow-band bricks in RAM, `#[serde(skip)]`):**
  - Infinite world-LPS brick hash map (`CoordHasher`) with three states:
    1. `SolidOutside` — absent from map (**0 bytes**).
    2. `SolidInside` — 1-byte enum tag (**no `f32` array**).
    3. `NarrowBand` — bricks straddling `d = 0` allocate `512 × f32` continuous signed distances plus cached per-brick extracted vertex/triangle chunks and volume/area partial sums.
  - Memory and compute scale with **surface area** ($\propto A / d^2$), not bounding-box volume ($\propto V / d^3$), eliminating dense-grid organ-size coarsening caps.
- **Incremental edit loop (`< 1 ms` per warm brush drag):**
  1. Apply exact CSG (`min` for brush/union, `max(..., -d)` for erase/subtract) **only** to bricks overlapping the stroke AABB.
  2. Re-extract surface chunks **only** for dirty bricks (untouched bricks preserve cached triangles verbatim → **`0.0000 mm` drift**).
  3. Stitch brick chunks straight into `TriangleMesh` immediately on every drag tick (no separate bake/finalize step).
  4. Route isotropic `±d mm` margins and boolean ops through continuous sparse SDF sweeps so results remain smooth `TriangleMesh`.
- **Edge I/O Adapters:**
  - **Inbound `VoxelMask` / ML probability map → `Mesh`:** Compute smooth signed distances (or ingest soft ML logits directly as sub-voxel signed distances to avoid binary staircasing) → extract `TriangleMesh`.
  - **Inbound `ContourSet` (DICOM RTSTRUCT) → `Mesh`:** Keep axial-native for quick single-axis tweaks, or promote directly (`ContourSet → SparseSdfGrid → TriangleMesh`) on first cross-plane/3D edit.
  - **Outbound `Mesh → ContourSet` / `VoxelMask`:** Slice at reference axial Z-planes for RTSTRUCT export; scan-convert onto target `VolumeGeometry` for NIfTI / ML training / voxel metrics.

### Next-Gen Kernel Upgrades

#### A. AABB Spatial Culling & Chunked GPU Uploads
- **Plane slicing (`slice_mesh_on_plane_frame`):** Reject any brick or octree node whose world AABB does not intersect the viewing plane before testing triangles—skipping ~90–95% of triangles during slice scrolling and view switching instead of linear `O(V + T)` scans.
- **Chunked GPU uploads:** Maintain per-brick / per-node GPU vertex and index chunks so interactive edits upload only dirty bricks rather than rebuilding one monolithic GPU buffer.

#### B. SVD-Regularized Dual Contouring (Hermite Sparse SDF)
- **Why skip Marching Cubes?** Marching Cubes places vertices on grid edges, creating 2–3× more triangles with skinny slivers (poor under `3D Deform` and slicing) and requiring complex Transvoxel transition tables for adaptive octrees.
- **Dual Contouring:** Store **Hermite data** (exact zero-crossing position `p_i` + unit outward normal `n_i`) on sign-changing edges and place each cell's vertex by solving the `3×3` Quadratic Error Function (QEF):
  $$\min_{x} \sum_i \left(n_i \cdot (x - p_i)\right)^2$$
- **Preventing non-anatomical spikes:**
  - Solve the QEF using **truncated SVD** (zero singular values `< ~0.1`) centered on the Surface Nets mass point $c = \frac{1}{k}\sum p_i$, and clamp `x` inside cell bounds.
  - Smooth curved organs (near-parallel normals) collapse cleanly to organic Surface Nets behavior with **zero spikes**, while genuine sharp boundaries (e.g., boolean avoidance cuts) stay crisp.
  - Apply light SDF smoothing on binary voxel imports before extraction and provide **3D spherical / smooth-union (`smin`) brushes** + **full Dyntopo `split + collapse + flip` remeshing** for `3D Deform`.

#### C. 2:1 Balanced Adaptive Octree Bricks
- **Problem solved:** Uniform per-ROI spacing still scales quadratically ($\propto 1/\text{detail}^2$) when dialed down on huge anatomy (e.g., `0.75 mm → 0.35 mm` is ~4.6× more bricks globally).
- **Design:** Generalize single-level bricks into a **2–4 level sparse octree of `8×8×8` bricks** (e.g., `L0 = 1.6 mm`, `L1 = 0.8 mm`, `L2 = 0.4 mm`, `L3 = 0.2 mm`):
  - Keep flat/gentle regions coarse; subdivide locally where normal divergence exceeds threshold, cells hold ambiguous/thin sheets, or small brushes paint.
  - Run a **2:1 neighbor balance pass** (adjacent leaves differ by at most 1 depth level).
  - Stitch coarse↔fine seams **100% watertight** via recursive Ju et al. (2002) `cellProc` / `faceProc` / `edgeProc` Dual Contouring—eliminating the manual `detail_mm` slider with **3–8× fewer triangles/bricks**.

### Concepts to Borrow from OpenVDB (and What to Skip)

Our `SparseSdfGrid` is already a lightweight, anatomy-sized version of an **OpenVDB Narrow-Band Level Set**—with one architectural twist: OpenVDB is grid-primary (meshes are an export step), whereas we keep **`TriangleMesh` live and authoritative** and run the sparse tree purely as an internal editing scratchpad inside `roi-engine`. High-leverage OpenVDB ideas worth adopting directly:

1. **Shallow, Wide B+ Tree (`Root → 8³ internal → 8³ leaf`) Instead of Deep `2×2×2` Octrees:**
   - A 500 mm body at `0.25 mm` is 11 pointer-chasing levels deep in a binary octree, whereas a fixed 2-level wide tree covers it in 2 bit-shifted steps.
   - Gives hierarchical AABB culling (skip `64³`-voxel blocks during slicing/raycasting), collapses giant solid interiors (`SolidInside`) into single internal tiles, and enables hardware-speed `u64` child-mask iteration (`trailing_zeros()`).
2. **`ValueAccessor` (Branch Pointer Cache for `O(1)` Stencils):**
   - Cache the last visited `(leaf, internal)` node references + origin coordinate; checking `((coord ^ origin) & !7) == 0` turns coherent neighbor lookups (gradients, curvature, Dual Contouring seams) from hash probes into ~2-instruction array indexing.
3. **Active-State Bitmasks (`[u64; 8]` = 512 Bits/Leaf):**
   - Separate topology from values with a 64-byte active bitmask per `8³` leaf: enables fast bitwise **OAR protection/locking** (`ANDNOT` so a PTV brush cannot paint into spinal cord/brainstem), connected-component flood-fill **island removal**, and shared-topology multi-attribute grids (`topologyCopy` for dose Gy, HU gradient, or ML uncertainty).
4. **`LevelSetFilter` & `LevelSetTracker` Clinical Surface Ops:**
   - **Mean-Curvature Flow smoothing:** smooths jagged contours **without shrinking tumor volume** (fixing the GTV shrinkage flaw of naive Laplacian mesh smoothing).
   - **Morphological Opening & Closing:** `erode → dilate` trims stray thin spikes; `dilate → erode` seals internal air holes and skipped-slice gaps.
   - **Localized masked filtering (`alphaMask`)** for SDF smooth brushes + **upwind re-normalization (`|∇φ| = 1`)** after nonlinear `smin` blends or warps so subsequent `+5.0 mm` margins stay accurate to `< 0.1 mm`.
5. **`VolumeToMesh` Adaptive Quad Merging (Pragmatic Alternative to Full Octree SDF):**
   - Keep the SDF narrow band uniform inside `8³` leaves (simple stencils, trivial margins, fast bitwise ops) while merging coplanar dual quads during extraction based on normal agreement—delivering most of the triangle-reduction & view-switch speedup with far lower tree complexity.
6. **`NanoVDB`-Style Flat Linearized Snapshot (Future GPU Shader Slicing):**
   - Serialize the sparse tree into one pointer-free contiguous buffer (relative offsets) uploadable directly to a `wgpu` storage buffer—enabling infinite-zoom WGSL shader contour evaluation or Zstd-compressed binary snapshots.

**What *Not* to Borrow from OpenVDB:**
- **C++ template tree genericity:** Heavy generic trees blow up Rust compile times (`monomorphization`). Hardcode **one concrete `f32` SDF tree** + **one `BitMask` grid**.
- **Oversized `32³ → 16³ → 8³` branching defaults:** Built for kilometer-scale VFX clouds; `Root → 8³ → 8³` (~16–32 mm tiles) fits ~500 mm human anatomy with minimal wasted allocation.

### Interactive Tool Patterns on This Engine (Including Splines)

- **Brushes & Erasers (`SparseSdfGrid` CSG):**
  - *Planar 2D/Oblique Slab Brush*, *3D Spherical Brush*, *Smooth-Blend (`smin`) Brush*, *HU-Gradient Smart Brush* (snaps to image edges), and *OAR-Protected Brush* (`ANDNOT` bitmask against locked OARs).
- **Spline Tools (All Orthogonal & Oblique Planes):**
  1. *Draw-and-Adjust 2D/Oblique Spline (Draft → Commit):* Live Catmull-Rom / cubic Bézier vector handles in `ui-viewport` overlay for crisp vector tweaking; on commit (close loop / change slice), tessellate at `~0.25 mm` chord tolerance into `SlabShape2D::Polygon` CSG (`< 2 ms`). Supports multi-slice sparse spline lofting directly into `SparseSdfGrid`.
  2. *Spline-Handle Editing on Existing Mesh (Grid-Free `3D Deform`):* Slice `TriangleMesh` on the active plane and fit temporary spline control handles along the loop; dragging handles drives smooth 3D falloff vertex deformation (`deform_3d`) with local remeshing and zero SDF resampling.
  3. *"Redraw Segment" Spline Cut:* Start a spline on an existing contour edge, trace a replacement arc, and end back on the contour—close the delta loop and apply local dirty-brick CSG.
  - *(Design note: once committed into 3D, re-editing uses temporary auto-fitted handles or segment redraw unless an ROI is explicitly kept as a pre-bake parametric spline draft.)*
- **3D Surface & Cleanup Ops:** Isotropic `±d mm` margins, boolean ops (`Union` / `Intersect` / `Subtract`), volume-preserving mean-curvature smoothing, morphological opening/closing, and minimum-volume island removal.

### Incremental Rollout & Verification Invariants
1. **Milestone 1:** AABB-culled 2D slicing + chunked GPU buffers + `ui-viewport` 2D zoom/pan & discrete scroll + `ValueAccessor` & active bitmasks.
2. **Milestone 2:** SVD-regularized Dual Contouring on single-level `8³` bricks (+ `LevelSetFilter` curvature smooth / open / close).
3. **Milestone 3:** Wide 2-level VDB-style tree (`Root → 8³ → 8³`) + `VolumeToMesh` adaptive quad merging / 2:1 octree refinement (removing manual `detail_mm`), spherical/`smin`/spline/smart brushes, and full Dyntopo `split + collapse + flip` deform.

Every milestone must pass deterministic gates: `0` odd-valence/open edges (`edge_count % 2 == 0`), `0.0000 mm` drift on untouched lobes, Sagittal→Axial preservation without axial snapping, bounded QEF cell-clamp/smoothness checks, and `< 2 ms` warm drag / `< 1 ms` 3-plane slice release budgets.

### Geometry & OpenVDB References
- OpenVDB Overview & Architecture: [openvdb.org/documentation/doxygen/overview.html](https://www.openvdb.org/documentation/doxygen/overview.html)
- Ken Museth (2013), *VDB: High-Resolution Sparse Volumes with Dynamic Topology*, ACM Transactions on Graphics (TOG), 32(3)
- Ken Museth (2021), *NanoVDB: A GPU-Friendly and Portable VDB Data Structure For Real-Time Rendering And Simulation*, ACM SIGGRAPH Talks
- Tao Ju, Frank Losasso, Scott Schaefer, Joe Warren (2002), *Dual Contouring of Hermite Data*, ACM SIGGRAPH 2002

---

## 5. Poteto Guardrails (Pure-Rust Agentic Safety)

**"Code is Memory":** Coding agents imitate patterns already in the repository. Whenever a bug, review, or audit uncovers a preventable mistake, convert the fix into a static check or type invariant instead of adding prose.

### A. Workspace Rust Lints (`Cargo.toml`)
Enforced via `cargo clippy --workspace --all-targets -- -D warnings`:
- `unsafe_code = "forbid"`
- `unwrap_used = "deny"`, `expect_used = "deny"`
- `wildcard_imports = "deny"`, `unused_imports = "deny"`, `module_inception = "deny"`
- `todo = "deny"`, `unimplemented = "deny"`, `dbg_macro = "deny"`

### B. Custom `xtask guardrails` Binary
Fast deterministic Rust binary (`~0.15s`) enforcing architecture and hygiene rules that `rustc`/`clippy` don't know:
1. **Cargo DAG verification:** Inspects `cargo metadata` and rejects any upward/same-layer crate dependency.
2. **GUI & viewport boundary bans:**
   - Reject `egui` / `eframe` in `Layers 0–4`.
   - Reject cross-panel imports between sibling `ui-*` crates (`ui-roi-tree`, `ui-tools`, `ui-inspector`, `ui-viewport`).
   - Quarantine `.painter()`, `.painter_at()`, and `egui::Shape` exclusively to a single tiny file (`ui-viewport/src/hud_overlay.rs`, capped at **`<= 150 LOC`**); reject elsewhere across all `ui-*` crates.
   - Reject ROI geometry types (`TriangleMesh`, `ContourSet`, `VoxelMask`, raw vertex/polygon arrays) inside `app-protocol`.
   - Reject direct `wgpu` or raw `smooth_scroll_delta` usage outside `med-render` and `ui-viewport`.
3. **Heavy-dep & OS-boundary check:** Fail if heavy deps (`wgpu`, `tokio`, `dicom-object`, `ort`, `eframe`) enter `Layers 0–2`, or if OS-only crates (`rusqlite`, blocking `reqwest`) enter shared `Layers 0–5` crates. Enforce ML crate layering (`ml-protocol` in `Layer 0` `wasm32`-clean; `ml-http` / `ml-offline` in `Layer 5` `wasm32`-clean; `ml-onnx` holding `ort` strictly in `Layer 6` native-only).
4. **Single integration-test harness check:** Fail if any crate adds more than one top-level `tests/*.rs` file (enforce `tests/integration.rs` + submodules).
5. **Zero escape hatches & zero implementation comments:** Token-aware scanner forbidding `#[allow(...)]`, `#![allow(...)]`, `//` implementation comments, and `/* */` block comments across all `.rs` `src/` files (while permitting `///` and `//!` doc comments, string literals, and lifetimes).
6. **Markdown allowlist:** Rejects unsolicited markdown files dropped into the repo outside an explicit allowlist (`AGENTS.md`, `CLAUDE.md`, `ARCHITECTURE.md`, `README.md`, `docs/*.md`).
7. **Zero `pub use *`:** Keeps crate public APIs explicit.
8. **Protocol & `FEATURE_MAP.json` coverage:** Verifies `EditCommand` / MCP schema backward-compatibility snapshot and bidirectional `FEATURE_MAP.json` mapping (every `EditCommand`, MCP tool, crate, and UI panel is accounted for).

### C. Deterministic Verification Loop (`./scripts/check-architecture.sh`)
Single entry point running top-to-bottom before declaring work complete:
1. `cargo run -p xtask -- guardrails`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo check --target wasm32-unknown-unknown` across all shared `Layers 0–5` crates
4. `cargo nextest run --workspace` (unit, `proptest` state-machine/round-trip suites, and `egui_kittest` headless panel interaction/snapshot tests)
5. `cargo semver-checks check-release` against latest release tag
6. Headless GPU Visual QA (`cli qa --out artifacts/qa`) emitting labeled PNGs + HTML report for visual review without raw diff reading
7. Release-mode Performance Budgets (`cargo run --release -p cli -- perf`) asserting median/p95 millisecond caps and cache-hit invariants

### D. Boundary → Mechanical Enforcer Matrix

| Boundary ("What Must Never Mix") | Mechanical Enforcer |
|---|---|
| Lower crates importing higher crates | `xtask` (`cargo metadata` layer DAG check) |
| `egui` / `eframe` leaking into `Layers 0–4` | `xtask` (`cargo metadata` dependency ban) |
| UI panels mutating `WorkspaceSession` or `RoiStructure` | **Type/DAG impossibility:** `ui-*` cannot depend on `app-session` or `roi-engine` (read-only `app-protocol` → `Vec<EditCommand>` only) |
| Sibling `ui-*` panels importing one another | `xtask` (`cargo metadata` sibling ban) |
| `egui::Painter` drawing ROI contours or meshes | **Double-locked:** `app-protocol` bans geometry types (so `ui-*` cannot read vertices) + `xtask` bans `.painter()`/`egui::Shape` outside `ui-viewport/src/hud_overlay.rs` (`<= 150 LOC`) |
| OS-only code (`std::fs`, `rusqlite`, `Instant`) in shared `Layers 0–5` | `cargo check --target wasm32-unknown-unknown` + `xtask` dependency ban |
| Heavy `ort` ONNX deps leaking into shared/WASM crates | `xtask` layer table: `ml-protocol` (`Layer 0`), `ml-http`/`ml-offline` (`Layer 5`), `ml-onnx` (`Layer 6` native-only) |
| Escape hatches (`#[allow]`, `unwrap`, comments, `pub use *`, stray `.md`) | `Cargo.toml` lints (`-D warnings`) + `xtask` token/allowlist scanner |
| Compile-time rot (multi-binary `tests/*.rs`, duplicate heavy deps) | `xtask` single `tests/integration.rs` check + `cargo tree --duplicates` |
| Accidental Rust API or `EditCommand` breaking changes | `cargo-semver-checks` + `xtask` wire-schema snapshot diff |
| Visual / UI interaction / performance regressions | Headless `cli qa` (Lavapipe PNGs) + `egui_kittest` + `cli perf` release budgets |

---

## 6. Compilation Efficiency Playbook (170k+ LOC Scale)

Bake fast incremental rebuilds into the workspace graph and profiles from day one:

### Architectural Levers
- **Wide & shallow crate graph:** Keep `Layer 0` (`core-geom` / `app-protocol`) tiny (~2–5k LOC, zero heavy deps). Split heavy siblings horizontally (`io-dicom`, `io-nifti`, `render-mpr`, `render-3d`, `ui-roi-tree`, `ui-tools`) so Cargo maximizes parallel builds and UI tweaks rebuild ~1–2k LOC leaf crates in ~1–2s.
- **Separate `*-types` from `*-impl`:** Keep wire/DTO/protocol types in tiny leaf crates and push heavy deps (`wgpu`, `egui`, `rusqlite`, `ort`, `dicom-object`) into higher-layer crates.
- **One integration-test binary per crate:** Every `tests/*.rs` file compiles and links as a separate executable. Consolidating into `tests/integration.rs` with `mod subtest;` submodules cuts `cargo test` link time **3–10×**.
- **Eliminate monomorphization & proc-macro bloat:**
  - Use `dyn Trait` at subsystem seams (`Box<dyn SegBackend>`) instead of threading generic `<B: Backend>` parameters across crates.
  - Keep generic wrappers (`impl AsRef<Path>`) as 2-line stubs over concrete non-generic inner functions.
  - Derive `Serialize`/`Deserialize` strictly on wire and storage DTOs (`app-protocol` / I/O)—not on internal engine/math structs.
  - Avoid umbrella Cargo features (`tokio = { features = ["full"] }`, unused `wgpu` backends).

### Toolchain & `Cargo.toml` Profiles
- **Fast linker (40–60% of incremental rebuild time):** `mold` (Linux), `rust-lld` (Windows), or Apple `ld_prime` with `split-debuginfo = "unpacked"` (macOS) via `.cargo/config.toml`.
- **Lean dev debuginfo + fast dependency execution:**
  ```toml
  [profile.dev]
  debug = "line-tables-only"

  [profile.dev.package."*"]
  opt-level = 2
  debug = 0
  ```
  *(Workspace crates compile quickly at `opt-level = 0`, while `glam`/`wgpu`/`egui`/SDF math crates execute near release speed during debug tests and native GUI runs.)*
- **Eliminate feature thrashing (`cargo-hakari`):** Maintain a `workspace-hack` crate so `cargo test -p crate_a` and `cargo test -p crate_b` never recompile shared dependencies with slightly different feature flags.
- **Caching & test parallelism:** Pair `sccache` (shared `.rlib` cache across git branches/worktrees) with `cargo-nextest`.
- **Dedicated perf profile:** Inherit `release` with `lto = false` for fast local/CI `perf` runs; reserve `lto = "fat"` + `codegen-units = 1` for tagged release builds.
- **Measure first:** Run `cargo build --timings` against the legacy 170k LOC workspace to pinpoint the exact bottleneck crates and proc-macros before porting.

---

## 7. Automatic SemVer & Breaking-Change Enforcement

In an agent-driven repository, commits state *intent* while static checks enforce *truth*:

1. **Unified workspace versioning (`version.workspace = true`):** Keep all internal workspace crates on one locked SemVer instead of maintaining 20+ independent crate versions.
2. **Decouple schema version from app SemVer:** Keep an explicit integer `schema_version` on saved files/JSON/DB snapshots with golden backward-compatibility fixtures in CI so minor/patch app releases never break saved projects.
3. **Conventional Commits (CI + `commit-msg` hook):** `fix:` (patch), `feat:` (minor), `feat!:` / `fix!:` / `BREAKING CHANGE:` (major), `refactor:` / `docs:` / `test:` / `chore:` (no bump).
4. **Static breaking-change detection:**
   - **Rust public API (`cargo-semver-checks`):** Diffs `rustdoc` JSON of public library crates against the latest git tag in CI and blocks merges if a `pub` signature/type breaks without a major bump.
   - **Wire protocol snapshot (`xtask`):** Snapshots `EditCommand` wire tags and DTO schemas per release; fails if an existing wire tag or required field is removed/renamed without a breaking bump (`#[serde(default)]` additions remain minor-safe).
5. **Automated releases (`release-plz`):** Pure-Rust release automation integrating `cargo-semver-checks` + `git-cliff`—computes exact next SemVer on merge to `main`, supporting either direct zero-PR auto-tagging/releases straight on `main` (trunk-based flow) or maintaining a rolling Release PR (`Cargo.toml` / `Cargo.lock` / `CHANGELOG.md`).

---

## 8. Drop-In Repo-Level `AGENTS.md` / `CLAUDE.md` Template

Symlink `CLAUDE.md -> AGENTS.md` at the repo root so every coding agent shares one minimal always-loaded file (~40 lines):

```markdown
# Agent Guide

This repo enforces high-trust autonomy through deterministic guardrails rather than prose. Keep every fix at the root cause; when a guardrail fails, fix the API or upgrade the guardrail—never bypass it.

## Context Pointers (Read Before Acting)
- **Locating features, commands, or tests:** Read `FEATURE_MAP.json` first.
- **Adding crates, dependencies, or UI panels:** Read `ARCHITECTURE.md` (layer DAG, LPS mm coordinate convention, pure command-emitting `ui-*` rules).
- **Editing 3D geometry (Mesh / Sparse SDF / Dual Contouring / Octree):** Read `docs/GEOMETRY_ENGINE.md`.
- **Changing `EditCommand` DTOs or public library APIs:** Read `docs/PROTOCOL_AND_SEMVER.md`.

## Verification Loop (Two-Speed)
1. **Tight inner loop (while iterating):**
   - `cargo run -p xtask -- guardrails`
   - `cargo check -p <crate>` / `cargo nextest run -p <crate> <test>`
2. **Completion gate (required before declaring work done):**
   - Run `./scripts/check-architecture.sh` (guardrails, `clippy -D warnings`, `wasm32` check, `nextest` + `proptest` + `egui_kittest`, `cargo semver-checks`, headless GPU Visual QA, release Perf budgets).
   - Inspect rendered PNGs in `artifacts/qa/`, UI snapshots, and `artifacts/perf/` rather than relying on raw diff review.
   - Work is done only when the full gate is green and `FEATURE_MAP.json` accounts for every new command, crate, UI panel, or MCP tool.

## Engineering & Compile-Time Discipline
- **Turn every correction into code:** When a bug or review exposes a preventable failure class, encode the fix in `crates/xtask`, `Cargo.toml` lints, `proptest`, `egui_kittest`, or Visual/Perf QA instead of adding prose here.
- **Pure-Rust `egui` discipline:** `egui` is UI chrome and input routing only—all medical images, ROI contours/meshes, and world-anchored crosshairs render in `med-render` (`wgpu`), never via `egui::Painter`. Panels receive read-only view models and emit `Vec<EditCommand>`; never mutate session/ROI state in widgets, never import across sibling `ui-*` crates, and isolate `wgpu`/scroll plumbing to `ui-viewport`.
- **Protect compile speed:** Keep Layer 0 minimal; split new capabilities horizontally into leaf crates; use `dyn Trait` at subsystem seams; consolidate crate integration tests into one `tests/integration.rs`; derive `Serialize`/`Deserialize` only on wire/storage DTOs.
- **Coordinate boundary:** Keep all internal spatial math in patient **LPS mm** (convert format quirks strictly at `io` edges).
- **SemVer & Commits:** Use Conventional Commits (`feat:`, `fix:`, `feat!:`, `refactor:`, `perf:`). Leave `Cargo.toml` versions and `CHANGELOG.md` exclusively to `release-plz`.
```

---

## 9. Clean-Room Rebuild + Legacy-as-Oracle Playbook

Because the 170k LOC `egui` codebase is **not in active production use**, **do not use Strangler Fig**. Leaving 170k LOC of legacy code inside the new workspace poisons agentic memory (agents imitate legacy workarounds), forces massive guardrail exemptions on Day 1, and preserves the legacy compile-time tax.

### Rules of Engagement (Two-Reference Rule)
1. **Fresh workspace with Day-0 guardrails (0 LOC):** Stand up the empty layered DAG, `Cargo.toml` lints, `.cargo/config.toml` fast linker/dev profiles, `cargo-hakari`, `xtask guardrails`, `AGENTS.md`/`CLAUDE.md`, `release-plz`, and `./scripts/check-architecture.sh` **before porting any application feature**.
2. **Keep *both* legacy repos outside the workspace as read-only references with strictly separate roles:**
   - **`rust-med-contour` — Architecture & Algorithm Prototype Reference (Technical Demo):**
     - Treat `rust-med-contour` as a **technical demo** with strong layering and working geometry/guardrail prototypes—use it as a blueprint for patterns (`crates/xtask/src/guardrails.rs`, `sparse_sdf.rs` + `mesh.rs`, `med-render` `GpuContext::from_external` + manual `textureLoad` + headless PNG QA, `med-app` `qa`/`perf` harnesses, `med-cas`/`med-vault` Merkle/CAS layout), **not** as production-hardened copy-paste code.
     - Explicitly upgrade past its demo shortcuts during the clean-room build: split `apps/egui` into thin `ui-*` crates, drop the duplicate `egui::Painter` drag crosshair, switch to discrete `Event::MouseWheel` accumulation, add AABB-culled 2D slicing and chunked GPU uploads, and harden real-world DICOM/clinical I/O.
   - **Legacy 170k LOC Repo — Clinical Domain & Parity Oracle:**
     - **Never** copy-paste its architecture, monolithic `egui` state mutations, or UI blobs.
     - Extract strictly **verified domain rules** (hospital/modality DICOM quirks, clinical calculations, windowing presets) and **golden reference fixtures** (saved scans + expected volumes/bounds to validate parity).
     - Expect 170k LOC of organic legacy code to condense naturally to **~35–60k LOC** of deeper, faster-compiling modules.

### Tracer-Bullet Porting Sequence
1. **Phase 1 — Foundation & Visual Spine:**
   - Port `core-geom` (LPS/IJK math) + `app-protocol` (`EditCommand` skeleton) + `med-io` loaders (validated against legacy golden DICOM/NIfTI fixtures) + `med-render` offscreen `wgpu` pipeline (`cli qa` emitting PNGs).
2. **Phase 2 — Geometry & Session Core:**
   - Build `roi-engine` (`TriangleMesh` + `SparseSdfGrid`, Milestone 1 AABB slicing) + `app-session` (`WorkspaceSession` + undo/redo + `proptest` invariants + `cli perf` budgets) + `mcp-server`.
3. **Phase 3 — Thin Command-Emitting `egui` Shell:**
   - Build `ui-kit`, `ui-viewport` (shared `wgpu::Device`, discrete wheel scroll, 2D zoom/pan), and isolated `ui-*` panel crates with `egui_kittest` tests on every panel—using legacy UI layouts as visual inspiration while keeping state/command logic 100% outside widgets.
4. **Phase 4 — Deep Kernel & Domain Expansion:**
   - Land Milestone 2 (SVD-regularized Dual Contouring) and Milestone 3 (2:1 Balanced Adaptive Octree), followed by domain workflows ported selectively against the read-only oracle.

---

## 10. Trunk-Based CI/CD & Straight-to-`main` Flow

Designed for fast trunk-based pushes straight to `main` (or instant auto-merge PRs) without letting broken builds, API breaks, or performance regressions land unnoticed.

### 1. Local Pre-Push Gate (~5–15s incremental)
- **Before pushing (or before an agent calls a task done):**
  - `cargo run -p xtask -- guardrails` (~0.15s)
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo nextest run --workspace` (unit, `proptest`, and `egui_kittest`)
- **Optional `git pre-push` hook:** Run `xtask guardrails` + `cargo check --workspace --all-targets` so typos or guardrail violations never hit `main`.

### 2. Parallel CI on Every Push to `main` (~1–3 min warm)
Cache `.rlib` artifacts with `sccache` and link with `mold` so CI matches local speed:

```mermaid
flowchart LR
    P["Push to main"] --> V["Job 1: Verify (xtask + clippy + wasm32 + nextest + semver + cli qa)"]
    P --> F["Job 2: Perf (profile.perf lto=false -> cli perf)"]
    V --> R["Job 3: release-plz (Auto-tag / Release on main)"]
    F --> R
    R --> B["Tagged Release Build (lto=fat + installers)"]
```

- **Job 1 — Verify:**
  - `xtask guardrails`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo check --target wasm32-unknown-unknown` on shared `Layers 0–5` crates
  - `cargo nextest run --workspace` (`proptest` + `egui_kittest` UI snapshots)
  - `cargo semver-checks check-release` against latest tag
  - Headless `cli qa --out artifacts/qa` (uploads PNG contact sheets + HTML report as build artifacts)
- **Job 2 — Perf (runs in parallel):**
  - Compiles with `[profile.perf]` (inherits `release` with `lto = false` to skip slow link steps) and executes `cli perf` asserting median/p95 millisecond budgets and `0.0000 mm` drift invariants.
- **Job 3 — Auto-Release (`release-plz`, gated on Verify + Perf green):**
  - Computes next SemVer from Conventional Commits + `cargo-semver-checks`.
  - Runs either **zero-PR auto-tag** directly on `main` (instant releases) or updates one rolling Release PR if human release sign-off is preferred.
  - Tagged releases trigger shipping builds (`lto = "fat"`, `codegen-units = 1`, desktop binaries).

---

## 11. GPU & Viewport Architecture (`wgpu` + `ui-viewport`)

1. **Chunked Dirty-Brick GPU Mesh Uploads (120 FPS at 200k–500k Triangles):**
   - Instead of re-uploading one monolithic vertex/index buffer per ROI on every mouse drag, assign each `8×8×8` brick / octree node a slot inside a pooled GPU vertex/index allocation (`MeshPass`).
   - Brush drags upload **only** the ~5–20 dirty brick chunks overlapping the edit, keeping 3D orbit and sculpting smooth regardless of total organ mesh size.
2. **Headless `wgpu` Visual QA on Standard CPU CI Runners:**
   - Install `mesa-vulkan-drivers` (**Lavapipe** software Vulkan) on Linux CI runners—no expensive GPU runners needed.
   - `cli qa` runs the exact same `med-render` WGSL shaders headlessly on Lavapipe and emits deterministic PNGs + HTML QA reports in ~1–2 seconds.
3. **Composable Viewport Layouts & Virtualized ML Cohort Galleries:**
   - Model the viewport as a lightweight declarative layout tree (`Split (H | V)`, `Grid (cols × rows)`, `Slice2D`, `Mesh3D`) rather than hardcoding one fixed 2×2 Quad (`Axial / Coronal / Sagittal / 3D`).
   - `med-render` renders the whole tree in a single `wgpu` pass via `set_viewport` + `set_scissor_rect` with shared camera/crosshair groups—supporting customizable clinical hanging protocols as well as multi-case 3D mesh comparison grids (`Overlap`, `Side-by-Side`, `SurfaceDiffHeatmap`).
   - **Image-optional `DataSource` & bounded GPU LRU:** Feed gallery grids from a flexible `DataSource` (local disk directory/manifest, HTTP URL, or Vault SQLite query) without loading multi-GB CT volumes, rendering only the visible virtualized window backed by a bounded GPU vertex/index LRU cache (`< 150 MB` VRAM) so browsing 1,000+ ML training artifacts stays 60+ FPS.
4. **WASM / WebGL2 Shader Portability Rule (`textureLoad`):**
   - Sample `R32Float` CT HU textures in WGSL via manual bilinear `textureLoad` rather than hardware `textureSample`, guaranteeing identical shaders execute across Metal, Vulkan, DX12, WebGPU, and WebGL2 without requiring `float32-filterable` device features.

---

## 12. Storage Data Model (Content-Addressed Merkle Revisions + SQLite Index)

Local-first storage splits **immutable binary content** from **queryable relational metadata**, giving automatic per-ROI deduplication, branchable multi-rater revisions, cryptographic dataset lockdowns, and incremental delta sync.

### Two-Layer Local-First Split
1. **Content-Addressed Binary Store (`cas`, Layer 0):**
   - Pure-Rust **BLAKE3** store separated into **Hot** (working revisions, garbage-collectable) and **WORM** (immutable locked/released blobs) tiers.
   - Every blob carries an explicit `BlobKind` framing tag (`VolumeManifest`, `VolumeChunk`, `TriangleMesh`, `ContourSet`, `VoxelMask`, `RoiSetSnapshot`, `AnnotationSet`, `EditLog`, `RawSource`) verified on read alongside periodic integrity scrubbing.
2. **SQLite WAL Metadata Index:**
   - Stores cases, branches (`BranchRef`), commits (`CommitRecord`), denormalized per-ROI summaries (`volume_cc`, `authoritative_kind`, blob hashes), indexed `findings` / `tags` (3D LPS pins, quality/artifact flags, classifier scores), provenance edges, audit logs, locks, and releases.
   - Enables sub-millisecond cohort filtering and sorting (e.g., for gallery views or dataset curation) without touching binary blobs on disk.

### Content-Addressed Revision Graph

```mermaid
flowchart TD
    BR["BranchRef (mutable head pointer)"] --> CR["CommitRecord (immutable BLAKE3 CommitId)"]
    CR --> P["Parent CommitIds (DAG history)"]
    CR --> VM["VolumeManifest (geometry + modality + schema_version)"]
    VM --> VC["VolumeChunk blobs (32-slice axial slabs, LE f32)"]
    CR --> RS["RoiSetSnapshot (ordered ROI entries)"]
    RS --> TM["TriangleMesh / ContourSet / VoxelMask blobs (per-ROI dedup)"]
    CR -. optional findings/tags .-> AN["AnnotationSet blob (3D LPS pins, tags, classifier scores)"]
    CR -. optional provenance .-> EL["EditLog blob (audit trail)"]
```

### Core Record Types & Deduplication Rules
- **Chunked Volumes (`VolumeManifest` + `VolumeChunk`):** Image volumes split into fixed axial slabs (e.g., 32 slices/chunk in canonical little-endian `f32`) so identical scan slabs deduplicate across imports and sync incrementally.
- **Per-ROI Deduplicated Snapshots (`RoiSetSnapshot`):** Holds a `RoiSnapshotEntry` per structure (`roi_id`, `metadata`, `authoritative`, `authoritative_blob`, `generation`, `metrics`). Editing 1 of 20 ROIs writes only **1 new `TriangleMesh` blob**—the remaining 19 reuse their existing BLAKE3 hashes unchanged.
- **Immutable `CommitRecord` + Mutable `BranchRef`:** `CommitId` is content-hashed over `(case_id, parents, volume_id, roi_set_id, optional edit_log_id, author, tool_version, schema_version)`. Multiple raters, ML predictions, or manual polish passes work on separate `BranchRef` pointers cleanly.
- **In-Session Undo/Redo:** Uses in-RAM `Arc`-shared per-ROI clones (with ephemeral `SparseSdfGrid` stripped before pushing to stacks) so dragging a brush on one ROI only clones that single ROI.

### Cryptographic WORM Lockdowns, Releases & Delta Sync
- **`LockRecord`:** Promotes a commit's referenced volume chunks, snapshots, and optional rasterized ML masks into the immutable **WORM** tier under an **Ed25519**-signed Merkle root (`compute_lock_merkle_root`).
- **`ReleaseRecord`:** Bundles multiple `LockId`s under a single signed dataset Merkle root (`compute_release_merkle_root`) for reproducible ML train/val/test releases and clinical audit trails.
- **Delta Sync:** Client and server negotiate missing `CommitId`s and BLAKE3 `ObjectId`s so only unseen volume chunks and mesh blobs cross the network.

### Crash-Safe Auto-Drafts & Local↔Server Sync Lifecycle
Unexpected reboots, app crashes, or accidentally closing a browser tab never lose uncommitted edits:

1. **Debounced Auto-Drafts on Stroke Completion (`pointer_up` / ~1–2s idle):**
   - A background worker persists **only** the modified ROI's `TriangleMesh` (`~50–200 KB`) into the local Hot tier via atomic `write temp → rename` and updates one draft pointer (`drafts(case_id, base_commit_id, draft_roi_set_id, view_state, updated_at)`) in `~1–3 ms` with zero UI stutter.
   - Reopening the app detects the active draft and restores straight back to the last completed stroke.
2. **Draft → Commit → Async Delta Sync:**
   - **Local Drafts** stay private on the user's machine and never pollute shared server history; abandoned draft blobs are cleaned up by routine Hot CAS GC.
   - **Commit ("Save Revision")** promotes the draft to an immutable local `CommitRecord`, clears the draft row, and queues an asynchronous BLAKE3 delta push—safe across offline work or mid-sync reboots.
3. **Browser Persistence (`IndexedDB` vs. `OPFS`) Behind `Layer 6` `DraftStore`:**
   - **Day 1 (`IndexedDB`):** Stores draft manifests and per-ROI `TriangleMesh` blobs (`~50–500 KB`) with built-in atomic transactions, universal browser support, and zero Web Worker complexity (`~2–5 ms` per draft write).
   - **Optional Heavy Cache Tier (`OPFS` via Dedicated Web Worker `SyncAccessHandle`):** If caching multi-100 MB CT `VolumeChunk` slabs offline in the browser, keep manifests in `IndexedDB` and stream large binary chunks into `OPFS` for near-native throughput—swappable transparently behind the `Layer 6` `DraftStore` / `BlobStore` trait.

---

## 13. Interactive ML & Classifier Integration (`med-ml`)

Keep ML inference decoupled from UI and voxel-grid lock-in by routing segmentation, classification, and spatial detections through the same LPS and `TriangleMesh` / `SparseSdfGrid` boundary:

1. **LPS Prompt Protocol:** `Point (+/-)`, 2D/Oblique `Bounding Box`, `Scribble`, `Lasso`, and `InitialMask`—expressed purely in patient LPS coordinates so prompts work identically from `ui-viewport`, CLI, and MCP agents.
2. **Pluggable `InteractiveSegBackend` Trait (`Box<dyn InteractiveSegBackend>`):**
   - **`ml-protocol` (`Layer 0`, `wasm32`-clean):** Defines `InteractiveSegBackend`, prompt DTOs, and soft-logit payload types with zero heavy deps.
   - **`ml-http` (`Layer 5`, `wasm32`-clean):** Remote HTTP backend (e.g., `nnInteractive` server) encoding the volume once per scan and streaming tiny prompt payloads per click across both `app-desktop` and `app-web`.
   - **`ml-offline` (`Layer 5`, `wasm32`-clean):** Deterministic pure-Rust seeded geodesic/region solver implementing `InteractiveSegBackend` so unit tests, CI, and headless Visual QA PNGs run with zero external weights or GPU servers.
   - **`ml-onnx` (`Layer 6`, native-only):** Optional local ONNX Runtime (`ort` / CoreML / CUDA) strictly isolated to native builds so shared `Layers 0–5` stay fast to compile and `wasm32`-clean.
3. **Soft Logits → `SparseSdfGrid` (Zero Binary Staircasing):**
   - Instead of thresholding model outputs into a blocky `0/1` `VoxelMask` first, map continuous model probability logits directly into `SparseSdfGrid` as sub-voxel signed distances and extract a smooth `TriangleMesh` ready for `3D Deform` or clinical polish.
   - Record `(model_id, weights_hash, prompts)` in `CommitRecord` / `AnnotationSet` for reproducible ML provenance.
4. **Classifiers, Detectors & Triage:**
   - Attach whole-volume/per-ROI risk scores, optional saliency overlays, and clickable 3D bounding boxes / finding pins straight into `AnnotationSet` and the SQLite `findings`/`tags` index—allowing gallery filters (`"show all metal_artifact failures"`) and one-click jump-to-finding in the editor.

---

## 14. Work-Specific Notes (To Fill In With Domain Details)

- [ ] **Legacy Clinical Rules & Modality Quirks:** Specific DICOM tags, coordinate exceptions, or dose/DVH formulas to extract from the 170k LOC read-only oracle before porting.
- [ ] **Golden DICOM / NIfTI Test Corpora:** Curated reference scans + expected volumes/bounds for parity verification during the Clean-Room rebuild.
