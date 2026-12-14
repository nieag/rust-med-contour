#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "==> 1. Running Poteto deterministic guardrails..."
cargo run -p xtask -- guardrails

echo "==> 2. Running cargo clippy (zero warnings, zero unwrap/expect/allow)..."
cargo clippy --workspace --all-targets -- -D warnings

echo "==> 3. Running cargo test --workspace (unit, integration, GPU, MCP, proptest)..."
cargo test --workspace

echo "==> 4. Building med-wasm (WebAssembly)..."
wasm-pack build crates/med-wasm --target web --out-dir ../../packages/med-editor-engine/src/wasm-pkg

echo "==> 5. Testing, linting, typechecking & building JS/TS monorepo (packages/*, apps/hub, apps/editor)..."
npm run test
npm run lint
npm run typecheck
npm run build

echo "==> 6. Verifying Tauri 2.0 native backend (apps/desktop/src-tauri)..."
cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml

echo "==> 7. Running headless GPU Visual QA suite..."
cargo run -p med-cli -- qa --out artifacts/qa

echo "==> 8. Running Vault Provenance & Sync QA suite..."
cargo run -p med-cli -- vault qa --out artifacts/vault_qa

echo "==> 9. Running release-mode Performance Budgets & Cache Invariants..."
cargo run --release -p med-cli -- perf --out artifacts/perf

echo "==> ALL CHECKS PASSED!"
