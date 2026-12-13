//! Unified `wgpu` 24 GPU renderer for 2D MPR slices, ROI voxel overlays,
//! vector contour outlines, 3D lit triangle meshes, 2x2 Quad layout, and HUD QA compositing.
//!
//! Layer 3: depends strictly on `med-core` and `med-roi`.

mod context;
mod hud;
mod mesh_pass;
mod mpr_pass;
mod renderer;

pub use context::GpuContext;
pub use hud::{
    BadgeStyle, RgbaCanvas, compose_grid_rgba, encode_rgba_png, stamp_badge, stamp_text,
};
pub use renderer::{
    QuadPick, RenderCacheStats, RenderSurfaceDesc, ViewState, ViewportRenderer, ViewportTarget,
};
