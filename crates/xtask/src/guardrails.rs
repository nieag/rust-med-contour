use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const LAYERS: &[(&str, u8)] = &[
    ("med-core", 0),
    ("med-cas", 0),
    ("med-roi", 1),
    ("med-io", 2),
    ("med-vault-types", 2),
    ("med-render", 3),
    ("med-vault", 3),
    ("med-app", 4),
    ("med-mcp", 5),
    ("med-wasm", 5),
    ("med-vault-server", 5),
    ("med-cli", 6),
];

const ALLOWED_MARKDOWN: &[&str] = &[
    "ARCHITECTURE.md",
    "AGENTS.md",
    "README.md",
    "docs/BACKEND_DESIGN.md",
];

const SKIP_DIRS: &[&str] = &["target", "node_modules", "artifacts", ".git", "wasm-pkg"];

fn layer_of(name: &str) -> Option<u8> {
    LAYERS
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
        if !rel.starts_with("crates/xtask/src/") {
            if src.contains("rusqlite") && !rel.starts_with("crates/med-vault/src/db/") {
                errors.push(format!(
                    "Direct rusqlite usage banned outside crates/med-vault/src/db/: {rel}"
                ));
            }
            if (src.contains("blobs/worm") || src.contains("blobs/hot"))
                && !rel.starts_with("crates/med-cas/src/")
            {
                errors.push(format!(
                    "Direct CAS tier path literal banned outside crates/med-cas/src/: {rel}"
                ));
            }
        }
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
                if let Some(cname) = crate_val.as_str()
                    && layer_of(cname).is_none()
                {
                    errors.push(format!(
                        "FEATURE_MAP.json '{fname}' references unknown crate: {cname}"
                    ));
                }
            }
        }
        if let Some(ui_files) = entry.get("ui_files").and_then(Value::as_array) {
            for ui_val in ui_files {
                if let Some(rel_file) = ui_val.as_str()
                    && !root.join(rel_file).exists()
                {
                    errors.push(format!(
                        "FEATURE_MAP.json '{fname}' references missing file: {rel_file}"
                    ));
                }
            }
        }
    }

    errors
}

/// Executes all architecture, hygiene, markdown, and feature-map guardrails.
pub fn run(root: &Path) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    errors.extend(check_cargo_dag(root));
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
    use super::scan_rust_comments_and_allows;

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
}
