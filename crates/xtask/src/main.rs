mod guardrails;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or(manifest_dir)
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        None | Some("guardrails") => {
            let root = workspace_root();
            match guardrails::run(&root) {
                Ok(()) => {
                    println!(
                        "Poteto guardrails OK (Rust DAG, JS DAG, protocol contracts, zero-allow, zero-comment, markdown allowlist, feature map coverage)."
                    );
                    ExitCode::SUCCESS
                }
                Err(errors) => {
                    for e in errors {
                        eprintln!("GUARDRAIL ERROR: {e}");
                    }
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!("unknown xtask subcommand: {other} (supported: guardrails)");
            ExitCode::FAILURE
        }
    }
}
