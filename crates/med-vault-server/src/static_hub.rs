use std::fs;
use std::path::{Component, Path, PathBuf};

use axum::Json;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::ServerState;

enum HubLookup {
    File {
        bytes: Vec<u8>,
        content_type: &'static str,
        cache_control: &'static str,
    },
    NotFound,
    Forbidden,
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") | Some("map") => "application/json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn sanitize_relative_path(raw_path: &str) -> Option<PathBuf> {
    if raw_path.contains('\0') || raw_path.contains('\\') {
        return None;
    }
    let trimmed = raw_path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(PathBuf::new());
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".." || seg == "." {
                    return None;
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(clean)
}

fn lookup_hub_file(hub_dir: &Path, rel: &Path) -> HubLookup {
    let Ok(canon_root) = fs::canonicalize(hub_dir) else {
        return HubLookup::NotFound;
    };
    let is_root = rel.as_os_str().is_empty();
    let candidate = if is_root {
        hub_dir.join("index.html")
    } else {
        hub_dir.join(rel)
    };

    let (target, cache_control) = if candidate.is_file() {
        let is_immutable_asset = rel
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == "assets");
        let cc = if is_immutable_asset {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        (candidate, cc)
    } else if !is_root && rel.extension().is_some() {
        return HubLookup::NotFound;
    } else {
        (hub_dir.join("index.html"), "no-cache")
    };

    let Ok(canon_target) = fs::canonicalize(&target) else {
        return HubLookup::NotFound;
    };
    if !canon_target.starts_with(&canon_root) {
        return HubLookup::Forbidden;
    }
    let Ok(bytes) = fs::read(&canon_target) else {
        return HubLookup::NotFound;
    };
    HubLookup::File {
        bytes,
        content_type: content_type_for_path(&canon_target),
        cache_control,
    }
}

pub async fn serve_hub_fallback(State(state): State<ServerState>, req: Request) -> Response {
    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({ "error": "method not allowed" })),
        )
            .into_response();
    }

    let path = req.uri().path().to_string();
    if path == "/v1" || path.starts_with("/v1/") || path == "/healthz" {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }

    let Some(hub_dir) = state.hub_dir.clone() else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "hub UI not configured (pass --hub-dir or MED_VAULT_HUB_DIR)" })),
        )
            .into_response();
    };

    let Some(rel) = sanitize_relative_path(&path) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid request path" })),
        )
            .into_response();
    };

    let lookup = tokio::task::spawn_blocking(move || lookup_hub_file(&hub_dir, &rel))
        .await
        .unwrap_or(HubLookup::NotFound);

    match lookup {
        HubLookup::File {
            bytes,
            content_type,
            cache_control,
        } => {
            let body = if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(bytes)
            };
            let mut resp = Response::new(body);
            *resp.status_mut() = StatusCode::OK;
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(cache_control),
            );
            resp
        }
        HubLookup::Forbidden => (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "forbidden path" })),
        )
            .into_response(),
        HubLookup::NotFound => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "asset not found" })),
        )
            .into_response(),
    }
}
