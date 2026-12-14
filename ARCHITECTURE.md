# Architecture: `rust-med-contour`

`rust-med-contour` is a native + web + headless/CLI/MCP medical image editing and contouring workbench built on a strict acyclic layered architecture.

## Layered Crate DAG & Import Hygiene

Lower layers must never depend on higher layers. Every crate's `src/lib.rs` declares scoped modules and uses explicit re-exports (`pub use module::{SymbolA, SymbolB};`) — wildcard imports (`*`) and `unsafe` code are forbidden workspace-wide.

```
Layer 0: med-core       (pure LPS/IJK geometry, ImageVolume, SlicePlane, WindowLevel, MedError; zero I/O, zero GPU, WASM-safe)
   ├──   med-cas        (pure-Rust BLAKE3 content-addressed store with hot/WORM tiers, hot GC, and integrity scrubbing)
   │
Layer 1: med-roi        (depends ONLY on med-core: VoxelMask, ContourSet, TriangleMesh, conversion graph, RoiStructure lazy cache, RoiSet)
   │
Layer 2: med-io         (depends ONLY on med-core, med-roi: synthetic phantoms, NIfTI-1 .nii/.nii.gz, DICOM CT/MR & RTSTRUCT)
   ├──   med-vault-types (depends ONLY on med-core, med-roi: WASM-safe ObjectId/CommitId/LockId, provenance, export & sync DTOs)
   │
Layer 3: med-render     (depends ONLY on med-core, med-roi: unified wgpu 24 GPU renderer for 2D MPR, contour overlays, 3D mesh, 2x2 Quad, headless PNG + WebGPU/WebGL2)
   ├──   med-vault      (depends on med-core, med-roi, med-io, med-cas, med-vault-types: SQLite WAL metadata, Merkle commits, Ed25519 WORM lockdowns, sync client, NIfTI release export, Vault QA)
   │
Layer 4: med-app        (depends on med-core, med-roi, med-io, med-render: WorkspaceSession, EditCommand dispatcher, undo/redo, visual QA suite)
   ├── Layer 5a: med-mcp          (stdio JSON-RPC 2.0 MCP server returning JSON + base64 PNGs + vault commit/lock/fetch tools)
   ├── Layer 5b: med-wasm         (wasm-bindgen bindings for React WebGPU/WebGL2 browser UI)
   └── Layer 5c: med-vault-server (single-binary zero-cloud axum HTTP server with Argon2 RBAC tokens and CAS sync)
          │
Layer 6:
   ├── med-cli                 (CLI: qa, render, inspect, batch, mcp, vault)
   ├── apps/web                (React + TS + Vite; ESLint-enforced zones: shared/, engine/, framework/, features/)
   └── apps/desktop/src-tauri  (Tauri 2.0 native shell wrapping med-app + Metal/Vulkan/DX12 wgpu offscreen rendering with binary IPC)
```

## Deterministic Guardrails & Verification

- `crates/xtask` (`cargo run -p xtask -- guardrails`) enforces Cargo DAG layers, zero `#[allow(...)]`, zero implementation comments, markdown allowlist (`ARCHITECTURE.md`, `AGENTS.md`, `README.md`, `docs/BACKEND_DESIGN.md`), zero wildcard `pub use *`, and `FEATURE_MAP.json` integrity.
- `apps/web/eslint.config.js` bans `useEffect` and timers outside `src/framework/`, bans `wasm-pkg`/`@tauri-apps/*` outside `src/engine/`, and bans comments/`eslint-disable`/`any`.
- `proptest` suites in `med-core`, `med-roi`, and `med-app` verify affine round-trips, boolean laws, multi-backend state-machine invariants, and undo/redo/IO round-trips.

## Coordinate Convention (LPS mm)

All spatial data uses DICOM Patient **LPS** (Left = +X, Posterior = +Y, Superior = +Z) in millimeters:
- `VolumeGeometry` maps voxel grid indices `(i, j, k)` to LPS coordinates via `origin_lps + direction * (spacing_mm * ijk)`.
- Radiological 2D MPR slice orientation:
  - **Axial**: horizontal = L→R (`+i` left-to-right on screen so patient Left is on viewer's right, matching radiological convention: viewer looks up from feet, wait — let's be explicit and consistent across `VolumeGeometry`, `extract_slice`, and `screen_to_lps`), vertical = A→P (`j`), slice = `k`.
  - **Coronal**: horizontal = `i`, vertical = S→I (`k` flipped so Superior is top), slice = `j`.
  - **Sagittal**: horizontal = `j`, vertical = S→I (`k` flipped so Superior is top), slice = `i`.
- NIfTI-1 `sform` (RAS) is converted to/from LPS by negating the X and Y rows on read and write.

## Multi-Backend ROI Engine (`med-roi`)

Each `RoiStructure` tracks:
- `authoritative: RepresentationKind` (`Voxel`, `Contour`, or `Mesh`)
- `generation: u64`
- Lazy cached derived representations (`voxel`, `contour`, `mesh`) tagged with the generation at which they were derived.

Editing a representation via a tool (`mutate_voxel`, `mutate_contour`, `mutate_mesh`) promotes that representation to authoritative, increments `generation`, and invalidates stale cached views. Reading any other backend lazily converts along the conversion graph:
- `Contour -> Voxel`: scanline point-in-polygon rasterization per axial slice
- `Voxel -> Contour`: padded 2D Marching Squares + closed loop stitching
- `Voxel -> Mesh`: 3D Surface Nets on 1-voxel-padded field with guaranteed outward winding
- `Mesh -> Contour`: triangle-plane intersection + segment stitching
- `Mesh -> Voxel`: K-axis ray-triangle parity fill accelerated by XY AABB grid
- `Contour -> Mesh`: `Contour -> Voxel -> Mesh`

## Visual & Vault QA Artifacts

Run `cargo run -p med-cli -- qa --out artifacts/qa` (or `./scripts/check-architecture.sh`) to render headless `wgpu` visual artifacts (`01_pelvis_quad.png`, `02_backend_conversion_matrix.png`, `03_tool_workflow_story.png`, `04_format_roundtrip_qa.png`), `qa_metrics.json`, and `qa_report.html` for zero-code-review visual inspection, plus `cargo run -p med-cli -- vault qa --out artifacts/vault_qa` for `vault_qa_report.json` and `vault_qa_report.html`.

## Zero-Cloud Vault Deployment

- Local binary: `./scripts/deploy-local.sh`
- Docker Compose: `docker compose -f deploy/compose.yml up -d`
- Bare-metal systemd: `deploy/med-vault.service`
