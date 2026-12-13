//! Stdio JSON-RPC 2.0 Model Context Protocol (MCP) server for headless agentic
//! medical image editing, ROI inspection, and visual PNG rendering.
//!
//! Layer 5a: depends on `med-app` (plus `med-core`, `med-roi`, `med-io`, `med-render`).

mod server;
mod tools;

pub use server::{McpServer, run_stdio_server};
