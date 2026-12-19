use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const LAYERS: &[(&str, u8)] = &[
    ("med-core", 0),
    ("med-roi", 1),
    ("med-io", 2),
    ("med-render", 3),
    ("med-app", 4),
    ("med-mcp", 5),
    ("med-wasm", 5),
    ("med-cli", 6),
];

const JS_LAYERS: &[(&str, u8)] = &[
    ("@medcontour/protocol", 0),
    ("@medcontour/editor-engine", 1),
    ("@medcontour/ui", 1),
    ("@medcontour/editor", 2),
];

const JS_WORKSPACES: &[&str] = &[
    "packages/med-protocol/package.json",
    "packages/med-editor-engine/package.json",
    "packages/med-ui/package.json",
    "apps/editor/package.json",
];

const UI_FEATURE_ROOTS: &[&str] = &["apps/editor/src/features"];

const ALLOWED_MARKDOWN: &[&str] = &[
    "ARCHITECTURE.md",
    "AGENTS.md",
    "README.md",
    "docs/REDESIGN_HANDOVER.md",
    "docs/WORKBENCH_DESIGN.md",
];

const SKIP_DIRS: &[&str] = &["target", "node_modules", "artifacts", ".git", "wasm-pkg"];

fn layer_of(name: &str) -> Option<u8> {
    LAYERS
        .iter()
        .find_map(|(k, layer)| (*k == name).then_some(*layer))
}

fn js_layer_of(name: &str) -> Option<u8> {
    JS_LAYERS
        .iter()
        .find_map(|(k, layer)| (*k == name).then_some(*layer))
}

fn rel_posix(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn collect_rs_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed reading directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed reading entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_recursive(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn collect_rust_source_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let crates_dir = root.join("crates");
    if crates_dir.is_dir() {
        let entries = fs::read_dir(&crates_dir)
            .map_err(|e| format!("failed reading {}: {e}", crates_dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("failed reading crate entry: {e}"))?;
            let path = entry.path();
            if path.is_dir() {
                collect_rs_recursive(&path.join("src"), &mut files)?;
            }
        }
    }
    collect_rs_recursive(&root.join("apps/desktop/src-tauri/src"), &mut files)?;
    collect_rs_recursive(&root.join("apps/egui/src"), &mut files)?;
    files.sort();
    Ok(files)
}

fn check_cargo_dag(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let output = match Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            errors.push(format!("failed running cargo metadata: {e}"));
            return errors;
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        errors.push(format!("cargo metadata failed: {stderr}"));
        return errors;
    }
    let meta: Value = match serde_json::from_slice(&output.stdout) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("failed parsing cargo metadata JSON: {e}"));
            return errors;
        }
    };
    let Some(packages) = meta.get("packages").and_then(Value::as_array) else {
        errors.push("cargo metadata missing packages array".to_string());
        return errors;
    };
    for pkg in packages {
        let Some(name) = pkg.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(pkg_layer) = layer_of(name) else {
            continue;
        };
        let Some(deps) = pkg.get("dependencies").and_then(Value::as_array) else {
            continue;
        };
        for dep in deps {
            let Some(dname) = dep.get("name").and_then(Value::as_str) else {
                continue;
            };
            if let Some(dep_layer) = layer_of(dname)
                && dep_layer >= pkg_layer
            {
                errors.push(format!(
                    "DAG violation: {name} (L{pkg_layer}) depends on {dname} (L{dep_layer})"
                ));
            }
        }
    }
    errors
}

fn match_raw_string_start(b: &[u8], i: usize) -> Option<(usize, usize)> {
    let prefix_len = if b[i] == b'r' {
        1
    } else if (b[i] == b'b' || b[i] == b'c') && i + 1 < b.len() && b[i + 1] == b'r' {
        2
    } else {
        return None;
    };
    let mut j = i + prefix_len;
    while j < b.len() && b[j] == b'#' {
        j += 1;
    }
    if j < b.len() && b[j] == b'"' {
        Some((j - (i + prefix_len), j + 1))
    } else {
        None
    }
}

fn match_char_literal_end(b: &[u8], start: usize) -> Option<usize> {
    if b[start] != b'\'' || start + 1 >= b.len() {
        return None;
    }
    if b[start + 1] == b'\\' {
        if start + 3 < b.len() && b[start + 3] == b'\'' {
            return Some(start + 4);
        }
        return None;
    }
    if b[start + 1] != b'\'' && start + 2 < b.len() && b[start + 2] == b'\'' {
        return Some(start + 3);
    }
    None
}

/// Scans a Rust source file for banned implementation comments, block comments, and `#[allow(...)]`.
pub fn scan_rust_comments_and_allows(rel: &str, src: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut in_string = false;
    let mut raw_hashes: Option<usize> = None;

    while i < n {
        let ch = b[i];
        if ch == b'\n' {
            line += 1;
            i += 1;
            continue;
        }

        if let Some(hashes) = raw_hashes {
            if ch == b'"' {
                let mut end_hashes = 0usize;
                while i + 1 + end_hashes < n && b[i + 1 + end_hashes] == b'#' {
                    end_hashes += 1;
                }
                if end_hashes >= hashes {
                    i += 1 + hashes;
                    raw_hashes = None;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        if in_string {
            if ch == b'\\' {
                if i + 1 < n && b[i + 1] == b'\n' {
                    line += 1;
                }
                i += 2;
                continue;
            }
            if ch == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if let Some((hashes, next_i)) = match_raw_string_start(b, i) {
            raw_hashes = Some(hashes);
            i = next_i;
            continue;
        }

        if ch == b'b'
            && i + 1 < n
            && b[i + 1] == b'\''
            && let Some(next_i) = match_char_literal_end(b, i + 1)
        {
            i = next_i;
            continue;
        }

        if ch == b'\''
            && let Some(next_i) = match_char_literal_end(b, i)
        {
            i = next_i;
            continue;
        }

        if ch == b'"' {
            in_string = true;
            i += 1;
            continue;
        }

        if ch == b'/' && i + 1 < n {
            let nxt = b[i + 1];
            if nxt == b'/' {
                let third = b.get(i + 2).copied().unwrap_or(0);
                if third != b'/' && third != b'!' {
                    errors.push(format!(
                        "Implementation comment banned at {rel}:{line} (use self-documenting symbols or doc comments)"
                    ));
                }
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if nxt == b'*' {
                errors.push(format!("Block comment banned at {rel}:{line}"));
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i = (i + 2).min(n);
                continue;
            }
        }

        if b[i..].starts_with(b"#[allow(") || b[i..].starts_with(b"#![allow(") {
            errors.push(format!("Lint suppression attribute banned at {rel}:{line}"));
        }

        i += 1;
    }

    errors
}

fn check_rust_hygiene(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let files = match collect_rust_source_files(root) {
        Ok(f) => f,
        Err(e) => {
            errors.push(e);
            return errors;
        }
    };

    for rf in files {
        let rel = rel_posix(root, &rf);
        let src = match fs::read_to_string(&rf) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("failed reading {rel}: {e}"));
                continue;
            }
        };
        errors.extend(scan_rust_comments_and_allows(&rel, &src));
    }

    let crates_dir = root.join("crates");
    if let Ok(entries) = fs::read_dir(&crates_dir) {
        let mut crate_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        crate_dirs.sort();
        for cdir in crate_dirs {
            let lib_rs = cdir.join("src/lib.rs");
            if lib_rs.is_file()
                && let Ok(src) = fs::read_to_string(&lib_rs)
            {
                let rel = rel_posix(root, &lib_rs);
                for (idx, line) in src.lines().enumerate() {
                    if line.trim_start().starts_with("pub use") && line.contains('*') {
                        errors.push(format!("Wildcard re-export banned at {rel}:{}", idx + 1));
                    }
                }
            }

            let shaders_dir = cdir.join("src/shaders");
            if shaders_dir.is_dir()
                && let Ok(s_entries) = fs::read_dir(&shaders_dir)
            {
                let mut wgsl_files: Vec<PathBuf> = s_entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wgsl"))
                    .collect();
                wgsl_files.sort();
                for wgsl in wgsl_files {
                    if let Ok(src) = fs::read_to_string(&wgsl) {
                        let rel = rel_posix(root, &wgsl);
                        for (idx, line) in src.lines().enumerate() {
                            if line.contains("textureSample(") {
                                errors.push(format!(
                                    "Non-uniform WGSL textureSample() banned at {rel}:{} (use textureSampleLevel or textureLoad)",
                                    idx + 1
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    errors
}

fn scan_markdown_dir(root: &Path, dir: &Path, errors: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !SKIP_DIRS.contains(&name) {
                scan_markdown_dir(root, &path, errors);
            }
        } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
            let rel = rel_posix(root, &path);
            if !ALLOWED_MARKDOWN.contains(&rel.as_str()) {
                errors.push(format!(
                    "Unsolicited markdown file banned: {rel} (allowed: {ALLOWED_MARKDOWN:?})"
                ));
            }
        }
    }
}

fn check_markdown_allowlist(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    scan_markdown_dir(root, root, &mut errors);
    errors
}

fn check_feature_map(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let fmap_path = root.join("FEATURE_MAP.json");
    if !fmap_path.is_file() {
        errors.push("Missing FEATURE_MAP.json at repository root".to_string());
        return errors;
    }
    let raw = match fs::read_to_string(&fmap_path) {
        Ok(s) => s,
        Err(e) => {
            errors.push(format!("failed reading FEATURE_MAP.json: {e}"));
            return errors;
        }
    };
    let data: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("failed parsing FEATURE_MAP.json: {e}"));
            return errors;
        }
    };
    let Some(features) = data.get("features").and_then(Value::as_object) else {
        errors.push("FEATURE_MAP.json must contain a non-empty 'features' object".to_string());
        return errors;
    };
    if features.is_empty() {
        errors.push("FEATURE_MAP.json must contain a non-empty 'features' object".to_string());
        return errors;
    }

    let required_keys = [
        "summary",
        "crates",
        "commands",
        "mcp_tools",
        "ui_files",
        "qa_checks",
    ];
    let valid_commands = fs::read_to_string(root.join("crates/med-app/src/command.rs"))
        .ok()
        .and_then(|src| parse_rust_enum_wire_tags(&src, "EditCommand").ok());
    let mut mapped_ui_files: Vec<String> = Vec::new();
    let mut mapped_crates: Vec<String> = Vec::new();
    for (fname, entry_val) in features {
        let Some(entry) = entry_val.as_object() else {
            errors.push(format!("FEATURE_MAP.json '{fname}' must be an object"));
            continue;
        };
        let missing: Vec<&str> = required_keys
            .iter()
            .copied()
            .filter(|k| !entry.contains_key(*k))
            .collect();
        if !missing.is_empty() {
            errors.push(format!(
                "FEATURE_MAP.json '{fname}' missing keys: {missing:?}"
            ));
            continue;
        }
        if let Some(crates) = entry.get("crates").and_then(Value::as_array) {
            for crate_val in crates {
                if let Some(cname) = crate_val.as_str() {
                    if layer_of(cname).is_none() {
                        errors.push(format!(
                            "FEATURE_MAP.json '{fname}' references unknown crate: {cname}"
                        ));
                    } else {
                        mapped_crates.push(cname.to_string());
                    }
                }
            }
        }
        if let Some(ref cmd_set) = valid_commands
            && let Some(cmds) = entry.get("commands").and_then(Value::as_array)
        {
            for cmd_val in cmds {
                if let Some(cmd_name) = cmd_val.as_str()
                    && !cmd_set.contains(cmd_name)
                {
                    errors.push(format!(
                        "FEATURE_MAP.json '{fname}' references unknown EditCommand: {cmd_name}"
                    ));
                }
            }
        }
        if let Some(ui_files) = entry.get("ui_files").and_then(Value::as_array) {
            for ui_val in ui_files {
                if let Some(rel_file) = ui_val.as_str() {
                    if !root.join(rel_file).exists() {
                        errors.push(format!(
                            "FEATURE_MAP.json '{fname}' references missing file: {rel_file}"
                        ));
                    } else {
                        mapped_ui_files.push(rel_file.to_string());
                    }
                }
            }
        }
    }

    for (cname, _) in LAYERS {
        if !mapped_crates.iter().any(|m| m == cname) {
            errors.push(format!(
                "FEATURE_MAP.json missing coverage for workspace crate: {cname}"
            ));
        }
    }

    for feat_root in UI_FEATURE_ROOTS {
        let dir = root.join(feat_root);
        let Ok(entries) = fs::read_dir(&dir) else {
            errors.push(format!("Missing UI features directory: {feat_root}"));
            continue;
        };
        let mut slices: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        slices.sort();
        for slice_dir in slices {
            let rel_slice = rel_posix(root, &slice_dir);
            let prefix = format!("{rel_slice}/");
            if !mapped_ui_files.iter().any(|f| f.starts_with(&prefix)) {
                errors.push(format!(
                    "FEATURE_MAP.json missing coverage for UI feature slice: {rel_slice}"
                ));
            }
        }
    }

    errors
}

/// Validates the standalone JS/TS monorepo package DAG (`protocol` -> `editor-engine`/`ui` -> `editor`).
pub fn validate_js_package_manifest(rel: &str, manifest: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(pkg_name) = manifest.get("name").and_then(Value::as_str) else {
        errors.push(format!("JS manifest missing package name: {rel}"));
        return errors;
    };
    let Some(pkg_layer) = js_layer_of(pkg_name) else {
        errors.push(format!(
            "Unknown JS workspace package '{pkg_name}' in {rel}"
        ));
        return errors;
    };

    for dep_section in ["dependencies", "devDependencies", "peerDependencies"] {
        let Some(deps) = manifest.get(dep_section).and_then(Value::as_object) else {
            continue;
        };
        for dep_name in deps.keys() {
            if dep_name.starts_with("@medcontour/") {
                match js_layer_of(dep_name) {
                    Some(dep_layer) if dep_layer >= pkg_layer => {
                        errors.push(format!(
                            "JS DAG violation: {pkg_name} (L{pkg_layer}) depends on {dep_name} (L{dep_layer})"
                        ));
                    }
                    None => {
                        errors.push(format!(
                            "Unknown workspace dependency '{dep_name}' in {pkg_name}"
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    errors
}

fn check_js_workspace_dag(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    for rel in JS_WORKSPACES {
        let path = root.join(rel);
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("failed reading {rel}: {e}"));
                continue;
            }
        };
        let manifest: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("failed parsing {rel}: {e}"));
                continue;
            }
        };
        errors.extend(validate_js_package_manifest(rel, &manifest));
    }
    errors
}

/// Converts a `PascalCase` Rust enum variant name into `snake_case`.
fn pascal_to_snake_case(ident: &str) -> String {
    let mut out = String::with_capacity(ident.len() + 4);
    for (idx, ch) in ident.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if idx > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_serde_rename(attr_body: &str) -> Option<String> {
    if !attr_body.contains("serde") {
        return None;
    }
    let idx = attr_body.find("rename")?;
    let after = &attr_body[idx + "rename".len()..];
    let trimmed = after.trim_start();
    let after_eq = trimmed.strip_prefix('=')?.trim_start();
    let inner = after_eq.strip_prefix('"')?;
    let end = inner.find('"')?;
    Some(inner[..end].to_string())
}

/// Extracts serialized `snake_case` / `#[serde(rename = "...")]` wire tags from a Rust `enum`.
pub fn parse_rust_enum_wire_tags(src: &str, enum_name: &str) -> Result<BTreeSet<String>, String> {
    let needle = format!("enum {enum_name}");
    let start_pos = src
        .find(&needle)
        .ok_or_else(|| format!("missing Rust enum {enum_name}"))?;
    let after_header = &src[start_pos + needle.len()..];
    let brace_offset = after_header
        .find('{')
        .ok_or_else(|| format!("missing body for Rust enum {enum_name}"))?;
    let body = &after_header.as_bytes()[brace_offset + 1..];

    let mut tags = BTreeSet::new();
    let mut i = 0usize;
    let n = body.len();
    let mut brace_depth = 1usize;
    let mut paren_depth = 0usize;
    let mut expecting_variant = true;
    let mut pending_rename: Option<String> = None;

    while i < n && brace_depth > 0 {
        let ch = body[i];
        if ch == b'"' {
            i += 1;
            while i < n {
                if body[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if body[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if ch == b'/' && i + 1 < n && body[i + 1] == b'/' {
            while i < n && body[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if ch == b'#' && i + 1 < n && body[i + 1] == b'[' && brace_depth == 1 && paren_depth == 0 {
            let attr_start = i + 2;
            let mut j = attr_start;
            let mut bdepth = 1usize;
            while j < n && bdepth > 0 {
                if body[j] == b'[' {
                    bdepth += 1;
                } else if body[j] == b']' {
                    bdepth -= 1;
                }
                j += 1;
            }
            let attr_str =
                std::str::from_utf8(&body[attr_start..j.saturating_sub(1)]).unwrap_or("");
            if let Some(renamed) = extract_serde_rename(attr_str) {
                pending_rename = Some(renamed);
            }
            i = j;
            continue;
        }
        if ch == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if ch == b'}' {
            brace_depth -= 1;
            i += 1;
            continue;
        }
        if ch == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if ch == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if brace_depth == 1 && paren_depth == 0 {
            if ch == b',' {
                expecting_variant = true;
                pending_rename = None;
                i += 1;
                continue;
            }
            if expecting_variant && (ch.is_ascii_alphabetic() || ch == b'_') {
                let start = i;
                while i < n && (body[i].is_ascii_alphanumeric() || body[i] == b'_') {
                    i += 1;
                }
                let ident = std::str::from_utf8(&body[start..i]).unwrap_or("");
                let wire = pending_rename
                    .take()
                    .unwrap_or_else(|| pascal_to_snake_case(ident));
                tags.insert(wire);
                expecting_variant = false;
                continue;
            }
        }
        i += 1;
    }

    Ok(tags)
}

/// Extracts discriminated `type: "..."` tags (or string literal members) from a TypeScript `export type`.
pub fn parse_ts_union_tags(
    src: &str,
    type_name: &str,
    tagged: bool,
) -> Result<BTreeSet<String>, String> {
    let needle = format!("export type {type_name}");
    let start_pos = src
        .find(&needle)
        .ok_or_else(|| format!("missing TS type {type_name}"))?;
    let after_name = &src[start_pos + needle.len()..];
    let eq_offset = after_name
        .find('=')
        .ok_or_else(|| format!("missing '=' for TS type {type_name}"))?;
    let body = &after_name.as_bytes()[eq_offset + 1..];

    let mut tags = BTreeSet::new();
    let mut i = 0usize;
    let n = body.len();
    let mut brace_depth = 0usize;

    while i < n {
        let ch = body[i];
        if ch == b';' && brace_depth == 0 {
            break;
        }
        if ch == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if ch == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if !tagged && brace_depth == 0 && ch == b'"' {
            let start = i + 1;
            i += 1;
            while i < n && body[i] != b'"' {
                i += 1;
            }
            let lit = std::str::from_utf8(&body[start..i]).unwrap_or("");
            if !lit.is_empty() {
                tags.insert(lit.to_string());
            }
            i += 1;
            continue;
        }
        if tagged && brace_depth == 1 && body[i..].starts_with(b"type:") {
            let prev_ok = i == 0 || !body[i - 1].is_ascii_alphanumeric() && body[i - 1] != b'_';
            if prev_ok {
                let mut j = i + "type:".len();
                while j < n && body[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n && body[j] == b'"' {
                    let start = j + 1;
                    j += 1;
                    while j < n && body[j] != b'"' {
                        j += 1;
                    }
                    let tag = std::str::from_utf8(&body[start..j]).unwrap_or("");
                    if !tag.is_empty() {
                        tags.insert(tag.to_string());
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        if ch == b'"' {
            i += 1;
            while i < n {
                if body[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if body[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }

    Ok(tags)
}

/// Compares two wire-tag sets and records drift errors for missing or unexpected tags.
pub fn compare_protocol_tag_sets(
    label: &str,
    rust_label: &str,
    rust_tags: &BTreeSet<String>,
    other_label: &str,
    other_tags: &BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    let missing_in_other: Vec<&str> = rust_tags
        .difference(other_tags)
        .map(String::as_str)
        .collect();
    let extra_in_other: Vec<&str> = other_tags
        .difference(rust_tags)
        .map(String::as_str)
        .collect();
    if !missing_in_other.is_empty() {
        errors.push(format!(
            "Protocol drift [{label}]: {other_label} missing tags from {rust_label}: {missing_in_other:?}"
        ));
    }
    if !extra_in_other.is_empty() {
        errors.push(format!(
            "Protocol drift [{label}]: {other_label} has extra tags not in {rust_label}: {extra_in_other:?}"
        ));
    }
}

const BANNED_LEGACY_IDENTS: &[&str] = &[
    "RepresentationKind",
    "CacheStatus",
    "ConversionEvent",
    "contour_to_voxel",
    "voxel_to_contour",
    "voxel_to_mesh",
    "contour_to_mesh",
];

const BOUNDARY_ONLY_IDENTS: &[&str] = &["VoxelMask", "ContourSet", "ContourPolygon"];

fn contains_ident(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for (idx, _) in src.match_indices(ident) {
        let left_ok = idx == 0 || !is_word(bytes[idx - 1]);
        let right = idx + ident.len();
        let right_ok = right >= bytes.len() || !is_word(bytes[right]);
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

/// Checks whether a source file violates SDF-primary canonical boundaries.
pub fn scan_sdf_boundary_file(rel: &str, src: &str) -> Vec<String> {
    if rel.starts_with("crates/xtask/src/") {
        return Vec::new();
    }
    let mut errors = Vec::new();
    for ident in BANNED_LEGACY_IDENTS {
        if contains_ident(src, ident) {
            errors.push(format!(
                "Removed legacy symbol '{ident}' is banned at {rel}"
            ));
        }
    }
    let is_boundary = rel.starts_with("crates/med-roi/") || rel.starts_with("crates/med-io/");
    if !is_boundary {
        for ident in BOUNDARY_ONLY_IDENTS {
            if contains_ident(src, ident) {
                errors.push(format!(
                    "Boundary DTO '{ident}' is quarantined to crates/med-roi and crates/med-io; banned at {rel}"
                ));
            }
        }
    }
    errors
}

fn collect_ext_recursive(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed reading directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed reading entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if !SKIP_DIRS.contains(&name) {
                collect_ext_recursive(&path, exts, out)?;
            }
        } else if let Some(ext) = path.extension().and_then(|s| s.to_str())
            && exts.contains(&ext)
        {
            out.push(path);
        }
    }
    Ok(())
}

fn check_sdf_boundary_isolation(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut files = Vec::new();

    if let Ok(entries) = fs::read_dir(root.join("crates")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Err(e) = collect_ext_recursive(&path.join("src"), &["rs"], &mut files) {
                    errors.push(e);
                }
                if let Err(e) = collect_ext_recursive(&path.join("tests"), &["rs"], &mut files) {
                    errors.push(e);
                }
            }
        }
    }
    if let Err(e) = collect_ext_recursive(
        &root.join("apps/desktop/src-tauri/src"),
        &["rs"],
        &mut files,
    ) {
        errors.push(e);
    }
    if let Err(e) = collect_ext_recursive(&root.join("apps/egui/src"), &["rs"], &mut files) {
        errors.push(e);
    }
    if let Ok(entries) = fs::read_dir(root.join("packages")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Err(e) = collect_ext_recursive(&path.join("src"), &["ts", "tsx"], &mut files)
            {
                errors.push(e);
            }
        }
    }
    if let Err(e) = collect_ext_recursive(&root.join("apps/editor/src"), &["ts", "tsx"], &mut files)
    {
        errors.push(e);
    }

    files.sort();
    for path in files {
        let rel = rel_posix(root, &path);
        match fs::read_to_string(&path) {
            Ok(src) => errors.extend(scan_sdf_boundary_file(&rel, &src)),
            Err(e) => errors.push(format!("failed reading {rel}: {e}")),
        }
    }
    errors
}

fn check_protocol_contracts(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();

    let read_pair = |rel: &str, errs: &mut Vec<String>| -> Option<String> {
        match fs::read_to_string(root.join(rel)) {
            Ok(s) => Some(s),
            Err(e) => {
                errs.push(format!("failed reading {rel}: {e}"));
                None
            }
        }
    };

    let Some(cmd_rs) = read_pair("crates/med-app/src/command.rs", &mut errors) else {
        return errors;
    };
    let Some(phantom_rs) = read_pair("crates/med-io/src/phantom.rs", &mut errors) else {
        return errors;
    };
    let Some(roi_types_rs) = read_pair("crates/med-roi/src/types.rs", &mut errors) else {
        return errors;
    };
    let Some(editor_ts) = read_pair("packages/med-protocol/src/editor.ts", &mut errors) else {
        return errors;
    };

    let checks = [
        (
            "EditCommand",
            "med-app::EditCommand",
            parse_rust_enum_wire_tags(&cmd_rs, "EditCommand"),
            "med-protocol::EditCommand",
            parse_ts_union_tags(&editor_ts, "EditCommand", true),
        ),
        (
            "PhantomKind",
            "med-io::PhantomKind",
            parse_rust_enum_wire_tags(&phantom_rs, "PhantomKind"),
            "med-protocol::PhantomKind",
            parse_ts_union_tags(&editor_ts, "PhantomKind", false),
        ),
        (
            "RoiKind",
            "med-roi::RoiKind",
            parse_rust_enum_wire_tags(&roi_types_rs, "RoiKind"),
            "med-protocol::RoiKind",
            parse_ts_union_tags(&editor_ts, "RoiKind", false),
        ),
        (
            "BooleanOp",
            "med-roi::BooleanOp",
            parse_rust_enum_wire_tags(&roi_types_rs, "BooleanOp"),
            "med-protocol::BooleanOp",
            parse_ts_union_tags(&editor_ts, "BooleanOp", false),
        ),
        (
            "RtRoiType",
            "med-roi::RtRoiType",
            parse_rust_enum_wire_tags(&roi_types_rs, "RtRoiType"),
            "med-protocol::RtRoiType",
            parse_ts_union_tags(&editor_ts, "RtRoiType", false),
        ),
    ];

    for (label, lhs_name, lhs_res, rhs_name, rhs_res) in checks {
        match (lhs_res, rhs_res) {
            (Ok(lhs), Ok(rhs)) => {
                compare_protocol_tag_sets(label, lhs_name, &lhs, rhs_name, &rhs, &mut errors);
            }
            (Err(e), _) | (_, Err(e)) => {
                errors.push(format!("Protocol contract parse error [{label}]: {e}"));
            }
        }
    }

    errors
}

/// Executes all architecture, JS workspace DAG, protocol contract, SDF boundary isolation, hygiene, markdown, and feature-map guardrails.
pub fn run(root: &Path) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    errors.extend(check_cargo_dag(root));
    errors.extend(check_js_workspace_dag(root));
    errors.extend(check_protocol_contracts(root));
    errors.extend(check_sdf_boundary_isolation(root));
    errors.extend(check_rust_hygiene(root));
    errors.extend(check_markdown_allowlist(root));
    errors.extend(check_feature_map(root));
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        compare_protocol_tag_sets, parse_rust_enum_wire_tags, parse_ts_union_tags,
        scan_rust_comments_and_allows, scan_sdf_boundary_file, validate_js_package_manifest,
    };

    #[test]
    fn scanner_allows_doc_comments_strings_chars_and_lifetimes() {
        let src = r##"
/// Doc comment
//! Module doc
fn demo<'a>(x: &'a str) -> char {
    let s = "not // a comment /* either */ #[allow(dead_code)]";
    let r = r#"raw // string"#;
    let q = '"';
    let slash = '/';
    let bs = '\\';
    let _ = (x, s, r, q, slash, bs);
    '"'
}
"##;
        let errs = scan_rust_comments_and_allows("test.rs", src);
        assert!(errs.is_empty(), "unexpected errors: {errs:?}");
    }

    #[test]
    fn scanner_rejects_comments_and_allows() {
        let src = "fn f() {\n// bad\n/* also bad */\n#[allow(unused)]\n#![allow(all)]\n}\n";
        let errs = scan_rust_comments_and_allows("bad.rs", src);
        assert_eq!(errs.len(), 4, "got errors: {errs:?}");
    }

    #[test]
    fn js_dag_rejects_upward_and_unknown_deps() {
        let bad_editor = json!({
            "name": "@medcontour/editor",
            "dependencies": {
                "@medcontour/vault-client": "*"
            }
        });
        let ed_errs = validate_js_package_manifest("apps/editor/package.json", &bad_editor);
        assert_eq!(ed_errs.len(), 1, "got errors: {ed_errs:?}");

        let bad_proto = json!({
            "name": "@medcontour/protocol",
            "dependencies": {
                "@medcontour/editor-engine": "*"
            }
        });
        let proto_errs =
            validate_js_package_manifest("packages/med-protocol/package.json", &bad_proto);
        assert_eq!(proto_errs.len(), 1, "got errors: {proto_errs:?}");
    }

    #[test]
    fn sdf_boundary_isolation_enforces_quarantine() {
        assert!(
            scan_sdf_boundary_file(
                "crates/med-roi/src/structure.rs",
                "pub fn f(_: &VoxelMask, _: &ContourSet) {}"
            )
            .is_empty()
        );
        assert!(
            scan_sdf_boundary_file(
                "crates/med-io/tests/io_roundtrip.rs",
                "use med_roi::ContourPolygon;"
            )
            .is_empty()
        );
        assert!(
            scan_sdf_boundary_file(
                "crates/med-app/src/session.rs",
                "let my_VoxelMask_helper = 1;"
            )
            .is_empty()
        );

        let app_errs = scan_sdf_boundary_file(
            "crates/med-app/src/session.rs",
            "use med_roi::{VoxelMask, ContourSet};",
        );
        assert_eq!(app_errs.len(), 2, "expected 2 errors: {app_errs:?}");

        let ui_errs = scan_sdf_boundary_file(
            "apps/editor/src/app/App.tsx",
            "type Kind = RepresentationKind;",
        );
        assert_eq!(ui_errs.len(), 1, "expected 1 error: {ui_errs:?}");

        let legacy_errs = scan_sdf_boundary_file(
            "crates/med-roi/src/types.rs",
            "pub fn voxel_to_mesh() {} pub struct CacheStatus;",
        );
        assert_eq!(legacy_errs.len(), 2, "expected 2 errors: {legacy_errs:?}");
    }

    #[test]
    fn protocol_contract_parsers_detect_drift() {
        let rust_src = r#"
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DemoMsg {
    Auth { token: String },
    #[serde(rename = "brush_2d")]
    Brush2D { radius: f64 },
    Ping,
}
"#;
        let ts_match = r#"
export type DemoMsg =
  | { type: "auth"; token: string }
  | { type: "brush_2d"; radius: number }
  | { type: "ping" };
"#;
        let ts_drift = r#"
export type DemoMsg =
  | { type: "auth"; token: string }
  | { type: "extra_cmd" };
"#;
        let rust_tags = parse_rust_enum_wire_tags(rust_src, "DemoMsg").unwrap_or_default();
        let ts_ok_tags = parse_ts_union_tags(ts_match, "DemoMsg", true).unwrap_or_default();
        let mut errs = Vec::new();
        compare_protocol_tag_sets("Demo", "rust", &rust_tags, "ts", &ts_ok_tags, &mut errs);
        assert!(errs.is_empty(), "unexpected errors: {errs:?}");

        let ts_bad_tags = parse_ts_union_tags(ts_drift, "DemoMsg", true).unwrap_or_default();
        compare_protocol_tag_sets("Demo", "rust", &rust_tags, "ts", &ts_bad_tags, &mut errs);
        assert_eq!(errs.len(), 2, "expected missing + extra drift: {errs:?}");
    }
}
