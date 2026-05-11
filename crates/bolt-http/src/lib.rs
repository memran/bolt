//! Axum server, static files, and Lua request dispatch.

mod response;
mod session;

use crate::session::SessionContext;
use axum::extract::OriginalUri;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use bolt_core::{AppConfig, BoltError};
use bolt_db::DbPool;
use bolt_lua::{run_handler_chain, LuaRuntime, LuaRuntimePool, RouteMethod};
use bolt_view::ViewEngine;
use mlua::{Function, Lua, LuaSerdeExt, String as LuaString, Table, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub root: PathBuf,
    pub lua: Arc<LuaRuntimePool>,
    pub view: Arc<ViewEngine>,
    pub db: Option<Arc<DbPool>>,
    pub dev: bool,
}

pub async fn run_from_cwd(dev: bool) -> Result<(), BoltError> {
    let cwd = std::env::current_dir()
        .map_err(|e| BoltError::io(e).with_context("read current working directory"))?;
    run_project(cwd, dev).await
}

pub async fn run_project(root: PathBuf, dev: bool) -> Result<(), BoltError> {
    let _ = dotenvy::dotenv();
    let cfg_path = root.join("bolt.toml");
    let config = AppConfig::load_from_path(&cfg_path)
        .map_err(|e| e.with_context(format!("load {}", cfg_path.display())))?;
    let config = Arc::new(config);
    let dev = dev || config.app.env.eq_ignore_ascii_case("dev");

    let views_dir = root.join(&config.views.path);
    let static_dir = root.join(&config.static_files.dir);
    let static_prefix = config.static_files.prefix.clone();

    let view = Arc::new(
        ViewEngine::new(
            &views_dir,
            format!("{}/", static_prefix.trim_end_matches('/')),
        )
        .map_err(|e| {
            BoltError::view(e).with_context(format!("load views from {}", views_dir.display()))
        })?,
    );

    let db = DbPool::try_connect(config.as_ref()).await;

    let pool_size = config.server.workers.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    });
    let lua_pool = LuaRuntimePool::new(pool_size, root.clone(), view.clone(), db.clone())
        .map_err(|e| BoltError::lua(e).with_context("initialize Lua runtime pool"))?;
    lua_pool
        .bootstrap(&root.join("app").join("app.lua"))
        .map_err(|e| BoltError::lua(e).with_context("load app/app.lua"))?;

    let port = lua_pool.read_serve_port().unwrap_or(config.server.port);
    let host = config.server.host.clone();

    let state = AppState {
        config,
        root,
        lua: Arc::new(lua_pool),
        view,
        db,
        dev,
    };

    let app = build_router(state.clone(), static_dir, static_prefix);

    let addr: SocketAddr = format!("{host}:{port}").parse().map_err(|e| {
        BoltError::io(e).with_context(format!("invalid listen address {host}:{port}"))
    })?;
    tracing::info!("Bolt listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| BoltError::io(e).with_context("bind server socket"))?;
    axum::serve(listener, app)
        .await
        .map_err(|e| BoltError::io(e).with_context("serve HTTP app"))?;
    Ok(())
}

fn build_router(state: AppState, static_dir: PathBuf, static_prefix: String) -> Router {
    let nest_path = static_prefix.trim_end_matches('/').to_string();
    let static_router = Router::new().nest_service(nest_path.as_str(), ServeDir::new(static_dir));

    let api = Router::new()
        .fallback(axum::routing::any(handler_dispatch))
        .with_state(state);

    let router = static_router.merge(api).layer(TraceLayer::new_for_http());
    router
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("x-frame-options"),
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("permissions-policy"),
            HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            HeaderName::from_static("cross-origin-resource-policy"),
            HeaderValue::from_static("same-origin"),
        ))
}

async fn handler_dispatch(
    axum::extract::State(state): axum::extract::State<AppState>,
    method: Method,
    OriginalUri(original): OriginalUri,
    headers: HeaderMap,
    body: axum::body::Body,
) -> axum::response::Response {
    let rm = match method.clone() {
        Method::GET => RouteMethod::Get,
        Method::POST => RouteMethod::Post,
        Method::PUT => RouteMethod::Put,
        Method::DELETE => RouteMethod::Delete,
        _ => {
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::CONTENT_TYPE, "application/json")],
                response::json_error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
            )
                .into_response();
        }
    };

    let wants_html = accepts_html(&headers);
    match dispatch_request(&state, method, rm, original, headers, body, wants_html).await {
        Ok(resp) => resp,
        Err(err) => error_response(err, state.dev, wants_html),
    }
}

async fn dispatch_request(
    state: &AppState,
    method: Method,
    rm: RouteMethod,
    original: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Body,
    wants_html: bool,
) -> Result<axum::response::Response, DispatchError> {
    let path = original.path().to_string();
    let method_label = method.as_str().to_string();
    let runtime = state.lua.next();

    let Some((handler_idx, params)) = runtime.routes.match_route(rm, &path) else {
        return handle_not_found(
            state,
            runtime,
            &method_label,
            &path,
            original.query(),
            headers,
            wants_html,
        )
        .await;
    };

    let route_ctx = route_context(&runtime, handler_idx, method_label.as_str(), &path);

    let session_cfg = {
        let lock = runtime.lua.lock().map_err(|e| {
            DispatchError::new(
                BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
                method_label.clone(),
                path.clone(),
                Some(route_ctx.clone()),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        })?;
        crate::session::read_session_config(&lock).map_err(|e| {
            DispatchError::new(
                BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
                method_label.clone(),
                path.clone(),
                Some(route_ctx.clone()),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        })?
    };
    let session_store = crate::session::SessionStore::new(state.root.join(&session_cfg.path));
    let request_cookie = request_cookie_value(&headers, &session_cfg.cookie_name);
    let mut session_ctx = session_store
        .load_or_create(request_cookie.as_deref())
        .map_err(|e| {
            DispatchError::new(
                BoltError::http(e).with_context(route_ctx.clone()),
                method_label.clone(),
                path.clone(),
                Some(route_ctx.clone()),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        })?;

    let body_bytes = match axum::body::to_bytes(body, 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return Err(DispatchError::new(
                BoltError::http(anyhow::anyhow!("invalid request body"))
                    .with_context(route_ctx.clone()),
                method_label,
                path,
                Some(route_ctx),
                StatusCode::INTERNAL_SERVER_ERROR,
            ));
        }
    };
    let body_str = String::from_utf8_lossy(&body_bytes).to_string();

    let query = parse_query(original.query().unwrap_or(""));

    let mut headers_map = serde_json::Map::new();
    for (k, v) in headers.iter() {
        if let Ok(s) = v.to_str() {
            headers_map.insert(
                k.as_str().to_string(),
                serde_json::Value::String(s.to_string()),
            );
        }
    }

    let params_map: serde_json::Map<String, serde_json::Value> = params
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();

    let lock = runtime.lua.lock().map_err(|e| {
        DispatchError::new(
            BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    crate::session::install_session_state(&lock, &session_ctx).map_err(|e| {
        DispatchError::new(
            BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    let req = build_req_table(
        &lock,
        method_label.as_str(),
        &path,
        original.query().unwrap_or(""),
        params_map,
        query,
        headers_map,
        body_str,
        &body_bytes,
    )
    .map_err(|e| {
        DispatchError::new(
            BoltError::lua(e).with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    let out = run_handler_chain(&lock, req, handler_idx).map_err(|e| {
        DispatchError::new(
            BoltError::lua(e).with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    let session_after = crate::session::read_session_state(&lock).map_err(|e| {
        DispatchError::new(
            BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    let mut response = response::lua_value_to_response(&lock, &state.view, out).map_err(|e| {
        DispatchError::new(
            e.with_context(route_ctx.clone()),
            method_label.clone(),
            path.clone(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;
    drop(lock);

    if let Some(session) = session_after {
        if session.dirty {
            session_store.persist(&session).map_err(|e| {
                DispatchError::new(
                    BoltError::http(e).with_context("persist session"),
                    method_label.clone(),
                    path.clone(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            let signed = session_store.sign_cookie(&session.id).map_err(|e| {
                DispatchError::new(
                    BoltError::http(e).with_context("sign session cookie"),
                    method_label.clone(),
                    path.clone(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            let cookie = response::session_cookie_header(
                &session_cfg.cookie_name,
                &signed,
                session_cfg.ttl_days,
            );
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            session_ctx = SessionContext {
                dirty: false,
                ..session
            };
        } else {
            session_ctx = session;
        }
    }

    if let Ok(lock) = runtime.lua.lock() {
        let _ = crate::session::install_session_state(&lock, &session_ctx);
    }

    Ok(response)
}

fn route_context(runtime: &LuaRuntime, handler_idx: usize, method: &str, path: &str) -> String {
    let route = runtime
        .routes
        .list()
        .into_iter()
        .find(|route| route.handler_index == handler_idx);
    match route {
        Some(route) => format!(
            "while executing route {method} {path} ({})",
            route.name.as_deref().unwrap_or(route.source.as_str())
        ),
        None => format!("while executing route {method} {path}"),
    }
}

async fn handle_not_found(
    state: &AppState,
    runtime: Arc<LuaRuntime>,
    method: &str,
    path: &str,
    query: Option<&str>,
    headers: HeaderMap,
    wants_html: bool,
) -> Result<axum::response::Response, DispatchError> {
    let query_raw = query.unwrap_or("");
    let query_map = parse_query(query_raw);
    let params_map = serde_json::Map::new();

    let mut headers_map = serde_json::Map::new();
    for (k, v) in headers.iter() {
        if let Ok(s) = v.to_str() {
            headers_map.insert(
                k.as_str().to_string(),
                serde_json::Value::String(s.to_string()),
            );
        }
    }

    let route_ctx = format!("while resolving not found route {method} {path}");
    let lock = runtime.lua.lock().map_err(|e| {
        DispatchError::new(
            BoltError::lua(anyhow::anyhow!(e.to_string())).with_context(route_ctx.clone()),
            method.to_string(),
            path.to_string(),
            Some(route_ctx.clone()),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
    })?;

    if let Ok(bolt) = lock.globals().get::<Table>("_bolt") {
        if let Ok(handler) = bolt.get::<Function>("not_found") {
            let req = build_req_table(
                &lock,
                method,
                path,
                query_raw,
                params_map.clone(),
                query_map.clone(),
                headers_map.clone(),
                String::new(),
                &[],
            )
            .map_err(|e| {
                DispatchError::new(
                    BoltError::lua(e).with_context(route_ctx.clone()),
                    method.to_string(),
                    path.to_string(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            let out = handler.call::<Value>(req).map_err(|e| {
                DispatchError::new(
                    BoltError::lua(anyhow::Error::new(e)).with_context(route_ctx.clone()),
                    method.to_string(),
                    path.to_string(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            if !matches!(out, Value::Nil) {
                return response::lua_value_to_response(&lock, &state.view, out).map_err(|e| {
                    DispatchError::new(
                        e.with_context(route_ctx.clone()),
                        method.to_string(),
                        path.to_string(),
                        Some(route_ctx.clone()),
                        StatusCode::INTERNAL_SERVER_ERROR,
                    )
                });
            }
        }
    }

    if wants_html {
        let data = serde_json::json!({
            "method": method,
            "path": path,
            "status": 404,
            "title": "Not Found",
            "message": "The requested route could not be found.",
        });

        if let Ok(html) = state.view.render_named("errors/404.html", data.clone()) {
            return Ok((
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                html,
            )
                .into_response());
        }

        return Ok((
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            render_not_found_page(method, path),
        )
            .into_response());
    }

    Ok((
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "application/json")],
        response::json_error(StatusCode::NOT_FOUND, "not found"),
    )
        .into_response())
}

#[derive(Debug)]
struct DispatchError {
    error: BoltError,
    method: String,
    path: String,
    route: Option<String>,
    status: StatusCode,
}

impl DispatchError {
    fn new(
        error: BoltError,
        method: String,
        path: String,
        route: Option<String>,
        status: StatusCode,
    ) -> Self {
        Self {
            error,
            method,
            path,
            route,
            status,
        }
    }
}

fn error_response(err: DispatchError, dev: bool, wants_html: bool) -> axum::response::Response {
    let report = err.error.report();
    tracing::error!(target = "bolt.http", error = %report, "request failed");
    if dev {
        if wants_html {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                render_dev_error_page(
                    &report,
                    &err.method,
                    &err.path,
                    err.route.as_deref(),
                    err.status,
                ),
            )
                .into_response()
        } else {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                report,
            )
                .into_response()
        }
    } else {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json")],
            response::json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error"),
        )
            .into_response()
    }
}

fn accepts_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|accept| {
            accept.contains("text/html") || accept.contains("*/*") || accept.trim().is_empty()
        })
        .unwrap_or(true)
}

fn render_dev_error_page(
    report: &str,
    method: &str,
    path: &str,
    route: Option<&str>,
    status: StatusCode,
) -> String {
    let escaped = html_escape(report);
    let route_text = route.unwrap_or("unknown route");
    let route_escaped = html_escape(route_text);
    let method_escaped = html_escape(method);
    let path_escaped = html_escape(path);
    let status_escaped = html_escape(&format!("{status}"));
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Bolt Error</title>
  <style>
    :root {{
      color-scheme: dark;
      --bg: #0b1020;
      --panel: rgba(15, 23, 42, 0.92);
      --border: rgba(148, 163, 184, 0.18);
      --text: #e2e8f0;
      --muted: #94a3b8;
      --accent: #f97316;
      --shadow: 0 30px 80px rgba(0, 0, 0, 0.4);
    }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0;
      min-height: 100vh;
      font-family: Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      color: var(--text);
      background:
        radial-gradient(circle at top left, rgba(249, 115, 22, 0.18), transparent 35%),
        radial-gradient(circle at bottom right, rgba(59, 130, 246, 0.15), transparent 30%),
        var(--bg);
      display: grid;
      place-items: center;
      padding: 32px;
    }}
    .card {{
      width: min(960px, 100%);
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 24px;
      box-shadow: var(--shadow);
      overflow: hidden;
    }}
    .hero {{
      padding: 32px 32px 16px;
      border-bottom: 1px solid var(--border);
    }}
    .eyebrow {{
      display: inline-flex;
      gap: 8px;
      align-items: center;
      color: var(--accent);
      text-transform: uppercase;
      letter-spacing: 0.18em;
      font-size: 12px;
      font-weight: 700;
    }}
    h1 {{
      margin: 12px 0 8px;
      font-size: clamp(28px, 4vw, 44px);
      line-height: 1.05;
    }}
    .subtitle {{
      margin: 0;
      color: var(--muted);
      font-size: 15px;
    }}
    .meta {{
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
      gap: 12px;
      padding: 0 32px 24px;
    }}
    .meta .item {{
      padding: 14px 16px;
      border: 1px solid var(--border);
      border-radius: 16px;
      background: rgba(15, 23, 42, 0.6);
    }}
    .label {{
      display: block;
      margin-bottom: 6px;
      color: var(--muted);
      font-size: 12px;
      text-transform: uppercase;
      letter-spacing: 0.12em;
    }}
    .value {{
      font-size: 14px;
      line-height: 1.5;
      word-break: break-word;
    }}
    pre {{
      margin: 0;
      padding: 28px 32px 32px;
      overflow-x: auto;
      white-space: pre-wrap;
      word-break: break-word;
      font-size: 14px;
      line-height: 1.65;
    }}
  </style>
</head>
<body>
  <main class="card">
    <section class="hero">
      <div class="eyebrow">Bolt Dev Error</div>
      <h1>Something broke while handling the request.</h1>
      <p class="subtitle">The full error report is shown below for debugging.</p>
    </section>
    <section class="meta">
      <div class="item">
        <span class="label">Route</span>
        <div class="value">{route_escaped}</div>
      </div>
      <div class="item">
        <span class="label">Method</span>
        <div class="value">{method_escaped}</div>
      </div>
      <div class="item">
        <span class="label">Path</span>
        <div class="value">{path_escaped}</div>
      </div>
      <div class="item">
        <span class="label">Status</span>
        <div class="value">{status_escaped}</div>
      </div>
    </section>
    <pre>{escaped}</pre>
  </main>
</body>
</html>"#
    )
}

fn render_not_found_page(method: &str, path: &str) -> String {
    let method_escaped = html_escape(method);
    let path_escaped = html_escape(path);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Not Found</title>
  <style>
    :root {{
      color-scheme: dark;
      --bg: #09090b;
      --panel: rgba(24, 24, 27, 0.92);
      --border: rgba(255, 255, 255, 0.1);
      --text: #fafafa;
      --muted: #a1a1aa;
      --accent: #38bdf8;
      --shadow: 0 30px 80px rgba(0, 0, 0, 0.45);
    }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0;
      min-height: 100vh;
      font-family: Inter, ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      color: var(--text);
      background:
        radial-gradient(circle at top right, rgba(56, 189, 248, 0.18), transparent 30%),
        radial-gradient(circle at bottom left, rgba(244, 114, 182, 0.1), transparent 25%),
        var(--bg);
      display: grid;
      place-items: center;
      padding: 32px;
    }}
    .card {{
      width: min(880px, 100%);
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 24px;
      box-shadow: var(--shadow);
      overflow: hidden;
    }}
    .hero {{
      padding: 32px;
      border-bottom: 1px solid var(--border);
    }}
    .eyebrow {{
      display: inline-flex;
      gap: 8px;
      align-items: center;
      color: var(--accent);
      text-transform: uppercase;
      letter-spacing: 0.18em;
      font-size: 12px;
      font-weight: 700;
    }}
    h1 {{
      margin: 12px 0 8px;
      font-size: clamp(28px, 4vw, 44px);
      line-height: 1.05;
    }}
    .subtitle {{
      margin: 0;
      color: var(--muted);
      font-size: 15px;
    }}
    .meta {{
      display: grid;
      grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
      gap: 12px;
      padding: 0 32px 32px;
    }}
    .item {{
      padding: 14px 16px;
      border: 1px solid var(--border);
      border-radius: 16px;
      background: rgba(39, 39, 42, 0.55);
    }}
    .label {{
      display: block;
      margin-bottom: 6px;
      color: var(--muted);
      font-size: 12px;
      text-transform: uppercase;
      letter-spacing: 0.12em;
    }}
    .value {{
      font-size: 14px;
      line-height: 1.5;
      word-break: break-word;
    }}
  </style>
</head>
<body>
  <main class="card">
    <section class="hero">
      <div class="eyebrow">Bolt 404</div>
      <h1>Page not found.</h1>
      <p class="subtitle">The route you requested does not exist.</p>
    </section>
    <section class="meta">
      <div class="item">
        <span class="label">Method</span>
        <div class="value">{method_escaped}</div>
      </div>
      <div class="item">
        <span class="label">Path</span>
        <div class="value">{path_escaped}</div>
      </div>
    </section>
  </main>
</body>
</html>"#
    )
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn parse_query(q: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    if q.is_empty() {
        return out;
    }
    for pair in q.split('&') {
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or("").to_string();
        let v = it.next().unwrap_or("").to_string();
        if k.is_empty() {
            continue;
        }
        out.insert(k, serde_json::Value::String(v));
    }
    out
}

fn request_cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())?;

    for part in raw.split(';') {
        let piece = part.trim();
        let Some((cookie_name, cookie_value)) = piece.split_once('=') else {
            continue;
        };
        if cookie_name.trim() == name {
            return Some(cookie_value.trim().to_string());
        }
    }

    None
}

#[derive(Clone, Debug)]
struct MultipartFile {
    name: String,
    filename: String,
    content_type: Option<String>,
    body: Vec<u8>,
}

fn parse_content_disposition(value: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut filename = None;

    for part in value.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("name=") {
            name = Some(rest.trim_matches('"').to_string());
        } else if let Some(rest) = part.strip_prefix("filename=") {
            filename = Some(rest.trim_matches('"').to_string());
        }
    }

    (name, filename)
}

fn boundary_from_content_type(content_type: Option<&str>) -> Option<String> {
    let content_type = content_type?;
    for part in content_type.split(';') {
        let part = part.trim();
        if let Some(boundary) = part.strip_prefix("boundary=") {
            return Some(boundary.trim_matches('"').to_string());
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start >= haystack.len() {
        return None;
    }
    haystack[start..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|idx| idx + start)
}

fn parse_multipart_form(
    body: &[u8],
    content_type: Option<&str>,
) -> (
    serde_json::Map<String, serde_json::Value>,
    HashMap<String, MultipartFile>,
) {
    let mut fields = serde_json::Map::new();
    let mut files = HashMap::new();
    let Some(boundary) = boundary_from_content_type(content_type) else {
        return (fields, files);
    };

    let start_marker = format!("--{boundary}");
    let start_marker_bytes = start_marker.as_bytes();
    let part_marker = format!("\r\n--{boundary}");
    let part_marker_bytes = part_marker.as_bytes();

    let Some(mut cursor) = find_subslice(body, start_marker_bytes, 0) else {
        return (fields, files);
    };
    cursor += start_marker_bytes.len();

    if body.get(cursor..cursor + 2) == Some(b"--") {
        return (fields, files);
    }

    if body.get(cursor..cursor + 2) == Some(b"\r\n") {
        cursor += 2;
    }

    loop {
        if cursor >= body.len() {
            break;
        }

        if body.get(cursor..cursor + 2) == Some(b"--") {
            break;
        }

        let Some(headers_end) = find_subslice(body, b"\r\n\r\n", cursor) else {
            break;
        };
        let headers_bytes = &body[cursor..headers_end];
        let content_start = headers_end + 4;

        let next_part = find_subslice(body, part_marker_bytes, content_start);
        let (content_end, next_cursor) = match next_part {
            Some(idx) => {
                let mut cursor = idx + part_marker_bytes.len();
                let is_final = body.get(cursor..cursor + 2) == Some(b"--");
                if is_final {
                    cursor += 2;
                }
                if body.get(cursor..cursor + 2) == Some(b"\r\n") {
                    cursor += 2;
                }
                (idx, cursor)
            }
            None => (body.len(), body.len()),
        };

        let content = &body[content_start..content_end];

        let mut name = None;
        let mut filename = None;
        let mut content_type = None;

        if let Ok(headers_text) = std::str::from_utf8(headers_bytes) {
            for line in headers_text.split("\r\n") {
                let Some((header_name, header_value)) = line.split_once(':') else {
                    continue;
                };
                let header_name = header_name.trim().to_ascii_lowercase();
                let header_value = header_value.trim();
                match header_name.as_str() {
                    "content-disposition" => {
                        let (parsed_name, parsed_filename) =
                            parse_content_disposition(header_value);
                        name = parsed_name;
                        filename = parsed_filename;
                    }
                    "content-type" => {
                        content_type = Some(header_value.to_string());
                    }
                    _ => {}
                }
            }
        }

        let Some(field_name) = name else {
            cursor = next_cursor;
            continue;
        };

        if let Some(filename) = filename {
            files.insert(
                field_name.clone(),
                MultipartFile {
                    name: field_name,
                    filename,
                    content_type,
                    body: content.to_vec(),
                },
            );
        } else {
            let text = String::from_utf8(content.to_vec())
                .unwrap_or_else(|_| String::from_utf8_lossy(content).to_string());
            fields.insert(field_name, serde_json::Value::String(text));
        }

        if next_cursor >= body.len() {
            break;
        }
        cursor = next_cursor;
    }

    (fields, files)
}

fn header_value_case_insensitive(
    headers: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Option<String> {
    headers
        .get(name)
        .or_else(|| {
            headers
                .keys()
                .find(|k| k.eq_ignore_ascii_case(name))
                .and_then(|k| headers.get(k))
        })
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn multipart_file_to_lua(lua: &Lua, file: &MultipartFile) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("name", file.name.clone())?;
    t.set("filename", file.filename.clone())?;
    if let Some(content_type) = &file.content_type {
        t.set("content_type", content_type.clone())?;
    } else {
        t.set("content_type", Value::Nil)?;
    }
    t.set("body", lua.create_string(&file.body)?)?;
    t.set("size", file.body.len())?;
    Ok(t)
}

fn strip_method_self(args: mlua::MultiValue) -> Vec<Value> {
    let mut vals: Vec<Value> = args.into_iter().collect();
    while matches!(vals.first(), Some(Value::Table(_))) {
        vals.remove(0);
    }
    vals
}

#[allow(clippy::too_many_arguments)]
fn build_req_table(
    lua: &Lua,
    method: &str,
    path: &str,
    query_raw: &str,
    params: serde_json::Map<String, serde_json::Value>,
    query: serde_json::Map<String, serde_json::Value>,
    headers: serde_json::Map<String, serde_json::Value>,
    body: String,
    raw_body: &[u8],
) -> mlua::Result<Value> {
    ensure_string_callable(lua)?;

    let method = method.to_string();
    let path = path.to_string();
    let query_raw = query_raw.to_string();
    let path_for_url = path.clone();
    let content_type = header_value_case_insensitive(&headers, "content-type");
    let (multipart_fields, multipart_files) =
        parse_multipart_form(raw_body, content_type.as_deref());
    let t = lua.create_table()?;
    t.set("method", method.clone())?;
    t.set("path", path.clone())?;
    t.set("params", lua.to_value(&params)?)?;
    let query_value = lua.to_value(&query)?;
    if let Value::Table(query_tbl) = &query_value {
        let query_map = query.clone();
        let query_call = lua.create_function(move |lua, args: mlua::MultiValue| {
            let mut args: Vec<Value> = args.into_iter().collect();
            while matches!(args.first(), Some(Value::Table(_))) {
                args.remove(0);
            }
            let name_v = args
                .first()
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("query requires name".into()))?;
            let name: String = lua.from_value(name_v)?;
            match query_map.get(&name).cloned() {
                Some(serde_json::Value::String(s)) => Ok(Value::String(lua.create_string(&s)?)),
                Some(other) => lua.to_value(&other),
                None => Ok(Value::Nil),
            }
        })?;
        let mt = lua.create_table()?;
        mt.set("__call", query_call)?;
        query_tbl.set_metatable(Some(mt));
    }
    t.set("query", query_value)?;
    t.set("headers", lua.to_value(&headers)?)?;
    t.set("body", body.clone())?;
    let params_for_param = params.clone();
    t.set(
        "param",
        lua.create_function(move |lua, (_req, name): (Table, String)| {
            match params_for_param.get(&name).cloned() {
                Some(serde_json::Value::String(s)) => Ok(Value::String(lua.create_string(&s)?)),
                Some(other) => lua.to_value(&other),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let params_for_input = params.clone();
    let query_for_input = query.clone();
    let multipart_fields_for_input = multipart_fields.clone();
    let body_for_input = body.clone();
    t.set(
        "input",
        lua.create_function(move |lua, (_req, name): (Table, String)| {
            if let Some(value) = params_for_input.get(&name).cloned() {
                return match value {
                    serde_json::Value::String(s) => Ok(Value::String(lua.create_string(&s)?)),
                    other => lua.to_value(&other),
                };
            }

            if let Some(value) = query_for_input.get(&name).cloned() {
                return match value {
                    serde_json::Value::String(s) => Ok(Value::String(lua.create_string(&s)?)),
                    other => lua.to_value(&other),
                };
            }

            if let Some(value) = multipart_fields_for_input.get(&name).cloned() {
                return match value {
                    serde_json::Value::String(s) => Ok(Value::String(lua.create_string(&s)?)),
                    other => lua.to_value(&other),
                };
            }

            if let Ok(serde_json::Value::Object(obj)) =
                serde_json::from_str::<serde_json::Value>(&body_for_input)
            {
                if let Some(value) = obj.get(&name).cloned() {
                    return lua.to_value(&value);
                }
            }

            Ok(Value::Nil)
        })?,
    )?;

    let multipart_files_for_file = multipart_files.clone();
    t.set(
        "file",
        lua.create_function(move |lua, args: mlua::MultiValue| {
            let args = strip_method_self(args);
            let name_v = args
                .first()
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("file requires name".into()))?;
            let name: String = lua.from_value(name_v)?;
            match multipart_files_for_file.get(&name) {
                Some(file) => Ok(Value::Table(multipart_file_to_lua(lua, file)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    t.set(
        "url",
        lua.create_function(move |_, (_req,): (Table,)| {
            if query_raw.is_empty() {
                Ok(path_for_url.clone())
            } else {
                Ok(format!("{path_for_url}?{query_raw}"))
            }
        })?,
    )?;

    let headers_for_ip = headers.clone();
    t.set(
        "ip",
        lua.create_function(move |_, (_req,): (Table,)| {
            let ip = headers_for_ip
                .get("x-forwarded-for")
                .or_else(|| headers_for_ip.get("X-Forwarded-For"))
                .or_else(|| headers_for_ip.get("x-real-ip"))
                .or_else(|| headers_for_ip.get("X-Real-Ip"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(ip)
        })?,
    )?;

    let body_clone = body.clone();
    t.set(
        "json",
        lua.create_function(move |lua, (_req,): (Table,)| {
            let v: serde_json::Value =
                serde_json::from_str(&body_clone).map_err(mlua::Error::external)?;
            lua.to_value(&v)
        })?,
    )?;
    let body_clone = body.clone();
    t.set(
        "text",
        lua.create_function(move |_, (_req,): (Table,)| Ok(body_clone.clone()))?,
    )?;

    let params_clone = params.clone();
    let query_clone = query.clone();
    let headers_clone = headers.clone();
    let body_clone = body.clone();
    let method_for_all = method.clone();
    let path_for_all = path.clone();
    t.set(
        "all",
        lua.create_function(move |lua, (_req,): (Table,)| {
            let out = lua.create_table()?;
            out.set("method", method_for_all.clone())?;
            out.set("path", path_for_all.clone())?;
            out.set("params", lua.to_value(&params_clone)?)?;
            out.set("query", lua.to_value(&query_clone)?)?;
            out.set("headers", lua.to_value(&headers_clone)?)?;
            out.set("body", body_clone.clone())?;
            Ok(out)
        })?,
    )?;

    let headers_clone = headers.clone();
    t.set(
        "header",
        lua.create_function(move |lua, (_req, name): (Table, String)| {
            let v = headers_clone
                .get(&name)
                .or_else(|| {
                    headers_clone
                        .keys()
                        .find(|k| k.eq_ignore_ascii_case(&name))
                        .and_then(|k| headers_clone.get(k))
                })
                .cloned();
            match v {
                Some(serde_json::Value::String(s)) => Ok(Value::String(lua.create_string(s)?)),
                Some(o) => lua.to_value(&o),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let headers_clone = headers.clone();
    t.set(
        "cookie",
        lua.create_function(move |lua, (_req, name): (Table, String)| {
            let cookie_hdr = headers_clone
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .and_then(|(_, v)| v.as_str().map(|s| s.to_string()));
            let Some(c) = cookie_hdr else {
                return Ok(Value::Nil);
            };
            for part in c.split(';') {
                let mut kv = part.trim().splitn(2, '=');
                let k = kv.next().unwrap_or("").trim();
                let v = kv.next().unwrap_or("").trim();
                if k == name {
                    return Ok(Value::String(lua.create_string(v)?));
                }
            }
            Ok(Value::Nil)
        })?,
    )?;

    let body_for_validate = body.clone();
    t.set(
        "validate",
        lua.create_function(move |lua, (_req, rules): (Table, Value)| {
            let input_j: serde_json::Value = serde_json::from_str(&body_for_validate)
                .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
            let rules_j: serde_json::Value = lua.from_value(rules)?;
            let res = bolt_lua::validate_object(&input_j, &rules_j);
            let out = lua.create_table()?;
            out.set("ok", res.ok)?;
            out.set("errors", lua.to_value(&res.errors)?)?;
            Ok(out)
        })?,
    )?;

    Ok(Value::Table(t))
}

fn ensure_string_callable(lua: &Lua) -> mlua::Result<()> {
    let mt = lua.create_table()?;
    let string_lib: Table = lua.globals().get("string")?;
    mt.set("__index", string_lib)?;
    mt.set(
        "__call",
        lua.create_function(|_, (value, _): (String, Value)| Ok(value))?,
    )?;
    lua.set_type_metatable::<LuaString>(Some(mt));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::lua_value_to_response;
    use crate::session::SessionStore;
    use bolt_core::{AppConfig, BoltError};
    use bolt_lua::LuaRuntimePool;
    use bolt_view::ViewEngine;
    use http_body_util::BodyExt;
    use mlua::ObjectLike;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_root(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
    }

    fn test_app_state() -> AppState {
        let root = unique_temp_root("bolt-http-bridge");
        std::fs::create_dir_all(&root).expect("create root dir");
        std::fs::write(
            root.join("bolt.toml"),
            r#"
[app]
name = "test"
env = "dev"
"#,
        )
        .expect("write bolt.toml");
        let views = root.join("views");
        std::fs::create_dir_all(&views).expect("create views dir");
        std::fs::write(
            views.join("sample.html"),
            r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
        )
        .expect("write template");

        let view = Arc::new(ViewEngine::new(&views, "/assets/").expect("create view engine"));
        let config = AppConfig::load_from_path(&root.join("bolt.toml")).expect("load config");
        let lua = LuaRuntimePool::new(1, PathBuf::from(&root), view.clone(), None)
            .expect("create runtime pool");

        AppState {
            config: Arc::new(config),
            root,
            lua: Arc::new(lua),
            view,
            db: None,
            dev: true,
        }
    }

    fn test_view_engine() -> ViewEngine {
        let root = unique_temp_root("bolt-http-bridge");
        let views = root.join("views");
        std::fs::create_dir_all(&views).expect("create views dir");
        std::fs::write(
            views.join("sample.html"),
            r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
        )
        .expect("write template");
        ViewEngine::new(&views, "/assets/").expect("create view engine")
    }

    #[test]
    fn request_table_exposes_helpers() {
        let lua = Lua::new();
        let request = build_req_table(
            &lua,
            "POST",
            "/users/42",
            "page=3",
            serde_json::Map::from_iter([(
                "id".to_string(),
                serde_json::Value::String("42".into()),
            )]),
            serde_json::Map::from_iter([(
                "page".to_string(),
                serde_json::Value::String("3".into()),
            )]),
            serde_json::Map::from_iter([
                (
                    "Content-Type".to_string(),
                    serde_json::Value::String("application/json".into()),
                ),
                (
                    "Cookie".to_string(),
                    serde_json::Value::String("session=abc123".into()),
                ),
            ]),
            r#"{"name":"Bolt"}"#.to_string(),
            r#"{"name":"Bolt"}"#.as_bytes(),
        )
        .expect("build request");

        let table = match request {
            Value::Table(table) => table,
            other => panic!("expected table, got {other:?}"),
        };

        assert_eq!(table.get::<String>("method").expect("method"), "POST");
        assert_eq!(table.get::<String>("path").expect("path"), "/users/42");
        assert_eq!(
            table
                .get::<Table>("params")
                .expect("params")
                .get::<String>("id")
                .expect("id"),
            "42"
        );
        assert_eq!(
            table
                .get::<Table>("query")
                .expect("query")
                .get::<String>("page")
                .expect("page"),
            "3"
        );
        assert_eq!(
            table.get::<String>("body").expect("body"),
            r#"{"name":"Bolt"}"#
        );
        assert_eq!(
            table.call_method::<String>("url", ()).expect("url()"),
            "/users/42?page=3"
        );
        assert_eq!(
            table.call_method::<Option<String>>("ip", ()).expect("ip()"),
            None
        );
        assert_eq!(
            table
                .call_method::<String>("header", "content-type")
                .expect("header"),
            "application/json"
        );
        assert_eq!(
            table
                .call_method::<String>("cookie", "session")
                .expect("cookie"),
            "abc123"
        );
        assert_eq!(
            table.call_method::<String>("text", ()).expect("text()"),
            r#"{"name":"Bolt"}"#
        );
        let json = table.call_method::<Value>("json", ()).expect("json()");
        match json {
            Value::Table(json_table) => {
                assert_eq!(json_table.get::<String>("name").expect("name"), "Bolt");
            }
            other => panic!("expected table json, got {other:?}"),
        }
        let all = table.call_method::<Table>("all", ()).expect("all()");
        assert_eq!(all.get::<String>("method").expect("all method"), "POST");
        assert_eq!(all.get::<String>("path").expect("all path"), "/users/42");
        let rules = lua.create_table().expect("rules");
        rules
            .set("name", "required".to_string())
            .expect("set validate rule");
        let validated = table
            .call_method::<Table>("validate", rules)
            .expect("validate()");
        assert!(validated.get::<bool>("ok").expect("validate ok"));
    }

    #[test]
    fn string_methods_remain_available_after_callable_string_setup() {
        let lua = Lua::new();
        ensure_string_callable(&lua).expect("install string callable metatable");

        let values = lua
            .load(
                r#"
                local out = {}
                for pair in ("name=Bolt&mode=dev"):gmatch("[^&]+") do
                    out[#out + 1] = pair
                end
                return out[1], out[2]
            "#,
            )
            .eval::<(String, String)>()
            .expect("evaluate string helpers");

        assert_eq!(values.0, "name=Bolt");
        assert_eq!(values.1, "mode=dev");
    }

    #[test]
    fn request_table_supports_method_and_path_calls() {
        let lua = Lua::new();
        let request = build_req_table(
            &lua,
            "GET",
            "/users/42",
            "page=3",
            serde_json::Map::from_iter([(
                "id".to_string(),
                serde_json::Value::String("42".into()),
            )]),
            serde_json::Map::from_iter([(
                "page".to_string(),
                serde_json::Value::String("3".into()),
            )]),
            serde_json::Map::new(),
            r#"{"name":"Bolt"}"#.to_string(),
            r#"{"name":"Bolt"}"#.as_bytes(),
        )
        .expect("build request");

        let table = match request {
            Value::Table(table) => table,
            other => panic!("expected table, got {other:?}"),
        };
        lua.globals().set("req", table).expect("set req");

        let got = lua
            .load(
                r#"
                return req.method, req.path, req:method(), req:path(), req:query("page"), req:param("id"), req:input("name"), req:file("avatar")
            "#,
            )
            .eval::<(String, String, String, String, String, String, String, Option<String>)>()
            .expect("evaluate request access");

        assert_eq!(got.0, "GET");
        assert_eq!(got.1, "/users/42");
        assert_eq!(got.2, "GET");
        assert_eq!(got.3, "/users/42");
        assert_eq!(got.4, "3");
        assert_eq!(got.5, "42");
        assert_eq!(got.6, "Bolt");
        assert_eq!(got.7, None);
    }

    #[test]
    fn request_table_exposes_uploaded_file() {
        let lua = Lua::new();
        let body = concat!(
            "--boundary123\r\n",
            "Content-Disposition: form-data; name=\"avatar\"; filename=\"hello.txt\"\r\n",
            "Content-Type: text/plain\r\n",
            "\r\n",
            "hello from bolt\r\n",
            "--boundary123--\r\n"
        )
        .to_string();

        let request = build_req_table(
            &lua,
            "POST",
            "/upload",
            "",
            serde_json::Map::new(),
            serde_json::Map::new(),
            serde_json::Map::from_iter([(
                "Content-Type".to_string(),
                serde_json::Value::String("multipart/form-data; boundary=boundary123".into()),
            )]),
            body.clone(),
            body.as_bytes(),
        )
        .expect("build request");

        let table = match request {
            Value::Table(table) => table,
            other => panic!("expected table, got {other:?}"),
        };
        lua.globals().set("req", table).expect("set req");

        let got = lua
            .load(
                r#"
                local file = req:file("avatar")
                return file.filename, file.content_type, file.body
            "#,
            )
            .eval::<(String, String, String)>()
            .expect("evaluate uploaded file");

        assert_eq!(got.0, "hello.txt");
        assert_eq!(got.1, "text/plain");
        assert_eq!(got.2, "hello from bolt");
    }

    #[test]
    fn request_table_parses_binary_uploaded_file() {
        let lua = Lua::new();
        let mut body = Vec::new();
        body.extend_from_slice(b"--boundary123\r\n");
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"avatar\"; filename=\"avatar.bin\"\r\n",
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n");
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(b"hello\xffworld");
        body.extend_from_slice(b"\r\n--boundary123--\r\n");

        let request = build_req_table(
            &lua,
            "POST",
            "/upload",
            "",
            serde_json::Map::new(),
            serde_json::Map::new(),
            serde_json::Map::from_iter([(
                "Content-Type".to_string(),
                serde_json::Value::String("multipart/form-data; boundary=boundary123".into()),
            )]),
            String::from_utf8_lossy(&body).to_string(),
            &body,
        )
        .expect("build request");

        let table = match request {
            Value::Table(table) => table,
            other => panic!("expected table, got {other:?}"),
        };
        lua.globals().set("req", table).expect("set req");

        let got = lua
            .load(
                r#"
                local file = req:file("avatar")
                return file.filename, file.content_type, #file.body, string.byte(file.body, 6)
            "#,
            )
            .eval::<(String, String, usize, u8)>()
            .expect("evaluate uploaded file");

        assert_eq!(got.0, "avatar.bin");
        assert_eq!(got.1, "application/octet-stream");
        assert_eq!(got.2, 11);
        assert_eq!(got.3, 255);
    }

    #[test]
    fn response_conversion_handles_status_and_redirect() {
        let lua = Lua::new();
        let view = test_view_engine();
        let status_response = lua.create_table().expect("status table");
        status_response.set("bolt_kind", "text").expect("kind");
        status_response.set("bolt_status", 404).expect("status");
        status_response.set("body", "missing").expect("body");
        let http_response = lua_value_to_response(&lua, &view, Value::Table(status_response))
            .expect("convert status response");
        assert_eq!(http_response.status(), StatusCode::NOT_FOUND);

        let redirect_response = lua.create_table().expect("redirect table");
        redirect_response
            .set("bolt_kind", "redirect")
            .expect("kind");
        redirect_response
            .set("location", "/login")
            .expect("location");
        let http_response = lua_value_to_response(&lua, &view, Value::Table(redirect_response))
            .expect("convert redirect response");
        assert_eq!(http_response.status(), StatusCode::FOUND);
        assert_eq!(
            http_response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/login")
        );
    }

    #[test]
    fn error_response_shows_trace_in_dev_and_safe_json_in_prod() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");

        fn make_lua_error() -> BoltError {
            let lua = Lua::new();
            let err = lua
                .load(
                    r#"
                    local function fail()
                        error("boom")
                    end
                    fail()
                "#,
                )
                .exec()
                .expect_err("generate lua error");
            BoltError::lua(err).with_context("while executing route GET /boom")
        }

        let dev_response = error_response(
            DispatchError::new(
                make_lua_error(),
                "GET".to_string(),
                "/boom".to_string(),
                Some("while executing route GET /boom (sample)".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            true,
            false,
        );
        assert_eq!(dev_response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let dev_body = rt.block_on(async {
            dev_response
                .into_body()
                .collect()
                .await
                .expect("collect dev body")
                .to_bytes()
        });
        let dev_text = String::from_utf8(dev_body.to_vec()).expect("dev body utf8");
        assert!(dev_text.contains("while executing route GET /boom"));
        assert!(dev_text.contains("stack traceback") || dev_text.contains("runtime error"));

        let prod_response = error_response(
            DispatchError::new(
                make_lua_error(),
                "GET".to_string(),
                "/boom".to_string(),
                Some("while executing route GET /boom (sample)".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            false,
            false,
        );
        assert_eq!(prod_response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            prod_response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let prod_body = rt.block_on(async {
            prod_response
                .into_body()
                .collect()
                .await
                .expect("collect prod body")
                .to_bytes()
        });
        assert_eq!(
            String::from_utf8(prod_body.to_vec()).expect("prod body utf8"),
            r#"{"error":"internal server error"}"#
        );
    }

    #[test]
    fn error_response_renders_html_in_dev_for_browser_requests() {
        let lua = Lua::new();
        let err = lua
            .load(
                r#"
                error("boom")
            "#,
            )
            .exec()
            .expect_err("generate lua error");
        let err = BoltError::lua(err).with_context("while executing route GET /boom");
        let response = error_response(
            DispatchError::new(
                err,
                "GET".to_string(),
                "/boom".to_string(),
                Some("while executing route GET /boom (sample)".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            true,
            true,
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let body = rt.block_on(async {
            response
                .into_body()
                .collect()
                .await
                .expect("collect html body")
                .to_bytes()
        });
        let html = String::from_utf8(body.to_vec()).expect("html body utf8");
        assert!(html.contains("<title>Bolt Error</title>"));
        assert!(html.contains("while executing route GET /boom"));
    }

    #[test]
    fn session_store_round_trips_payload() {
        let root = unique_temp_root("bolt-http-session-store");
        let store = SessionStore::new(root.join("storage/sessions"));
        let id = store.create().expect("create session");
        store
            .set(&id, json!({ "user_id": 42 }))
            .expect("save session");
        let loaded = store
            .get(&id)
            .expect("load session")
            .expect("session exists");
        assert_eq!(loaded["user_id"], 42);
    }

    #[test]
    fn dispatch_request_loads_and_persists_hidden_session_state() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let state = test_app_state();
        let runtime = state.lua.first();
        let store = SessionStore::new(state.root.join("storage/sessions"));
        let id = store.create().expect("create session");
        store
            .set(&id, json!({ "user_id": 42 }))
            .expect("save session");
        let signed_cookie = store.sign_cookie(&id).expect("sign cookie");

        {
            let lua = runtime.lua.lock().expect("lua lock");
            let handler = lua
                .create_function(|lua, ()| -> mlua::Result<Value> {
                    let session: Table = lua.globals().get("_bolt_session")?;
                    let data: Table = session.get("data")?;
                    let user_id: i64 = data.get("user_id")?;
                    data.set("user_id", user_id + 1)?;
                    session.set("dirty", true)?;
                    let text: Function = lua.globals().get("text")?;
                    text.call::<Value>("ok")
                })
                .expect("create handler");
            let bolt: Table = lua.globals().get("_bolt").expect("bolt table");
            let handlers: Table = bolt.get("handlers").expect("handlers table");
            handlers.set(1, handler).expect("install handler");
            bolt.set("handler_seq", 1).expect("handler seq");
        }
        runtime
            .routes
            .register(
                RouteMethod::Get,
                "/session".to_string(),
                1,
                "test.session".to_string(),
            )
            .expect("register route");

        let response = rt.block_on(async {
            dispatch_request(
                &state,
                Method::GET,
                RouteMethod::Get,
                axum::http::Uri::from_static("/session"),
                HeaderMap::from_iter([(
                    header::COOKIE,
                    HeaderValue::from_str(&format!("bolt_session={signed_cookie}"))
                        .expect("cookie header"),
                )]),
                axum::body::Body::empty(),
                false,
            )
            .await
            .expect("dispatch request")
        });

        assert_eq!(response.status(), StatusCode::OK);
        let set_cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .expect("set-cookie header");
        assert!(set_cookie.contains("bolt_session="));

        let loaded = store
            .get(&id)
            .expect("reload session")
            .expect("session exists");
        assert_eq!(loaded["user_id"], 43);

        let lua = runtime.lua.lock().expect("lua lock");
        let session: Table = lua.globals().get("_bolt_session").expect("hidden session");
        let data: Table = session.get("data").expect("session data");
        assert_eq!(data.get::<i64>("user_id").expect("user id"), 43);
        assert!(!session.get::<bool>("dirty").expect("dirty flag"));
    }

    #[test]
    fn missing_route_uses_custom_not_found_hook_when_registered() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let state = test_app_state();
        let runtime = state.lua.first();
        let lua = runtime.lua.lock().expect("lua lock");
        lua.load(
            r#"
            not_found(function(req)
                return status(404).text("custom 404: " .. req.method .. " " .. req.path)
            end)
        "#,
        )
        .exec()
        .expect("register not found hook");
        drop(lua);

        let response = rt.block_on(async {
            dispatch_request(
                &state,
                Method::GET,
                RouteMethod::Get,
                axum::http::Uri::from_static("/missing"),
                HeaderMap::new(),
                axum::body::Body::empty(),
                false,
            )
            .await
            .expect("dispatch request")
        });

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = rt.block_on(async {
            response
                .into_body()
                .collect()
                .await
                .expect("collect custom 404 body")
                .to_bytes()
        });
        assert_eq!(
            String::from_utf8(body.to_vec()).expect("body utf8"),
            "custom 404: GET /missing"
        );
    }

    #[test]
    fn missing_route_renders_builtin_html_when_no_hook_exists() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let state = test_app_state();

        let response = rt.block_on(async {
            dispatch_request(
                &state,
                Method::GET,
                RouteMethod::Get,
                axum::http::Uri::from_static("/missing"),
                HeaderMap::new(),
                axum::body::Body::empty(),
                true,
            )
            .await
            .expect("dispatch request")
        });

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let body = rt.block_on(async {
            response
                .into_body()
                .collect()
                .await
                .expect("collect html body")
                .to_bytes()
        });
        let html = String::from_utf8(body.to_vec()).expect("body utf8");
        assert!(html.contains("Bolt 404"));
        assert!(html.contains("/missing"));
    }
}
