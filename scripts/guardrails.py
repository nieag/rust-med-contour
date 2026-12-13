#!/usr/bin/env python3
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

LAYERS = {
    "med-core": 0,
    "med-cas": 0,
    "med-roi": 1,
    "med-io": 2,
    "med-vault-types": 2,
    "med-render": 3,
    "med-vault": 3,
    "med-app": 4,
    "med-mcp": 5,
    "med-wasm": 5,
    "med-vault-server": 5,
    "med-cli": 6,
}

ALLOWED_MARKDOWN = {"ARCHITECTURE.md", "AGENTS.md", "README.md"}


def check_cargo_dag() -> list[str]:
    errors: list[str] = []
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1"],
            cwd=ROOT,
            text=True,
        )
    )
    for pkg in meta["packages"]:
        name = pkg["name"]
        if name not in LAYERS:
            continue
        for dep in pkg["dependencies"]:
            dname = dep["name"]
            if dname in LAYERS and LAYERS[dname] >= LAYERS[name]:
                errors.append(
                    f"DAG violation: {name} (L{LAYERS[name]}) depends on {dname} (L{LAYERS[dname]})"
                )
    return errors


def scan_rust_comments_and_allows(path: Path) -> list[str]:
    errors: list[str] = []
    src = path.read_text()
    n = len(src)
    i = 0
    line = 1
    in_string = False
    raw_hashes: int | None = None

    while i < n:
        ch = src[i]
        if ch == "\n":
            line += 1
            i += 1
            continue

        if raw_hashes is not None:
            if ch == '"':
                end_hashes = 0
                while i + 1 + end_hashes < n and src[i + 1 + end_hashes] == "#":
                    end_hashes += 1
                if end_hashes >= raw_hashes:
                    i += 1 + raw_hashes
                    raw_hashes = None
                    continue
            i += 1
            continue

        if in_string:
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue

        if ch == "r" and i + 1 < n and src[i + 1] in ('"', "#"):
            j = i + 1
            while j < n and src[j] == "#":
                j += 1
            if j < n and src[j] == '"':
                raw_hashes = j - (i + 1)
                i = j + 1
                continue

        if ch == '"':
            in_string = True
            i += 1
            continue

        if ch == "/" and i + 1 < n:
            nxt = src[i + 1]
            if nxt == "/":
                third = src[i + 2] if i + 2 < n else ""
                if third not in ("/", "!"):
                    errors.append(
                        f"Implementation comment banned at {path.relative_to(ROOT)}:{line} (use self-documenting symbols or doc comments)"
                    )
                while i < n and src[i] != "\n":
                    i += 1
                continue
            if nxt == "*":
                errors.append(
                    f"Block comment banned at {path.relative_to(ROOT)}:{line}"
                )
                i += 2
                while i + 1 < n and not (src[i] == "*" and src[i + 1] == "/"):
                    if src[i] == "\n":
                        line += 1
                    i += 1
                i += 2
                continue

        if src.startswith("#[allow(", i) or src.startswith("#![allow(", i):
            errors.append(
                f"Lint suppression attribute banned at {path.relative_to(ROOT)}:{line}"
            )

        i += 1

    return errors


def check_rust_hygiene() -> list[str]:
    errors: list[str] = []
    rust_files = sorted(
        list((ROOT / "crates").glob("*/src/**/*.rs"))
        + list((ROOT / "apps/desktop/src-tauri/src").glob("**/*.rs"))
    )
    for rf in rust_files:
        errors.extend(scan_rust_comments_and_allows(rf))
        rel = rf.relative_to(ROOT).as_posix()
        src = rf.read_text()
        if "rusqlite" in src and not rel.startswith("crates/med-vault/src/db/"):
            errors.append(
                f"Direct rusqlite usage banned outside crates/med-vault/src/db/: {rel}"
            )
        if ("blobs/worm" in src or "blobs/hot" in src) and not rel.startswith("crates/med-cas/src/"):
            errors.append(
                f"Direct CAS tier path literal banned outside crates/med-cas/src/: {rel}"
            )

    for lib in sorted((ROOT / "crates").glob("*/src/lib.rs")):
        for idx, line in enumerate(lib.read_text().splitlines(), 1):
            if line.strip().startswith("pub use") and "*" in line:
                errors.append(f"Wildcard re-export banned at {lib.relative_to(ROOT)}:{idx}")

    for wgsl in sorted((ROOT / "crates").glob("*/src/shaders/*.wgsl")):
        for idx, line in enumerate(wgsl.read_text().splitlines(), 1):
            if "textureSample(" in line:
                errors.append(
                    f"Non-uniform WGSL textureSample() banned at {wgsl.relative_to(ROOT)}:{idx} (use textureSampleLevel or textureLoad)"
                )
    return errors


def check_markdown_allowlist() -> list[str]:
    errors: list[str] = []
    for p in ROOT.rglob("*.md"):
        rel = p.relative_to(ROOT).as_posix()
        if any(
            seg in rel.split("/")
            for seg in ("target", "node_modules", "artifacts", ".git", "wasm-pkg")
        ):
            continue
        if rel not in ALLOWED_MARKDOWN:
            errors.append(
                f"Unsolicited markdown file banned: {rel} (allowed: {sorted(ALLOWED_MARKDOWN)})"
            )
    return errors


def check_feature_map() -> list[str]:
    errors: list[str] = []
    fmap_path = ROOT / "FEATURE_MAP.json"
    if not fmap_path.exists():
        return ["Missing FEATURE_MAP.json at repository root"]

    data = json.loads(fmap_path.read_text())
    features = data.get("features")
    if not isinstance(features, dict) or not features:
        return ["FEATURE_MAP.json must contain a non-empty 'features' object"]

    required_keys = {"summary", "crates", "commands", "mcp_tools", "ui_files", "qa_checks"}
    for fname, entry in features.items():
        missing = required_keys - set(entry.keys())
        if missing:
            errors.append(f"FEATURE_MAP.json '{fname}' missing keys: {sorted(missing)}")
            continue
        for crate_name in entry["crates"]:
            if crate_name not in LAYERS:
                errors.append(f"FEATURE_MAP.json '{fname}' references unknown crate: {crate_name}")
        for rel_file in entry["ui_files"]:
            if not (ROOT / rel_file).exists():
                errors.append(f"FEATURE_MAP.json '{fname}' references missing file: {rel_file}")
    return errors


def main() -> int:
    errors = []
    errors.extend(check_cargo_dag())
    errors.extend(check_rust_hygiene())
    errors.extend(check_markdown_allowlist())
    errors.extend(check_feature_map())

    if errors:
        for e in errors:
            print(f"GUARDRAIL ERROR: {e}", file=sys.stderr)
        return 1

    print("Poteto guardrails OK (DAG, zero-allow, zero-comment, markdown allowlist, feature map).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
