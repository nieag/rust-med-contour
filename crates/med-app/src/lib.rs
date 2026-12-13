//! Application session, serializable command dispatcher, undo/redo history,
//! and headless visual QA harness.
//!
//! Layer 4: depends on `med-core`, `med-roi`, `med-io`, and `med-render`.

mod command;
#[cfg(not(target_arch = "wasm32"))]
mod perf;
#[cfg(not(target_arch = "wasm32"))]
mod qa;
mod session;

pub use command::EditCommand;
#[cfg(not(target_arch = "wasm32"))]
pub use perf::{PerfInvariant, PerfMetric, PerfReport, run_perf_suite};
#[cfg(not(target_arch = "wasm32"))]
pub use qa::{QaCheck, QaReport, run_visual_qa};
pub use session::{RoiSummary, SessionSummary, VolumeSummary, WorkspaceSession};
