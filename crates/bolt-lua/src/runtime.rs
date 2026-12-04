//! Bolt Lua application VM: globals, route registration, loading `app/app.lua`.

use crate::queue::JobQueue;
use crate::registry::{RouteMethod, RouteRegistry};
use crate::validate::validate_object;
use anyhow::{Context, Result};
use bolt_core::{BoltMetrics, CacheDriver, CacheSection, DatabaseDriver, RouteDescriptor};
use bolt_db::{
    compile_count, compile_delete, compile_insert, compile_select, compile_update, query_cache_get,
    query_cache_set, DbPool, DbTransaction, QuerySpec,
};
use bolt_view::ViewEngine;
use chrono::{DateTime, Utc};
use mlua::{FromLua, Function, IntoLua, Lua, LuaSerdeExt, String as LuaString, Table, Value};
use redis::Commands;
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock, RwLock,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tera::{
    Filter as TeraFilter, Function as TeraFunction, Result as TeraResult, Value as TeraValue,
};
use tokio::task::JoinHandle;

type BackgroundTasks = Arc<Mutex<Vec<JoinHandle<()>>>>;
const MAX_MEMORY_CACHE_ENTRIES: usize = 10_000;
const REDIS_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_SESSION_KEY: &str = "__bolt_auth";
const AUTH_USER_ID_FIELD: &str = "user_id";
const HIDDEN_SESSION_KEY: &str = "_bolt_session";

#[doc(hidden)]
#[derive(Clone)]
pub enum CacheStore {
    Memory(
        Arc<RwLock<HashMap<String, CacheEntry>>>,
        u64,
        Arc<BoltMetrics>,
    ),
    Redis(Arc<RedisCache>, Arc<BoltMetrics>),
}

#[doc(hidden)]
#[derive(Clone)]
pub struct CacheEntry {
    value: JsonValue,
    expires_at: Option<Instant>,
}

#[doc(hidden)]
pub struct RedisCache {
    client: redis::Client,
    connections: Vec<Mutex<Option<redis::Connection>>>,
    next_slot: AtomicUsize,
    namespace: String,
    default_ttl_seconds: u64,
}

thread_local! {
    static CURRENT_LUA: std::cell::Cell<*const Lua> = const { std::cell::Cell::new(std::ptr::null()) };
}

impl CacheStore {
    fn memory(default_ttl_seconds: u64, metrics: Arc<BoltMetrics>) -> Self {
        Self::Memory(
            Arc::new(RwLock::new(HashMap::new())),
            default_ttl_seconds,
            metrics,
        )
    }

    pub fn with_metrics(self, metrics: Arc<BoltMetrics>) -> Self {
        match self {
            Self::Memory(entries, ttl, _) => Self::Memory(entries, ttl, metrics),
            Self::Redis(cache, _) => Self::Redis(cache, metrics),
        }
    }

    pub fn from_section(section: &CacheSection, workers: usize) -> Result<Self> {
        Self::from_section_with_metrics(section, Arc::new(BoltMetrics::default()), workers)
    }

    pub fn from_section_with_metrics(
        section: &CacheSection,
        metrics: Arc<BoltMetrics>,
        workers: usize,
    ) -> Result<Self> {
        match section.driver {
            CacheDriver::Memory => Ok(Self::memory(section.default_ttl_seconds, metrics)),
            CacheDriver::Redis => {
                let url = match std::env::var(&section.url_env) {
                    Ok(url) => url,
                    Err(_) => {
                        tracing::warn!(
                            target = "bolt.cache",
                            env = %section.url_env,
                            "redis cache URL missing, using in-memory cache"
                        );
                        return Ok(Self::memory(section.default_ttl_seconds, metrics));
                    }
                };
                let client = match redis::Client::open(url.as_str()) {
                    Ok(client) => client,
                    Err(e) => {
                        tracing::warn!(
                            target = "bolt.cache",
                            error = %e,
                            "open redis cache client failed, using in-memory cache"
                        );
                        return Ok(Self::memory(section.default_ttl_seconds, metrics));
                    }
                };
                match RedisCache::new(
                    client,
                    section.namespace.clone(),
                    section.default_ttl_seconds,
                    workers,
                ) {
                    Ok(redis) => Ok(Self::Redis(Arc::new(redis), metrics)),
                    Err(e) => {
                        tracing::warn!(
                            target = "bolt.cache",
                            error = %e,
                            "redis cache backend unavailable, using in-memory cache"
                        );
                        Ok(Self::memory(section.default_ttl_seconds, metrics))
                    }
                }
            }
        }
    }

    fn get(&self, key: &str) -> Result<Option<JsonValue>> {
        let metrics = match self {
            Self::Memory(_, _, metrics) | Self::Redis(_, metrics) => metrics.clone(),
        };
        metrics.add_cache_get_count();
        match self {
            Self::Memory(entries, _, metrics) => {
                let started = Instant::now();
                let mut guard = entries
                    .write()
                    .map_err(|e| anyhow::anyhow!("cache lock poisoned: {e}"))?;
                if let Some(entry) = guard.get(key).cloned() {
                    if entry
                        .expires_at
                        .is_some_and(|expires| Instant::now() >= expires)
                    {
                        guard.remove(key);
                        metrics.add_cache_get_ns(started.elapsed().as_nanos() as u64);
                        metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                        return Ok(None);
                    }
                    metrics.add_cache_get_ns(started.elapsed().as_nanos() as u64);
                    metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                    Ok(Some(entry.value))
                } else {
                    metrics.add_cache_get_ns(started.elapsed().as_nanos() as u64);
                    metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                    Ok(None)
                }
            }
            Self::Redis(cache, metrics) => {
                let started = Instant::now();
                let out = cache.get(key);
                metrics.add_cache_get_ns(started.elapsed().as_nanos() as u64);
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                out
            }
        }
    }

    fn set(&self, key: &str, value: JsonValue, ttl: Option<u64>) -> Result<()> {
        let metrics = match self {
            Self::Memory(_, _, metrics) | Self::Redis(_, metrics) => metrics.clone(),
        };
        metrics.add_cache_set_count();
        match self {
            Self::Memory(entries, _, metrics) => {
                let started = Instant::now();
                let expires_at = match ttl {
                    Some(seconds) => Some(
                        Instant::now()
                            .checked_add(Duration::from_secs(seconds))
                            .ok_or_else(|| anyhow::anyhow!("cache TTL is too large"))?,
                    ),
                    None => None,
                };
                let mut guard = entries
                    .write()
                    .map_err(|e| anyhow::anyhow!("cache lock poisoned: {e}"))?;
                if !guard.contains_key(key) && guard.len() >= MAX_MEMORY_CACHE_ENTRIES {
                    let now = Instant::now();
                    guard.retain(|_, entry| entry.expires_at.is_none_or(|expires| expires > now));
                    if guard.len() >= MAX_MEMORY_CACHE_ENTRIES {
                        if let Some(oldest) = guard.keys().next().cloned() {
                            guard.remove(&oldest);
                        }
                    }
                }
                guard.insert(key.to_string(), CacheEntry { value, expires_at });
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                Ok(())
            }
            Self::Redis(cache, metrics) => {
                let started = Instant::now();
                let out = cache.set(key, value, ttl);
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                out
            }
        }
    }

    fn delete(&self, key: &str) -> Result<bool> {
        match self {
            Self::Memory(entries, _, metrics) => {
                let started = Instant::now();
                let mut guard = entries
                    .write()
                    .map_err(|e| anyhow::anyhow!("cache lock poisoned: {e}"))?;
                let removed = guard.remove(key).is_some();
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                Ok(removed)
            }
            Self::Redis(cache, metrics) => {
                let started = Instant::now();
                let out = cache.delete(key);
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                out
            }
        }
    }

    fn has(&self, key: &str) -> Result<bool> {
        match self {
            Self::Memory(entries, _, metrics) => {
                let started = Instant::now();
                let mut guard = entries
                    .write()
                    .map_err(|e| anyhow::anyhow!("cache lock poisoned: {e}"))?;
                if let Some(entry) = guard.get(key).cloned() {
                    if entry
                        .expires_at
                        .is_some_and(|expires| Instant::now() >= expires)
                    {
                        guard.remove(key);
                        metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                        return Ok(false);
                    }
                    metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                    Ok(true)
                } else {
                    metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                    Ok(false)
                }
            }
            Self::Redis(cache, metrics) => {
                let started = Instant::now();
                let out = cache.has(key);
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                out
            }
        }
    }

    fn flush(&self) -> Result<usize> {
        match self {
            Self::Memory(entries, _, metrics) => {
                let started = Instant::now();
                let mut guard = entries
                    .write()
                    .map_err(|e| anyhow::anyhow!("cache lock poisoned: {e}"))?;
                let count = guard.len();
                guard.clear();
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                Ok(count)
            }
            Self::Redis(cache, metrics) => {
                let started = Instant::now();
                let out = cache.flush();
                metrics.add_cache_ns(started.elapsed().as_nanos() as u64);
                out
            }
        }
    }

    fn default_ttl_seconds(&self) -> u64 {
        match self {
            Self::Memory(_, ttl, _) => *ttl,
            Self::Redis(cache, _) => cache.default_ttl_seconds,
        }
    }
}

impl RedisCache {
    fn new(
        client: redis::Client,
        namespace: String,
        default_ttl_seconds: u64,
        workers: usize,
    ) -> Result<Self> {
        let slots = workers.max(1);
        let mut connections = Vec::with_capacity(slots);
        for _ in 0..slots {
            let mut connection = client
                .get_connection_with_timeout(REDIS_TIMEOUT)
                .context("connect to redis cache backend")?;
            let _ = connection.set_read_timeout(Some(REDIS_TIMEOUT));
            let _ = connection.set_write_timeout(Some(REDIS_TIMEOUT));
            let _: String = redis::cmd("PING")
                .query(&mut connection)
                .context("ping redis cache backend")?;
            connections.push(Mutex::new(Some(connection)));
        }
        Ok(Self {
            client,
            connections,
            next_slot: AtomicUsize::new(0),
            namespace,
            default_ttl_seconds,
        })
    }

    fn key(&self, key: &str) -> String {
        format!("{}:{}", self.namespace, key)
    }

    fn with_connection<T>(&self, f: impl FnOnce(&mut redis::Connection) -> Result<T>) -> Result<T> {
        let slot_idx = self.next_slot.fetch_add(1, Ordering::Relaxed) % self.connections.len();
        let slot = self
            .connections
            .get(slot_idx)
            .ok_or_else(|| anyhow::anyhow!("redis cache slot unavailable"))?;
        let mut guard = slot
            .lock()
            .map_err(|e| anyhow::anyhow!("redis cache slot lock poisoned: {e}"))?;
        if guard.is_none() {
            let mut connection = self
                .client
                .get_connection_with_timeout(REDIS_TIMEOUT)
                .context("connect to redis cache backend")?;
            let _ = connection.set_read_timeout(Some(REDIS_TIMEOUT));
            let _ = connection.set_write_timeout(Some(REDIS_TIMEOUT));
            let _: String = redis::cmd("PING")
                .query(&mut connection)
                .context("ping redis cache backend")?;
            *guard = Some(connection);
        }
        let conn = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("redis cache connection unavailable"))?;
        match f(conn) {
            Ok(value) => Ok(value),
            Err(err) => {
                *guard = None;
                Err(err)
            }
        }
    }

    fn get(&self, key: &str) -> Result<Option<JsonValue>> {
        let redis_key = self.key(key);
        self.with_connection(|conn| {
            let raw: Option<String> = conn.get(&redis_key)?;
            match raw {
                Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
                None => Ok(None),
            }
        })
    }

    fn set(&self, key: &str, value: JsonValue, ttl: Option<u64>) -> Result<()> {
        let redis_key = self.key(key);
        let raw = serde_json::to_string(&value)?;
        self.with_connection(|conn| {
            match ttl {
                Some(seconds) => {
                    let _: () = conn.set_ex(&redis_key, raw, seconds)?;
                }
                None => {
                    let _: () = conn.set(&redis_key, raw)?;
                }
            }
            Ok(())
        })
    }

    fn delete(&self, key: &str) -> Result<bool> {
        let redis_key = self.key(key);
        self.with_connection(|conn| {
            let removed: i32 = conn.del(&redis_key)?;
            Ok(removed > 0)
        })
    }

    fn has(&self, key: &str) -> Result<bool> {
        let redis_key = self.key(key);
        self.with_connection(|conn| {
            let exists: bool = conn.exists(&redis_key)?;
            Ok(exists)
        })
    }

    fn flush(&self) -> Result<usize> {
        let pattern = format!("{}:*", self.namespace);
        self.with_connection(|conn| {
            let mut cursor = 0u64;
            let mut removed = 0usize;
            loop {
                let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                    .arg(cursor)
                    .arg("MATCH")
                    .arg(&pattern)
                    .arg("COUNT")
                    .arg(500)
                    .query(conn)?;
                if !keys.is_empty() {
                    let deleted: i32 = conn.del(keys)?;
                    removed = removed.saturating_add(deleted.max(0) as usize);
                }
                cursor = next;
                if cursor == 0 {
                    break;
                }
            }
            Ok(removed)
        })
    }
}

#[derive(Clone)]
pub struct LuaState {
    inner: Arc<Lua>,
}

impl LuaState {
    fn new(lua: Lua) -> Self {
        Self {
            inner: Arc::new(lua),
        }
    }

    pub fn lock(&self) -> Result<LuaGuard<'_>, String> {
        Ok(LuaGuard { lua: &self.inner })
    }
}

pub struct LuaGuard<'a> {
    lua: &'a Lua,
}

impl std::ops::Deref for LuaGuard<'_> {
    type Target = Lua;

    fn deref(&self) -> &Self::Target {
        self.lua
    }
}

struct LuaScopeGuard {
    previous: *const Lua,
}

impl LuaScopeGuard {
    fn enter(lua: &Lua) -> Self {
        let previous = CURRENT_LUA.with(|slot| {
            let previous = slot.get();
            slot.set(lua as *const Lua);
            previous
        });
        Self { previous }
    }
}

impl Drop for LuaScopeGuard {
    fn drop(&mut self) {
        CURRENT_LUA.with(|slot| slot.set(self.previous));
    }
}

fn with_current_lua<T>(f: impl FnOnce(&Lua) -> Result<T, String>) -> Result<T, String> {
    let ptr = CURRENT_LUA.with(|slot| slot.get());
    if ptr.is_null() {
        return Err("no Lua runtime bound to the current worker thread".to_string());
    }
    // SAFETY: `ptr` is set only by `LuaScopeGuard` while the worker thread is executing a job.
    let lua = unsafe { &*ptr };
    f(lua)
}

struct LuaViewFilter {
    name: String,
}

impl TeraFilter for LuaViewFilter {
    fn filter(
        &self,
        value: &TeraValue,
        args: &std::collections::HashMap<String, TeraValue>,
    ) -> TeraResult<TeraValue> {
        with_current_lua(|lua| {
            let bolt: Table = lua.globals().get("_bolt").map_err(|e| e.to_string())?;
            let filters: Table = bolt.get("view_filters").map_err(|e| e.to_string())?;
            let func: Function = filters.get(self.name.as_str()).map_err(|e| e.to_string())?;
            let value_lua = lua.to_value(value).map_err(|e| e.to_string())?;
            let args_tbl = lua.create_table().map_err(|e| e.to_string())?;
            for (key, arg) in args {
                let arg_lua = lua.to_value(arg).map_err(|e| e.to_string())?;
                args_tbl
                    .set(key.as_str(), arg_lua)
                    .map_err(|e| e.to_string())?;
            }
            let out: Value = func
                .call((value_lua, args_tbl))
                .map_err(|e| e.to_string())?;
            lua.from_value(out).map_err(|e| e.to_string())
        })
        .map_err(tera::Error::msg)
    }

    fn is_safe(&self) -> bool {
        false
    }
}

struct LuaViewFunction {
    name: String,
}

impl TeraFunction for LuaViewFunction {
    fn call(&self, args: &std::collections::HashMap<String, TeraValue>) -> TeraResult<TeraValue> {
        with_current_lua(|lua| {
            let bolt: Table = lua.globals().get("_bolt").map_err(|e| e.to_string())?;
            let functions: Table = bolt.get("view_functions").map_err(|e| e.to_string())?;
            let func: Function = functions
                .get(self.name.as_str())
                .map_err(|e| e.to_string())?;
            let args_tbl = lua.create_table().map_err(|e| e.to_string())?;
            for (key, arg) in args {
                let arg_lua = lua.to_value(arg).map_err(|e| e.to_string())?;
                args_tbl
                    .set(key.as_str(), arg_lua)
                    .map_err(|e| e.to_string())?;
            }
            let out: Value = func.call(args_tbl).map_err(|e| e.to_string())?;
            lua.from_value(out).map_err(|e| e.to_string())
        })
        .map_err(tera::Error::msg)
    }

    fn is_safe(&self) -> bool {
        false
    }
}

#[derive(Clone)]
enum DbContext {
    Unavailable,
    Pool {
        db: Arc<DbPool>,
        metrics: Arc<BoltMetrics>,
        bridge: Arc<tokio::runtime::Runtime>,
    },
    Tx {
        tx: Arc<DbTransaction>,
        metrics: Arc<BoltMetrics>,
        bridge: Arc<tokio::runtime::Runtime>,
    },
}

impl DbContext {
    fn bridge(&self) -> Option<Arc<tokio::runtime::Runtime>> {
        match self {
            DbContext::Unavailable => None,
            DbContext::Pool { bridge, .. } | DbContext::Tx { bridge, .. } => Some(bridge.clone()),
        }
    }

    fn metrics(&self) -> Option<Arc<BoltMetrics>> {
        match self {
            DbContext::Unavailable => None,
            DbContext::Pool { metrics, .. } | DbContext::Tx { metrics, .. } => {
                Some(metrics.clone())
            }
        }
    }

    fn driver(&self) -> Result<DatabaseDriver> {
        Ok(match self {
            DbContext::Unavailable => {
                return Err(anyhow::anyhow!("database not configured"));
            }
            DbContext::Pool { db, .. } => db.driver(),
            DbContext::Tx { tx, .. } => tx.driver(),
        })
    }

    async fn query_json(&self, sql: &str, params: &[JsonValue]) -> Result<Vec<JsonValue>> {
        let out = match self {
            DbContext::Unavailable => Err(anyhow::anyhow!("database not configured")),
            DbContext::Pool {
                db,
                metrics,
                bridge: _bridge,
            } => db.query_json_with_metrics(metrics, sql, params).await,
            DbContext::Tx {
                tx,
                metrics,
                bridge: _bridge,
            } => {
                metrics.add_db_query_count();
                let start = Instant::now();
                let out = tx.query_json(sql, params).await;
                metrics.add_db_execute_ns(start.elapsed().as_nanos() as u64);
                out
            }
        };
        out
    }

    async fn query_one_json(&self, sql: &str, params: &[JsonValue]) -> Result<Option<JsonValue>> {
        let out = match self {
            DbContext::Unavailable => Err(anyhow::anyhow!("database not configured")),
            DbContext::Pool {
                db,
                metrics,
                bridge: _bridge,
            } => db.query_one_json_with_metrics(metrics, sql, params).await,
            DbContext::Tx {
                tx,
                metrics,
                bridge: _bridge,
            } => {
                metrics.add_db_query_count();
                let start = Instant::now();
                let out = tx.query_one_json(sql, params).await;
                metrics.add_db_execute_ns(start.elapsed().as_nanos() as u64);
                out
            }
        };
        out
    }

    async fn execute(&self, sql: &str, params: &[JsonValue]) -> Result<u64> {
        let out = match self {
            DbContext::Unavailable => Err(anyhow::anyhow!("database not configured")),
            DbContext::Pool {
                db,
                metrics,
                bridge: _bridge,
            } => db.execute_with_metrics(metrics, sql, params).await,
            DbContext::Tx {
                tx,
                metrics,
                bridge: _bridge,
            } => {
                metrics.add_db_query_count();
                let start = Instant::now();
                let out = tx.execute(sql, params).await;
                metrics.add_db_execute_ns(start.elapsed().as_nanos() as u64);
                out
            }
        };
        out
    }

    async fn begin_transaction(&self) -> Result<Self> {
        match self {
            DbContext::Unavailable => Err(anyhow::anyhow!("database not configured")),
            DbContext::Pool {
                db,
                metrics,
                bridge,
            } => {
                let tx = db.begin_transaction().await?;
                metrics.add_db_pool_wait_ns(tx.pool_wait_ns());
                Ok(DbContext::Tx {
                    tx: Arc::new(tx),
                    metrics: metrics.clone(),
                    bridge: bridge.clone(),
                })
            }
            DbContext::Tx { .. } => Err(anyhow::anyhow!("nested transactions are not supported")),
        }
    }

    async fn commit(&self) -> Result<()> {
        let out = match self {
            DbContext::Tx {
                tx,
                metrics,
                bridge: _bridge,
            } => {
                metrics.add_db_query_count();
                let start = Instant::now();
                let out = tx.commit().await;
                metrics.add_db_execute_ns(start.elapsed().as_nanos() as u64);
                out
            }
            DbContext::Pool { .. } | DbContext::Unavailable { .. } => {
                Err(anyhow::anyhow!("transaction not active"))
            }
        };
        out
    }

    async fn rollback(&self) -> Result<()> {
        let out = match self {
            DbContext::Tx {
                tx,
                metrics,
                bridge: _bridge,
            } => {
                metrics.add_db_query_count();
                let start = Instant::now();
                let out = tx.rollback().await;
                metrics.add_db_execute_ns(start.elapsed().as_nanos() as u64);
                out
            }
            DbContext::Pool { .. } | DbContext::Unavailable { .. } => {
                Err(anyhow::anyhow!("transaction not active"))
            }
        };
        out
    }
}

#[derive(Clone)]
pub struct LuaRuntime {
    pub lua: Arc<LuaState>,
    pub routes: RouteRegistry,
    pub serve_port_override: Arc<Mutex<Option<u16>>>,
    dispatch: Arc<OnceLock<tokio::sync::mpsc::Sender<WorkerCommand>>>,
    metrics: Arc<BoltMetrics>,
    db_bridge: Arc<tokio::runtime::Runtime>,
    app_root: PathBuf,
    view_engine: Arc<ViewEngine>,
    db: Option<Arc<DbPool>>,
    queue: JobQueue,
    cache: Arc<CacheStore>,
    bg_tasks: BackgroundTasks,
    runtime_handle: Option<tokio::runtime::Handle>,
    background_tasks_enabled: bool,
    max_execution_ms: u64,
    deadline_ms: Arc<AtomicU64>,
}

impl LuaRuntime {
    pub fn new(
        app_root: PathBuf,
        routes: RouteRegistry,
        view_engine: Arc<ViewEngine>,
        db: Option<Arc<DbPool>>,
    ) -> Result<Self> {
        let metrics = BoltMetrics::new();
        Self::new_with_metrics(
            app_root,
            routes,
            view_engine,
            db,
            metrics.clone(),
            Arc::new(CacheStore::memory(3600, metrics)),
            tokio::runtime::Handle::try_current().ok(),
            JobQueue::default(),
            true,
            50,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_metrics(
        app_root: PathBuf,
        routes: RouteRegistry,
        view_engine: Arc<ViewEngine>,
        db: Option<Arc<DbPool>>,
        metrics: Arc<BoltMetrics>,
        cache: Arc<CacheStore>,
        runtime_handle: Option<tokio::runtime::Handle>,
        queue: JobQueue,
        background_tasks_enabled: bool,
        max_execution_ms: u64,
    ) -> Result<Self> {
        let lua = Lua::new();
        let _ = lua.set_memory_limit(256 * 1024 * 1024);
        let deadline_ms = Arc::new(AtomicU64::new(0));
        if max_execution_ms > 0 {
            let hook_deadline = deadline_ms.clone();
            lua.set_hook(
                mlua::HookTriggers::new().every_nth_instruction(10_000),
                move |_, _| {
                    let deadline = hook_deadline.load(Ordering::Relaxed);
                    if deadline != 0 && now_millis() >= deadline {
                        return Err(mlua::Error::RuntimeError(
                            "Lua execution exceeded max_execution_ms".into(),
                        ));
                    }
                    Ok(mlua::VmState::Continue)
                },
            )?;
        }
        let lua = Arc::new(LuaState::new(lua));
        let bg_tasks: BackgroundTasks = Arc::new(Mutex::new(Vec::new()));
        let serve_port_override = Arc::new(Mutex::new(None));
        let dispatch = Arc::new(OnceLock::new());
        let cache = Arc::new((*cache).clone().with_metrics(metrics.clone()));
        let db_bridge = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| anyhow::anyhow!("create db bridge runtime: {e}"))?,
        );

        let mut rt = Self {
            lua: lua.clone(),
            routes,
            serve_port_override,
            dispatch,
            metrics,
            db_bridge,
            app_root,
            view_engine,
            db,
            queue,
            cache,
            bg_tasks: bg_tasks.clone(),
            runtime_handle,
            background_tasks_enabled,
            max_execution_ms,
            deadline_ms,
        };
        rt.register_globals()?;
        Ok(rt)
    }

    fn begin_execution(&self) {
        if self.max_execution_ms == 0 {
            self.deadline_ms.store(0, Ordering::Relaxed);
            return;
        }
        let deadline = now_millis().saturating_add(self.max_execution_ms);
        self.deadline_ms.store(deadline, Ordering::Relaxed);
    }

    fn end_execution(&self) {
        self.deadline_ms.store(0, Ordering::Relaxed);
    }

    pub fn read_serve_port(&self) -> Option<u16> {
        self.serve_port_override.lock().ok().and_then(|g| *g)
    }

    pub fn with_lua<T, F>(&self, f: F) -> Result<T, anyhow::Error>
    where
        F: FnOnce(&Lua) -> Result<T, anyhow::Error>,
    {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let _guard = LuaScopeGuard::enter(&lua);
        f(&lua)
    }

    fn bind_dispatch(&self, sender: tokio::sync::mpsc::Sender<WorkerCommand>) {
        let _ = self.dispatch.set(sender);
    }

    pub fn abort_background_tasks(&self) {
        if let Ok(mut g) = self.bg_tasks.lock() {
            for h in g.drain(..) {
                h.abort();
            }
        }
    }

    pub fn clear_routes(&self) {
        self.routes.clear();
    }

    pub fn to_matchit_path(path: &str) -> String {
        let path = path.trim();
        if path.is_empty() || path == "/" {
            return "/".to_string();
        }
        let mut out = String::new();
        for seg in path.split('/') {
            if seg.is_empty() {
                continue;
            }
            out.push('/');
            if let Some(p) = seg.strip_prefix(':') {
                out.push('{');
                out.push_str(p);
                out.push('}');
            } else {
                out.push_str(seg);
            }
        }
        if out.is_empty() {
            "/".into()
        } else {
            out
        }
    }

    pub fn setup_paths(&self, app_dir: &Path) -> Result<()> {
        let root = app_dir.parent().unwrap_or(app_dir);
        let project = root.to_string_lossy().replace('\\', "/");
        let app = app_dir.to_string_lossy().replace('\\', "/");
        let routes = root.join("routes").to_string_lossy().replace('\\', "/");
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        lua.load(format!(
            r#"package.path = package.path .. ";{project}/?.lua;{project}/?/init.lua;{app}/?.lua;{app}/?/init.lua;{routes}/?.lua;{routes}/?/init.lua""#
        ))
        .exec()?;
        Ok(())
    }

    pub fn load_app(&self, entry: &Path) -> Result<()> {
        if let Some(app_dir) = entry.parent() {
            self.load_config_modules(app_dir)?;
            self.load_middleware_modules(app_dir)?;
        }
        let path = entry.to_string_lossy().replace('\\', "/");
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        lua.load(format!(r#"return assert(loadfile("{path}"))()"#))
            .set_name("app/app.lua")
            .exec()
            .with_context(|| format!("failed to load {}", entry.display()))?;
        Ok(())
    }

    fn load_config_modules(&self, app_dir: &Path) -> Result<()> {
        let config_dir = app_dir.parent().unwrap_or(app_dir).join("config");
        if !config_dir.is_dir() {
            return Ok(());
        }

        let mut files = Vec::new();
        collect_lua_files(&config_dir, &mut files)?;
        files.sort();

        let root = app_dir.parent().unwrap_or(app_dir);
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let config_tbl: Table = lua.globals().get("Config")?;

        for file in files {
            let module = module_name_from_path(root, &file)?;
            let value: Value = lua
                .load(format!(r#"return require("{module}")"#))
                .set_name(&module)
                .eval()
                .with_context(|| format!("failed to load config {}", file.display()))?;

            if let Value::Nil = value {
                continue;
            }

            let rel = file.strip_prefix(&config_dir).with_context(|| {
                format!("{} is not under {}", file.display(), config_dir.display())
            })?;
            let mut parts: Vec<String> = rel
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect();
            if let Some(last) = parts.last_mut() {
                if let Some(stripped) = last.strip_suffix(".lua") {
                    *last = stripped.to_string();
                }
            }
            assign_config_value(&lua, &config_tbl, &parts, value)?;
        }

        Ok(())
    }

    fn load_middleware_modules(&self, app_dir: &Path) -> Result<()> {
        let middleware_dir = app_dir.join("middleware");
        if !middleware_dir.is_dir() {
            return Ok(());
        }

        let mut files = Vec::new();
        collect_lua_files(&middleware_dir, &mut files)?;
        files.sort();

        let root = app_dir.parent().unwrap_or(app_dir);
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let middleware_fn: Function = lua.globals().get("middleware")?;

        for file in files {
            let module = module_name_from_path(root, &file)?;
            let value: Value = lua
                .load(format!(r#"return require("{module}")"#))
                .set_name(&module)
                .eval()
                .with_context(|| format!("failed to load middleware {}", file.display()))?;

            match value {
                Value::Nil => {}
                Value::Function(func) => {
                    let name = middleware_name_from_path(&middleware_dir, &file)?;
                    middleware_fn.call::<()>((name, func))?;
                }
                Value::Table(tbl) => {
                    let name = match tbl.get::<Option<String>>("name")? {
                        Some(name) => name,
                        None => middleware_name_from_path(&middleware_dir, &file)?,
                    };
                    let handle: Function = tbl.get("handle")?;
                    middleware_fn.call::<()>((name, handle))?;
                }
                other => {
                    return Err(anyhow::anyhow!(
                        "middleware module {} must return nil, function, or table; got {other:?}",
                        file.display()
                    ));
                }
            }
        }

        Ok(())
    }

    fn register_globals(&mut self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let globals = lua.globals();
        let bolt = lua.create_table()?;
        bolt.set("handlers", lua.create_table()?)?;
        bolt.set("middlewares", lua.create_table()?)?;
        bolt.set("route_middlewares", lua.create_table()?)?;
        bolt.set("named_middlewares", lua.create_table()?)?;
        bolt.set("view_filters", lua.create_table()?)?;
        bolt.set("view_functions", lua.create_table()?)?;
        bolt.set("queue_handlers", lua.create_table()?)?;
        bolt.set("every_handlers", lua.create_table()?)?;
        bolt.set("handler_seq", 0)?;
        bolt.set("mw_seq", 0)?;
        globals.set("_bolt", bolt)?;

        let config_tbl = lua.create_table()?;
        globals.set("Config", config_tbl.clone())?;
        globals.set("config", config_tbl)?;

        let serve = self.serve_port_override.clone();
        let app = lua.create_table()?;
        app.set(
            "serve",
            lua.create_function(move |_, (_app, port): (Table, Option<u16>)| {
                if let Some(p) = port {
                    if let Ok(mut g) = serve.lock() {
                        *g = Some(p);
                    }
                }
                Ok(())
            })?,
        )?;
        globals.set("app", app)?;

        let routes = self.routes.clone();
        let route = lua.create_table()?;
        route.set(
            "get",
            lua.create_function({
                let routes = routes.clone();
                move |lua, (_route, args): (Table, mlua::MultiValue)| {
                    register_route_fn(lua, &routes, RouteMethod::Get, args)
                }
            })?,
        )?;

        route.set(
            "post",
            lua.create_function({
                let routes = routes.clone();
                move |lua, (_route, args): (Table, mlua::MultiValue)| {
                    register_route_fn(lua, &routes, RouteMethod::Post, args)
                }
            })?,
        )?;

        route.set(
            "put",
            lua.create_function({
                let routes = routes.clone();
                move |lua, (_route, args): (Table, mlua::MultiValue)| {
                    register_route_fn(lua, &routes, RouteMethod::Put, args)
                }
            })?,
        )?;

        route.set(
            "delete",
            lua.create_function({
                let routes = routes.clone();
                move |lua, (_route, args): (Table, mlua::MultiValue)| {
                    register_route_fn(lua, &routes, RouteMethod::Delete, args)
                }
            })?,
        )?;

        globals.set("Route", route.clone())?;
        globals.set("route", route)?;

        let mw = lua.create_function(|lua, args: mlua::MultiValue| {
            let bolt: Table = lua.globals().get("_bolt")?;
            let mids: Table = bolt.get("middlewares")?;
            let named: Table = bolt.get("named_middlewares")?;
            let mut it = args.into_iter();
            let first = it
                .next()
                .ok_or_else(|| mlua::Error::RuntimeError("middleware requires arguments".into()))?;
            let second = it.next();

            match (first, second) {
                (Value::Function(func), None) => {
                    let seq: u32 = bolt.get("mw_seq")?;
                    let next = seq + 1;
                    bolt.set("mw_seq", next)?;
                    mids.set(next, func)?;
                }
                (Value::String(name), Some(Value::Function(func))) => {
                    let name = name.to_str()?.to_string();
                    named.set(name, func)?;
                }
                (Value::Table(def), None) => {
                    let name: Option<String> = def.get("name")?;
                    let func: Function = def.get("handle")?;
                    let Some(name) = name else {
                        return Err(mlua::Error::RuntimeError(
                            "named middleware table requires name".into(),
                        ));
                    };
                    named.set(name, func)?;
                }
                _ => {
                    return Err(mlua::Error::RuntimeError(
                        "middleware expects (function) or (name, function)".into(),
                    ));
                }
            }
            Ok(())
        })?;
        globals.set("middleware", mw)?;

        let not_found = lua.create_function(|lua, handler: Function| {
            let bolt: Table = lua.globals().get("_bolt")?;
            bolt.set("not_found", handler)?;
            Ok(())
        })?;
        globals.set("not_found", not_found)?;

        drop(lua);
        self.register_helpers()?;
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        crate::helpers::register_helpers(&lua, &self.app_root)?;
        drop(lua);
        self.register_session_auth()?;
        self.register_log()?;
        self.register_db()?;
        self.register_cache()?;
        self.register_queue()?;
        self.register_fs()?;
        self.register_validate()?;
        self.register_every()?;
        Ok(())
    }

    fn register_helpers(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let globals = lua.globals();

        let text = lua.create_function(|lua, s: String| {
            let t = lua.create_table()?;
            t.set("bolt_kind", "text")?;
            t.set("body", s)?;
            Ok(t)
        })?;
        globals.set("text", text)?;

        let json_fn = lua.create_function(|lua, v: Value| {
            let t = lua.create_table()?;
            t.set("bolt_kind", "json")?;
            t.set("body", v)?;
            Ok(t)
        })?;
        globals.set("json", json_fn)?;

        let html = lua.create_function(|lua, s: String| {
            let t = lua.create_table()?;
            t.set("bolt_kind", "html")?;
            t.set("body", s)?;
            Ok(t)
        })?;
        globals.set("html", html)?;

        let view_fn = lua.create_function(|lua, (name, data): (String, Value)| {
            let t = lua.create_table()?;
            t.set("bolt_kind", "view")?;
            t.set("template", name)?;
            t.set("data", data)?;
            Ok(t)
        })?;
        globals.set("view", view_fn)?;

        let redirect = lua.create_function(|lua, loc: String| {
            let t = lua.create_table()?;
            t.set("bolt_kind", "redirect")?;
            t.set("location", loc)?;
            Ok(t)
        })?;
        globals.set("redirect", redirect)?;

        let env_tbl = lua.create_table()?;
        env_tbl.set(
            "get",
            lua.create_function(|_, (_env, key, default): (Table, String, Option<String>)| {
                match std::env::var(&key) {
                    Ok(value) => Ok(Some(value)),
                    Err(_) => Ok(default),
                }
            })?,
        )?;
        env_tbl.set(
            "has",
            lua.create_function(|_, (_env, key): (Table, String)| Ok(std::env::var(&key).is_ok()))?,
        )?;
        globals.set("Env", env_tbl.clone())?;
        globals.set("env", env_tbl)?;

        let prefix = self.view_engine.static_prefix().to_string();
        let css = lua.create_function(move |_, path: String| {
            let href = bolt_view::asset_tag(&prefix, &path);
            Ok(format!(r#"<link rel="stylesheet" href="{href}">"#))
        })?;
        globals.set("css", css)?;

        let prefix = self.view_engine.static_prefix().to_string();
        let js = lua.create_function(move |_, path: String| {
            let src = bolt_view::asset_tag(&prefix, &path);
            Ok(format!(r#"<script src="{src}"></script>"#))
        })?;
        globals.set("js", js)?;

        let prefix = self.view_engine.static_prefix().to_string();
        let asset =
            lua.create_function(move |_, path: String| Ok(bolt_view::asset_tag(&prefix, &path)))?;
        globals.set("asset", asset)?;

        let view_engine = self.view_engine.clone();
        let view_engine_render = view_engine.clone();
        let metrics = self.metrics.clone();
        let view_render = lua.create_function(move |lua, args: mlua::MultiValue| {
            let args = strip_method_self(args);
            let name_v = args
                .first()
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("view requires template name".into()))?;
            let data_v = args.get(1).cloned().unwrap_or(Value::Nil);
            let name: String = lua.from_value(name_v)?;
            let data_j: serde_json::Value = lua.from_value(data_v.clone())?;
            let render_started = Instant::now();
            let html = view_engine_render
                .render_named(&name, data_j)
                .map_err(mlua::Error::external)?;
            metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
            let t = lua.create_table()?;
            t.set("bolt_kind", "view")?;
            t.set("template", name)?;
            t.set("data", data_v)?;
            t.set("body", html)?;
            Ok(t)
        })?;
        let view_tbl = lua.create_table()?;
        view_tbl.set("render", view_render.clone())?;
        let view_engine_filter = view_engine.clone();
        view_tbl.set(
            "filter",
            lua.create_function(move |lua, (_view, name, func): (Table, String, Function)| {
                let bolt: Table = lua.globals().get("_bolt")?;
                let filters: Table = bolt.get("view_filters")?;
                filters.set(name.clone(), func)?;
                view_engine_filter
                    .register_filter(name.clone(), LuaViewFilter { name: name.clone() })
                    .map_err(mlua::Error::external)?;
                Ok(())
            })?,
        )?;
        let view_engine_function = view_engine.clone();
        view_tbl.set(
            "register_function",
            lua.create_function(move |lua, (_view, name, func): (Table, String, Function)| {
                let bolt: Table = lua.globals().get("_bolt")?;
                let functions: Table = bolt.get("view_functions")?;
                functions.set(name.clone(), func)?;
                view_engine_function
                    .register_function(name.clone(), LuaViewFunction { name: name.clone() })
                    .map_err(mlua::Error::external)?;
                Ok(())
            })?,
        )?;
        globals.set("View", view_tbl)?;
        globals.set("view", view_render)?;

        let response_view_engine = self.view_engine.clone();
        let response_view_metrics = self.metrics.clone();
        let response_status_metrics = self.metrics.clone();
        let response_tbl = lua.create_table()?;
        response_tbl.set(
            "text",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let mut args = strip_method_self(args);
                let body_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("text requires body".into()))?;
                let body: String = lua.from_value(body_v)?;
                let status = if args.len() > 1 {
                    Some(lua.from_value(args.remove(1))?)
                } else {
                    None
                };
                make_response(lua, "text", body, status)
            })?,
        )?;
        response_tbl.set(
            "json",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let mut args = strip_method_self(args);
                let body_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("json requires body".into()))?;
                let status = if args.len() > 1 {
                    Some(lua.from_value(args.remove(1))?)
                } else {
                    None
                };
                make_response(lua, "json", body_v, status)
            })?,
        )?;
        response_tbl.set(
            "html",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let mut args = strip_method_self(args);
                let body_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("html requires body".into()))?;
                let body: String = lua.from_value(body_v)?;
                let status = if args.len() > 1 {
                    Some(lua.from_value(args.remove(1))?)
                } else {
                    None
                };
                make_response(lua, "html", body, status)
            })?,
        )?;
        response_tbl.set(
            "redirect",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let args = strip_method_self(args);
                let url_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("redirect requires url".into()))?;
                let url: String = lua.from_value(url_v)?;
                make_response(lua, "redirect", url, None)
            })?,
        )?;
        response_tbl.set(
            "not_found",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let mut args = strip_method_self(args);
                let message = if args.is_empty() {
                    None
                } else {
                    Some(lua.from_value(args.remove(0))?)
                };
                make_response(
                    lua,
                    "text",
                    message.unwrap_or_else(|| "not found".to_string()),
                    Some(404),
                )
            })?,
        )?;
        response_tbl.set(
            "download",
            lua.create_function(|lua, args: mlua::MultiValue| {
                let args = strip_method_self(args);
                let path_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("download requires path".into()))?;
                let path: String = lua.from_value(path_v)?;
                make_response(lua, "download", path, None)
            })?,
        )?;
        response_tbl.set(
            "view",
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let mut args = strip_method_self(args);
                if args.len() < 2 {
                    return Err(mlua::Error::RuntimeError(
                        "view requires name and data".into(),
                    ));
                }
                let name_v = args.remove(0);
                let data = args.remove(0);
                let name: String = lua.from_value(name_v)?;
                let data_j: serde_json::Value = lua.from_value(data)?;
                let render_started = Instant::now();
                let html = response_view_engine
                    .render_named(&name, data_j)
                    .map_err(mlua::Error::external)?;
                response_view_metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
                make_response(lua, "html", html, None)
            })?,
        )?;
        response_tbl.set(
            "status",
            lua.create_function({
                let response_view_engine = self.view_engine.clone();
                move |lua, args: mlua::MultiValue| {
                    let args = strip_method_self(args);
                    let code_v = args
                        .first()
                        .cloned()
                        .ok_or_else(|| mlua::Error::RuntimeError("status requires code".into()))?;
                    let code: u16 = lua.from_value(code_v)?;
                    let st = lua.create_table()?;
                    let c = code;
                    st.set(
                        "json",
                        lua.create_function(move |lua, args: mlua::MultiValue| {
                            let args = strip_method_self(args);
                            let body = args.first().cloned().ok_or_else(|| {
                                mlua::Error::RuntimeError("json requires body".into())
                            })?;
                            make_response(lua, "json", body, Some(c))
                        })?,
                    )?;
                    let c = code;
                    st.set(
                        "text",
                        lua.create_function(move |lua, args: mlua::MultiValue| {
                            let args = strip_method_self(args);
                            let body_v = args.first().cloned().ok_or_else(|| {
                                mlua::Error::RuntimeError("text requires body".into())
                            })?;
                            let body: String = lua.from_value(body_v)?;
                            make_response(lua, "text", body, Some(c))
                        })?,
                    )?;
                    let c = code;
                    st.set(
                        "html",
                        lua.create_function(move |lua, args: mlua::MultiValue| {
                            let args = strip_method_self(args);
                            let body_v = args.first().cloned().ok_or_else(|| {
                                mlua::Error::RuntimeError("html requires body".into())
                            })?;
                            let body: String = lua.from_value(body_v)?;
                            make_response(lua, "html", body, Some(c))
                        })?,
                    )?;
                    let response_view_engine = response_view_engine.clone();
                    let metrics = response_status_metrics.clone();
                    let c = code;
                    st.set(
                        "view",
                        lua.create_function(move |lua, args: mlua::MultiValue| {
                            let mut args = strip_method_self(args);
                            if args.len() < 2 {
                                return Err(mlua::Error::RuntimeError(
                                    "view requires name and data".into(),
                                ));
                            }
                            let name_v = args.remove(0);
                            let data = args.remove(0);
                            let name: String = lua.from_value(name_v)?;
                            let data_j: serde_json::Value = lua.from_value(data)?;
                            let render_started = Instant::now();
                            let html = response_view_engine
                                .render_named(&name, data_j)
                                .map_err(mlua::Error::external)?;
                            metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
                            make_response(lua, "html", html, Some(c))
                        })?,
                    )?;
                    Ok(st)
                }
            })?,
        )?;
        globals.set("Response", response_tbl.clone())?;
        globals.set("response", response_tbl)?;

        let status_view_engine = self.view_engine.clone();
        let status_metrics = self.metrics.clone();
        let status_fn =
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let args = strip_method_self(args);
                let code_v = args
                    .first()
                    .cloned()
                    .ok_or_else(|| mlua::Error::RuntimeError("status requires code".into()))?;
                let code: u16 = lua.from_value(code_v)?;
                let st = lua.create_table()?;
                let c = code;
                st.set(
                    "json",
                    lua.create_function(move |lua, args: mlua::MultiValue| {
                        let args = strip_method_self(args);
                        let body = args.first().cloned().ok_or_else(|| {
                            mlua::Error::RuntimeError("json requires body".into())
                        })?;
                        make_response(lua, "json", body, Some(c))
                    })?,
                )?;
                let c = code;
                st.set(
                    "text",
                    lua.create_function(move |lua, args: mlua::MultiValue| {
                        let args = strip_method_self(args);
                        let body_v = args.first().cloned().ok_or_else(|| {
                            mlua::Error::RuntimeError("text requires body".into())
                        })?;
                        let body: String = lua.from_value(body_v)?;
                        make_response(lua, "text", body, Some(c))
                    })?,
                )?;
                let c = code;
                st.set(
                    "html",
                    lua.create_function(move |lua, args: mlua::MultiValue| {
                        let args = strip_method_self(args);
                        let body_v = args.first().cloned().ok_or_else(|| {
                            mlua::Error::RuntimeError("html requires body".into())
                        })?;
                        let body: String = lua.from_value(body_v)?;
                        make_response(lua, "html", body, Some(c))
                    })?,
                )?;
                let view_engine = status_view_engine.clone();
                let metrics = status_metrics.clone();
                let c = code;
                st.set(
                    "view",
                    lua.create_function(move |lua, args: mlua::MultiValue| {
                        let mut args = strip_method_self(args);
                        if args.len() < 2 {
                            return Err(mlua::Error::RuntimeError(
                                "view requires name and data".into(),
                            ));
                        }
                        let name_v = args.remove(0);
                        let data = args.remove(0);
                        let name: String = lua.from_value(name_v)?;
                        let data_j: serde_json::Value = lua.from_value(data)?;
                        let render_started = Instant::now();
                        let html = view_engine
                            .render_named(&name, data_j)
                            .map_err(mlua::Error::external)?;
                        metrics.add_template_ns(render_started.elapsed().as_nanos() as u64);
                        make_response(lua, "html", html, Some(c))
                    })?,
                )?;
                Ok(st)
            })?;
        globals.set("status", status_fn)?;

        Ok(())
    }

    fn register_session_auth(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let globals = lua.globals();

        let session_tbl = lua.create_table()?;
        session_tbl.set(
            "get",
            lua.create_function(|lua, (_session, key): (Table, String)| {
                if is_reserved_session_key(&key) {
                    return Ok(Value::Nil);
                }
                let data = session_data_table(lua)?;
                let value = data.get::<Value>(key)?;
                clone_session_value(lua, value)
            })?,
        )?;
        session_tbl.set(
            "set",
            lua.create_function(|lua, (_session, key, value): (Table, String, Value)| {
                if is_reserved_session_key(&key) {
                    return Err(mlua::Error::RuntimeError("reserved session key".into()));
                }
                let data = session_data_table(lua)?;
                let value = clone_session_value(lua, value)?;
                data.set(key, value)?;
                mark_session_dirty(lua)?;
                Ok(())
            })?,
        )?;
        session_tbl.set(
            "forget",
            lua.create_function(|lua, (_session, key): (Table, String)| {
                if is_reserved_session_key(&key) {
                    return Err(mlua::Error::RuntimeError("reserved session key".into()));
                }
                let data = session_data_table(lua)?;
                data.raw_set(key, Value::Nil)?;
                mark_session_dirty(lua)?;
                Ok(())
            })?,
        )?;
        session_tbl.set(
            "all",
            lua.create_function(|lua, (_session,): (Table,)| {
                let data = session_data_table(lua)?;
                clone_lua_table(lua, data)
            })?,
        )?;
        globals.set("Session", session_tbl.clone())?;
        globals.set("session", session_tbl)?;

        let auth_tbl = lua.create_table()?;
        auth_tbl.set(
            "user",
            lua.create_function(|lua, (_auth,): (Table,)| {
                let user_id = auth_user_id(lua)?;
                let Some(user_id) = user_id else {
                    return Ok(None);
                };
                let Some(lookup) = auth_lookup(lua)? else {
                    return Ok(None);
                };
                let result: Value = lookup.call(user_id)?;
                match result {
                    Value::Nil => Ok(None),
                    other => clone_session_value(lua, other).map(Some),
                }
            })?,
        )?;
        auth_tbl.set(
            "check",
            lua.create_function(|lua, (_auth,): (Table,)| {
                let Some(user_id) = auth_user_id(lua)? else {
                    return Ok(false);
                };
                let Some(lookup) = auth_lookup(lua)? else {
                    return Ok(true);
                };
                let result: Value = lookup.call(user_id)?;
                Ok(!matches!(result, Value::Nil))
            })?,
        )?;
        auth_tbl.set(
            "login",
            lua.create_function(|lua, (_auth, user): (Table, Value)| {
                let session = session_state(lua)?;
                let rotate = auth_user_id(lua)?.is_none();
                let data = session_data_table(lua)?;
                if rotate {
                    // Rotate anonymous/pre-auth sessions to prevent session fixation.
                    session.set("id", uuid::Uuid::new_v4().simple().to_string())?;
                }
                let auth = lua.create_table()?;
                let user_id = to_user_id(lua, user)?;
                auth.set(AUTH_USER_ID_FIELD, user_id)?;
                data.set(AUTH_SESSION_KEY, auth)?;
                mark_session_dirty(lua)?;
                Ok(())
            })?,
        )?;
        auth_tbl.set(
            "logout",
            lua.create_function(|lua, (_auth,): (Table,)| {
                let data = session_data_table(lua)?;
                data.raw_set(AUTH_SESSION_KEY, Value::Nil)?;
                mark_session_dirty(lua)?;
                Ok(())
            })?,
        )?;
        globals.set("Auth", auth_tbl.clone())?;
        globals.set("auth", auth_tbl)?;

        Ok(())
    }

    fn register_log(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let log = lua.create_table()?;
        log.set("info", make_log_method(&lua, "info")?)?;
        log.set("warn", make_log_method(&lua, "warn")?)?;
        log.set("error", make_log_method(&lua, "error")?)?;
        log.set("debug", make_log_method(&lua, "debug")?)?;
        log.set("exception", make_log_method(&lua, "exception")?)?;
        lua.globals().set("Log", log.clone())?;
        lua.globals().set("log", log)?;
        Ok(())
    }

    fn register_db(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let globals = lua.globals();
        let ctx = match self.db.clone() {
            Some(db) => DbContext::Pool {
                db,
                metrics: self.metrics.clone(),
                bridge: self.db_bridge.clone(),
            },
            None => DbContext::Unavailable,
        };
        let db_tbl = make_db_api_table(&lua, ctx, self.db_bridge.clone())?;
        globals.set("DB", db_tbl.clone())?;
        globals.set("db", db_tbl)?;

        if let Some(db) = self.db.clone() {
            let rust_db_tbl =
                make_rust_db_api_table(&lua, db, self.metrics.clone(), self.db_bridge.clone())?;
            globals.set("RustDB", rust_db_tbl.clone())?;
            globals.set("rustdb", rust_db_tbl)?;
        }
        Ok(())
    }

    fn register_cache(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let cache = self.cache.clone();
        let get = lua.create_function(move |lua, (_cache, key): (Table, String)| {
            match cache.get(&key).map_err(mlua::Error::external)? {
                Some(v) => lua.to_value(&v),
                None => Ok(Value::Nil),
            }
        })?;

        let cache = self.cache.clone();
        let set = lua.create_function(move |lua, args: mlua::MultiValue| {
            let mut args: Vec<Value> = args.into_iter().collect();
            while matches!(args.first(), Some(Value::Table(_))) {
                args.remove(0);
            }
            let key_v = args
                .first()
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("cache set requires key".into()))?;
            let val_v = args
                .get(1)
                .cloned()
                .ok_or_else(|| mlua::Error::RuntimeError("cache set requires value".into()))?;
            let ttl = args.get(2).and_then(|value| match value {
                Value::Integer(v) if *v >= 0 => Some(*v as u64),
                Value::Number(v) if *v >= 0.0 => Some(*v as u64),
                _ => None,
            });
            let key: String = lua.from_value(key_v)?;
            let value: JsonValue = lua.from_value(val_v)?;
            cache.set(&key, value, ttl).map_err(mlua::Error::external)?;
            Ok(())
        })?;

        let cache = self.cache.clone();
        let del = lua.create_function(move |_, (_cache, key): (Table, String)| {
            let _ = cache.delete(&key).map_err(mlua::Error::external)?;
            Ok(())
        })?;

        let cache = self.cache.clone();
        let has = lua.create_function(move |_, (_cache, key): (Table, String)| {
            cache.has(&key).map_err(mlua::Error::external)
        })?;

        let cache = self.cache.clone();
        let flush = lua.create_function(move |_, (_cache,): (Table,)| {
            let removed = cache.flush().map_err(mlua::Error::external)?;
            Ok(removed)
        })?;

        let cache = self.cache.clone();
        let remember =
            lua.create_function(move |lua, args: mlua::MultiValue| -> mlua::Result<Value> {
                let mut args: Vec<Value> = args.into_iter().collect();
                while matches!(args.first(), Some(Value::Table(_))) {
                    args.remove(0);
                }
                let key_v = args.first().cloned().ok_or_else(|| {
                    mlua::Error::RuntimeError("cache remember requires key".into())
                })?;
                let (ttl, callback_v) = match args.len() {
                    2 => (cache.default_ttl_seconds(), args[1].clone()),
                    3.. => {
                        let ttl = match &args[1] {
                            Value::Integer(v) if *v >= 0 => *v as u64,
                            Value::Number(v) if *v >= 0.0 => *v as u64,
                            _ => {
                                return Err(mlua::Error::RuntimeError(
                                    "cache remember ttl must be a non-negative number".into(),
                                ))
                            }
                        };
                        (ttl, args[2].clone())
                    }
                    _ => {
                        return Err(mlua::Error::RuntimeError(
                            "cache remember requires callback".into(),
                        ))
                    }
                };
                let key: String = lua.from_value(key_v)?;
                if let Some(v) = cache.get(&key).map_err(mlua::Error::external)? {
                    return lua.to_value(&v);
                }
                let callback: Function = match callback_v {
                    Value::Function(f) => f,
                    _ => {
                        return Err(mlua::Error::RuntimeError(
                            "cache remember requires callback function".into(),
                        ))
                    }
                };
                let computed: Value = callback.call(())?;
                let json: JsonValue = lua.from_value(computed.clone())?;
                cache
                    .set(&key, json, Some(ttl))
                    .map_err(mlua::Error::external)?;
                Ok(computed)
            })?;

        let tbl = lua.create_table()?;
        tbl.set("get", get)?;
        tbl.set("set", set)?;
        tbl.set("delete", del.clone())?;
        tbl.set("del", del)?;
        tbl.set("has", has)?;
        tbl.set("remember", remember)?;
        tbl.set("flush", flush)?;
        lua.globals().set("Cache", tbl.clone())?;
        lua.globals().set("cache", tbl)?;
        Ok(())
    }

    fn register_queue(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let queue = self.queue.clone();
        let metrics = self.metrics.clone();
        let push = lua.create_function(move |lua, (name, data): (String, Value)| {
            let v: JsonValue = lua.from_value(data)?;
            queue.push(&name, v).map_err(mlua::Error::external)?;
            Ok(())
        })?;

        let queue = self.queue.clone();
        let bg = self.bg_tasks.clone();
        let dispatch = self.dispatch.clone();
        let runtime_handle = self.runtime_handle.clone();
        let background_tasks_enabled = self.background_tasks_enabled;
        let consume = lua.create_function(move |lua, (name, func): (String, Function)| {
            if !background_tasks_enabled {
                return Ok(());
            }
            let runtime_handle = runtime_handle.clone().ok_or_else(|| {
                mlua::Error::RuntimeError("queue consumers require a running Tokio runtime".into())
            })?;
            let bolt: Table = lua.globals().get("_bolt")?;
            let qh: Table = bolt.get("queue_handlers")?;
            qh.set(name.as_str(), func)?;
            let dispatch = dispatch.clone();
            let qname = name.clone();
            let queue_metrics = metrics.clone();
            let handle = queue
                .consume(&name, &runtime_handle, move |job| {
                    let dispatch = dispatch.clone();
                    let qname = qname.clone();
                    let queue_metrics = queue_metrics.clone();
                    async move {
                        let Some(sender) = dispatch.get().cloned() else {
                            tracing::error!(target = "bolt.lua", "queue dispatch unavailable");
                            return;
                        };
                        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
                        let work = LuaJob {
                            func: Some(move |lua: &Lua| {
                                let bolt: Table = lua.globals().get("_bolt")?;
                                let qh: Table = bolt.get("queue_handlers")?;
                                let f: Function = qh.get(qname.as_str())?;
                                let v = lua.to_value(&job)?;
                                f.call::<()>(v)?;
                                Ok(())
                            }),
                            reply: reply_tx,
                        };
                        let dispatch_started = Instant::now();
                        if let Err(e) = sender.send(WorkerCommand::Run(Box::new(work))).await {
                            tracing::error!(target = "bolt.lua", "queue dispatch send: {e}");
                        }
                        queue_metrics
                            .add_queue_dispatch_ns(dispatch_started.elapsed().as_nanos() as u64);
                    }
                })
                .map_err(mlua::Error::external)?;
            if let Ok(mut g) = bg.lock() {
                g.push(handle);
            }
            Ok(())
        })?;

        let tbl = lua.create_table()?;
        tbl.set("push", push)?;
        tbl.set("consume", consume)?;
        lua.globals().set("queue", tbl)?;
        Ok(())
    }

    fn register_fs(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let globals = lua.globals();

        let storage_root = self.app_root.join("storage");
        let public_root = self.app_root.join("public");
        let file_root = self.app_root.clone();

        let storage_tbl = register_file_root(&lua, "storage", storage_root)?;
        let public_tbl = register_file_root(&lua, "public", public_root)?;
        let file_tbl = register_file_root(&lua, "file", file_root)?;

        let path_tbl = lua.create_table()?;
        path_tbl.set(
            "join",
            lua.create_function(|_, (_path, parts): (Table, mlua::Variadic<String>)| {
                let mut out = PathBuf::new();
                for part in parts {
                    out.push(part);
                }
                Ok(path_to_lua_string(&out))
            })?,
        )?;
        path_tbl.set(
            "basename",
            lua.create_function(|_, (_path, value): (Table, String)| {
                let path = Path::new(&value);
                Ok(path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default())
            })?,
        )?;
        path_tbl.set(
            "dirname",
            lua.create_function(|_, (_path, value): (Table, String)| {
                let path = Path::new(&value);
                Ok(path
                    .parent()
                    .map(path_to_lua_string)
                    .unwrap_or_else(|| ".".to_string()))
            })?,
        )?;
        path_tbl.set(
            "ext",
            lua.create_function(|_, (_path, value): (Table, String)| {
                let path = Path::new(&value);
                Ok(path
                    .extension()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default())
            })?,
        )?;

        globals.set("Storage", storage_tbl.clone())?;
        globals.set("storage", storage_tbl)?;
        globals.set("Public", public_tbl.clone())?;
        globals.set("public", public_tbl)?;
        globals.set("File", file_tbl.clone())?;
        globals.set("file", file_tbl)?;
        globals.set("Path", path_tbl.clone())?;
        globals.set("path", path_tbl)?;
        Ok(())
    }

    fn register_validate(&self) -> Result<()> {
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let validate_fn = lua.create_function(|lua, (input, rules): (Value, Value)| {
            let input_j: JsonValue = lua.from_value(input)?;
            let rules_j: JsonValue = lua.from_value(rules)?;
            let res = validate_object(&input_j, &rules_j);
            let t = lua.create_table()?;
            t.set("ok", res.ok)?;
            t.set("errors", lua.to_value(&res.errors)?)?;
            Ok(t)
        })?;
        lua.globals().set("validate", validate_fn)?;
        Ok(())
    }

    fn register_every(&self) -> Result<()> {
        let bg = self.bg_tasks.clone();
        let dispatch = self.dispatch.clone();
        let runtime_handle = self.runtime_handle.clone();
        let background_tasks_enabled = self.background_tasks_enabled;
        let lua = self
            .lua
            .lock()
            .map_err(|e| anyhow::anyhow!("lua access: {e}"))?;
        let every = lua.create_function(move |lua, (spec, func): (String, Function)| {
            if !background_tasks_enabled {
                return Ok(());
            }
            let runtime_handle = runtime_handle.clone().ok_or_else(|| {
                mlua::Error::RuntimeError("every() requires a running Tokio runtime".into())
            })?;
            let dur = parse_duration(&spec)
                .map_err(|e| mlua::Error::RuntimeError(format!("every(): {e}")))?;
            let bolt: Table = lua.globals().get("_bolt")?;
            let eh: Table = bolt.get("every_handlers")?;
            let seq: u32 = (eh.raw_len() + 1) as u32;
            eh.set(seq, func)?;
            let dispatch = dispatch.clone();
            let handle = runtime_handle.spawn(async move {
                let mut tick = tokio::time::interval(dur);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    let Some(sender) = dispatch.get().cloned() else {
                        return;
                    };
                    let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
                    let work = LuaJob {
                        func: Some(move |lua: &Lua| {
                            let bolt: Table = lua.globals().get("_bolt")?;
                            let eh: Table = bolt.get("every_handlers")?;
                            let f: Function = eh.get(seq)?;
                            f.call::<()>(())?;
                            Ok(())
                        }),
                        reply: reply_tx,
                    };
                    if sender
                        .send(WorkerCommand::Run(Box::new(work)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
            if let Ok(mut g) = bg.lock() {
                g.push(handle);
            }
            Ok(())
        })?;
        lua.globals().set("every", every)?;
        Ok(())
    }
}

impl Drop for LuaRuntime {
    fn drop(&mut self) {
        self.abort_background_tasks();
    }
}

fn run_db_sync_on<T, F, Fut>(runtime: &tokio::runtime::Runtime, make: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    runtime.block_on(make())
}

fn run_db_sync_on_with_metrics<T, F, Fut>(
    runtime: &tokio::runtime::Runtime,
    metrics: Arc<BoltMetrics>,
    make: F,
) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    let started = Instant::now();
    let out = run_db_sync_on(runtime, make);
    metrics.add_lua_db_bridge_ns(started.elapsed().as_nanos() as u64);
    out
}

fn make_db_api_table(
    lua: &Lua,
    ctx: DbContext,
    bridge: Arc<tokio::runtime::Runtime>,
) -> mlua::Result<Table> {
    let db_tbl = lua.create_table()?;
    register_db_methods(lua, &db_tbl, ctx, bridge)?;
    Ok(db_tbl)
}

fn make_rust_db_api_table(
    lua: &Lua,
    db: Arc<DbPool>,
    metrics: Arc<BoltMetrics>,
    bridge: Arc<tokio::runtime::Runtime>,
) -> mlua::Result<Table> {
    let db_tbl = lua.create_table()?;

    let query_db = db.clone();
    let query_metrics = metrics.clone();
    let query_bridge = bridge.clone();
    db_tbl.set(
        "query_one",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            let row = run_db_sync_on_with_metrics(&query_bridge, query_metrics.clone(), {
                let query_db = query_db.clone();
                let query_metrics = query_metrics.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move {
                    query_db
                        .query_one_json_with_metrics(&query_metrics, &sql, &params)
                        .await
                }
            })
            .map_err(mlua::Error::external)?;
            match row {
                Some(v) => lua.to_value(&v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let query_db = db.clone();
    let query_metrics = metrics.clone();
    let query_bridge = bridge.clone();
    db_tbl.set(
        "query",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            let rows = run_db_sync_on_with_metrics(&query_bridge, query_metrics.clone(), {
                let query_db = query_db.clone();
                let query_metrics = query_metrics.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move {
                    query_db
                        .query_json_with_metrics(&query_metrics, &sql, &params)
                        .await
                }
            })
            .map_err(mlua::Error::external)?;
            lua.to_value(&rows)
        })?,
    )?;

    let execute_db = db;
    let execute_metrics = metrics;
    let execute_bridge = bridge.clone();
    db_tbl.set(
        "execute",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            run_db_sync_on_with_metrics(&execute_bridge, execute_metrics.clone(), {
                let execute_db = execute_db.clone();
                let execute_metrics = execute_metrics.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move {
                    execute_db
                        .execute_with_metrics(&execute_metrics, &sql, &params)
                        .await
                }
            })
            .map_err(mlua::Error::external)
        })?,
    )?;

    Ok(db_tbl)
}

fn register_db_methods(
    lua: &Lua,
    db_tbl: &Table,
    ctx: DbContext,
    bridge: Arc<tokio::runtime::Runtime>,
) -> mlua::Result<()> {
    let query_ctx = ctx.clone();
    let query_bridge = bridge.clone();
    db_tbl.set(
        "query",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            let metrics = query_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let rows = run_db_sync_on_with_metrics(&query_bridge, metrics, {
                let query_ctx = query_ctx.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move { query_ctx.query_json(&sql, &params).await }
            })
            .map_err(mlua::Error::external)?;
            lua.to_value(&rows)
        })?,
    )?;

    let query_ctx = ctx.clone();
    let query_bridge = bridge.clone();
    db_tbl.set(
        "query_one",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            let metrics = query_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let row = run_db_sync_on_with_metrics(&query_bridge, metrics, {
                let query_ctx = query_ctx.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move { query_ctx.query_one_json(&sql, &params).await }
            })
            .map_err(mlua::Error::external)?;
            match row {
                Some(v) => lua.to_value(&v),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    let execute_ctx = ctx.clone();
    let execute_bridge = bridge.clone();
    db_tbl.set(
        "execute",
        lua.create_function(move |lua, (_db, sql, params): (Table, String, Value)| {
            let params = value_to_params(lua, params)?;
            let metrics = execute_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            run_db_sync_on_with_metrics(&execute_bridge, metrics, {
                let execute_ctx = execute_ctx.clone();
                let sql = sql.clone();
                let params = params.clone();
                move || async move { execute_ctx.execute(&sql, &params).await }
            })
            .map_err(mlua::Error::external)
        })?,
    )?;

    let table_ctx = ctx.clone();
    db_tbl.set(
        "table",
        lua.create_function(move |lua, (_db, table_name): (Table, String)| {
            make_query_builder(lua, table_ctx.clone(), table_name)
        })?,
    )?;

    let tx_ctx = ctx.clone();
    let tx_bridge = bridge;
    db_tbl.set(
        "transaction",
        lua.create_function(move |lua, (_db, callback): (Table, Function)| {
            let metrics = tx_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let tx_ctx = run_db_sync_on_with_metrics(&tx_bridge, metrics.clone(), {
                let tx_ctx = tx_ctx.clone();
                move || async move { tx_ctx.begin_transaction().await }
            })
            .map_err(mlua::Error::external)?;
            let tx_tbl = make_db_api_table(lua, tx_ctx.clone(), tx_bridge.clone())?;
            let result: Value = match callback.call(tx_tbl) {
                Ok(value) => {
                    let metrics = tx_ctx.metrics().ok_or_else(|| {
                        mlua::Error::RuntimeError("database not configured".into())
                    })?;
                    run_db_sync_on_with_metrics(&tx_bridge, metrics, {
                        let tx_ctx = tx_ctx.clone();
                        move || async move { tx_ctx.commit().await }
                    })
                    .map_err(mlua::Error::external)?;
                    value
                }
                Err(err) => {
                    let metrics = tx_ctx.metrics().ok_or_else(|| {
                        mlua::Error::RuntimeError("database not configured".into())
                    })?;
                    let _ = run_db_sync_on_with_metrics(&tx_bridge, metrics, {
                        let tx_ctx = tx_ctx.clone();
                        move || async move { tx_ctx.rollback().await }
                    });
                    return Err(err);
                }
            };
            Ok(result)
        })?,
    )?;

    Ok(())
}

fn make_query_builder(lua: &Lua, ctx: DbContext, table_name: String) -> mlua::Result<Table> {
    let builder = lua.create_table()?;
    builder.set("__table", table_name)?;
    builder.set("__select", lua.create_table()?)?;
    builder.set("__wheres", lua.create_table()?)?;
    builder.set("__orders", lua.create_table()?)?;

    let select_builder = builder.clone();
    builder.set(
        "select",
        lua.create_function(move |lua, (_self, columns): (Table, Value)| {
            let cols = value_to_string_list(lua, columns)?;
            let t = lua.create_table()?;
            for (idx, col) in cols.into_iter().enumerate() {
                t.set(idx + 1, col)?;
            }
            select_builder.set("__select", t)?;
            Ok(select_builder.clone())
        })?,
    )?;

    let where_builder = builder.clone();
    builder.set(
        "where",
        lua.create_function(move |lua, (_self, column, value): (Table, String, Value)| {
            let clause = lua.create_table()?;
            clause.set("kind", "eq")?;
            clause.set("column", column)?;
            clause.set("value", value)?;
            append_clause_table(lua, &where_builder, "__wheres", clause)?;
            Ok(where_builder.clone())
        })?,
    )?;

    let where_in_builder = builder.clone();
    builder.set(
        "where_in",
        lua.create_function(
            move |lua, (_self, column, values): (Table, String, Value)| {
                let clause = lua.create_table()?;
                clause.set("kind", "in")?;
                clause.set("column", column)?;
                clause.set("values", values)?;
                append_clause_table(lua, &where_in_builder, "__wheres", clause)?;
                Ok(where_in_builder.clone())
            },
        )?,
    )?;

    let order_builder = builder.clone();
    builder.set(
        "order_by",
        lua.create_function(
            move |lua, (_self, column, direction): (Table, String, String)| {
                let clause: Table = order_builder.get("__orders")?;
                let entry = lua.create_table()?;
                entry.set("column", column)?;
                entry.set("direction", direction)?;
                let next = clause.raw_len() + 1;
                clause.set(next, entry)?;
                Ok(order_builder.clone())
            },
        )?,
    )?;

    let limit_builder = builder.clone();
    builder.set(
        "limit",
        lua.create_function(move |_, (_self, value): (Table, u64)| {
            limit_builder.set("__limit", value)?;
            Ok(limit_builder.clone())
        })?,
    )?;

    let offset_builder = builder.clone();
    builder.set(
        "offset",
        lua.create_function(move |_, (_self, value): (Table, u64)| {
            offset_builder.set("__offset", value)?;
            Ok(offset_builder.clone())
        })?,
    )?;

    let cache_builder = builder.clone();
    builder.set(
        "cache",
        lua.create_function(move |_, (_self, ttl): (Table, u64)| {
            cache_builder.set("__cache_ttl", ttl)?;
            Ok(cache_builder.clone())
        })?,
    )?;

    let get_builder = builder.clone();
    let get_ctx = ctx.clone();
    builder.set(
        "get",
        lua.create_function(move |lua, (_self,): (Table,)| {
            execute_builder_get(lua, get_ctx.clone(), get_builder.clone(), None)
        })?,
    )?;

    let first_builder = builder.clone();
    let first_ctx = ctx.clone();
    builder.set(
        "first",
        lua.create_function(move |lua, (_self,): (Table,)| {
            execute_builder_first(lua, first_ctx.clone(), first_builder.clone())
        })?,
    )?;

    let find_builder = builder.clone();
    let find_ctx = ctx.clone();
    builder.set(
        "find",
        lua.create_function(move |lua, (_self, id): (Table, Value)| {
            let spec = builder_to_spec(lua, &find_builder)?.where_eq("id", lua.from_value(id)?);
            execute_spec_first(lua, find_ctx.clone(), spec)
        })?,
    )?;

    let insert_builder = builder.clone();
    let insert_ctx = ctx.clone();
    builder.set(
        "insert",
        lua.create_function(move |lua, (_self, data): (Table, Value)| {
            let spec = builder_to_spec(lua, &insert_builder)?;
            let data_json: JsonValue = lua.from_value(data)?;
            let compiled = compile_insert(
                insert_ctx.driver().map_err(mlua::Error::external)?,
                &spec.table,
                data_json,
            )
            .map_err(mlua::Error::external)?;
            let bridge = insert_ctx
                .bridge()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let metrics = insert_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let affected = run_db_sync_on_with_metrics(&bridge, metrics, {
                let insert_ctx = insert_ctx.clone();
                let sql = compiled.sql.clone();
                let params = compiled.params.clone();
                move || async move { insert_ctx.execute(&sql, &params).await }
            })
            .map_err(mlua::Error::external)?;
            Ok(Value::Integer(affected as i64))
        })?,
    )?;

    let update_builder = builder.clone();
    let update_ctx = ctx.clone();
    builder.set(
        "update",
        lua.create_function(move |lua, (_self, data): (Table, Value)| {
            let spec = builder_to_spec(lua, &update_builder)?;
            let data_json: JsonValue = lua.from_value(data)?;
            let compiled = compile_update(
                update_ctx.driver().map_err(mlua::Error::external)?,
                &spec,
                data_json,
            )
            .map_err(mlua::Error::external)?;
            let bridge = update_ctx
                .bridge()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let metrics = update_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let affected = run_db_sync_on_with_metrics(&bridge, metrics, {
                let update_ctx = update_ctx.clone();
                let sql = compiled.sql.clone();
                let params = compiled.params.clone();
                move || async move { update_ctx.execute(&sql, &params).await }
            })
            .map_err(mlua::Error::external)?;
            Ok(Value::Integer(affected as i64))
        })?,
    )?;

    let delete_builder = builder.clone();
    let delete_ctx = ctx.clone();
    builder.set(
        "delete",
        lua.create_function(move |lua, (_self,): (Table,)| {
            let spec = builder_to_spec(lua, &delete_builder)?;
            let compiled =
                compile_delete(delete_ctx.driver().map_err(mlua::Error::external)?, &spec)
                    .map_err(mlua::Error::external)?;
            let bridge = delete_ctx
                .bridge()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let metrics = delete_ctx
                .metrics()
                .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
            let affected = run_db_sync_on_with_metrics(&bridge, metrics, {
                let delete_ctx = delete_ctx.clone();
                let sql = compiled.sql.clone();
                let params = compiled.params.clone();
                move || async move { delete_ctx.execute(&sql, &params).await }
            })
            .map_err(mlua::Error::external)?;
            Ok(Value::Integer(affected as i64))
        })?,
    )?;

    let paginate_builder = builder.clone();
    let paginate_ctx = ctx.clone();
    builder.set(
        "paginate",
        lua.create_function(move |lua, (_self, per_page): (Table, u64)| {
            execute_builder_paginate(
                lua,
                paginate_ctx.clone(),
                paginate_builder.clone(),
                per_page,
            )
        })?,
    )?;

    Ok(builder)
}

fn append_clause_table(lua: &Lua, builder: &Table, field: &str, clause: Table) -> mlua::Result<()> {
    let list = match builder.get::<Option<Table>>(field)? {
        Some(t) => t,
        None => lua.create_table()?,
    };
    let next = list.raw_len() + 1;
    list.set(next, clause)?;
    builder.set(field, list)?;
    Ok(())
}

fn value_to_string_list(lua: &Lua, value: Value) -> mlua::Result<Vec<String>> {
    match value {
        Value::Nil => Ok(vec![]),
        Value::String(s) => Ok(vec![s.to_str()?.to_string()]),
        Value::Table(t) => {
            let mut out = Vec::new();
            for item in t.sequence_values::<String>() {
                out.push(item?);
            }
            Ok(out)
        }
        other => {
            let s: String = lua.from_value(other)?;
            Ok(vec![s])
        }
    }
}

fn builder_to_spec(lua: &Lua, builder: &Table) -> mlua::Result<QuerySpec> {
    let table_name: String = builder.get("__table")?;
    let mut spec = QuerySpec::new(table_name);

    if let Some(columns) = builder.get::<Option<Table>>("__select")? {
        let mut cols = Vec::new();
        for item in columns.sequence_values::<String>() {
            cols.push(item?);
        }
        spec = spec.select(cols);
    }

    if let Some(wheres) = builder.get::<Option<Table>>("__wheres")? {
        for entry in wheres.sequence_values::<Table>() {
            let clause = entry?;
            let kind: String = clause.get("kind")?;
            let column: String = clause.get("column")?;
            match kind.as_str() {
                "eq" => {
                    let value = clause.get("value")?;
                    let json: JsonValue = lua.from_value(value)?;
                    spec = spec.where_eq(column, json);
                }
                "in" => {
                    let values: Value = clause.get("values")?;
                    let params = value_to_params(lua, values)?;
                    spec = spec.where_in(column, params);
                }
                other => {
                    return Err(mlua::Error::RuntimeError(format!(
                        "unknown where clause kind: {other}"
                    )));
                }
            }
        }
    }

    if let Some(orders) = builder.get::<Option<Table>>("__orders")? {
        for entry in orders.sequence_values::<Table>() {
            let order = entry?;
            let column: String = order.get("column")?;
            let direction: String = order.get("direction")?;
            let normalized = direction.to_ascii_lowercase();
            if normalized != "asc" && normalized != "desc" {
                return Err(mlua::Error::RuntimeError(format!(
                    "invalid order direction: {direction}"
                )));
            }
            spec = spec.order_by(column, normalized);
        }
    }

    if let Some(limit) = builder.get::<Option<u64>>("__limit")? {
        spec = spec.limit(limit);
    }
    if let Some(offset) = builder.get::<Option<u64>>("__offset")? {
        spec = spec.offset(offset);
    }
    if let Some(ttl) = builder.get::<Option<u64>>("__cache_ttl")? {
        spec = spec.cache(ttl);
    }

    Ok(spec)
}

fn builder_cache_key(
    driver: DatabaseDriver,
    kind: &str,
    sql: &str,
    params: &[JsonValue],
) -> String {
    let params = serde_json::to_string(params).unwrap_or_default();
    format!("{driver:?}|{kind}|{sql}|{params}")
}

fn execute_builder_get(
    lua: &Lua,
    ctx: DbContext,
    builder: Table,
    limit_override: Option<u64>,
) -> mlua::Result<Value> {
    let mut spec = builder_to_spec(lua, &builder).map_err(mlua::Error::external)?;
    if let Some(limit) = limit_override {
        spec = spec.limit(limit);
    }
    let driver = ctx.driver().map_err(mlua::Error::external)?;
    let compiled = compile_select(driver, &spec).map_err(mlua::Error::external)?;
    let cache_ttl = spec.cache_ttl;
    let cache_key =
        cache_ttl.map(|_| builder_cache_key(driver, "select", &compiled.sql, &compiled.params));
    if let Some(cached) = cache_key.as_ref().and_then(|k| query_cache_get(k)) {
        return lua.to_value(&cached);
    }

    let bridge = ctx
        .bridge()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let metrics = ctx
        .metrics()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let rows = run_db_sync_on_with_metrics(&bridge, metrics, {
        let ctx = ctx.clone();
        let sql = compiled.sql.clone();
        let params = compiled.params.clone();
        move || async move { ctx.query_json(&sql, &params).await }
    })
    .map_err(mlua::Error::external)?;
    if let Some(ttl) = cache_ttl {
        if let Some(key) = cache_key {
            query_cache_set(key, ttl, JsonValue::Array(rows.clone()));
        }
    }
    lua.to_value(&rows)
}

fn execute_builder_first(lua: &Lua, ctx: DbContext, builder: Table) -> mlua::Result<Value> {
    let mut spec = builder_to_spec(lua, &builder).map_err(mlua::Error::external)?;
    spec = spec.limit(1);
    let driver = ctx.driver().map_err(mlua::Error::external)?;
    let compiled = compile_select(driver, &spec).map_err(mlua::Error::external)?;
    let bridge = ctx
        .bridge()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let metrics = ctx
        .metrics()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let rows = run_db_sync_on_with_metrics(&bridge, metrics, {
        let ctx = ctx.clone();
        let sql = compiled.sql.clone();
        let params = compiled.params.clone();
        move || async move { ctx.query_json(&sql, &params).await }
    })
    .map_err(mlua::Error::external)?;
    match rows.into_iter().next() {
        Some(row) => lua.to_value(&row),
        None => Ok(Value::Nil),
    }
}

fn execute_spec_first(lua: &Lua, ctx: DbContext, spec: QuerySpec) -> mlua::Result<Value> {
    let driver = ctx.driver().map_err(mlua::Error::external)?;
    let compiled = compile_select(driver, &spec.limit(1)).map_err(mlua::Error::external)?;
    let bridge = ctx
        .bridge()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let metrics = ctx
        .metrics()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let rows = run_db_sync_on_with_metrics(&bridge, metrics, {
        let ctx = ctx.clone();
        let sql = compiled.sql.clone();
        let params = compiled.params.clone();
        move || async move { ctx.query_json(&sql, &params).await }
    })
    .map_err(mlua::Error::external)?;
    match rows.into_iter().next() {
        Some(row) => lua.to_value(&row),
        None => Ok(Value::Nil),
    }
}

fn execute_builder_paginate(
    lua: &Lua,
    ctx: DbContext,
    builder: Table,
    per_page: u64,
) -> mlua::Result<Value> {
    let mut spec = builder_to_spec(lua, &builder).map_err(mlua::Error::external)?;
    let offset = spec.offset.unwrap_or(0);
    spec = spec.limit(per_page).offset(offset);
    let mut count_spec = spec.clone();
    count_spec.limit = None;
    count_spec.offset = None;
    count_spec.order_bys.clear();

    let driver = ctx.driver().map_err(mlua::Error::external)?;
    let count_q = compile_count(driver, &count_spec).map_err(mlua::Error::external)?;
    let data_q = compile_select(driver, &spec).map_err(mlua::Error::external)?;
    let bridge = ctx
        .bridge()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let metrics = ctx
        .metrics()
        .ok_or_else(|| mlua::Error::RuntimeError("database not configured".into()))?;
    let total_rows = run_db_sync_on_with_metrics(&bridge, metrics.clone(), {
        let ctx = ctx.clone();
        let sql = count_q.sql.clone();
        let params = count_q.params.clone();
        move || async move { ctx.query_json(&sql, &params).await }
    })
    .map_err(mlua::Error::external)?;
    let total = total_rows
        .first()
        .and_then(|row| row.get("count"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let data = run_db_sync_on_with_metrics(&bridge, metrics, {
        let ctx = ctx.clone();
        let sql = data_q.sql.clone();
        let params = data_q.params.clone();
        move || async move { ctx.query_json(&sql, &params).await }
    })
    .map_err(mlua::Error::external)?;
    let page = if per_page == 0 {
        1
    } else {
        (offset / per_page) + 1
    };
    let last_page = if per_page == 0 {
        1
    } else {
        total.saturating_add(per_page - 1) / per_page
    };
    let t = lua.create_table()?;
    t.set("data", lua.to_value(&data)?)?;
    t.set("total", total)?;
    t.set("per_page", per_page)?;
    t.set("page", page)?;
    t.set("last_page", last_page)?;
    t.set("has_more", page < last_page)?;
    Ok(Value::Table(t))
}

#[derive(Clone)]
pub struct LuaRuntimePool {
    workers: Arc<Vec<WorkerHandle>>,
    cursor: Arc<AtomicUsize>,
    pub routes: RouteRegistry,
    serve_port_override: Arc<Mutex<Option<u16>>>,
    metrics: Arc<BoltMetrics>,
    shutdown: Arc<AtomicBool>,
}

struct WorkerHandle {
    sender: tokio::sync::mpsc::Sender<WorkerCommand>,
}

enum WorkerCommand {
    Bootstrap {
        app_entry: PathBuf,
        ready: tokio::sync::oneshot::Sender<Result<BootstrapOutcome, anyhow::Error>>,
    },
    Run(Box<dyn WorkerJob>),
    AbortBackgroundTasks,
    ClearRoutes,
    Shutdown,
}

struct BootstrapOutcome {
    serve_port: Option<u16>,
    routes: Vec<crate::registry::RegisteredRoute>,
}

trait WorkerJob: Send {
    fn run(self: Box<Self>, lua: &Lua) -> Result<(), anyhow::Error>;
}

struct LuaJob<T, F>
where
    T: Send + 'static,
    F: FnOnce(&Lua) -> Result<T, anyhow::Error> + Send + 'static,
{
    func: Option<F>,
    reply: tokio::sync::oneshot::Sender<Result<T, anyhow::Error>>,
}

impl<T, F> WorkerJob for LuaJob<T, F>
where
    T: Send + 'static,
    F: FnOnce(&Lua) -> Result<T, anyhow::Error> + Send + 'static,
{
    fn run(mut self: Box<Self>, lua: &Lua) -> Result<(), anyhow::Error> {
        let func = self
            .func
            .take()
            .ok_or_else(|| anyhow::anyhow!("worker job already consumed"))?;
        let out = func(lua);
        let _ = self.reply.send(out);
        Ok(())
    }
}

impl LuaRuntimePool {
    pub fn new(
        size: usize,
        app_root: PathBuf,
        view_engine: Arc<ViewEngine>,
        db: Option<Arc<DbPool>>,
    ) -> Result<Self> {
        Self::new_with_metrics(
            size,
            app_root,
            view_engine,
            db,
            BoltMetrics::new(),
            Arc::new(CacheStore::memory(3600, BoltMetrics::new())),
            50,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_metrics(
        size: usize,
        app_root: PathBuf,
        view_engine: Arc<ViewEngine>,
        db: Option<Arc<DbPool>>,
        metrics: Arc<BoltMetrics>,
        cache: Arc<CacheStore>,
        max_execution_ms: u64,
    ) -> Result<Self> {
        let size = size.max(1);
        let runtime_handle = tokio::runtime::Handle::try_current().ok();
        let queue = JobQueue::default();
        let shutdown = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::with_capacity(size);
        for worker_index in 0..size {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<WorkerCommand>(1);
            let root = app_root.clone();
            let view = view_engine.clone();
            let db = db.clone();
            let metrics = metrics.clone();
            let cache = cache.clone();
            let dispatch = tx.clone();
            let runtime_handle = runtime_handle.clone();
            let queue = queue.clone();
            let worker_shutdown = shutdown.clone();
            let background_tasks_enabled = worker_index == 0;
            std::thread::Builder::new()
                .name("bolt-lua-worker".into())
                .spawn(move || {
                    let runtime = match LuaRuntime::new_with_metrics(
                        root.clone(),
                        RouteRegistry::new(),
                        view,
                        db,
                        metrics,
                        cache,
                        runtime_handle,
                        queue,
                        background_tasks_enabled,
                        max_execution_ms,
                    ) {
                        Ok(runtime) => runtime,
                        Err(_) => return,
                    };
                    runtime.bind_dispatch(dispatch);
                    while !worker_shutdown.load(Ordering::Relaxed) {
                        let Some(cmd) = rx.blocking_recv() else {
                            break;
                        };
                        match cmd {
                            WorkerCommand::Bootstrap { app_entry, ready } => {
                                let result = runtime.with_lua(|_| {
                                    runtime
                                        .setup_paths(app_entry.parent().unwrap_or(&app_entry))?;
                                    runtime.load_app(&app_entry)?;
                                    Ok(BootstrapOutcome {
                                        serve_port: runtime.read_serve_port(),
                                        routes: runtime.routes.list(),
                                    })
                                });
                                let _ = ready.send(result);
                            }
                            WorkerCommand::Run(job) => {
                                runtime.begin_execution();
                                let result = runtime.with_lua(|lua| job.run(lua));
                                runtime.end_execution();
                                let _ = result;
                            }
                            WorkerCommand::AbortBackgroundTasks => runtime.abort_background_tasks(),
                            WorkerCommand::ClearRoutes => runtime.clear_routes(),
                            WorkerCommand::Shutdown => break,
                        }
                    }
                })
                .map_err(|e| anyhow::anyhow!("spawn Lua worker thread: {e}"))?;
            workers.push(WorkerHandle { sender: tx });
        }

        Ok(Self {
            workers: Arc::new(workers),
            cursor: Arc::new(AtomicUsize::new(0)),
            routes: RouteRegistry::new(),
            serve_port_override: Arc::new(Mutex::new(None)),
            metrics,
            shutdown,
        })
    }

    pub fn len(&self) -> usize {
        self.workers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }

    pub async fn bootstrap(&self, app_entry: &Path) -> Result<()> {
        let mut canonical_routes: Option<RouteRegistry> = None;
        let mut serve_port = None;
        for worker in self.workers.iter() {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            worker
                .sender
                .send(WorkerCommand::Bootstrap {
                    app_entry: app_entry.to_path_buf(),
                    ready: ready_tx,
                })
                .await
                .map_err(|_| anyhow::anyhow!("Lua worker unavailable"))?;
            let outcome = ready_rx
                .await
                .map_err(|_| anyhow::anyhow!("Lua worker bootstrap cancelled"))??;
            if canonical_routes.is_none() {
                canonical_routes = Some(RouteRegistry::from_routes(outcome.routes));
            }
            if serve_port.is_none() {
                serve_port = outcome.serve_port;
            }
        }

        if let Some(routes) = canonical_routes {
            let route_list = routes.list();
            let metric_routes: Vec<RouteDescriptor> = route_list
                .iter()
                .map(|route| RouteDescriptor {
                    handler_index: route.handler_index,
                    method: route.method.as_str().to_string(),
                    path: route.pattern.clone(),
                    source: route.source.clone(),
                    name: route.name.clone(),
                })
                .collect();
            self.metrics.install_routes(&metric_routes);
            self.routes.replace_routes(route_list);
        }
        if let Ok(mut guard) = self.serve_port_override.lock() {
            *guard = serve_port;
        }
        self.metrics.set_lua_vm_count(self.workers.len());

        Ok(())
    }

    pub async fn run_on_next_worker<T, F>(&self, f: F) -> Result<T, anyhow::Error>
    where
        T: Send + 'static,
        F: FnOnce(&Lua) -> Result<T, anyhow::Error> + Send + 'static,
    {
        let len = self.workers.len();
        let idx = self.cursor.fetch_add(1, Ordering::Relaxed) % len;
        self.run_on_worker(idx, f).await
    }

    pub async fn with_first_lua<T, F>(&self, f: F) -> Result<T, anyhow::Error>
    where
        T: Send + 'static,
        F: FnOnce(&Lua) -> Result<T, anyhow::Error> + Send + 'static,
    {
        self.run_on_worker(0, f).await
    }

    pub async fn run_on_worker<T, F>(&self, idx: usize, f: F) -> Result<T, anyhow::Error>
    where
        T: Send + 'static,
        F: FnOnce(&Lua) -> Result<T, anyhow::Error> + Send + 'static,
    {
        let worker = self
            .workers
            .get(idx)
            .ok_or_else(|| anyhow::anyhow!("Lua worker {idx} out of range"))?;
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let job = LuaJob {
            func: Some(f),
            reply: reply_tx,
        };
        worker
            .sender
            .send(WorkerCommand::Run(Box::new(job)))
            .await
            .map_err(|_| anyhow::anyhow!("Lua worker unavailable"))?;
        Ok(reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("Lua worker cancelled"))??)
    }

    pub fn read_serve_port(&self) -> Option<u16> {
        self.serve_port_override.lock().ok().and_then(|g| *g)
    }

    pub fn route_context(&self, handler_idx: usize, method: &str, path: &str) -> String {
        let route = self.routes.route_for_handler(handler_idx);
        match route {
            Some(route) => format!(
                "while executing route {method} {path} ({})",
                route.name.as_deref().unwrap_or(route.source.as_str())
            ),
            None => format!("while executing route {method} {path}"),
        }
    }

    pub fn abort_background_tasks(&self) {
        for worker in self.workers.iter() {
            let _ = worker
                .sender
                .blocking_send(WorkerCommand::AbortBackgroundTasks);
        }
    }

    pub fn clear_routes(&self) {
        self.routes.clear();
        for worker in self.workers.iter() {
            let _ = worker.sender.blocking_send(WorkerCommand::ClearRoutes);
        }
    }
}

impl Drop for LuaRuntimePool {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        for worker in self.workers.iter() {
            // Wake idle workers. If the channel is full, the loop observes the
            // shutdown flag after finishing the currently queued command.
            let _ = worker.sender.try_send(WorkerCommand::Shutdown);
        }
    }
}

/// Run middleware chain then route handler (`middlewares` are 1..=raw_len, `handlers` uses `handler_idx`).
pub fn run_handler_chain(
    lua: &Lua,
    req: Value,
    handler_idx: usize,
    metrics: Arc<BoltMetrics>,
) -> mlua::Result<Value> {
    let route_mids = route_middlewares(lua, handler_idx)?;
    run_chain(lua, req, 0, route_mids, 0, handler_idx as u32, metrics)
}

fn run_chain(
    lua: &Lua,
    req: Value,
    mid_idx: u32,
    route_mids: Table,
    route_mid_idx: u32,
    handler_idx: u32,
    metrics: Arc<BoltMetrics>,
) -> mlua::Result<Value> {
    let bolt: Table = lua.globals().get("_bolt")?;
    let mids: Table = bolt.get("middlewares")?;
    let mid_count: u32 = mids.raw_len() as u32;
    if mid_idx < mid_count {
        let mw: Function = mids.get(mid_idx + 1)?;
        let metrics_for_next = metrics.clone();
        let next = lua.create_function(move |lua, r: Value| {
            run_chain(
                lua,
                r,
                mid_idx + 1,
                route_mids.clone(),
                route_mid_idx,
                handler_idx,
                metrics_for_next.clone(),
            )
        })?;
        let started = Instant::now();
        let out = mw.call((req, next));
        metrics.add_middleware_ns(started.elapsed().as_nanos() as u64);
        return out;
    }

    let route_mid_count: u32 = route_mids.raw_len() as u32;
    if route_mid_idx < route_mid_count {
        let mw: Function = route_mids.get(route_mid_idx + 1)?;
        let metrics_for_next = metrics.clone();
        let next = lua.create_function(move |lua, r: Value| {
            run_chain(
                lua,
                r,
                mid_idx,
                route_mids.clone(),
                route_mid_idx + 1,
                handler_idx,
                metrics_for_next.clone(),
            )
        })?;
        let started = Instant::now();
        let out = mw.call((req, next));
        metrics.add_middleware_ns(started.elapsed().as_nanos() as u64);
        return out;
    }

    let handlers: Table = bolt.get("handlers")?;
    let h: Function = handlers.get(handler_idx)?;
    h.call(req)
}

fn register_route_fn(
    lua: &Lua,
    routes: &RouteRegistry,
    method: RouteMethod,
    args: mlua::MultiValue,
) -> mlua::Result<Table> {
    let mut it = args.into_iter();
    let pat_v = it.next().ok_or_else(|| {
        mlua::Error::RuntimeError("route requires (pattern, handler, [source])".into())
    })?;
    let pattern: String = lua.from_value(pat_v)?;
    let handler_v = it
        .next()
        .ok_or_else(|| mlua::Error::RuntimeError("route requires handler function".into()))?;
    let handler = Function::from_lua(handler_v, lua)?;
    let source: Option<String> = it.next().map(|v| lua.from_value(v)).transpose()?;

    let bolt: Table = lua.globals().get("_bolt")?;
    let handlers: Table = bolt.get("handlers")?;
    let seq: u32 = bolt.get("handler_seq")?;
    let next = seq + 1;
    bolt.set("handler_seq", next)?;
    handlers.set(next, handler)?;
    let matchit_path = LuaRuntime::to_matchit_path(&pattern);
    let label = source.unwrap_or_else(|| "lua".to_string());
    routes
        .register(method, matchit_path, next as usize, label)
        .map_err(mlua::Error::external)?;
    initialize_route_middlewares(lua, next as usize)?;
    make_route_builder(lua, routes.clone(), method, pattern, next as usize)
}

fn make_route_builder(
    lua: &Lua,
    routes: RouteRegistry,
    method: RouteMethod,
    pattern: String,
    handler_index: usize,
) -> mlua::Result<Table> {
    let builder = lua.create_table()?;
    builder.set("method", method.as_str())?;
    builder.set("path", pattern.clone())?;
    builder.set("handler_index", handler_index)?;

    let routes_for_middleware = routes.clone();
    builder.set(
        "middleware",
        lua.create_function(move |lua, (route, mids): (Table, Value)| {
            let handler_index: usize = route.get("handler_index")?;
            let count = append_route_middlewares(lua, handler_index, mids)?;
            routes_for_middleware
                .set_middleware_count(handler_index, count)
                .map_err(mlua::Error::external)?;
            Ok(route)
        })?,
    )?;

    builder.set(
        "name",
        lua.create_function(move |_, (route, name): (Table, String)| {
            let handler_index: usize = route.get("handler_index")?;
            routes
                .set_name(handler_index, name.clone())
                .map_err(mlua::Error::external)?;
            route.set("name", name)?;
            Ok(route)
        })?,
    )?;

    Ok(builder)
}

fn initialize_route_middlewares(lua: &Lua, handler_index: usize) -> mlua::Result<()> {
    let bolt: Table = lua.globals().get("_bolt")?;
    let route_middlewares: Table = bolt.get("route_middlewares")?;
    let t = lua.create_table()?;
    route_middlewares.set(handler_index, t)?;
    Ok(())
}

fn append_route_middlewares(lua: &Lua, handler_index: usize, mids: Value) -> mlua::Result<usize> {
    let bolt: Table = lua.globals().get("_bolt")?;
    let route_middlewares: Table = bolt.get("route_middlewares")?;
    let named_middlewares: Table = bolt.get("named_middlewares")?;
    let t = match route_middlewares.get::<Option<Table>>(handler_index)? {
        Some(t) => t,
        None => {
            let t = lua.create_table()?;
            route_middlewares.set(handler_index, t.clone())?;
            t
        }
    };

    match mids {
        Value::Function(func) => {
            let next = t.raw_len() + 1;
            t.set(next, func)?;
        }
        Value::Table(list) => {
            if let Ok(func) = list.get::<Function>("handle") {
                let next = t.raw_len() + 1;
                t.set(next, func)?;
            } else {
                for item in list.sequence_values::<Value>() {
                    let item = item?;
                    match item {
                        Value::String(name) => {
                            let name = name.to_str()?.to_string();
                            let func: Function = named_middlewares.get(name.as_str())?;
                            let next = t.raw_len() + 1;
                            t.set(next, func)?;
                        }
                        Value::Function(func) => {
                            let next = t.raw_len() + 1;
                            t.set(next, func)?;
                        }
                        Value::Table(tbl) => {
                            if let Ok(name) = tbl.get::<String>("name") {
                                let func: Function = named_middlewares.get(name.as_str())?;
                                let next = t.raw_len() + 1;
                                t.set(next, func)?;
                            } else {
                                let func: Function = tbl.get("handle")?;
                                let next = t.raw_len() + 1;
                                t.set(next, func)?;
                            }
                        }
                        other => {
                            return Err(mlua::Error::RuntimeError(format!(
                                "unsupported route middleware value: {other:?}"
                            )));
                        }
                    }
                }
            }
        }
        other => {
            return Err(mlua::Error::RuntimeError(format!(
                "route middleware must be a function or table, got {other:?}"
            )));
        }
    }

    Ok(t.raw_len() as usize)
}

fn route_middlewares(lua: &Lua, handler_index: usize) -> mlua::Result<Table> {
    let bolt: Table = lua.globals().get("_bolt")?;
    let route_middlewares: Table = bolt.get("route_middlewares")?;
    match route_middlewares.get::<Option<Table>>(handler_index)? {
        Some(t) => Ok(t),
        None => lua.create_table(),
    }
}

fn value_to_params(lua: &Lua, params: Value) -> mlua::Result<Vec<JsonValue>> {
    if params == Value::Nil {
        return Ok(vec![]);
    }
    let j: JsonValue = lua.from_value(params)?;
    Ok(json_to_param_vec(j))
}

fn json_to_param_vec(j: JsonValue) -> Vec<JsonValue> {
    match j {
        JsonValue::Array(a) => a,
        JsonValue::Object(o) => {
            let mut pairs: Vec<_> = o.into_iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            pairs.into_iter().map(|(_, v)| v).collect()
        }
        other => vec![other],
    }
}

fn session_state(lua: &Lua) -> mlua::Result<Table> {
    let globals = lua.globals();
    if matches!(globals.get::<Value>(HIDDEN_SESSION_KEY)?, Value::Nil) {
        if let Ok(loader) = globals.get::<Function>("_bolt_session_loader") {
            loader.call::<()>(())?;
        }
    }
    match globals.get::<Value>(HIDDEN_SESSION_KEY)? {
        Value::Table(session) => Ok(session),
        Value::Nil => Err(mlua::Error::RuntimeError(
            "session state is not available".into(),
        )),
        other => Err(mlua::Error::RuntimeError(format!(
            "session state has invalid type: {other:?}"
        ))),
    }
}

fn session_data_table(lua: &Lua) -> mlua::Result<Table> {
    let session = session_state(lua)?;
    match session.get::<Value>("data")? {
        Value::Table(data) => Ok(data),
        Value::Nil => Err(mlua::Error::RuntimeError(
            "session data is not available".into(),
        )),
        other => Err(mlua::Error::RuntimeError(format!(
            "session data has invalid type: {other:?}"
        ))),
    }
}

fn mark_session_dirty(lua: &Lua) -> mlua::Result<()> {
    let session = session_state(lua)?;
    session.set("dirty", true)?;
    Ok(())
}

fn clone_lua_table(lua: &Lua, table: Table) -> mlua::Result<Table> {
    let mut entries = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        if let Value::String(s) = &key {
            if s.to_str()? == AUTH_SESSION_KEY {
                continue;
            }
        }
        entries.push((key, clone_session_value(lua, value)?));
    }
    lua.create_table_from(entries)
}

fn clone_session_value(lua: &Lua, value: Value) -> mlua::Result<Value> {
    if matches!(value, Value::Nil) {
        return Ok(Value::Nil);
    }
    let json: JsonValue = lua.from_value(value)?;
    lua.to_value(&json)
}

fn is_reserved_session_key(key: &str) -> bool {
    key == AUTH_SESSION_KEY
}

fn auth_user_id(lua: &Lua) -> mlua::Result<Option<Value>> {
    let data = session_data_table(lua)?;
    let auth: Option<Table> = data.get(AUTH_SESSION_KEY)?;
    match auth {
        Some(auth) => auth.get::<Option<Value>>(AUTH_USER_ID_FIELD),
        None => Ok(None),
    }
}

fn auth_lookup(lua: &Lua) -> mlua::Result<Option<Function>> {
    let globals = lua.globals();
    let config: Option<Table> = globals.get("Config")?;
    let Some(config) = config else {
        return Ok(None);
    };
    let auth: Option<Table> = config.get("auth")?;
    let Some(auth) = auth else {
        return Ok(None);
    };
    match auth.get::<Option<Function>>("user_lookup")? {
        Some(func) => Ok(Some(func)),
        None => Ok(None),
    }
}

fn to_user_id(_lua: &Lua, user: Value) -> mlua::Result<Value> {
    match user {
        Value::Table(table) => match table.get::<Option<Value>>("id")? {
            Some(id) => clone_session_value(_lua, id),
            None => Err(mlua::Error::RuntimeError(
                "Auth:login(user) requires user.id".into(),
            )),
        },
        Value::Nil => Err(mlua::Error::RuntimeError(
            "Auth:login(user) requires a value with an id".into(),
        )),
        other => clone_session_value(_lua, other),
    }
}

fn make_response(
    lua: &Lua,
    kind: &str,
    body: impl IntoLua,
    status: Option<u16>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("bolt_kind", kind)?;
    if let Some(status) = status {
        t.set("bolt_status", status)?;
    }
    t.set("body", body.into_lua(lua)?)?;
    Ok(t)
}

fn strip_method_self(args: mlua::MultiValue) -> Vec<Value> {
    let mut vals: Vec<Value> = args.into_iter().collect();
    if matches!(vals.first(), Some(Value::Table(_))) {
        vals.remove(0);
    }
    vals
}

fn path_to_lua_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn register_file_root(lua: &Lua, name: &str, root: PathBuf) -> Result<Table> {
    let tbl = lua.create_table()?;

    let put_root = root.clone();
    tbl.set(
        "put",
        lua.create_function(
            move |_, (_root_tbl, rel, bytes): (Table, String, LuaString)| {
                file_put(&put_root, &rel, &bytes.as_bytes()).map_err(mlua::Error::external)
            },
        )?,
    )?;

    let get_root = root.clone();
    tbl.set(
        "get",
        lua.create_function(move |lua, (_root_tbl, rel): (Table, String)| {
            let data = file_get(&get_root, &rel).map_err(mlua::Error::external)?;
            Ok(Value::String(lua.create_string(&data)?))
        })?,
    )?;

    let exists_root = root.clone();
    tbl.set(
        "exists",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_exists(&exists_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    let delete_root = root.clone();
    tbl.set(
        "delete",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_delete(&delete_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    let copy_root = root.clone();
    tbl.set(
        "copy",
        lua.create_function(move |_, (_root_tbl, src, dst): (Table, String, String)| {
            file_copy(&copy_root, &src, &dst).map_err(mlua::Error::external)
        })?,
    )?;

    let move_root = root.clone();
    tbl.set(
        "move",
        lua.create_function(move |_, (_root_tbl, src, dst): (Table, String, String)| {
            file_move(&move_root, &src, &dst).map_err(mlua::Error::external)
        })?,
    )?;

    let size_root = root.clone();
    tbl.set(
        "size",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_size(&size_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    let mime_root = root.clone();
    tbl.set(
        "mime_type",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_mime_type(&mime_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    let modified_root = root.clone();
    tbl.set(
        "last_modified",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_last_modified(&modified_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    let mkdir_root = root;
    tbl.set(
        "ensure_dir",
        lua.create_function(move |_, (_root_tbl, rel): (Table, String)| {
            file_ensure_dir(&mkdir_root, &rel).map_err(mlua::Error::external)
        })?,
    )?;

    tbl.set("root", name)?;
    Ok(tbl)
}

fn resolve_storage_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        return Err(anyhow::anyhow!("storage path cannot be empty"));
    }

    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir
                    | Component::Prefix(_)
                    | Component::RootDir
                    | Component::CurDir
            )
        })
    {
        return Err(anyhow::anyhow!(
            "storage path must be relative to the storage root"
        ));
    }

    if let Some(name) = rel_path.file_name().and_then(|value| value.to_str()) {
        let lower = name.to_ascii_lowercase();
        if lower == "session.key"
            || lower.starts_with("sessions.sqlite")
            || lower == "db.sqlite"
            || lower.starts_with("db.sqlite-")
        {
            return Err(anyhow::anyhow!(
                "reserved storage file cannot be accessed through the file API"
            ));
        }
    }

    Ok(root.join(rel_path))
}

fn ensure_not_storage_root(root: &Path, resolved: &Path) -> Result<()> {
    if resolved == root {
        return Err(anyhow::anyhow!("operation would affect the storage root"));
    }
    Ok(())
}

fn file_put(root: &Path, rel: &str, bytes: &[u8]) -> Result<String> {
    let resolved = resolve_storage_path(root, rel)?;
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&resolved, bytes)?;
    Ok(rel.to_string())
}

fn file_get(root: &Path, rel: &str) -> Result<Vec<u8>> {
    let resolved = resolve_storage_path(root, rel)?;
    Ok(std::fs::read(&resolved)?)
}

fn file_exists(root: &Path, rel: &str) -> Result<bool> {
    let resolved = resolve_storage_path(root, rel)?;
    Ok(resolved.exists())
}

fn file_delete(root: &Path, rel: &str) -> Result<bool> {
    let resolved = resolve_storage_path(root, rel)?;
    ensure_not_storage_root(root, &resolved)?;
    if resolved.is_file() {
        std::fs::remove_file(&resolved)?;
        return Ok(true);
    }
    if resolved.is_dir() {
        std::fs::remove_dir_all(&resolved)?;
        return Ok(true);
    }
    Ok(false)
}

fn file_copy(root: &Path, src: &str, dst: &str) -> Result<String> {
    let resolved_src = resolve_storage_path(root, src)?;
    let resolved_dst = resolve_storage_path(root, dst)?;
    ensure_not_storage_root(root, &resolved_src)?;
    ensure_not_storage_root(root, &resolved_dst)?;
    if !resolved_src.exists() {
        return Err(anyhow::anyhow!("source not found"));
    }
    if resolved_src == resolved_dst {
        return Ok(path_to_lua_string(&resolved_dst));
    }
    if resolved_src.is_dir() && resolved_dst.starts_with(&resolved_src) {
        return Err(anyhow::anyhow!(
            "destination cannot be inside source directory"
        ));
    }
    if let Some(parent) = resolved_dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if resolved_src.is_dir() {
        copy_dir_recursive(&resolved_src, &resolved_dst)?;
    } else {
        std::fs::copy(&resolved_src, &resolved_dst)?;
    }
    Ok(path_to_lua_string(Path::new(dst)))
}

fn file_move(root: &Path, src: &str, dst: &str) -> Result<String> {
    let resolved_src = resolve_storage_path(root, src)?;
    let resolved_dst = resolve_storage_path(root, dst)?;
    ensure_not_storage_root(root, &resolved_src)?;
    ensure_not_storage_root(root, &resolved_dst)?;
    if !resolved_src.exists() {
        return Err(anyhow::anyhow!("source not found"));
    }
    if resolved_src == resolved_dst {
        return Ok(path_to_lua_string(&resolved_dst));
    }
    if resolved_src.is_dir() && resolved_dst.starts_with(&resolved_src) {
        return Err(anyhow::anyhow!(
            "destination cannot be inside source directory"
        ));
    }
    if let Some(parent) = resolved_dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if resolved_src.is_dir() {
        copy_dir_recursive(&resolved_src, &resolved_dst)?;
        std::fs::remove_dir_all(&resolved_src)?;
    } else {
        std::fs::copy(&resolved_src, &resolved_dst)?;
        std::fs::remove_file(&resolved_src)?;
    }
    Ok(path_to_lua_string(Path::new(dst)))
}

fn file_size(root: &Path, rel: &str) -> Result<u64> {
    let resolved = resolve_storage_path(root, rel)?;
    let meta = std::fs::metadata(&resolved)?;
    if meta.is_file() {
        return Ok(meta.len());
    }
    Err(anyhow::anyhow!("path is not a file"))
}

fn file_mime_type(root: &Path, rel: &str) -> Result<String> {
    let resolved = resolve_storage_path(root, rel)?;
    Ok(mime_guess::from_path(&resolved)
        .first_or_octet_stream()
        .essence_str()
        .to_string())
}

fn file_last_modified(root: &Path, rel: &str) -> Result<String> {
    let resolved = resolve_storage_path(root, rel)?;
    let meta = std::fs::metadata(&resolved)?;
    let modified = meta.modified()?;
    let datetime: DateTime<Utc> = modified.into();
    Ok(datetime.to_rfc3339())
}

fn file_ensure_dir(root: &Path, rel: &str) -> Result<String> {
    let resolved = resolve_storage_path(root, rel)?;
    std::fs::create_dir_all(&resolved)?;
    Ok(path_to_lua_string(&resolved))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn collect_lua_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_lua_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("lua") {
            out.push(path);
        }
    }
    Ok(())
}

fn module_name_from_path(root: &Path, file: &Path) -> Result<String> {
    let rel = file
        .strip_prefix(root)
        .with_context(|| format!("{} is not under {}", file.display(), root.display()))?;
    let mut module = rel.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = module.strip_suffix(".lua") {
        module = stripped.to_string();
    }
    Ok(module.replace('/', "."))
}

fn middleware_name_from_path(root: &Path, file: &Path) -> Result<String> {
    let rel = file
        .strip_prefix(root)
        .with_context(|| format!("{} is not under {}", file.display(), root.display()))?;
    let mut name = rel.to_string_lossy().replace('\\', "/");
    if let Some(stripped) = name.strip_suffix(".lua") {
        name = stripped.to_string();
    }
    Ok(name.replace('/', "."))
}

fn assign_config_value(lua: &Lua, root: &Table, parts: &[String], value: Value) -> Result<()> {
    if parts.is_empty() {
        return Ok(());
    }

    let mut current = root.clone();
    for part in &parts[..parts.len() - 1] {
        let next = match current.get::<Option<Table>>(part.as_str())? {
            Some(tbl) => tbl,
            None => {
                let tbl = lua.create_table()?;
                current.set(part.as_str(), tbl.clone())?;
                tbl
            }
        };
        current = next;
    }

    let last = parts
        .last()
        .ok_or_else(|| anyhow::anyhow!("empty config path"))?;
    current.set(last.as_str(), value)?;
    Ok(())
}

fn make_log_method(lua: &Lua, level: &'static str) -> mlua::Result<Function> {
    lua.create_function(
        move |lua, (_log, msg, context): (Table, String, Option<Value>)| {
            match level {
                "info" => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::info!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::info!(target = "bolt.lua", message = %msg);
                    }
                }
                "warn" => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::warn!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::warn!(target = "bolt.lua", message = %msg);
                    }
                }
                "error" => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::error!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::error!(target = "bolt.lua", message = %msg);
                    }
                }
                "debug" => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::debug!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::debug!(target = "bolt.lua", message = %msg);
                    }
                }
                "exception" => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::error!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::error!(target = "bolt.lua", message = %msg);
                    }
                }
                _ => {
                    if let Some(context) = context {
                        let context_json: JsonValue = lua.from_value(context)?;
                        tracing::info!(target = "bolt.lua", message = %msg, context = %context_json);
                    } else {
                        tracing::info!(target = "bolt.lua", message = %msg);
                    }
                }
            }
            Ok(())
        },
    )
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn parse_duration(spec: &str) -> Result<std::time::Duration, String> {
    let spec = spec.trim();
    let (value, multiplier) = if let Some(n) = spec.strip_suffix('s') {
        (n, 1u64)
    } else if let Some(n) = spec.strip_suffix('m') {
        (n, 60u64)
    } else if let Some(n) = spec.strip_suffix('h') {
        (n, 3600u64)
    } else {
        return Err("duration must end with s, m, or h".into());
    };
    let value: u64 = value
        .trim()
        .parse()
        .map_err(|_| "invalid duration".to_string())?;
    if value == 0 {
        return Err("duration must be greater than zero".into());
    }
    let seconds = value
        .checked_mul(multiplier)
        .ok_or_else(|| "duration is too large".to_string())?;
    Ok(std::time::Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::{resolve_storage_path, CacheStore, LuaRuntime};
    use crate::registry::RouteRegistry;
    use bolt_core::{BoltMetrics, CacheDriver, CacheSection};
    use bolt_view::ViewEngine;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_root(prefix: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
    }

    #[test]
    fn storage_paths_reject_roots_traversal_and_reserved_files() {
        let root = test_root("bolt-storage-paths");
        std::fs::create_dir_all(&root).expect("create root");

        assert!(resolve_storage_path(&root, "").is_err());
        assert!(resolve_storage_path(&root, ".").is_err());
        assert!(resolve_storage_path(&root, "../escape").is_err());
        assert!(resolve_storage_path(&root, "session.key").is_err());
        assert!(resolve_storage_path(&root, "SESSION.KEY").is_err());
        assert!(resolve_storage_path(&root, "sessions.sqlite").is_err());
        assert!(resolve_storage_path(&root, "db.sqlite").is_err());
        assert_eq!(
            resolve_storage_path(&root, "uploads/file.txt").expect("valid path"),
            root.join("uploads/file.txt")
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn memory_cache_supports_set_get_has_flush_and_remember_defaults() {
        let cache = CacheStore::memory(120, BoltMetrics::new());

        cache
            .set("hello", json!({"value": "bolt"}), None)
            .expect("set cache");
        assert!(cache.has("hello").expect("has cache"));
        assert_eq!(
            cache.get("hello").expect("get cache"),
            Some(json!({"value": "bolt"}))
        );

        let remembered = cache.get("count").expect("get missing cache").is_none();
        assert!(remembered);
        cache.set("count", json!(1), Some(1)).expect("set count");
        assert!(cache.delete("count").expect("delete count"));
        assert!(!cache.has("count").expect("has count"));

        cache.set("first", json!(1), None).expect("set first");
        cache.set("second", json!(2), None).expect("set second");
        assert_eq!(cache.flush().expect("flush cache"), 3);
        assert!(cache.set("huge", json!(1), Some(u64::MAX)).is_err());
    }

    #[tokio::test]
    async fn scheduled_tasks_and_queue_consumers_boot_with_a_tokio_handle() {
        let root = test_root("bolt-background-tasks");
        let views = root.join("views");
        std::fs::create_dir_all(&views).expect("create views");
        std::fs::write(views.join("sample.html"), "ok").expect("write template");
        let app = root.join("app");
        std::fs::create_dir_all(&app).expect("create app");
        std::fs::write(
            app.join("app.lua"),
            r#"
            every("1h", function() end)
            queue.consume("test", function() end)
            "#,
        )
        .expect("write app");

        let view = Arc::new(ViewEngine::new(&views, "/assets/").expect("create view engine"));
        let metrics = BoltMetrics::new();
        let pool = super::LuaRuntimePool::new_with_metrics(
            2,
            root.clone(),
            view,
            None,
            metrics.clone(),
            Arc::new(CacheStore::memory(60, metrics)),
            50,
        )
        .expect("create runtime pool");
        pool.bootstrap(&app.join("app.lua"))
            .await
            .expect("bootstrap background tasks");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn execution_timeout_interrupts_an_infinite_lua_loop() {
        let root = test_root("bolt-execution-timeout");
        let views = root.join("views");
        std::fs::create_dir_all(&views).expect("create views");
        std::fs::write(views.join("sample.html"), "ok").expect("write template");
        let view = Arc::new(ViewEngine::new(&views, "/assets/").expect("create view engine"));
        let runtime = LuaRuntime::new(root.clone(), RouteRegistry::new(), view, None)
            .expect("create runtime");

        runtime.begin_execution();
        let result = runtime.with_lua(|lua| {
            lua.load("while true do end")
                .exec()
                .map_err(anyhow::Error::from)
        });
        runtime.end_execution();

        assert!(result.is_err(), "infinite Lua loop should time out");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn redis_cache_falls_back_to_memory_when_url_env_is_missing() {
        let section = CacheSection {
            driver: CacheDriver::Redis,
            url_env: "BOLT_TEST_MISSING_REDIS_URL".into(),
            namespace: "bolt:test".into(),
            default_ttl_seconds: 120,
        };

        let cache = CacheStore::from_section_with_metrics(&section, BoltMetrics::new(), 2)
            .expect("build cache");

        assert!(matches!(cache, CacheStore::Memory(..)));
    }
}
