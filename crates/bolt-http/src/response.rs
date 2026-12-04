//! Convert Lua response tables into Axum responses.

use crate::session::SessionConfig;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use bolt_core::{BoltError, BoltMetrics};
use bolt_view::ViewEngine;
use mlua::{Lua, LuaSerdeExt, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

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

fn resolve_download_path(path: &str) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(path),
        if path.starts_with("storage/") || path.starts_with("storage\\") {
            PathBuf::from(path)
        } else {
            Path::new("storage").join(path)
        },
        if path.starts_with("public/") || path.starts_with("public\\") {
            PathBuf::from(path)
        } else {
            Path::new("public").join(path)
        },
    ];

    candidates.into_iter().find(|candidate| candidate.is_file())
}

pub fn lua_value_to_response(
    lua: &Lua,
    view: &ViewEngine,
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
                    let resolved = resolve_download_path(&path).ok_or_else(|| {
                        BoltError::http(anyhow::anyhow!("download target not found: {path}"))
                    })?;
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
