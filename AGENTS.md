# Agent Guide (`rust-med-contour`)

This codebase enforces high-trust autonomy through deterministic guardrails rather than prose.

- **Source of truth:** Inspect [FEATURE_MAP.json](FEATURE_MAP.json) to locate features across crates, `EditCommand`s, MCP tools, UI modules, and QA checks. Read [ARCHITECTURE.md](ARCHITECTURE.md) for the crate DAG and LPS coordinate rules.
- **Verification loop:** Always run `./scripts/check-architecture.sh` after changes. It runs static guardrails (`cargo run -p xtask -- guardrails`), `cargo clippy -D warnings`, all unit + `proptest` suites, `wasm-pack`, JS workspace tests/ESLint/TypeScript/Vite builds (`apps/hub` + `apps/editor`), Tauri `cargo check`, and the headless GPU Visual QA suite.
- **Visual review:** Inspect `artifacts/qa/qa_report.html` and the 4 rendered PNGs in `artifacts/qa/` instead of relying on manual diff review.
- **Root-cause fixes only:** Never add `#[allow(...)]`, `eslint-disable`, `@ts-ignore`, `.unwrap()`/`.expect()` in libraries, or explanatory comments for workarounds. If a constraint fails, fix the API or upgrade the static guardrail.

## Poteto Engineering Principles

- **Leverage Pyramid:** Invest effort top-down from highest leverage to lowest:
  1. Codebase & API design (deep, simple modules with explicit invariants)
  2. Static analysis (`crates/xtask`, Clippy `-D warnings`, ESLint zones, strict types)
  3. Runtime, property-based & visual verification (`proptest`, Visual QA, Vault QA, release Perf budgets)
  4. Prose (`AGENTS.md` / `ARCHITECTURE.md` — minimal, only for judgment rules not yet automated)
  5. Human review (inspect verification artifacts rather than raw diffs)
- **Code Is Memory (Gardening):** Agents imitate existing code. Any workaround, duplicated helper, or leaky boundary becomes tomorrow's pattern. Remove tech debt and keep helpers shared as soon as spotted.
- **Eliminate Nuance in APIs:** Encode safety into types, crate/JS DAG layers ([ARCHITECTURE.md](ARCHITECTURE.md)), and ESLint architectural zones (`packages/*` -> `framework/` -> isolated `features/<slice>/` -> `app/`) rather than expecting callers to remember conventions.
- **Turn Every Correction into Code:** Whenever a bug, review, or audit finds a preventable failure class, upgrade [guardrails.rs](crates/xtask/src/guardrails.rs), [eslint.config.mjs](eslint.config.mjs), Workspace Clippy lints, type signatures, or `proptest` instead of adding more prose rules.

## Periodic / Nightly Audit Checklist

When running a scheduled or manual codebase health pass:

1. **Full Gate Verification:** Run `./scripts/check-architecture.sh` and inspect `artifacts/qa/`, `artifacts/vault_qa/`, and `artifacts/perf/`.
2. **Pattern & Nuance Audit:** Review recent commits for nuanced/fragile APIs, copy-pasted logic across crates, `packages/*`, or `apps/{hub,editor}/src/features/`, and subtle workarounds that agents could imitate.
3. **Map & Architecture Sync:** Confirm [FEATURE_MAP.json](FEATURE_MAP.json) and [ARCHITECTURE.md](ARCHITECTURE.md) accurately reflect all crates, `EditCommand` variants, MCP tools, UI modules, and QA checks.
4. **Verification Coverage:** Check that new math, state transitions, storage/sync protocols, and UI filters have `proptest`, integration tests, or deterministic QA assertions.
5. **Automate Findings:** For any recurring judgment issue uncovered during the audit, propose or implement a static check (`xtask` guardrail, Clippy lint, or ESLint rule) so that class of mistake cannot recur.
