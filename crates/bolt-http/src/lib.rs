//! Axum server, static files, and Lua request dispatch.

mod response;
mod session;

use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use bolt_core::{
    logging, AppConfig, BoltError, BoltMetrics, SessionDriver as CoreSessionDriver,
    SessionSection as CoreSessionSection,
};
use bolt_db::DbPool;
use bolt_lua::{run_handler_chain, CacheStore, LuaRuntimePool, RouteMethod};
use bolt_view::ViewEngine;
use mlua::{Function, Lua, LuaSerdeExt, String as LuaString, Table, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower::service_fn;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub root: PathBuf,
    pub lua: Arc<LuaRuntimePool>,
    pub metrics: Arc<BoltMetrics>,
    pub view: Arc<ViewEngine>,
    pub db: Option<Arc<DbPool>>,
    pub session: Option<crate::session::SessionRuntime>,
    pub dev: bool,
}

pub async fn run_from_cwd(dev: bool, profile: Option<&str>) -> Result<(), BoltError> {
    let cwd = std::env::current_dir()
        .map_err(|e| BoltError::io(e).with_context("read current working directory"))?;
    run_project(cwd, dev, profile).await
}

pub async fn run_project(root: PathBuf, dev: bool, profile: Option<&str>) -> Result<(), BoltError> {
    let _ = dotenvy::dotenv();
    let cfg_path = bolt_core::config_path_for_root(&root, profile);
    let config = AppConfig::load_from_path(&cfg_path)
        .map_err(|e| e.with_context(format!("load {}", cfg_path.display())))?;
    let mut runtime_config = config.clone();
    if runtime_config.server.benchmark {
        runtime_config.server.trace_http = false;
        runtime_config.server.zero_lua_ping = true;
        runtime_config.server.metrics = true;
        runtime_config.logging.filter = "off".into();
        runtime_config.lua.hot_reload = false;
        runtime_config.lua.request_dump = false;
        runtime_config.lua.pretty_stack = false;
    }
    logging::init(&root, Some(&runtime_config.logging))
        .map_err(|e| BoltError::io(e).with_context("initialize logging"))?;
    let config = Arc::new(runtime_config.clone());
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

    let workers = config.server.workers.resolve();
    let db = DbPool::try_connect(config.as_ref()).await;
    let metrics = BoltMetrics::new();
    let cache = match CacheStore::from_section(&config.cache, workers) {
        Ok(cache) => Arc::new(cache),
        Err(err) => {
            tracing::warn!(
                target = "bolt.cache",
                error = %err,
                "cache backend unavailable, using in-memory cache"
            );
            let mut fallback = config.cache.clone();
            fallback.driver = bolt_core::CacheDriver::Memory;
            Arc::new(
                CacheStore::from_section_with_metrics(&fallback, metrics.clone(), workers)
                    .expect("memory cache fallback"),
            )
        }
    };

    let lua_pool_size = if config.lua.vm_per_worker { workers } else { 1 };
    let lua_pool = LuaRuntimePool::new_with_metrics(
        lua_pool_size,
        root.clone(),
        view.clone(),
        db.clone(),
        metrics.clone(),
        cache.clone(),
        config.lua.max_execution_ms,
    )
    .map_err(|e| BoltError::lua(e).with_context("initialize Lua runtime pool"))?;
    lua_pool
        .bootstrap(&root.join("app").join("app.lua"))
        .await
        .map_err(|e| BoltError::lua(e).with_context("load app/app.lua"))?;
    metrics.set_worker_count(workers);
    metrics.set_lua_vm_count(lua_pool.len());

    let session = {
        let app_env = runtime_config.app.env.clone();
        let session_cfg = runtime_config
            .session
            .clone()
            .unwrap_or_else(|| CoreSessionSection {
                driver: if app_env.eq_ignore_ascii_case("dev") {
                    CoreSessionDriver::Memory
                } else {
                    CoreSessionDriver::Sqlite
                },
                cookie_name: "bolt_session".to_string(),
                lifetime_minutes: 120,
                secure: !app_env.eq_ignore_ascii_case("dev"),
                http_only: true,
                same_site: "Lax".to_string(),
            });
        let store = match session_cfg.driver {
            CoreSessionDriver::Memory => {
                crate::session::SessionStore::new_memory(root.clone(), session_cfg.lifetime_minutes)
            }
            CoreSessionDriver::Sqlite => match crate::session::SessionStore::new_sqlite(
                root.clone(),
                session_cfg.lifetime_minutes,
            )
            .await
            {
                Ok(store) => store,
                Err(err) => {
                    tracing::warn!(
                        target = "bolt.session",
                        error = %err,
                        "sqlite session store unavailable, using in-memory sessions"
                    );
                    crate::session::SessionStore::new_memory(
                        root.clone(),
                        session_cfg.lifetime_minutes,
                    )
                }
            },
            CoreSessionDriver::Postgres | CoreSessionDriver::Redis => {
                tracing::warn!(
                    target = "bolt.session",
                    driver = ?session_cfg.driver,
                    "session backend not implemented yet, using in-memory sessions"
                );
                crate::session::SessionStore::new_memory(root.clone(), session_cfg.lifetime_minutes)
            }
        };
        let _ = store.cleanup_expired().await;
        let cleanup_store = store.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(300));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Err(error) = cleanup_store.cleanup_expired().await {
                    tracing::warn!(
                        target = "bolt.session",
                        error = %error,
                        "periodic session cleanup failed"
                    );
                }
            }
        });
        Some(crate::session::SessionRuntime {
            config: crate::session::SessionConfig {
                cookie_name: session_cfg.cookie_name,
                lifetime_minutes: session_cfg.lifetime_minutes,
                secure: session_cfg.secure,
                http_only: session_cfg.http_only,
                same_site: session_cfg.same_site,
            },
            store,
        })
    };

    let port = lua_pool.read_serve_port().unwrap_or(config.server.port);
    let host = config.server.host.clone();
    let trace_http = config.server.trace_http;
    let zero_lua_ping = config.server.zero_lua_ping;

    let state = AppState {
        config,
        root,
        lua: Arc::new(lua_pool),
        metrics,
        view,
        db,
        session,
        dev,
    };

    let app = build_router(
        state.clone(),
        static_dir,
        static_prefix,
        trace_http,
        zero_lua_ping,
    );

    let addr: SocketAddr = format!("{host}:{port}").parse().map_err(|e| {
        BoltError::io(e).with_context(format!("invalid listen address {host}:{port}"))
    })?;
    tracing::info!("Bolt listening on {}", listen_url(addr));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| BoltError::io(e).with_context("bind server socket"))?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| BoltError::io(e).with_context("serve HTTP app"))?;
    Ok(())
}

fn listen_url(addr: SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        let local_ip = if addr.is_ipv6() { "[::1]" } else { "127.0.0.1" };
        format!("http://{addr} (browse: http://{local_ip}:{})", addr.port())
    } else {
        format!("http://{addr}")
    }
}

fn build_router(
    state: AppState,
    static_dir: PathBuf,
    static_prefix: String,
    trace_http: bool,
    zero_lua_ping: bool,
) -> Router {
    let nest_path = static_prefix.trim_end_matches('/').to_string();
    let static_router = Router::new().nest_service(nest_path.as_str(), ServeDir::new(static_dir));

    let benchmark_enabled = state.config.server.benchmark;
    let metrics_enabled = state.config.server.metrics;
    let mut api = Router::new();
    if zero_lua_ping {
        api = api.route("/api/ping", axum::routing::get(benchmark_ping));
    }
    if benchmark_enabled {
        api = api.route("/db-rust", axum::routing::get(benchmark_db_rust));
    }
    if metrics_enabled {
        api = api.route("/__bolt/metrics", axum::routing::get(metrics_handler));
    }
    api = api.route("/__bolt/health", axum::routing::get(health_handler));
    let fallback_state = state.clone();
    let fallback = service_fn(move |request: axum::extract::Request| {
        let state = fallback_state.clone();
        async move { Ok::<_, Infallible>(handler_dispatch_with_state(state, request).await) }
    });
    let api = api.fallback_service(fallback).with_state(state);

    let router = if trace_http {
        static_router.merge(api).layer(TraceLayer::new_for_http())
    } else {
        static_router.merge(api)
    };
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

async fn benchmark_ping(State(state): State<AppState>) -> axum::response::Response {
    state.metrics.record_request();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({
            "ok": true,
            "message": "pong",
            "source": "rust",
        })
        .to_string(),
    )
        .into_response()
}

async fn benchmark_db_rust(State(state): State<AppState>) -> axum::response::Response {
    state.metrics.record_request();

    let Some(db) = state.db.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::json!({
                "ok": false,
                "layer": "db",
                "source": "rust",
                "error": "database not configured",
            })
            .to_string(),
        )
            .into_response();
    };

    let metrics = state.metrics.clone();
    match db
        .query_one_json_with_metrics(&metrics, "SELECT '1' AS value", &[])
        .await
    {
        Ok(row) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::json!({
                "ok": true,
                "layer": "db",
                "source": "rust",
                "driver": db.driver(),
                "value": row.and_then(|value| value.get("value").cloned()),
            })
            .to_string(),
        )
            .into_response(),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::json!({
                "ok": false,
                "layer": "db",
                "source": "rust",
                "driver": db.driver(),
                "error": error.to_string(),
            })
            .to_string(),
        )
            .into_response(),
    }
}

async fn metrics_handler(State(state): State<AppState>) -> axum::response::Response {
    let snapshot = state.metrics.snapshot();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::to_string(&snapshot)
            .unwrap_or_else(|_| "{\"error\":\"metrics unavailable\"}".into()),
    )
        .into_response()
}

async fn health_handler(State(state): State<AppState>) -> axum::response::Response {
    let workers = state.metrics.worker_count();
    let lua_vms = state.metrics.lua_vm_count();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({
            "ok": true,
            "status": "healthy",
            "workers": workers,
            "lua_vms": lua_vms,
        })
        .to_string(),
    )
        .into_response()
}

async fn handler_dispatch_with_state(
    state: AppState,
    request: axum::extract::Request,
) -> axum::response::Response {
    state.metrics.record_request();
    let (parts, body) = request.into_parts();
    let method = parts.method;
    let original = parts.uri;
    let headers = parts.headers;
    let peer_ip = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_string());
    let client_ip = resolve_client_ip(
        &headers,
        peer_ip.as_deref(),
        state.config.server.trust_proxy,
        state.config.server.trusted_proxy_hops,
    );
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
    match dispatch_request(
        &state, method, rm, original, headers, body, wants_html, client_ip,
    )
    .await
    {
        Ok(resp) => resp,
        Err(err) => error_response(err, state.dev, wants_html, state.config.lua.pretty_stack),
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_request(
    state: &AppState,
    method: Method,
    rm: RouteMethod,
    original: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Body,
    wants_html: bool,
    client_ip: Option<String>,
) -> Result<axum::response::Response, DispatchError> {
    let path = original.path().to_string();
    let method_label = method.as_str().to_string();
    let router_started = Instant::now();
    let matched = state.lua.routes.match_route(rm, &path);
    state
        .metrics
        .add_router_ns(router_started.elapsed().as_nanos() as u64);
    let Some((handler_idx, params)) = matched else {
        return handle_not_found(
            state,
            &method_label,
            &path,
            original.query(),
            headers,
            wants_html,
            client_ip,
        )
        .await;
    };

    let route_ctx = state
        .lua
        .route_context(handler_idx, method_label.as_str(), &path);
    let benchmark_mode = state.config.server.benchmark;
    let route_started = Instant::now();
    let metrics = state.metrics.clone();
    let request_handle = tokio::runtime::Handle::current();
    let middleware_before_started = Instant::now();
    let session_cfg = state
        .session
        .as_ref()
        .map(|session_runtime| session_runtime.config.clone());
    let session_store = state
        .session
        .as_ref()
        .map(|session_runtime| session_runtime.store.clone());
    let session_loader = if benchmark_mode {
        None
    } else {
        state
            .session
            .as_ref()
            .map(|session_runtime| LazySessionLoader {
                store: session_runtime.store.clone(),
                cookie: request_cookie_value(&headers, &session_runtime.config.cookie_name),
                handle: Some(request_handle.clone()),
                metrics: metrics.clone(),
            })
    };

    let request_parse_started = Instant::now();
    let query = parse_query(original.query().unwrap_or(""));
    metrics.add_request_parse_ns(request_parse_started.elapsed().as_nanos() as u64);
    if state.config.lua.request_dump {
        tracing::debug!(
            target = "bolt.http",
            method = %method_label,
            path = %path,
            query = %original.query().unwrap_or(""),
            body = "",
            "request dump"
        );
    }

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

    let query_raw = original.query().unwrap_or("").to_string();
    let route_ctx_for_worker = route_ctx.clone();
    let state_view = state.view.clone();
    let download_root = state.root.clone();
    let method_for_worker = method_label.clone();
    let path_for_worker = path.clone();
    let client_ip_for_worker = client_ip;
    let metrics_for_worker = metrics.clone();
    let metrics_for_worker_in_worker = metrics_for_worker.clone();
    let middleware_before_ns = middleware_before_started.elapsed().as_nanos() as u64;
    metrics.add_middleware_before_ns(middleware_before_ns);
    let response_result = state
        .lua
        .run_on_next_worker(move |lua| {
            let req = build_req_table(
                lua,
                method_for_worker.as_str(),
                &path_for_worker,
                &query_raw,
                params_map,
                query,
                headers_map,
                body,
                Some(request_handle.clone()),
                session_loader.clone(),
                client_ip_for_worker,
                metrics_for_worker_in_worker.clone(),
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            let lua_handler_started = Instant::now();
            let out =
                run_handler_chain(lua, req, handler_idx, metrics_for_worker_in_worker.clone())
                    .map_err(|e| anyhow::anyhow!(e))?;
            let lua_handler_ns = lua_handler_started.elapsed().as_nanos() as u64;
            let response_build_started = Instant::now();
            let session_after = if benchmark_mode {
                None
            } else {
                crate::session::peek_session_state(lua)
                    .map_err(|e| anyhow::anyhow!(e.to_string()))?
            };
            let _ = crate::session::clear_session_state(lua);
            let _ = lua
                .globals()
                .set(crate::session::SESSION_LOADER_KEY, Value::Nil);
            let response = response::lua_value_to_response(
                lua,
                &state_view,
                &download_root,
                Some(metrics_for_worker_in_worker.clone()),
                out,
            )
            .map_err(|e| anyhow::Error::new(e).context(route_ctx_for_worker.clone()))?;
            let response_build_ns = response_build_started.elapsed().as_nanos() as u64;
            Ok((response, session_after, lua_handler_ns, response_build_ns))
        })
        .await
        .map_err(|e| {
            metrics_for_worker.record_route(
                handler_idx,
                route_started.elapsed().as_nanos() as u64,
                true,
            );
            DispatchError::new(
                BoltError::lua(e).with_context(route_ctx.clone()),
                method_label.clone(),
                path.clone(),
                Some(route_ctx.clone()),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        })?;
    let (mut response, session_after, lua_handler_ns, response_build_ns) = response_result;
    metrics.add_lua_ns(lua_handler_ns);
    metrics.add_lua_handler_ns(lua_handler_ns);
    metrics.add_response_build_ns(response_build_ns);
    let middleware_after_started = Instant::now();
    let session_cookie = if let (Some(session_store), Some(session)) =
        (session_store.as_ref(), session_after.as_ref())
    {
        if session.dirty {
            let cookie = session_store.sign_cookie(&session.id).map_err(|e| {
                metrics.record_route(handler_idx, route_started.elapsed().as_nanos() as u64, true);
                DispatchError::new(
                    BoltError::http(e).with_context("sign session cookie"),
                    method_label.clone(),
                    path.clone(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            Some((session.clone(), cookie))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((session, cookie)) = session_cookie {
        if let Some(session_store) = session_store.as_ref() {
            let session_save_started = Instant::now();
            metrics.add_session_save_count();
            session_store.persist(&session).await.map_err(|e| {
                metrics.add_session_save_ns(session_save_started.elapsed().as_nanos() as u64);
                metrics.record_route(handler_idx, route_started.elapsed().as_nanos() as u64, true);
                DispatchError::new(
                    BoltError::http(e).with_context("persist session"),
                    method_label.clone(),
                    path.clone(),
                    Some(route_ctx.clone()),
                    StatusCode::INTERNAL_SERVER_ERROR,
                )
            })?;
            metrics.add_session_save_ns(session_save_started.elapsed().as_nanos() as u64);
        }
        let session_cfg = session_cfg
            .as_ref()
            .expect("session config available when session cookie is set");
        let cookie =
            response::session_cookie_header(&session_cfg.cookie_name, &cookie, session_cfg);
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    metrics.add_middleware_after_ns(middleware_after_started.elapsed().as_nanos() as u64);
    metrics.record_route(
        handler_idx,
        route_started.elapsed().as_nanos() as u64,
        false,
    );

    Ok(response)
}

async fn handle_not_found(
    state: &AppState,
    method: &str,
    path: &str,
    query: Option<&str>,
    headers: HeaderMap,
    wants_html: bool,
    client_ip: Option<String>,
) -> Result<axum::response::Response, DispatchError> {
    let query_raw = query.unwrap_or("");
    let request_parse_started = Instant::now();
    let query_map = parse_query(query_raw);
    state
        .metrics
        .add_request_parse_ns(request_parse_started.elapsed().as_nanos() as u64);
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
    let method = method.to_string();
    let path = path.to_string();
    let query_raw = query_raw.to_string();
    let method_for_worker = method.clone();
    let path_for_worker = path.clone();
    let route_ctx_for_worker = route_ctx.clone();
    let state_view = state.view.clone();
    let download_root = state.root.clone();
    let client_ip_for_worker = client_ip;
    let metrics = state.metrics.clone();
    let metrics_for_worker = metrics.clone();
    let response = state
        .lua
        .run_on_next_worker(move |lua| {
            let metrics = metrics_for_worker.clone();
            if let Ok(bolt) = lua.globals().get::<Table>("_bolt") {
                if let Ok(handler) = bolt.get::<Function>("not_found") {
                    let req = build_req_table(
                        lua,
                        &method_for_worker,
                        &path_for_worker,
                        &query_raw,
                        params_map,
                        query_map,
                        headers_map,
                        axum::body::Body::empty(),
                        None,
                        None,
                        client_ip_for_worker.clone(),
                        metrics.clone(),
                    )
                    .map_err(|e| anyhow::anyhow!(e))?;
                    let out = handler.call::<Value>(req)?;
                    if !matches!(out, Value::Nil) {
                        let _ = crate::session::clear_session_state(lua);
                        return response::lua_value_to_response(
                            lua,
                            &state_view,
                            &download_root,
                            Some(metrics.clone()),
                            out,
                        )
                        .map_err(|e| anyhow::Error::new(e).context(route_ctx_for_worker.clone()));
                    }
                }
            }

            if wants_html {
                let data = serde_json::json!({
                    "method": method_for_worker,
                    "path": path_for_worker,
                    "status": 404,
                    "title": "Not Found",
                    "message": "The requested route could not be found.",
                });
                let render_started = Instant::now();
                if let Ok(html) = state_view.render_named("errors/404.html", data.clone()) {
                    metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
                    let _ = crate::session::clear_session_state(lua);
                    return Ok((
                        StatusCode::NOT_FOUND,
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        html,
                    )
                        .into_response());
                }

                let _ = crate::session::clear_session_state(lua);
                return Ok((
                    StatusCode::NOT_FOUND,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    render_not_found_page(&method_for_worker, &path_for_worker),
                )
                    .into_response());
            }

            let _ = crate::session::clear_session_state(lua);
            Ok((
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "application/json")],
                response::json_error(StatusCode::NOT_FOUND, "not found"),
            )
                .into_response())
        })
        .await
        .map_err(|e| {
            DispatchError::new(
                BoltError::lua(e).with_context(route_ctx.clone()),
                method.clone(),
                path.clone(),
                Some(route_ctx.clone()),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        })?;

    Ok(response)
}

#[derive(Debug)]
struct DispatchError {
    error: BoltError,
    method: String,
    path: String,
    route: Option<String>,
    status: StatusCode,
    session_cookie: Option<String>,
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
            session_cookie: None,
        }
    }
}

fn error_response(
    err: DispatchError,
    dev: bool,
    wants_html: bool,
    pretty_stack: bool,
) -> axum::response::Response {
    let report = err.error.report();
    tracing::error!(target = "bolt.http", error = %report, "request failed");
    let mut response = if dev {
        if wants_html && pretty_stack {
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
        } else if wants_html {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                format!(
                    "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Bolt Error</title></head><body><pre>{}</pre></body></html>",
                    html_escape(&report)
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
    };

    if let Some(cookie) = err.session_cookie {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }

    response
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
        let k = percent_decode(it.next().unwrap_or(""));
        let v = percent_decode(it.next().unwrap_or(""));
        if k.is_empty() {
            continue;
        }
        out.insert(k, serde_json::Value::String(v));
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                if let Some(byte) = hex.and_then(|value| u8::from_str_radix(value, 16).ok()) {
                    out.push(byte);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_client_ip(
    headers: &HeaderMap,
    peer: Option<&str>,
    trust_proxy: bool,
    trusted_proxy_hops: usize,
) -> Option<String> {
    if !trust_proxy {
        return peer.map(str::to_string);
    }
    if let Some(value) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    {
        let entries: Vec<&str> = value
            .split(',')
            .map(str::trim)
            .filter(|value| value.parse::<std::net::IpAddr>().is_ok())
            .collect();
        if !entries.is_empty() {
            let hops = trusted_proxy_hops.max(1);
            let index = entries.len().saturating_sub(hops);
            return Some(entries[index].to_string());
        }
    }
    if let Some(value) = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| value.parse::<std::net::IpAddr>().is_ok())
    {
        return Some(value.to_string());
    }
    peer.map(str::to_string)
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

#[derive(Clone)]
struct LazyBody {
    body: Arc<Mutex<Option<axum::body::Body>>>,
    cache: Arc<Mutex<Option<Result<Vec<u8>, String>>>>,
    json_cache: Arc<Mutex<Option<Result<serde_json::Value, String>>>>,
    form_cache: Arc<Mutex<Option<Result<serde_json::Map<String, serde_json::Value>, String>>>>,
    multipart_cache: Arc<
        Mutex<
            Option<
                Result<
                    (
                        serde_json::Map<String, serde_json::Value>,
                        HashMap<String, MultipartFile>,
                    ),
                    String,
                >,
            >,
        >,
    >,
    handle: Option<tokio::runtime::Handle>,
    limit: usize,
    metrics: Arc<BoltMetrics>,
}

impl LazyBody {
    fn new(
        body: axum::body::Body,
        handle: Option<tokio::runtime::Handle>,
        limit: usize,
        metrics: Arc<BoltMetrics>,
    ) -> Self {
        Self {
            body: Arc::new(Mutex::new(Some(body))),
            cache: Arc::new(Mutex::new(None)),
            json_cache: Arc::new(Mutex::new(None)),
            form_cache: Arc::new(Mutex::new(None)),
            multipart_cache: Arc::new(Mutex::new(None)),
            handle,
            limit,
            metrics,
        }
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        if let Some(cached) = self.cache.lock().ok().and_then(|cache| cache.clone()) {
            return cached;
        }
        let started = Instant::now();

        let body = self
            .body
            .lock()
            .map_err(|e| format!("request body lock poisoned: {e}"))?
            .take()
            .ok_or_else(|| "request body already consumed".to_string())?;

        let result: Result<Vec<u8>, String> = if let Some(handle) = &self.handle {
            handle.block_on(async move {
                axum::body::to_bytes(body, self.limit)
                    .await
                    .map(|bytes| bytes.to_vec())
                    .map_err(|e| e.to_string())
            })
        } else {
            tokio::runtime::Runtime::new()
                .map_err(|e| e.to_string())?
                .block_on(async move {
                    axum::body::to_bytes(body, self.limit)
                        .await
                        .map(|bytes| bytes.to_vec())
                        .map_err(|e| e.to_string())
                })
        };

        let result = result;
        if let Ok(mut cache) = self.cache.lock() {
            *cache = Some(result.clone());
        }
        self.metrics
            .add_request_parse_ns(started.elapsed().as_nanos() as u64);
        result
    }

    fn json(&self) -> Result<serde_json::Value, String> {
        if let Some(cached) = self.json_cache.lock().ok().and_then(|cache| cache.clone()) {
            return cached;
        }
        let started = Instant::now();
        let bytes = self.bytes()?;
        let parsed = serde_json::from_slice(&bytes).map_err(|e| e.to_string());
        if let Ok(mut cache) = self.json_cache.lock() {
            *cache = Some(parsed.clone());
        }
        self.metrics
            .add_json_decode_ns(started.elapsed().as_nanos() as u64);
        parsed
    }

    fn form_fields(
        &self,
        content_type: Option<&str>,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        if let Some(cached) = self.form_cache.lock().ok().and_then(|cache| cache.clone()) {
            return cached;
        }
        let started = Instant::now();
        let bytes = self.bytes()?;
        let parsed = if matches!(
            content_type,
            Some(ct) if ct.contains("application/x-www-form-urlencoded")
        ) {
            parse_query(&String::from_utf8_lossy(&bytes))
        } else {
            serde_json::Map::new()
        };
        if let Ok(mut cache) = self.form_cache.lock() {
            *cache = Some(Ok(parsed.clone()));
        }
        self.metrics
            .add_request_parse_ns(started.elapsed().as_nanos() as u64);
        Ok(parsed)
    }

    fn multipart(
        &self,
        content_type: Option<&str>,
    ) -> Result<
        (
            serde_json::Map<String, serde_json::Value>,
            HashMap<String, MultipartFile>,
        ),
        String,
    > {
        if let Some(cached) = self
            .multipart_cache
            .lock()
            .ok()
            .and_then(|cache| cache.clone())
        {
            return cached;
        }
        let started = Instant::now();
        let bytes = self.bytes()?;
        let parsed = parse_multipart_form(&bytes, content_type);
        if let Ok(mut cache) = self.multipart_cache.lock() {
            *cache = Some(Ok(parsed.clone()));
        }
        self.metrics
            .add_request_parse_ns(started.elapsed().as_nanos() as u64);
        Ok(parsed)
    }
}

#[derive(Clone)]
struct LazySessionLoader {
    store: crate::session::SessionStore,
    cookie: Option<String>,
    handle: Option<tokio::runtime::Handle>,
    metrics: Arc<BoltMetrics>,
}

impl LazySessionLoader {
    fn load(&self, lua: &Lua) -> mlua::Result<()> {
        if crate::session::peek_session_state(lua)?.is_some() {
            return Ok(());
        }
        let started = Instant::now();
        let session = if let Some(handle) = &self.handle {
            handle
                .block_on(self.store.load_or_create(self.cookie.as_deref()))
                .map_err(mlua::Error::external)?
        } else {
            tokio::runtime::Runtime::new()
                .map_err(mlua::Error::external)?
                .block_on(self.store.load_or_create(self.cookie.as_deref()))
                .map_err(mlua::Error::external)?
        };
        self.metrics.add_session_load_count();
        self.metrics
            .add_session_load_ns(started.elapsed().as_nanos() as u64);
        crate::session::install_session_state(lua, &session)?;
        Ok(())
    }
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
    body: axum::body::Body,
    request_handle: Option<tokio::runtime::Handle>,
    session_loader: Option<LazySessionLoader>,
    client_ip: Option<String>,
    metrics: Arc<BoltMetrics>,
) -> mlua::Result<Value> {
    ensure_string_callable(lua)?;

    let method = method.to_string();
    let path = path.to_string();
    let query_raw = query_raw.to_string();
    let path_for_url = path.clone();
    let content_type = header_value_case_insensitive(&headers, "content-type");
    let body_loader = LazyBody::new(body, request_handle, 2 * 1024 * 1024, metrics);
    if let Some(loader) = session_loader {
        let session_loader_fn = lua
            .create_function(move |lua, (): ()| loader.load(lua).map_err(mlua::Error::external))?;
        lua.globals()
            .set(crate::session::SESSION_LOADER_KEY, session_loader_fn)?;
    } else {
        lua.globals()
            .set(crate::session::SESSION_LOADER_KEY, Value::Nil)?;
    }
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
        let _ = query_tbl.set_metatable(Some(mt));
    }
    t.set("query", query_value)?;
    t.set("headers", lua.to_value(&headers)?)?;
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
    let body_for_input = body_loader.clone();
    let input_content_type = content_type.clone();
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

            if matches!(
                input_content_type.as_deref(),
                Some(ct) if ct.contains("multipart/form-data")
            ) {
                let (multipart_fields, _) = body_for_input
                    .multipart(input_content_type.as_deref())
                    .map_err(mlua::Error::external)?;
                if let Some(value) = multipart_fields.get(&name).cloned() {
                    return match value {
                        serde_json::Value::String(s) => Ok(Value::String(lua.create_string(&s)?)),
                        other => lua.to_value(&other),
                    };
                }
            }

            if matches!(
                input_content_type.as_deref(),
                Some(ct) if ct.contains("application/x-www-form-urlencoded")
            ) {
                let fields = body_for_input
                    .form_fields(input_content_type.as_deref())
                    .map_err(mlua::Error::external)?;
                if let Some(value) = fields.get(&name).cloned() {
                    return match value {
                        serde_json::Value::String(s) => Ok(Value::String(lua.create_string(&s)?)),
                        other => lua.to_value(&other),
                    };
                }
            }

            if let Ok(serde_json::Value::Object(obj)) = body_for_input.json() {
                if let Some(value) = obj.get(&name).cloned() {
                    return lua.to_value(&value);
                }
            }

            Ok(Value::Nil)
        })?,
    )?;

    let body_for_file = body_loader.clone();
    let file_content_type = content_type.clone();
    t.set(
        "file",
        lua.create_function(move |lua, args: mlua::MultiValue| {
            let args = strip_method_self(args);
            let name_v = args
                .first()
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("file requires name".into()))?;
            let name: String = lua.from_value(name_v)?;
            let (_, multipart_files) = body_for_file
                .multipart(file_content_type.as_deref())
                .map_err(mlua::Error::external)?;
            match multipart_files.get(&name) {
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

    t.set(
        "ip",
        lua.create_function(move |_, (_req,): (Table,)| Ok(client_ip.clone()))?,
    )?;

    let body_for_json = body_loader.clone();
    t.set(
        "json",
        lua.create_function(move |lua, (_req,): (Table,)| {
            let v = body_for_json.json().map_err(mlua::Error::external)?;
            lua.to_value(&v)
        })?,
    )?;
    let body_for_text = body_loader.clone();
    t.set(
        "text",
        lua.create_function(move |lua, (_req,): (Table,)| {
            let body = body_for_text.bytes().map_err(mlua::Error::external)?;
            Ok(Value::String(lua.create_string(&body)?))
        })?,
    )?;
    let body_for_body = body_loader.clone();
    t.set(
        "body",
        lua.create_function(move |lua, (_req,): (Table,)| {
            let body = body_for_body.bytes().map_err(mlua::Error::external)?;
            Ok(Value::String(lua.create_string(&body)?))
        })?,
    )?;

    let params_clone = params.clone();
    let query_clone = query.clone();
    let headers_clone = headers.clone();
    let body_clone = body_loader.clone();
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
            let body = body_clone.bytes().map_err(mlua::Error::external)?;
            out.set("body", lua.create_string(&body)?)?;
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

    let body_for_validate = body_loader.clone();
    t.set(
        "validate",
        lua.create_function(move |lua, (_req, rules): (Table, Value)| {
            let input_j: serde_json::Value = match body_for_validate.json() {
                Ok(value) => value,
                Err(error) => {
                    let out = lua.create_table()?;
                    out.set("ok", false)?;
                    let errors = lua.create_table()?;
                    errors.set("_base", format!("invalid JSON body: {error}"))?;
                    out.set("errors", errors)?;
                    return Ok(out);
                }
            };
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
    let globals = lua.globals();
    if globals
        .get::<bool>("__bolt_string_callable")
        .unwrap_or(false)
    {
        return Ok(());
    }
    let mt = lua.create_table()?;
    let string_lib: Table = globals.get("string")?;
    mt.set("__index", string_lib)?;
    mt.set(
        "__call",
        lua.create_function(|_, (value, _): (String, Value)| Ok(value))?,
    )?;
    lua.set_type_metatable::<LuaString>(Some(mt));
    globals.set("__bolt_string_callable", true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::lua_value_to_response;
    use crate::session::{SessionConfig, SessionRuntime, SessionStore};
    use bolt_core::{AppConfig, BoltError, BoltMetrics};
    use bolt_lua::LuaRuntimePool;
    use bolt_view::ViewEngine;
    use http_body_util::BodyExt;
    use mlua::ObjectLike;
    use serde_json::json;
    use std::path::{Path, PathBuf};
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
        let config = AppConfig::load_from_root(&root, None).expect("load config");
        let metrics = BoltMetrics::new();
        let cache = Arc::new(
            CacheStore::from_section(&config.cache, config.server.workers.resolve())
                .expect("create cache store"),
        );
        let lua = LuaRuntimePool::new_with_metrics(
            1,
            PathBuf::from(&root),
            view.clone(),
            None,
            metrics.clone(),
            cache,
            50,
        )
        .expect("create runtime pool");
        let session_cfg = SessionConfig {
            cookie_name: "bolt_session".to_string(),
            lifetime_minutes: 120,
            secure: false,
            http_only: true,
            same_site: "Lax".to_string(),
        };
        let session_store = SessionStore::new_memory(root.clone(), 120);

        AppState {
            config: Arc::new(config),
            root,
            lua: Arc::new(lua),
            metrics,
            view,
            db: None,
            session: Some(SessionRuntime {
                config: session_cfg,
                store: session_store,
            }),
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
    fn client_ip_ignores_proxy_headers_unless_trusted() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 10.0.0.1"),
        );
        headers.insert("x-real-ip", HeaderValue::from_static("198.51.100.7"));

        assert_eq!(
            resolve_client_ip(&headers, Some("127.0.0.1"), false, 1),
            Some("127.0.0.1".into())
        );
        assert_eq!(
            resolve_client_ip(&headers, Some("127.0.0.1"), true, 1),
            Some("10.0.0.1".into())
        );
        assert_eq!(
            resolve_client_ip(&headers, Some("127.0.0.1"), true, 2),
            Some("203.0.113.9".into())
        );
    }

    #[test]
    fn query_values_are_percent_and_plus_decoded() {
        let query = parse_query("name=Ada+Lovelace&email=ada%40example.com&empty=");
        assert_eq!(
            query.get("name").and_then(|value| value.as_str()),
            Some("Ada Lovelace")
        );
        assert_eq!(
            query.get("email").and_then(|value| value.as_str()),
            Some("ada@example.com")
        );
        assert_eq!(
            query.get("empty").and_then(|value| value.as_str()),
            Some("")
        );
    }

    #[test]
    fn request_table_exposes_helpers() {
        let lua = Lua::new();
        let metrics = BoltMetrics::new();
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
            axum::body::Body::from(r#"{"name":"Bolt"}"#.to_string()),
            None,
            None,
            None,
            metrics.clone(),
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
            table.call_method::<String>("body", ()).expect("body()"),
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
        let metrics = BoltMetrics::new();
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
            axum::body::Body::from(r#"{"name":"Bolt"}"#.to_string()),
            None,
            None,
            None,
            metrics.clone(),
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
        let metrics = BoltMetrics::new();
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
            axum::body::Body::from(body.clone()),
            None,
            None,
            None,
            metrics.clone(),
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
        let metrics = BoltMetrics::new();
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
            axum::body::Body::from(body.clone()),
            None,
            None,
            None,
            metrics.clone(),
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
        let metrics = BoltMetrics::new();
        let status_response = lua.create_table().expect("status table");
        status_response.set("bolt_kind", "text").expect("kind");
        status_response.set("bolt_status", 404).expect("status");
        status_response.set("body", "missing").expect("body");
        let http_response = lua_value_to_response(
            &lua,
            &view,
            Path::new("."),
            Some(metrics.clone()),
            Value::Table(status_response),
        )
        .expect("convert status response");
        assert_eq!(http_response.status(), StatusCode::NOT_FOUND);

        let redirect_response = lua.create_table().expect("redirect table");
        redirect_response
            .set("bolt_kind", "redirect")
            .expect("kind");
        redirect_response
            .set("location", "/login")
            .expect("location");
        let http_response = lua_value_to_response(
            &lua,
            &view,
            Path::new("."),
            Some(metrics.clone()),
            Value::Table(redirect_response),
        )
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
            true,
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
    fn dispatch_request_loads_and_persists_hidden_session_state() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let state = test_app_state();
        let store = state
            .session
            .as_ref()
            .expect("session runtime")
            .store
            .clone();
        let id = store.create().expect("create session");
        rt.block_on(async {
            store
                .set(&id, json!({ "user_id": 42 }))
                .await
                .expect("save session");
        });
        let signed_cookie = store.sign_cookie(&id).expect("sign cookie");

        rt.block_on(async {
            state
                .lua
                .with_first_lua(|lua| {
                    let handler = lua
                        .create_function(|lua, ()| -> mlua::Result<Value> {
                            let session: Table = lua.globals().get("Session")?;
                            let user_id: Option<i64> = session.call_method("get", "user_id")?;
                            session
                                .call_method::<()>("set", ("user_id", user_id.unwrap_or(42) + 1))?;
                            let text: Function = lua.globals().get("text")?;
                            text.call::<Value>("ok")
                        })
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    let bolt: Table = lua
                        .globals()
                        .get("_bolt")
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    let handlers: Table = bolt
                        .get("handlers")
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    handlers
                        .set(1, handler)
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    bolt.set("handler_seq", 1)
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    Ok(())
                })
                .await
                .expect("install handler");
        });
        state
            .lua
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
                None,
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

        let loaded = rt
            .block_on(async { store.get(&id).await.expect("reload session") })
            .expect("session exists");
        assert_eq!(loaded["user_id"], 43);

        rt.block_on(async {
            state
                .lua
                .with_first_lua(|lua| {
                    let hidden: Value = lua
                        .globals()
                        .get("_bolt_session")
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    assert!(matches!(hidden, Value::Nil));
                    Ok(())
                })
                .await
                .expect("hidden session cleared");
        });
    }

    #[test]
    fn missing_route_uses_custom_not_found_hook_when_registered() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let state = test_app_state();
        rt.block_on(async {
            state
                .lua
                .with_first_lua(|lua| {
                    lua.load(
                        r#"
                        not_found(function(req)
                            return status(404).text("custom 404: " .. req.method .. " " .. req.path)
                        end)
                    "#,
                    )
                    .exec()
                    .map_err(|e| anyhow::anyhow!(e.to_string()))
                })
                .await
                .expect("register not found hook");
        });

        let response = rt.block_on(async {
            dispatch_request(
                &state,
                Method::GET,
                RouteMethod::Get,
                axum::http::Uri::from_static("/missing"),
                HeaderMap::new(),
                axum::body::Body::empty(),
                false,
                None,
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
                None,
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

    #[test]
    fn listen_url_shows_a_browsable_address_for_wildcard_binds() {
        assert_eq!(
            listen_url("0.0.0.0:3000".parse().expect("ipv4 addr")),
            "http://0.0.0.0:3000 (browse: http://127.0.0.1:3000)"
        );
        assert_eq!(
            listen_url("[::]:3000".parse().expect("ipv6 addr")),
            "http://[::]:3000 (browse: http://[::1]:3000)"
        );
        assert_eq!(
            listen_url("127.0.0.1:3000".parse().expect("localhost addr")),
            "http://127.0.0.1:3000"
        );
    }
}
