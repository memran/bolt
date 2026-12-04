//! Convert Lua response tables into Axum responses.

use crate::session::SessionConfig;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use bolt_core::{BoltError, BoltMetrics};
use bolt_view::ViewEngine;
use mlua::{Lua, LuaSerdeExt, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Maximum size of a synchronous `Response:download`. Larger files should be
/// served by the static file layer or a streaming range endpoint.
const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;

pub fn json_error(_status: StatusCode, msg: &str) -> String {
    serde_json::json!({ "error": msg }).to_string()
}

pub fn session_cookie_header(name: &str, signed_value: &str, config: &SessionConfig) -> String {
    let max_age = config.lifetime_minutes.saturating_mul(60);
    let mut parts = vec![
        format!("{name}={signed_value}"),
        "Path=/".to_string(),
        format!("Max-Age={max_age}"),
        format!("SameSite={}", config.same_site),
    ];
    if config.http_only {
        parts.push("HttpOnly".to_string());
    }
    if config.secure {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

fn http_error(err: impl Into<anyhow::Error>) -> BoltError {
    BoltError::http(err)
}

fn resolve_download_path(root: &Path, path: &str) -> Option<PathBuf> {
    let rel = Path::new(path);
    if rel.is_absolute()
        || rel.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return None;
    }

    let storage = root.join("storage");
    let public = root.join("public");
    let mut candidates: Vec<(&Path, PathBuf)> = Vec::new();

    if let Ok(rest) = rel.strip_prefix("storage") {
        candidates.push((&storage, storage.join(rest)));
    }
    if let Ok(rest) = rel.strip_prefix("public") {
        candidates.push((&public, public.join(rest)));
    }
    candidates.push((&storage, storage.join(rel)));
    candidates.push((&public, public.join(rel)));

    for (allowed_root, candidate) in candidates {
        let Ok(allowed_root) = allowed_root.canonicalize() else {
            continue;
        };
        let Ok(candidate) = candidate.canonicalize() else {
            continue;
        };
        if !candidate.starts_with(&allowed_root) || !candidate.is_file() {
            continue;
        }
        let reserved = candidate
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| {
                let name = name.to_ascii_lowercase();
                name == "session.key"
                    || name.starts_with("sessions.sqlite")
                    || name == "db.sqlite"
                    || name.starts_with("db.sqlite-")
            })
            .unwrap_or(false);
        if !reserved {
            return Some(candidate);
        }
    }

    None
}

pub fn lua_value_to_response(
    lua: &Lua,
    view: &ViewEngine,
    download_root: &Path,
    metrics: Option<Arc<BoltMetrics>>,
    v: Value,
) -> Result<Response, BoltError> {
    let metrics = metrics.as_deref();
    let (status, body, ctype) = match v {
        Value::Table(ref t) => {
            let kind: Option<String> = t.get("bolt_kind").map_err(http_error)?;
            let st = t
                .get::<Option<u16>>("bolt_status")
                .map_err(http_error)?
                .map(StatusCode::from_u16)
                .transpose()
                .unwrap_or(None)
                .unwrap_or(StatusCode::OK);

            match kind.as_deref() {
                Some("text") => {
                    let body: String = t.get("body").map_err(http_error)?;
                    (st, body, "text/plain; charset=utf-8")
                }
                Some("html") => {
                    let body: String = t.get("body").map_err(http_error)?;
                    (st, body, "text/html; charset=utf-8")
                }
                Some("json") => {
                    let body_val: Value = t.get("body").map_err(http_error)?;
                    let decode_started = Instant::now();
                    let j: serde_json::Value = lua.from_value(body_val).map_err(http_error)?;
                    if let Some(metrics) = metrics {
                        metrics.add_json_decode_ns(decode_started.elapsed().as_nanos() as u64);
                    }
                    let encode_started = Instant::now();
                    let body = serde_json::to_string(&j).map_err(http_error)?;
                    if let Some(metrics) = metrics {
                        metrics.add_json_encode_ns(encode_started.elapsed().as_nanos() as u64);
                    }
                    (st, body, "application/json")
                }
                Some("view") => {
                    let name: String = t.get("template").map_err(http_error)?;
                    let data: Value = t.get("data").map_err(http_error)?;
                    let decode_started = Instant::now();
                    let data_j: serde_json::Value = lua.from_value(data).map_err(http_error)?;
                    if let Some(metrics) = metrics {
                        metrics.add_json_decode_ns(decode_started.elapsed().as_nanos() as u64);
                    }
                    let render_started = Instant::now();
                    let html = view.render_named(&name, data_j).map_err(BoltError::view)?;
                    if let Some(metrics) = metrics {
                        metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
                    }
                    (st, html, "text/html; charset=utf-8")
                }
                Some("redirect") => {
                    let loc: String = t.get("location").map_err(http_error)?;
                    let st = t
                        .get::<Option<u16>>("bolt_status")
                        .map_err(http_error)?
                        .unwrap_or(302);
                    let code = StatusCode::from_u16(st).unwrap_or(StatusCode::FOUND);
                    let res = Response::builder()
                        .status(code)
                        .header(
                            header::LOCATION,
                            HeaderValue::from_str(&loc).map_err(BoltError::http)?,
                        )
                        .body(axum::body::Body::empty())
                        .map_err(BoltError::http)?;
                    return Ok(res);
                }
                Some("download") => {
                    let path: String = t.get("body").map_err(http_error)?;
                    let resolved =
                        resolve_download_path(download_root, &path).ok_or_else(|| {
                            BoltError::http(anyhow::anyhow!("download target not found: {path}"))
                        })?;
                    let size = std::fs::metadata(&resolved)
                        .map_err(|e| BoltError::io(anyhow::Error::new(e)))?
                        .len();
                    if size > MAX_DOWNLOAD_BYTES {
                        return Err(BoltError::http(anyhow::anyhow!(
                            "download target too large: {path}"
                        )));
                    }
                    let bytes = std::fs::read(&resolved)
                        .map_err(|e| BoltError::io(anyhow::Error::new(e)))?;
                    let filename = resolved
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("download");
                    let res = Response::builder()
                        .status(st)
                        .header(header::CONTENT_TYPE, "application/octet-stream")
                        .header(
                            header::CONTENT_DISPOSITION,
                            HeaderValue::from_str(&format!(r#"attachment; filename="{filename}""#))
                                .map_err(BoltError::http)?,
                        )
                        .body(axum::body::Body::from(bytes))
                        .map_err(BoltError::http)?;
                    return Ok(res);
                }
                _ => {
                    return Err(BoltError::http(anyhow::anyhow!(
                        "invalid response from Lua"
                    )));
                }
            }
        }
        Value::Nil => (
            StatusCode::NO_CONTENT,
            String::new(),
            "text/plain; charset=utf-8",
        ),
        _ => return Err(BoltError::http(anyhow::anyhow!("unexpected Lua return"))),
    };

    let res = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, ctype)
        .body(axum::body::Body::from(body))
        .map_err(BoltError::http)?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::resolve_download_path;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("bolt-download-{stamp}-{}", std::process::id()))
    }

    #[test]
    fn download_paths_are_confined_to_storage_and_public() {
        let root = temp_root();
        fs::create_dir_all(root.join("storage")).expect("create storage");
        fs::create_dir_all(root.join("public")).expect("create public");
        fs::write(root.join("storage/stored.txt"), "stored").expect("write storage file");
        fs::write(root.join("storage/session.key"), "secret").expect("write session key");
        fs::write(root.join("storage/sessions.sqlite"), "sessions").expect("write sessions");
        fs::write(root.join("storage/db.sqlite"), "database").expect("write database");
        fs::write(root.join("public/public.txt"), "public").expect("write public file");
        fs::write(root.join(".env"), "SECRET=1").expect("write secret");

        let stored =
            fs::canonicalize(root.join("storage/stored.txt")).expect("canonical storage file");
        assert_eq!(
            resolve_download_path(&root, "stored.txt"),
            Some(stored.clone())
        );
        assert_eq!(
            resolve_download_path(&root, "storage/stored.txt"),
            Some(stored)
        );
        assert!(resolve_download_path(&root, ".env").is_none());
        assert!(resolve_download_path(&root, "session.key").is_none());
        assert!(resolve_download_path(&root, "sessions.sqlite").is_none());
        assert!(resolve_download_path(&root, "db.sqlite").is_none());
        assert!(resolve_download_path(&root, "../secret.txt").is_none());
        assert!(resolve_download_path(&root, "/etc/passwd").is_none());

        let _ = fs::remove_dir_all(root);
    }
}
