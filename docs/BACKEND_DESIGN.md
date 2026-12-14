# Backend Design Note: Contouring Projects, Per-Structure Gates, Sentinels, POIs & Active Learning

This design note extends the zero-cloud Rust backend (`med-cas`, `med-vault-types`, `med-vault`, `med-vault-server`) and the `apps/hub` **Data Vault Hub** + `apps/editor` **Editor** (backed by `packages/med-protocol`), adhering to the layered crate DAG ([ARCHITECTURE.md](../ARCHITECTURE.md)) and Poteto engineering principles ([AGENTS.md](../AGENTS.md)).

---

## 1. System Overview & Goals

The existing vault foundation provides BLAKE3 content-addressed storage (`med-cas`), SQLite WAL metadata with DB-enforced immutability triggers (`med-vault`), Ed25519-signed WORM lockdowns and ML releases, a single-binary HTTP + RFC 6455 WebSocket server (`med-vault-server`), and the Vault Hub browser interface.

This architecture adds four tightly coupled clinical & ML capabilities:

1. **Contouring Projects & Per-Structure Independent Gates:** Group cases under a shared protocol specifying structures to **add** from scratch or **correct** from prior/AI contours. A single case may belong to multiple projects simultaneously. Each structure (`spec_id`) within a case advances independently through ordered, role-enforced gates (`drawn` -> `reviewed` -> `approved`), allowing different specialists (e.g. OAR reviewers vs. target-volume radiation oncologists) to work and sign off in parallel.
2. **Explicit Missing / Absent Structure Sentinels:** Distinguish *"not contoured yet"* (`Unannotated`) from *"explicitly verified absent or not visible"* (`Absent { reason, note, marked_by, marked_at }`) so clinical QA stays honest and downstream ML dataloaders never train on false-negative all-zero masks.
3. **Points of Interest (POIs) as First-Class Structures:** Support 0D spatial landmarks (isocenters, fiducials, bony landmarks, dose reference points) alongside 3D volumetric ROIs across `med-roi`, DICOM RTSTRUCT (`ContourGeometricType = "POINT"`), 2D/3D rendering, vault commits/locks, Hub search, and ML export.
4. **Closed-Loop Active Learning for ML Model Training:** Track patient-level immutable splits (`Pool | Train | Val | Test | Holdout`), ingest model predictions onto isolated `pred/{model_run_id}` branches with uncertainty/OOD scores, select top-K acquisition queues into project worklists with `Correct` tasks, capture deterministic human-vs-model correction telemetry (`delta Dice`, `HD95`, `POI mm error`, absence flips), and materialize cumulative versioned WORM round releases.

```mermaid
flowchart LR
    P["Contouring Project"] --> Proto["Structure Protocol (ROIs + POIs)"]
    P --> Gates["Per-Structure Gates (drawn -> reviewed -> approved)"]
    Cases["Multi-Project Cases"] --> Commit["Immutable Merkle Commit (ROIs + POIs + Presence)"]
    Proto --> Check{"Per-Spec Presence Resolved?"}
    Commit --> Check
    Check -- "Present or Absent Sentinel" --> Stamp["Append-Only Gate Event (Actor, Role, Timestamp, Structure Hash)"]
    Check -- "Unannotated or Empty" --> Block["Gate Transition Rejected"]
    Stamp --> Ready{"All Required Specs Finalized?"}
    Ready -- "Yes + auto_lock_worm" --> Lock["Ed25519 WORM Lockdown"]
    Lock --> Rel["ML Dataset Release / AL Round"]
    Rel --> Train["Model Training Run"]
    Train --> Pred["Prediction Branch + Uncertainty Scores"]
    Pred --> P
```

---

## 2. Contouring Projects & Per-Structure Independent Gates

### 2.1 Domain Model (`med-vault-types`)

All project and gate DTOs belong in Layer 2 (`crates/med-vault-types`) so they stay WASM-safe and shared across `med-vault`, `med-vault-server`, `med-cli`, `med-mcp`, and `packages/med-protocol` (`apps/hub` + `apps/editor`):

```rust
pub struct ProjectId(String);
pub struct GateId(String);

pub enum StructureGeometryKind {
    Roi,
    Poi,
}

pub enum StructureTaskMode {
    Add,
    Correct,
}

pub struct StructureSpec {
    pub spec_id: String,
    pub canonical_name: String,
    pub aliases: Vec<String>,
    pub geometry_kind: StructureGeometryKind,
    pub rt_type: RtRoiType,
    pub poi_kind: Option<PoiKind>,
    pub task_mode: StructureTaskMode,
    pub required: bool,
    pub default_color: [u8; 4],
    pub default_backend: Option<RepresentationKind>,
    pub assignee_role_hint: Option<Role>,
    pub guidelines: String,
}

pub struct GateDefinition {
    pub gate_id: GateId,
    pub label: String,
    pub order: u32,
    pub required_role: Role,
    pub requires_resolved_presence: bool,
    pub allow_self_review: bool,
    pub auto_lock_worm: bool,
}

pub struct ProjectRecord {
    pub project_id: ProjectId,
    pub name: String,
    pub description: String,
    pub structure_specs: Vec<StructureSpec>,
    pub gates: Vec<GateDefinition>,
    pub created_by: ActorId,
    pub created_at: i64,
    pub archived_at: Option<i64>,
}

pub struct ProjectCaseAssignment {
    pub project_id: ProjectId,
    pub case_id: CaseId,
    pub branch: BranchName,
    pub assigned_to: Option<ActorId>,
    pub round_id: Option<String>,
    pub added_at: i64,
}
```

### 2.2 Multi-Project Case Membership

A single `CaseId` can participate in multiple projects simultaneously (for example, an OAR quality-audit project and a tumor active-learning project):
- `project_cases` uses `PRIMARY KEY (project_id, case_id)`, binding each membership to an explicit `branch` (e.g. `main` or `al/round-3`) and optional project-level assignee.
- Because commits and CAS blobs live at the vault level, shared underlying imaging volumes (`VolumeManifest` + `VolumeChunk`s) are deduplicated across all projects automatically.

### 2.3 Append-Only Per-Structure Gate Ledger

Gate events are stamped **per `(project_id, case_id, spec_id, gate_id)`**, enabling independent ownership and review (e.g. dosimetrist draws & medical physicist reviews `Bladder` / `Rectum`, while radiation oncologist draws & peer-reviews `Prostate_GTV` / `PTV_High` / `Isocenter`):

```rust
pub enum GateAction {
    Passed,
    Rejected,
    Reopened,
}

pub struct GateEvent {
    pub event_id: u64,
    pub project_id: ProjectId,
    pub case_id: CaseId,
    pub spec_id: String,
    pub gate_id: GateId,
    pub action: GateAction,
    pub commit_id: CommitId,
    pub structure_blob_hash: ObjectId,
    pub actor: ActorId,
    pub role: Role,
    pub comment: String,
    pub created_at: i64,
}
```

### 2.4 Core Invariants: Content-Hash Staleness & 4-Eyes Isolation

1. **Content-Hash (`structure_blob_hash`) Pinning (No Cross-Structure False Staleness):**
   When someone passes or rejects a gate for `(case_id, spec_id)` at `commit_id`, the server computes `structure_blob_hash`: the deterministic BLAKE3 digest of **only that structure's** normalized state in `commit_id` (its `authoritative_blob` or POI `position_lps`, `StructurePresence`, `rt_type` / `poi_kind`, and canonical identity).
   - Compare `current_hash` from the branch head `head_commit_id` against `latest_passed_event.structure_blob_hash`:
     - `Pending` — no `Passed` event exists for `(spec_id, gate_id)`.
     - `Passed { commit_id, structure_blob_hash, actor, created_at }` — latest event is `Passed` **and** `current_hash == event.structure_blob_hash`.
     - `Stale { last_passed_commit_id, actor, created_at }` — latest event is `Passed`, **but** `current_hash != event.structure_blob_hash` (someone modified that structure or changed its presence sentinel in a newer commit).
     - `Rejected { commit_id, actor, comment, created_at }` — latest event is `Rejected`.
   - **Result:** Editing `Prostate_GTV` in commit `c_2` marks `Prostate_GTV` `Stale` while leaving already-reviewed `Bladder` and `Rectum` `Passed`!
2. **Ordered Per-Structure Gate Progression:**
   Passing gate `N` on `spec_id` requires gate `N - 1` on that **same `spec_id`** to currently be `Passed` with the **same `structure_blob_hash`**.
3. **Per-Structure 4-Eyes Enforcement:**
   When `gate.allow_self_review == false` (default on `reviewed` / `approved`), `med-vault` rejects `Passed` if `acting_actor == prior_drawn_event.actor` for that `(case_id, spec_id)` (unless an `Admin` executes an explicitly audited override).
4. **Protocol Presence Validation:**
   When `gate.requires_resolved_presence == true`, the matched structure in `head_commit_id` must be either `Present` (with `voxel_count > 0` for ROIs or `position_lps.is_some()` for POIs) or `Absent { .. }`. `Unannotated` or empty `Present` causes a deterministic error naming `spec_id`.
5. **Derived Case Readiness & Optional Auto-Lockdown:**
   A case's project status (`InProgress` -> `ReadyForLock` -> `Locked`) is derived deterministically: once **every** `required` `StructureSpec` holds `Passed` (non-stale) on the final gate, the case is `ReadyForLock`. If the final gate has `auto_lock_worm == true`, completing the last required structure atomically triggers `vault.lock_commit(head_commit_id, ...)` and links `ProvenanceEdgeKind::LockedAs`.
6. **Append-Only Database Integrity:**
   `project_gate_events` enforces `BEFORE UPDATE` and `BEFORE DELETE` SQLite `RAISE(ABORT, ...)` triggers (matching `commits`, `locks`, and `audit_log`) and appends every transition to the hash-chained `audit_log`.

---

## 3. Missing / Absent Structure Sentinels

### 3.1 Clinical & ML Problem

An empty ROI or unset POI is dangerously ambiguous downstream:
- **Unannotated:** work has not started or finished yet — must **block** gate sign-off and **never** enter ML training sets.
- **Anatomically Absent / Resected:** organ is genuinely absent (e.g., post-prostatectomy, prior nephrectomy) — an all-zero mask is a **valid true negative** for segmentation training.
- **Not in FOV / Not Visible / Not Applicable:** scan clipping or metal/motion artifact hides boundaries — ML loss functions must **mask/ignore** that channel rather than falsely penalizing predictions.

### 3.2 Typed `StructurePresence` Enum

Versioned inside every ROI and POI in `med-roi`, included in `RoiSetSnapshot`, and hashed into `CommitId`, `structure_blob_hash`, and `LockRecord`:

```rust
pub enum AbsenceReason {
    NotInFov,
    AnatomicallyAbsent,
    NotVisible,
    NotApplicable,
}

pub enum StructurePresence {
    Unannotated,
    Present,
    Absent {
        reason: AbsenceReason,
        note: String,
        marked_by: String,
        marked_at: i64,
    },
}
```

### 3.3 Invariants & Interoperability

- **No silent geometry destruction:** Transitioning an ROI (`voxel_count > 0`) or POI (`position_lps.is_some()`) into `Absent` requires explicit `clear_existing: true` on `EditCommand::SetStructurePresence`, clearing geometry and setting the sentinel in one undoable command.
- **Auto-promotion on edit:** Painting voxels, adding a contour polygon, sculpting mesh, or placing a POI automatically transitions `Unannotated` or `Absent` -> `Present`.
- **ML manifest export (`fetch_manifest.json`):** Every exported ROI and POI includes explicit `"presence"`, `"absence_reason"`, and `"absence_note"` fields so dataset loaders separate true zeros from masked-out channels cleanly.
- **DICOM RTSTRUCT interop:** Serializes absent sentinels deterministically into `ROIDescription` as `[ABSENT:<reason>] <note>` alongside an empty `ROIContourSequence` item for round-trip compatibility, while `med-vault` CAS holds the typed enum losslessly.

---

## 4. POIs (Points of Interest) as First-Class Structures

### 4.1 Design Decision: Sibling `PoiStructure`, Not a 4th Volumetric Backend

`RoiStructure` guarantees a total 3-way conversion graph (`Voxel <-> Contour <-> Mesh`) and volumetric CSG (`margin_roi`, `boolean_roi`, `sculpt_mesh`). Adding `RepresentationKind::Point` would force runtime errors across every conversion and boolean path, violating *Eliminate Nuance in APIs*.

Instead, keep `RoiStructure` strictly volumetric and add **`PoiStructure`** as a sibling inside `RoiSet` sharing the unified `next_id` namespace so ROI and POI IDs never collide:

```rust
pub enum PoiKind {
    Isocenter,
    Fiducial,
    Landmark,
    Reference,
    Target,
    Other,
}

pub struct PoiStructure {
    pub id: RoiId,
    pub metadata: RoiMetadata,
    pub poi_kind: PoiKind,
    pub position_lps: Option<[f64; 3]>,
    pub display_radius_mm: f32,
    pub presence: StructurePresence,
    pub generation: u64,
}
```

### 4.2 End-to-End Integration Across Layers

| Layer | Crate / Module | Responsibility |
| :--- | :--- | :--- |
| **L1** | `med-roi` | Add `PoiKind`, `PoiStructure`, `StructurePresence`, `AbsenceReason`; store `pois: BTreeMap<RoiId, PoiStructure>` on `RoiSet` with backward-compatible `#[serde(default)]`. |
| **L2** | `med-io` | Native DICOM RTSTRUCT `ContourGeometricType = "POINT"` (`ContourData = [x, y, z]` in LPS mm) mapped to `RTROIInterpretedType` (`ISOCENTER`, `MARKER`, `REGISTRATION`, `CONTROL`). |
| **L2** | `med-vault-types` | Add `CommitPoiSummary`, `LockPoiPin`, `FetchPoiEntry`, and `presence` / `absence_reason` on `CommitRoiSummary` & `LockRoiPin` (`#[serde(default)]`). |
| **L3** | `med-render` | Render POIs across all 4 viewports: crisp diamond/crosshair reticle on Axial/Coronal/Sagittal (solid on-slice, dashed with `↑+N` / `↓-N` depth delta off-slice) plus a 3D pin in the Mesh viewport. |
| **L3** | `med-vault` | Store POIs in `RoiSetSnapshot` v2, index in `commit_pois` / `lock_pois` SQLite tables for Hub search, Merkle-hash exact `f64` LPS coords in locks, and export `pois.json` + entries in `fetch_manifest.json` with both exact sub-millimeter `lps_mm` and nearest `ijk`. |
| **L4** | `med-app` | Undoable `EditCommand`s (`CreatePoi`, `PlacePoi`, `MovePoi`, `DeletePoi`, `SetPoiVisibility`, `SetStructurePresence`) + project presence validation. |
| **L6** | `apps/editor` | **POI placement tool** in `features/tools`, unified Structures panel with ROI/POI badges & presence sentinels in `features/structures`, and automatic WebSocket live collaboration sync. |

---

## 5. Closed-Loop Active Learning for ML Model Training

To make contouring projects directly accelerate segmentation and landmark ML models without leaking test data or losing provenance, `med-vault` supports a deterministic active learning loop:

```mermaid
flowchart LR
    Pool["Unlabeled Pool Split"] --> Infer["ML Inference Runner (ModelRun)"]
    Infer --> PredBranch["pred/model_run_id Branch + Uncertainty Scores"]
    PredBranch --> Queue["Top-K Acquisition Queue (AL Round N)"]
    Queue --> Edit["Assigned to Project Worklist (task_mode = Correct)"]
    Edit --> Gates["Human Correction + Per-Structure Gates"]
    Gates --> Telemetry["Correction Telemetry (Pre/Post Dice, HD95, POI mm Err)"]
    Gates --> Lock["Ed25519 WORM Locks"]
    Lock --> Rel["Cumulative Round N Training Release"]
    Train["Labeled Train Split"] --> Rel
    Rel --> Retrain["Retrain Next ModelRun (vN+1)"]
    Retrain --> Infer
```

### 5.1 Patient-Level Immutable Dataset Splits (`DatasetSplit`)

- Every case entering a project receives a `DatasetSplit`: `Pool`, `Train`, `Val`, `Test`, or `Holdout`.
- Splits are anchored to patient identity (`external_ref` when present, falling back to `case_id`) so multiple scans or follow-ups of the same patient cannot straddle `Train` and `Test`.
- **Leakage Guardrail (Type/DB Enforced):** `Test` and `Holdout` splits are frozen on creation (`immutable split` error on accidental reassignment without explicit `Admin` action) and **cannot** be sampled into active learning training acquisition queues or training release manifests.

### 5.2 Model Run Registry & Prediction Ingestion (`pred/{model_run_id}`)

ML models register runs and push candidate predictions using the existing CAS + commit machinery:
- **`ModelRunRecord`**: `model_run_id`, `model_name`, `architecture`, `version`, `trained_on_release_id: Option<ReleaseId>`, `created_by`, `created_at`, `metrics_json`.
- **Prediction Commits:** Each predicted case commit lands on a dedicated branch `pred/{model_run_id}` (never overwriting human branches) with `ProvenanceEdgeKind::PredictedBy -> model_run_id`.
- **Acquisition & Uncertainty Signals (`acquisition_scores`):** Each ingested prediction records per-structure and whole-case metrics:
  - `uncertainty_mean`, `uncertainty_p95` (e.g. Monte-Carlo dropout / deep-ensemble entropy or softmax variance)
  - `ensemble_disagreement` (inter-model `1 - Dice` or POI Euclidean spread in mm)
  - `ood_score` (image embedding / intensity distribution distance)
  - `empty_or_failed: bool` (model predicted empty or disconnected fragments for a required structure)
  - Optional `BlobKind::UncertaintyMap` (compressed float16 voxel uncertainty map in CAS) so human annotators can toggle a **Model Uncertainty Heatmap** inside the 2D MPR viewer while correcting.

### 5.3 Active Learning Rounds & Acquisition Queues

When starting **Round `N`** in a project:
1. Choose an `AcquisitionPolicy`:
   - `uncertainty_top_k` (highest uncertainty / disagreement across required specs)
   - `diversity_hybrid` (uncertainty weighted against anatomical/volume/POI diversity)
   - `failure_triage` (prioritize `empty_or_failed` predictions or unexpected absent/present disagreements)
   - `random_baseline` (control cohort for measuring true AL sample efficiency)
2. Server selects top `K` cases from `Pool` (never `Test`/`Holdout`), creates working branch `al/round-{N}` seeded from `pred/{model_run_id}` (so structures open immediately as `task_mode: Correct` stubs pre-populated with AI contours/POIs), and emits `ProjectCaseAssignment` entries prioritized by acquisition rank.
3. Annotators open the queue in **Hub -> Active Learning -> Start Next Case**, fix only the uncertain regions/POIs, mark true-absent sentinels where the model hallucinated, and stamp `drawn` / `reviewed`.

### 5.4 Automatic Human-vs-Model Correction Telemetry

Whenever a human commit lands on an AL branch (whose ancestor includes a `pred/{model_run_id}` commit) or passes the `reviewed` / `approved` gate, `med-vault` deterministically computes **`CorrectionMetrics`** per `(case_id, spec_id)`:
- **Volumetric ROIs:** `pre_post_dice`, `pre_post_surface_dice_mm`, `hd95_mm`, `volume_delta_cc`, `edit_command_count`.
- **POIs:** `euclidean_correction_mm` between predicted `position_lps` and accepted `position_lps`.
- **Sentinel corrections:** `presence_flip` (`false_positive_to_absent` vs. `false_negative_to_present`).

Aggregated per round, this plots an automatic **AL Convergence / Stopping Curve** in the Hub (`mean correction effort`, `mean pre-post Dice`, `% auto-accepted without edits` across Round 1 -> Round 2 -> ... -> Round K).

### 5.5 Reproducible Cumulative Round Releases

Completing Round `N` freezes a cumulative, WORM-backed `ReleaseRecord` (`{project_id}-round-{N}`) joining all `Train` locked versions + `Val` reference locks (plus fixed `Test` evaluation manifests clearly tagged by `split` in `release_fetch_manifest.json`). Running `med-cli vault fetch --release <project>-round-3 --out ./train_r3` pulls exact image NIfTIs, rasterized labels, unquantized `pois.json`, presence/absence flags, and patient splits with cryptographic reproducibility.

---

## 6. SQLite Schema, HTTP/WS API & Hub UX

### 6.1 Additive SQLite Tables (`crates/med-vault/src/db/schema.sql`)

```sql
CREATE TABLE IF NOT EXISTS projects (
    project_id      TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    description     TEXT NOT NULL,
    created_by      TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    archived_at     INTEGER
);

CREATE TABLE IF NOT EXISTS project_structure_specs (
    project_id      TEXT NOT NULL REFERENCES projects(project_id),
    spec_id         TEXT NOT NULL,
    ord             INTEGER NOT NULL,
    spec_json       TEXT NOT NULL,
    PRIMARY KEY (project_id, spec_id)
);

CREATE TABLE IF NOT EXISTS project_gates (
    project_id      TEXT NOT NULL REFERENCES projects(project_id),
    gate_id         TEXT NOT NULL,
    ord             INTEGER NOT NULL,
    gate_json       TEXT NOT NULL,
    PRIMARY KEY (project_id, gate_id)
);

CREATE TABLE IF NOT EXISTS project_cases (
    project_id      TEXT NOT NULL REFERENCES projects(project_id),
    case_id         TEXT NOT NULL REFERENCES cases(case_id),
    branch          TEXT NOT NULL,
    assigned_to     TEXT,
    round_id        TEXT,
    added_at        INTEGER NOT NULL,
    PRIMARY KEY (project_id, case_id)
);

CREATE TABLE IF NOT EXISTS project_gate_events (
    event_id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id          TEXT NOT NULL REFERENCES projects(project_id),
    case_id             TEXT NOT NULL REFERENCES cases(case_id),
    spec_id             TEXT NOT NULL,
    gate_id             TEXT NOT NULL,
    action              TEXT NOT NULL,
    commit_id           TEXT NOT NULL REFERENCES commits(commit_id),
    structure_blob_hash TEXT NOT NULL,
    actor               TEXT NOT NULL,
    role                TEXT NOT NULL,
    comment             TEXT NOT NULL,
    created_at          INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gate_events_spec
    ON project_gate_events(project_id, case_id, spec_id, gate_id, event_id);

CREATE TABLE IF NOT EXISTS commit_pois (
    commit_id       TEXT NOT NULL REFERENCES commits(commit_id),
    poi_id          INTEGER NOT NULL,
    name            TEXT NOT NULL,
    poi_kind        TEXT NOT NULL,
    presence        TEXT NOT NULL,
    absence_reason  TEXT,
    lps_x           REAL,
    lps_y           REAL,
    lps_z           REAL,
    PRIMARY KEY (commit_id, poi_id)
);

CREATE TABLE IF NOT EXISTS lock_pois (
    lock_id         TEXT NOT NULL REFERENCES locks(lock_id),
    poi_id          INTEGER NOT NULL,
    name            TEXT NOT NULL,
    poi_kind        TEXT NOT NULL,
    presence        TEXT NOT NULL,
    absence_reason  TEXT,
    lps_x           REAL,
    lps_y           REAL,
    lps_z           REAL,
    PRIMARY KEY (lock_id, poi_id)
);

CREATE TABLE IF NOT EXISTS case_splits (
    project_id      TEXT NOT NULL REFERENCES projects(project_id),
    patient_key     TEXT NOT NULL,
    case_id         TEXT NOT NULL REFERENCES cases(case_id),
    split           TEXT NOT NULL,
    assigned_by     TEXT NOT NULL,
    assigned_at     INTEGER NOT NULL,
    PRIMARY KEY (project_id, case_id)
);

CREATE TABLE IF NOT EXISTS model_runs (
    model_run_id          TEXT PRIMARY KEY,
    model_name            TEXT NOT NULL,
    architecture          TEXT NOT NULL,
    version               TEXT NOT NULL,
    trained_on_release_id TEXT,
    metrics_json          TEXT NOT NULL,
    created_by            TEXT NOT NULL,
    created_at            INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS active_learning_rounds (
    round_id            TEXT PRIMARY KEY,
    project_id          TEXT NOT NULL REFERENCES projects(project_id),
    round_number        INTEGER NOT NULL,
    model_run_id        TEXT NOT NULL REFERENCES model_runs(model_run_id),
    strategy            TEXT NOT NULL,
    target_k            INTEGER NOT NULL,
    output_release_id   TEXT,
    created_by          TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    closed_at           INTEGER
);

CREATE TABLE IF NOT EXISTS acquisition_scores (
    project_id          TEXT NOT NULL REFERENCES projects(project_id),
    case_id             TEXT NOT NULL REFERENCES cases(case_id),
    model_run_id        TEXT NOT NULL REFERENCES model_runs(model_run_id),
    pred_commit_id      TEXT NOT NULL REFERENCES commits(commit_id),
    round_id            TEXT,
    overall_score       REAL NOT NULL,
    per_spec_json       TEXT NOT NULL,
    uncertainty_blob_id TEXT,
    created_at          INTEGER NOT NULL,
    PRIMARY KEY (project_id, case_id, model_run_id)
);

CREATE TABLE IF NOT EXISTS correction_metrics (
    project_id          TEXT NOT NULL REFERENCES projects(project_id),
    case_id             TEXT NOT NULL REFERENCES cases(case_id),
    spec_id             TEXT NOT NULL,
    round_id            TEXT NOT NULL REFERENCES active_learning_rounds(round_id),
    pred_commit_id      TEXT NOT NULL REFERENCES commits(commit_id),
    reviewed_commit_id  TEXT NOT NULL REFERENCES commits(commit_id),
    metrics_json        TEXT NOT NULL,
    computed_at         INTEGER NOT NULL,
    PRIMARY KEY (project_id, case_id, spec_id, reviewed_commit_id)
);
```

- Idempotent `MetadataDb::open` migration adds `presence TEXT NOT NULL DEFAULT 'present'` and `absence_reason TEXT` on `commit_rois` / `lock_rois`.
- `BEFORE UPDATE` and `BEFORE DELETE` abort triggers protect `project_gate_events`, `commit_pois`, and `lock_pois`.

### 6.2 HTTP, WebSocket & Sync Surface

- **Projects & Per-Structure Gates:**
  - `GET / POST /v1/projects`
  - `GET /v1/projects/{project_id}` (worklist matrix: cases × per-spec gate & presence states × assignees)
  - `POST /v1/projects/{project_id}/cases` (assign cases + immutable splits)
  - `POST /v1/projects/{project_id}/cases/{case_id}/specs/{spec_id}/gates/{gate_id}` (`pass | reject | reopen`, validating role, 4-eyes, order, presence, and optional auto-WORM lock)
- **Active Learning & Predictions:**
  - `GET / POST /v1/models` (register `ModelRunRecord`)
  - `POST /v1/projects/{project_id}/predictions` (upload predicted commit onto `pred/{model_run_id}` + acquisition scores + optional uncertainty map)
  - `POST /v1/projects/{project_id}/rounds` (generate top-K acquisition queue `al/round-{N}` from `Pool`)
  - `POST /v1/projects/{project_id}/rounds/{round_id}/close` (compute summary telemetry + cut cumulative WORM `ReleaseRecord`)
- **Live & Sync:**
  - Extend `GET /v1/hub` with project progress chips, POI summaries, and active AL round banners.
  - Broadcast `ServerWsMessage::GateTransitioned` and `ServerWsMessage::RoundUpdated` on WebSocket rooms.
  - Extend `/v1/sync/negotiate` and `/v1/sync/push` so local-first clients sync projects, splits, and append-only `GateEvent` records.

### 6.3 Vault Hub (`apps/hub`) & Editor (`apps/editor`) UX

- **Hub -> `Projects` tab:** Filterable matrix (rows = cases, columns = required ROI/POI cells showing presence badge + current gate pill + owner/timestamp; filters for *My Specs*, *Needs Drawing*, *Ready for My Review*, *Stale After Edit*, *Absent Sentinels*).
- **Hub -> `Active Learning` tab:** Model runs table, pool acquisition rank queue (**Start Next Top-K Case**), uncertainty heatmap toggle, and **AL Convergence Curve** across rounds.
- **Editor Project Drawer:** Lists protocol ROI/POI specs for the open case with one-click **Create Stub**, **Place POI**, **Mark Absent (Reason)**, and per-structure **Pass / Reject Gate** controls pinned to the live commit/content hash.

---

## 7. Phased Implementation & Verification Roadmap

| Phase | Vertical Slice | Key Verification & Guardrails |
| :--- | :--- | :--- |
| **Phase 1** | `StructurePresence`, `AbsenceReason`, `PoiKind`, `PoiStructure` in `med-roi`; DICOM RTSTRUCT `POINT` + sentinel round-trip in `med-io`. | `proptest` verifying POI LPS round-trip precision (`< 1e-4 mm`) through RTSTRUCT and backward-compatible `RoiSetSnapshot` serde. |
| **Phase 2** | `EditCommand` POI/absence commands in `med-app`; 2D/3D POI rendering + uncertainty overlay in `med-render`; POI tool & absence UI in `apps/editor`. | Visual QA snapshot in `med-cli qa`; undo/redo `proptest` across `PlacePoi`, `MovePoi`, and `SetStructurePresence`. |
| **Phase 3** | Project, structure spec, gate event engine (per-structure content-hash staleness & 4-eyes), `commit_pois`/`lock_pois`, and manifest export in `med-vault-types` + `med-vault`. | SQLite trigger abort probes on `project_gate_events`; `proptest` state-machine tests for independent per-spec gate staleness and 4-eyes rules; extended `med-cli vault qa`. |
| **Phase 4** | `/v1/projects/*` routes, `/v1/hub` extensions, WS `GateTransitioned`, and project/gate sync in `med-vault-server`. | End-to-end integration tests for multi-reviewer parallel sign-off, cross-spec non-staleness, RBAC, and auto-WORM lock. |
| **Phase 5** | Hub **Projects** matrix (`apps/hub/src/features/projects/`) + Editor **Per-Structure Checklist & Gate Sign-Off** panel (`apps/editor/src/features/checklist/`) + `FEATURE_MAP.json`. | ESLint zone checks, `tsc --noEmit`, Vite build, `cargo run -p xtask -- guardrails`, and `./scripts/check-architecture.sh`. |
| **Phase 6** | **Active Learning Loop:** `DatasetSplit`, `model_runs`, `pred/{model_run_id}` ingestion, `active_learning_rounds`, `correction_metrics` (Dice/HD95/POI mm), cumulative round releases, and Hub AL dashboard. | Property tests guaranteeing `Test`/`Holdout` split non-leakage, deterministic correction-metric computation, and reproducible `med-cli vault fetch --release` round bundles. |
