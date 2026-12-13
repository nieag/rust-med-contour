//! Pure medical imaging geometry, volume representation, slice planes, and errors.
//!
//! Layer 0: zero I/O, zero GPU, WASM-safe. All spatial coordinates use DICOM Patient LPS
//! (Left = +X, Posterior = +Y, Superior = +Z) in millimeters.

mod coord;
mod error;
mod plane;
mod volume;

pub use coord::{IjkPoint, LpsPoint, VolumeGeometry, VoxelIndex};
pub use error::{MedError, Result};
pub use plane::{PlaneFrame, SlicePlane, WindowLevel};
pub use volume::ImageVolume;
