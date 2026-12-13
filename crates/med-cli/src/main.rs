mod vault_cmd;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};

use med_app::{EditCommand, WorkspaceSession, run_perf_suite, run_visual_qa};
use med_core::SlicePlane;
use med_io::{PhantomKind, read_nifti_file};
use med_mcp::run_stdio_server;
use med_render::{ViewportRenderer, ViewportTarget};
use med_roi::RoiSet;

use crate::vault_cmd::{VaultCommands, run_vault_command};

#[derive(Debug, Parser)]
#[command(name = "medcontour", about = "Native Rust medical contouring & QA CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPhantom {
    Pelvis,
    Thorax,
    Calibration,
}

impl From<CliPhantom> for PhantomKind {
    fn from(v: CliPhantom) -> Self {
        match v {
            CliPhantom::Pelvis => Self::Pelvis,
            CliPhantom::Thorax => Self::Thorax,
            CliPhantom::Calibration => Self::Calibration,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliView {
    Quad,
    Axial,
    Coronal,
    Sagittal,
    #[value(name = "3d")]
    Mesh3d,
}

impl From<CliView> for ViewportTarget {
    fn from(v: CliView) -> Self {
        match v {
            CliView::Quad => Self::Quad,
            CliView::Axial => Self::Mpr(SlicePlane::Axial),
            CliView::Coronal => Self::Mpr(SlicePlane::Coronal),
            CliView::Sagittal => Self::Mpr(SlicePlane::Sagittal),
            CliView::Mesh3d => Self::Mesh3D,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the headless GPU Visual QA suite and emit PNGs, metrics JSON, and HTML report.
    Qa {
        #[arg(long, default_value = "artifacts/qa")]
        out: PathBuf,
    },
    /// Run deterministic latency benchmarks & cache invariants and emit perf_report.{json,html}.
    Perf {
        #[arg(long, default_value = "artifacts/perf")]
        out: PathBuf,
    },
    /// Render a phantom viewport directly to a PNG file via headless wgpu.
    Render {
        #[arg(long, value_enum, default_value_t = CliPhantom::Pelvis)]
        phantom: CliPhantom,
        #[arg(long, value_enum, default_value_t = CliView::Quad)]
        view: CliView,
        #[arg(long, default_value = "artifacts/render.png")]
        out: PathBuf,
        #[arg(long, default_value_t = 1024)]
        width: u32,
        #[arg(long, default_value_t = 1024)]
        height: u32,
    },
    /// Inspect volume and ROI metrics as JSON.
    Inspect {
        #[arg(long, value_enum, default_value_t = CliPhantom::Pelvis)]
        phantom: CliPhantom,
        #[arg(long)]
        nifti: Option<PathBuf>,
    },
    /// Execute a JSON array of EditCommands headlessly and write final_quad.png + state.json.
    Batch {
        commands: PathBuf,
        #[arg(long, default_value = "artifacts/batch")]
        out_dir: PathBuf,
    },
    /// Start the stdio JSON-RPC 2.0 MCP server.
    Mcp,
    /// Manage versioned provenance vaults, lockdowns, sync, and rasterized exports.
    Vault {
        #[command(subcommand)]
        action: VaultCommands,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(passed) => {
            if passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<bool, Box<dyn std::error::Error>> {
    match cli.command {
        Commands::Qa { out } => {
            let report = run_visual_qa(&out)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(report.all_passed)
        }
        Commands::Perf { out } => {
            let report = run_perf_suite(&out)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(report.all_passed)
        }
        Commands::Render {
            phantom,
            view,
            out,
            width,
            height,
        } => {
            if let Some(parent) = out.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            let mut session = WorkspaceSession::from_phantom(phantom.into())?;
            let mut renderer = ViewportRenderer::new_headless()?;
            let png = renderer.render_to_png(
                width,
                height,
                view.into(),
                &session.volume,
                &mut session.rois,
                &session.view_state,
            )?;
            std::fs::write(&out, &png)?;
            println!("Wrote {} ({} bytes)", out.display(), png.len());
            Ok(true)
        }
        Commands::Inspect { phantom, nifti } => {
            let mut session = if let Some(path) = nifti {
                let vol = read_nifti_file(&path)?;
                WorkspaceSession::from_volume(vol, RoiSet::new())
            } else {
                WorkspaceSession::from_phantom(phantom.into())?
            };
            let summary = session.summary()?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
            Ok(true)
        }
        Commands::Batch { commands, out_dir } => {
            std::fs::create_dir_all(&out_dir)?;
            let raw = std::fs::read_to_string(&commands)?;
            let cmds: Vec<EditCommand> = serde_json::from_str(&raw)?;
            let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
            for cmd in cmds {
                session.dispatch(cmd)?;
            }
            let summary = session.summary()?;
            std::fs::write(
                out_dir.join("state.json"),
                serde_json::to_string_pretty(&summary)?,
            )?;
            let mut renderer = ViewportRenderer::new_headless()?;
            let png = renderer.render_to_png(
                1024,
                1024,
                ViewportTarget::Quad,
                &session.volume,
                &mut session.rois,
                &session.view_state,
            )?;
            std::fs::write(out_dir.join("final_quad.png"), &png)?;
            println!(
                "Batch completed {} commands -> {}",
                session.command_log.len(),
                out_dir.display()
            );
            Ok(true)
        }
        Commands::Mcp => {
            run_stdio_server()?;
            Ok(true)
        }
        Commands::Vault { action } => run_vault_command(action),
    }
}
