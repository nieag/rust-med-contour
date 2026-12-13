# Agent Guide (`rust-med-contour`)

This codebase enforces high-trust autonomy through deterministic guardrails rather than prose.

- **Source of truth:** Inspect [FEATURE_MAP.json](FEATURE_MAP.json) to locate features across crates, `EditCommand`s, MCP tools, UI modules, and QA checks. Read [ARCHITECTURE.md](ARCHITECTURE.md) for the crate DAG and LPS coordinate rules.
- **Verification loop:** Always run `./scripts/check-architecture.sh` after changes. It runs static guardrails (`cargo run -p xtask -- guardrails`), `cargo clippy -D warnings`, all unit + `proptest` suites, `wasm-pack`, ESLint/TypeScript/Vite builds, Tauri `cargo check`, and the headless GPU Visual QA suite.
- **Visual review:** Inspect `artifacts/qa/qa_report.html` and the 4 rendered PNGs in `artifacts/qa/` instead of relying on manual diff review.
- **Root-cause fixes only:** Never add `#[allow(...)]`, `eslint-disable`, `@ts-ignore`, `.unwrap()`/`.expect()` in libraries, or explanatory comments for workarounds. If a constraint fails, fix the API or upgrade the static guardrail.
