//! SQLx-backed database pool for Bolt.

mod query;

use anyhow::{bail, Result};
use bolt_core::{AppConfig, BoltMetrics, DatabaseDriver};
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::{
    mysql::{MySqlPool, MySqlPoolOptions},
    pool::PoolConnection,
    postgres::{PgPool, PgPoolOptions},
    sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions},
    Column, Row, TypeInfo,
};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;

const MAX_QUERY_ROWS: usize = 100_000;

pub use query::{
    compile_count, compile_delete, compile_insert, compile_select, compile_update, query_cache_get,
    query_cache_set, CompiledQuery, OrderBy, OrderDirection, QuerySpec, WhereClause,
};

#[derive(Clone)]
pub enum DbPool {
    Postgres(PgPool),
    Sqlite(SqlitePool),
    Mysql(MySqlPool),
}

#[derive(Clone)]
pub struct DbTransaction {
    driver: DatabaseDriver,
    inner: Arc<Mutex<Option<DbTransactionInner>>>,
    pool_wait_ns: u64,
    acquire_ns: u64,
}

enum DbTransactionInner {
    Postgres(PoolConnection<sqlx::Postgres>),
    Sqlite(PoolConnection<sqlx::Sqlite>),
    Mysql(PoolConnection<sqlx::MySql>),
}

impl DbPool {
    pub async fn connect(cfg: &AppConfig) -> Result<Arc<Self>> {
        let workers = cfg.server.workers.resolve();
        let pool_size = cfg.database.pool_size.resolve(workers) as u32;
        match cfg.database.driver {
            DatabaseDriver::Postgres => {
                let url = cfg.database_url()?;
                let pool = PgPoolOptions::new()
                    .max_connections(pool_size)
                    .connect(&url)
                    .await?;
                Ok(Arc::new(DbPool::Postgres(pool)))
            }
            DatabaseDriver::Sqlite => {
                let url = cfg.database_url()?;
                let options = SqliteConnectOptions::from_str(&url)?.create_if_missing(true);
                let pool = SqlitePoolOptions::new()
                    .max_connections(pool_size)
                    .connect_with(options)
                    .await?;
                Ok(Arc::new(DbPool::Sqlite(pool)))
            }
            DatabaseDriver::Mysql => {
                let url = cfg.database_url()?;
                let pool = MySqlPoolOptions::new()
                    .max_connections(pool_size)
                    .connect(&url)
                    .await?;
                Ok(Arc::new(DbPool::Mysql(pool)))
            }
        }
    }

    /// Connect when `url_env` is set; otherwise `None` without error.
    pub async fn try_connect(cfg: &AppConfig) -> Option<Arc<Self>> {
        if std::env::var(&cfg.database.url_env).is_err() {
            if cfg.database.driver == DatabaseDriver::Sqlite {
                let url = "sqlite://storage/db.sqlite";
                match Self::connect_with_url(cfg, url).await {
                    Ok(pool) => {
                        tracing::info!(target = "bolt.db", url = %cfg.database.url_env, "database URL missing, using sqlite fallback at storage/db.sqlite");
                        return Some(pool);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "sqlite database fallback unavailable");
                        return None;
                    }
                }
            }
            return None;
        }
        match Self::connect(cfg).await {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "database not available");
                None
            }
        }
    }

    async fn connect_with_url(cfg: &AppConfig, url: &str) -> Result<Arc<Self>> {
        let workers = cfg.server.workers.resolve();
        let pool_size = cfg.database.pool_size.resolve(workers) as u32;
        match cfg.database.driver {
            DatabaseDriver::Postgres => {
                let pool = PgPoolOptions::new()
                    .max_connections(pool_size)
                    .connect(url)
                    .await?;
                Ok(Arc::new(DbPool::Postgres(pool)))
            }
            DatabaseDriver::Sqlite => {
                let options = SqliteConnectOptions::from_str(url)?.create_if_missing(true);
                let pool = SqlitePoolOptions::new()
                    .max_connections(pool_size)
                    .connect_with(options)
                    .await?;
                Ok(Arc::new(DbPool::Sqlite(pool)))
            }
            DatabaseDriver::Mysql => {
                let pool = MySqlPoolOptions::new()
                    .max_connections(pool_size)
                    .connect(url)
                    .await?;
                Ok(Arc::new(DbPool::Mysql(pool)))
            }
        }
    }

    pub async fn query_json(&self, sql: &str, params: &[Value]) -> Result<Vec<Value>> {
        match self {
            DbPool::Postgres(p) => query_pg_acquired(p, sql, params).await,
            DbPool::Sqlite(p) => query_sqlite_acquired(p, sql, params).await,
            DbPool::Mysql(p) => query_mysql_acquired(p, sql, params).await,
        }
    }

    pub async fn query_json_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<Value>> {
        metrics.add_db_query_count();
        match self {
            DbPool::Postgres(pool) => {
                query_pg_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Sqlite(pool) => {
                query_sqlite_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Mysql(pool) => {
                query_mysql_acquired_with_metrics(pool, metrics, sql, params).await
            }
        }
    }

    pub async fn query_one_json(&self, sql: &str, params: &[Value]) -> Result<Option<Value>> {
        match self {
            DbPool::Postgres(pool) => query_one_pg_acquired(pool, sql, params).await,
            DbPool::Sqlite(pool) => query_one_sqlite_acquired(pool, sql, params).await,
            DbPool::Mysql(pool) => query_one_mysql_acquired(pool, sql, params).await,
        }
    }

    pub async fn query_one_json_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
        params: &[Value],
    ) -> Result<Option<Value>> {
        metrics.add_db_query_count();
        match self {
            DbPool::Postgres(pool) => {
                query_one_pg_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Sqlite(pool) => {
                query_one_sqlite_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Mysql(pool) => {
                query_one_mysql_acquired_with_metrics(pool, metrics, sql, params).await
            }
        }
    }

    pub async fn execute(&self, sql: &str, params: &[Value]) -> Result<u64> {
        match self {
            DbPool::Postgres(p) => exec_pg_acquired(p, sql, params).await,
            DbPool::Sqlite(p) => exec_sqlite_acquired(p, sql, params).await,
            DbPool::Mysql(p) => exec_mysql_acquired(p, sql, params).await,
        }
    }

    pub async fn execute_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
        params: &[Value],
    ) -> Result<u64> {
        metrics.add_db_query_count();
        match self {
            DbPool::Postgres(pool) => {
                exec_pg_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Sqlite(pool) => {
                exec_sqlite_acquired_with_metrics(pool, metrics, sql, params).await
            }
            DbPool::Mysql(pool) => {
                exec_mysql_acquired_with_metrics(pool, metrics, sql, params).await
            }
        }
    }

    pub async fn execute_script(&self, sql: &str) -> Result<()> {
        let statements = split_sql_statements(sql, self.driver());
        self.execute_script_statements(&statements).await
    }

    pub async fn execute_script_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
    ) -> Result<()> {
        let statements = split_sql_statements(sql, self.driver());
        for _ in &statements {
            metrics.add_db_query_count();
        }
        self.execute_script_statements(&statements).await
    }

    async fn execute_script_statements(&self, statements: &[String]) -> Result<()> {
        if statements.is_empty() {
            return Ok(());
        }
        match self {
            DbPool::Postgres(pool) => execute_script_pg(pool, statements).await,
            DbPool::Sqlite(pool) => execute_script_sqlite(pool, statements).await,
            DbPool::Mysql(pool) => execute_script_mysql(pool, statements).await,
        }
    }

    pub fn driver(&self) -> DatabaseDriver {
        match self {
            DbPool::Postgres(_) => DatabaseDriver::Postgres,
            DbPool::Sqlite(_) => DatabaseDriver::Sqlite,
            DbPool::Mysql(_) => DatabaseDriver::Mysql,
        }
    }

    pub async fn begin_transaction(&self) -> Result<DbTransaction> {
        match self {
            DbPool::Postgres(pool) => {
                let pool_wait_started = Instant::now();
                let mut conn = pool.acquire().await?;
                let pool_wait_ns = pool_wait_started.elapsed().as_nanos() as u64;
                let acquire_started = Instant::now();
                sqlx::query("BEGIN").execute(conn.as_mut()).await?;
                let acquire_ns = acquire_started.elapsed().as_nanos() as u64;
                Ok(DbTransaction {
                    driver: DatabaseDriver::Postgres,
                    inner: Arc::new(Mutex::new(Some(DbTransactionInner::Postgres(conn)))),
                    pool_wait_ns,
                    acquire_ns,
                })
            }
            DbPool::Sqlite(pool) => {
                let pool_wait_started = Instant::now();
                let mut conn = pool.acquire().await?;
                let pool_wait_ns = pool_wait_started.elapsed().as_nanos() as u64;
                let acquire_started = Instant::now();
                sqlx::query("BEGIN").execute(conn.as_mut()).await?;
                let acquire_ns = acquire_started.elapsed().as_nanos() as u64;
                Ok(DbTransaction {
                    driver: DatabaseDriver::Sqlite,
                    inner: Arc::new(Mutex::new(Some(DbTransactionInner::Sqlite(conn)))),
                    pool_wait_ns,
                    acquire_ns,
                })
            }
            DbPool::Mysql(pool) => {
                let pool_wait_started = Instant::now();
                let mut conn = pool.acquire().await?;
                let pool_wait_ns = pool_wait_started.elapsed().as_nanos() as u64;
                let acquire_started = Instant::now();
                sqlx::query("BEGIN").execute(conn.as_mut()).await?;
                let acquire_ns = acquire_started.elapsed().as_nanos() as u64;
                Ok(DbTransaction {
                    driver: DatabaseDriver::Mysql,
                    inner: Arc::new(Mutex::new(Some(DbTransactionInner::Mysql(conn)))),
                    pool_wait_ns,
                    acquire_ns,
                })
            }
        }
    }
}

fn skip_leading_sql_comments(mut statement: &str) -> &str {
    loop {
        let trimmed = statement.trim_start();
        if let Some(rest) = trimmed.strip_prefix("--") {
            statement = rest.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            statement = rest.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("/*") {
            if let Some(end) = rest.find("*/") {
                statement = &rest[end + 2..];
                continue;
            }
        }
        return trimmed;
    }
}

fn has_transaction_control(statement: &str) -> bool {
    let keyword = skip_leading_sql_comments(statement)
        .trim_start_matches(|ch: char| ch.is_whitespace() || ch == ';')
        .split(|ch: char| ch.is_whitespace() || ch == '(' || ch == ';')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        keyword.as_str(),
        "BEGIN" | "START" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "END"
    )
}

fn requires_no_transaction(statement: &str) -> bool {
    let statement = skip_leading_sql_comments(statement).to_ascii_uppercase();
    [
        "CREATE INDEX CONCURRENTLY",
        "CREATE UNIQUE INDEX CONCURRENTLY",
        "VACUUM",
        "CREATE DATABASE",
        "DROP DATABASE",
        "CREATE TABLESPACE",
        "DROP TABLESPACE",
        "ALTER SYSTEM",
        "REINDEX",
        "CLUSTER",
        "DISCARD",
        "CHECKPOINT",
    ]
    .iter()
    .any(|prefix| statement.starts_with(prefix))
}

fn should_wrap_script(statements: &[String]) -> bool {
    !statements
        .iter()
        .any(|statement| has_transaction_control(statement) || requires_no_transaction(statement))
}

async fn execute_script_pg(pool: &PgPool, statements: &[String]) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let wrap = should_wrap_script(statements);
    if wrap {
        sqlx::query("BEGIN").execute(conn.as_mut()).await?;
    }
    for statement in statements {
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(conn.as_mut())
            .await
        {
            if !wrap
                || sqlx::query("ROLLBACK")
                    .execute(conn.as_mut())
                    .await
                    .is_err()
            {
                conn.close_on_drop();
            }
            return Err(error.into());
        }
    }
    if wrap {
        if let Err(error) = sqlx::query("COMMIT").execute(conn.as_mut()).await {
            conn.close_on_drop();
            return Err(error.into());
        }
    } else {
        // The script manages its own transaction; never return a connection
        // with unknown transaction state to the pool.
        conn.close_on_drop();
    }
    Ok(())
}

async fn execute_script_sqlite(pool: &SqlitePool, statements: &[String]) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let wrap = should_wrap_script(statements);
    if wrap {
        sqlx::query("BEGIN").execute(conn.as_mut()).await?;
    }
    for statement in statements {
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(conn.as_mut())
            .await
        {
            if !wrap
                || sqlx::query("ROLLBACK")
                    .execute(conn.as_mut())
                    .await
                    .is_err()
            {
                conn.close_on_drop();
            }
            return Err(error.into());
        }
    }
    if wrap {
        if let Err(error) = sqlx::query("COMMIT").execute(conn.as_mut()).await {
            conn.close_on_drop();
            return Err(error.into());
        }
    } else {
        conn.close_on_drop();
    }
    Ok(())
}

async fn execute_script_mysql(pool: &MySqlPool, statements: &[String]) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let wrap = should_wrap_script(statements);
    if wrap {
        sqlx::query("START TRANSACTION")
            .execute(conn.as_mut())
            .await?;
    }
    for statement in statements {
        if let Err(error) = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(conn.as_mut())
            .await
        {
            if !wrap
                || sqlx::query("ROLLBACK")
                    .execute(conn.as_mut())
                    .await
                    .is_err()
            {
                conn.close_on_drop();
            }
            return Err(error.into());
        }
    }
    if wrap {
        if let Err(error) = sqlx::query("COMMIT").execute(conn.as_mut()).await {
            conn.close_on_drop();
            return Err(error.into());
        }
    } else {
        conn.close_on_drop();
    }
    Ok(())
}

impl DbTransaction {
    pub fn driver(&self) -> DatabaseDriver {
        self.driver
    }

    pub fn acquire_ns(&self) -> u64 {
        self.acquire_ns
    }

    pub fn pool_wait_ns(&self) -> u64 {
        self.pool_wait_ns
    }

    pub async fn query_json(&self, sql: &str, params: &[Value]) -> Result<Vec<Value>> {
        let mut guard = self.inner.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("transaction already closed"))?;
        let out = match conn {
            DbTransactionInner::Postgres(conn) => query_pg_conn(conn, sql, params).await,
            DbTransactionInner::Sqlite(conn) => query_sqlite_conn(conn, sql, params).await,
            DbTransactionInner::Mysql(conn) => query_mysql_conn(conn, sql, params).await,
        };
        out
    }

    pub async fn query_one_json(&self, sql: &str, params: &[Value]) -> Result<Option<Value>> {
        let rows = self.query_json(sql, params).await?;
        Ok(rows.into_iter().next())
    }

    pub async fn execute(&self, sql: &str, params: &[Value]) -> Result<u64> {
        let mut guard = self.inner.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("transaction already closed"))?;
        let out = match conn {
            DbTransactionInner::Postgres(conn) => exec_pg_conn(conn, sql, params).await,
            DbTransactionInner::Sqlite(conn) => exec_sqlite_conn(conn, sql, params).await,
            DbTransactionInner::Mysql(conn) => exec_mysql_conn(conn, sql, params).await,
        };
        out
    }

    pub async fn commit(&self) -> Result<()> {
        self.finish("COMMIT").await
    }

    pub async fn rollback(&self) -> Result<()> {
        self.finish("ROLLBACK").await
    }

    async fn finish(&self, stmt: &str) -> Result<()> {
        let mut guard = self.inner.lock().await;
        let mut conn = guard
            .take()
            .ok_or_else(|| anyhow::anyhow!("transaction already closed"))?;
        let result = match &mut conn {
            DbTransactionInner::Postgres(conn) => sqlx::query(sqlx::AssertSqlSafe(stmt))
                .execute(conn.as_mut())
                .await
                .map(|_| ()),
            DbTransactionInner::Sqlite(conn) => sqlx::query(sqlx::AssertSqlSafe(stmt))
                .execute(conn.as_mut())
                .await
                .map(|_| ()),
            DbTransactionInner::Mysql(conn) => sqlx::query(sqlx::AssertSqlSafe(stmt))
                .execute(conn.as_mut())
                .await
                .map(|_| ()),
        };
        if result.is_err() {
            // Never return a connection with an unknown transaction state to the pool.
            close_on_drop(&mut conn);
        }
        result?;
        Ok(())
    }
}

fn close_on_drop(conn: &mut DbTransactionInner) {
    match conn {
        DbTransactionInner::Postgres(conn) => conn.close_on_drop(),
        DbTransactionInner::Sqlite(conn) => conn.close_on_drop(),
        DbTransactionInner::Mysql(conn) => conn.close_on_drop(),
    }
}

impl Drop for DbTransaction {
    fn drop(&mut self) {
        let guard = self.inner.try_lock().ok();
        if let Some(mut guard) = guard {
            if let Some(mut conn) = guard.take() {
                // A raw BEGIN cannot be rolled back synchronously here. Closing the
                // connection makes the database roll it back on disconnect and keeps
                // the open transaction from leaking into a later request.
                close_on_drop(&mut conn);
            }
        }
    }
}

fn row_to_json(row: &sqlx::postgres::PgRow) -> Result<Value> {
    let mut map = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let v = pg_value_to_json(row, i, col)?;
        map.insert(name, v);
    }
    Ok(Value::Object(map))
}

fn pg_value_to_json(
    row: &sqlx::postgres::PgRow,
    i: usize,
    col: &sqlx::postgres::PgColumn,
) -> Result<Value> {
    let ti = col.type_info().name();
    Ok(match ti {
        "BOOL" => row
            .try_get::<Option<bool>, _>(i)?
            .map(Value::Bool)
            .unwrap_or(Value::Null),
        "INT2" | "INT4" => row
            .try_get::<Option<i32>, _>(i)?
            .map(|n| Value::Number(n.into()))
            .unwrap_or(Value::Null),
        "INT8" => row
            .try_get::<Option<i64>, _>(i)?
            .map(|n| Value::Number(n.into()))
            .unwrap_or(Value::Null),
        "FLOAT4" | "FLOAT8" => row
            .try_get::<Option<f64>, _>(i)?
            .and_then(|f| serde_json::Number::from_f64(f).map(Value::Number))
            .unwrap_or(Value::Null),
        "NUMERIC" => row
            .try_get::<Option<sqlx::types::BigDecimal>, _>(i)?
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" => row
            .try_get::<Option<String>, _>(i)?
            .map(Value::String)
            .unwrap_or(Value::Null),
        "UUID" => row
            .try_get::<Option<sqlx::types::Uuid>, _>(i)?
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null),
        "BYTEA" => row
            .try_get::<Option<Vec<u8>>, _>(i)?
            .map(bytes_to_json_value)
            .unwrap_or(Value::Null),
        "TIMESTAMPTZ" => row
            .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>(i)?
            .map(|value| Value::String(value.to_rfc3339()))
            .unwrap_or(Value::Null),
        "TIMESTAMP" => row
            .try_get::<Option<chrono::NaiveDateTime>, _>(i)?
            .map(|value| Value::String(value.format("%Y-%m-%dT%H:%M:%S%.f").to_string()))
            .unwrap_or(Value::Null),
        "DATE" => row
            .try_get::<Option<chrono::NaiveDate>, _>(i)?
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null),
        "TIME" => row
            .try_get::<Option<chrono::NaiveTime>, _>(i)?
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null),
        "JSON" | "JSONB" => row.try_get::<Option<Value>, _>(i)?.unwrap_or(Value::Null),
        _ => row
            .try_get::<Option<String>, _>(i)?
            .map(Value::String)
            .unwrap_or(Value::Null),
    })
}

async fn query_pg_acquired_with_metrics(
    pool: &PgPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_pg_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_pg_acquired(pool: &PgPool, sql: &str, params: &[Value]) -> Result<Vec<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_pg_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_pg_acquired_with_metrics(
    pool: &PgPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_one_pg_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_one_pg_acquired(
    pool: &PgPool,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_one_pg_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_pg_conn(
    conn: &mut PoolConnection<sqlx::Postgres>,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_pg(q, p)?;
    }
    let row = q.fetch_optional(conn.as_mut()).await?;
    row.as_ref().map(row_to_json).transpose()
}

async fn query_pg_conn(
    conn: &mut PoolConnection<sqlx::Postgres>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_pg(q, p)?;
    }
    let mut rows = q.fetch(conn.as_mut());
    let mut out = Vec::new();
    while let Some(row) = rows.try_next().await? {
        if out.len() >= MAX_QUERY_ROWS {
            bail!("query returned more than {MAX_QUERY_ROWS} rows");
        }
        out.push(row_to_json(&row)?);
    }
    Ok(out)
}

fn bind_pg<'q>(
    q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    p: &Value,
) -> Result<sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>> {
    Ok(match p {
        Value::Null => q.bind(Option::<String>::None),
        Value::Bool(b) => q.bind(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                q.bind(i)
            } else if let Some(f) = n.as_f64() {
                q.bind(f)
            } else {
                q.bind(n.to_string())
            }
        }
        Value::String(s) => q.bind(s.clone()),
        Value::Array(_) | Value::Object(_) => q.bind(p.to_string()),
    })
}

async fn exec_pg_acquired_with_metrics(
    pool: &PgPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        exec_pg_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn exec_pg_acquired(pool: &PgPool, sql: &str, params: &[Value]) -> Result<u64> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        exec_pg_conn(&mut conn, sql, params).await
    };
    out
}

async fn exec_pg_conn(
    conn: &mut PoolConnection<sqlx::Postgres>,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_pg(q, p)?;
    }
    let r = q.execute(conn.as_mut()).await?;
    Ok(r.rows_affected())
}

fn sqlite_row_to_json(row: &sqlx::sqlite::SqliteRow) -> Result<Value> {
    let mut map = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let ti = col.type_info().name();
        let v = match ti {
            "INTEGER" => row
                .try_get::<Option<i64>, _>(i)?
                .map(|n| Value::Number(n.into()))
                .unwrap_or(Value::Null),
            "REAL" => row
                .try_get::<Option<f64>, _>(i)?
                .and_then(|f| serde_json::Number::from_f64(f).map(Value::Number))
                .unwrap_or(Value::Null),
            "TEXT" => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            "BLOB" => row
                .try_get::<Option<Vec<u8>>, _>(i)?
                .map(bytes_to_json_value)
                .unwrap_or(Value::Null),
            _ => {
                // SQLite reports NULL type metadata for expressions, so probe
                // compatible Rust types instead of assuming text.
                if let Ok(value) = row.try_get::<Option<i64>, _>(i) {
                    value
                        .map(|number| Value::Number(number.into()))
                        .unwrap_or(Value::Null)
                } else if let Ok(value) = row.try_get::<Option<f64>, _>(i) {
                    value
                        .and_then(|number| serde_json::Number::from_f64(number).map(Value::Number))
                        .unwrap_or(Value::Null)
                } else if let Ok(value) = row.try_get::<Option<String>, _>(i) {
                    value.map(Value::String).unwrap_or(Value::Null)
                } else if let Ok(value) = row.try_get::<Option<Vec<u8>>, _>(i) {
                    value.map(bytes_to_json_value).unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
        };
        map.insert(name, v);
    }
    Ok(Value::Object(map))
}

fn mysql_naive_datetime_json(row: &sqlx::mysql::MySqlRow, i: usize) -> Result<Value> {
    Ok(row
        .try_get::<Option<chrono::NaiveDateTime>, _>(i)?
        .map(|value| Value::String(value.format("%Y-%m-%dT%H:%M:%S%.f").to_string()))
        .unwrap_or(Value::Null))
}

fn mysql_row_to_json(row: &sqlx::mysql::MySqlRow) -> Result<Value> {
    let mut map = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let ti = col.type_info().name();
        let v = match ti {
            "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "INTEGER" => row
                .try_get::<Option<i64>, _>(i)?
                .map(|n| Value::Number(n.into()))
                .unwrap_or(Value::Null),
            "BIGINT" => row
                .try_get::<Option<i64>, _>(i)?
                .map(|n| Value::Number(n.into()))
                .unwrap_or(Value::Null),
            "FLOAT" | "DOUBLE" => row
                .try_get::<Option<f64>, _>(i)?
                .and_then(|f| serde_json::Number::from_f64(f).map(Value::Number))
                .unwrap_or(Value::Null),
            "DECIMAL" => row
                .try_get::<Option<sqlx::types::BigDecimal>, _>(i)?
                .map(|value| Value::String(value.to_string()))
                .unwrap_or(Value::Null),
            "BOOL" | "BOOLEAN" => row
                .try_get::<Option<bool>, _>(i)?
                .map(Value::Bool)
                .unwrap_or(Value::Null),
            "JSON" => row
                .try_get::<Option<String>, _>(i)?
                .map(|raw| serde_json::from_str(&raw).unwrap_or_else(|_| Value::String(raw)))
                .unwrap_or(Value::Null),
            "TEXT" | "VARCHAR" | "CHAR" | "ENUM" | "SET" => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            "DATE" => row
                .try_get::<Option<chrono::NaiveDate>, _>(i)?
                .map(|value| Value::String(value.to_string()))
                .unwrap_or(Value::Null),
            "TIME" => row
                .try_get::<Option<chrono::NaiveTime>, _>(i)?
                .map(|value| Value::String(value.to_string()))
                .unwrap_or(Value::Null),
            "DATETIME" => mysql_naive_datetime_json(row, i)?,
            "TIMESTAMP" => match row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>(i) {
                Ok(value) => value
                    .map(|value| Value::String(value.to_rfc3339()))
                    .unwrap_or(Value::Null),
                Err(_) => mysql_naive_datetime_json(row, i)?,
            },
            "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "VARBINARY" | "BINARY" => {
                // MariaDB reports JSON/LONGTEXT as BLOB in the protocol. Prefer
                // valid UTF-8 text, then fall back to a byte array.
                if let Ok(Some(text)) = row.try_get::<Option<String>, _>(i) {
                    Value::String(text)
                } else if let Ok(Some(bytes)) = row.try_get::<Option<Vec<u8>>, _>(i) {
                    bytes_to_json_value(bytes)
                } else {
                    Value::Null
                }
            }
            _ => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
        };
        map.insert(name, v);
    }
    Ok(Value::Object(map))
}

fn bind_sqlite<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    p: &Value,
) -> Result<sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>> {
    Ok(match p {
        Value::Null => q.bind(Option::<String>::None),
        Value::Bool(b) => q.bind(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                q.bind(i)
            } else if let Some(f) = n.as_f64() {
                q.bind(f)
            } else {
                q.bind(n.to_string())
            }
        }
        Value::String(s) => q.bind(s.clone()),
        Value::Array(_) | Value::Object(_) => q.bind(p.to_string()),
    })
}

async fn query_sqlite_acquired_with_metrics(
    pool: &SqlitePool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_sqlite_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_sqlite_acquired(
    pool: &SqlitePool,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_sqlite_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_sqlite_acquired_with_metrics(
    pool: &SqlitePool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_one_sqlite_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_one_sqlite_acquired(
    pool: &SqlitePool,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_one_sqlite_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_sqlite_conn(
    conn: &mut PoolConnection<sqlx::Sqlite>,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_sqlite(q, p)?;
    }
    let row = q.fetch_optional(conn.as_mut()).await?;
    row.as_ref().map(sqlite_row_to_json).transpose()
}

async fn query_sqlite_conn(
    conn: &mut PoolConnection<sqlx::Sqlite>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_sqlite(q, p)?;
    }
    let mut rows = q.fetch(conn.as_mut());
    let mut out = Vec::new();
    while let Some(row) = rows.try_next().await? {
        if out.len() >= MAX_QUERY_ROWS {
            bail!("query returned more than {MAX_QUERY_ROWS} rows");
        }
        out.push(sqlite_row_to_json(&row)?);
    }
    Ok(out)
}

async fn exec_sqlite_acquired_with_metrics(
    pool: &SqlitePool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        exec_sqlite_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn exec_sqlite_acquired(pool: &SqlitePool, sql: &str, params: &[Value]) -> Result<u64> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        exec_sqlite_conn(&mut conn, sql, params).await
    };
    out
}

async fn exec_sqlite_conn(
    conn: &mut PoolConnection<sqlx::Sqlite>,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_sqlite(q, p)?;
    }
    let r = q.execute(conn.as_mut()).await?;
    Ok(r.rows_affected())
}

async fn query_mysql_acquired_with_metrics(
    pool: &MySqlPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_mysql_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_mysql_acquired(pool: &MySqlPool, sql: &str, params: &[Value]) -> Result<Vec<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_mysql_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_mysql_acquired_with_metrics(
    pool: &MySqlPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        query_one_mysql_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn query_one_mysql_acquired(
    pool: &MySqlPool,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        query_one_mysql_conn(&mut conn, sql, params).await
    };
    out
}

async fn query_one_mysql_conn(
    conn: &mut PoolConnection<sqlx::MySql>,
    sql: &str,
    params: &[Value],
) -> Result<Option<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_mysql(q, p)?;
    }
    let row = q.fetch_optional(conn.as_mut()).await?;
    row.as_ref().map(mysql_row_to_json).transpose()
}

async fn query_mysql_conn(
    conn: &mut PoolConnection<sqlx::MySql>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_mysql(q, p)?;
    }
    let mut rows = q.fetch(conn.as_mut());
    let mut out = Vec::new();
    while let Some(row) = rows.try_next().await? {
        if out.len() >= MAX_QUERY_ROWS {
            bail!("query returned more than {MAX_QUERY_ROWS} rows");
        }
        out.push(mysql_row_to_json(&row)?);
    }
    Ok(out)
}

async fn exec_mysql_acquired_with_metrics(
    pool: &MySqlPool,
    metrics: &BoltMetrics,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let wait_started = Instant::now();
    let conn = pool.acquire().await?;
    metrics.add_db_pool_wait_ns(wait_started.elapsed().as_nanos() as u64);
    let acquire_started = Instant::now();
    let out = {
        let mut conn = conn;
        exec_mysql_conn(&mut conn, sql, params).await
    };
    let hold_ns = acquire_started.elapsed().as_nanos() as u64;
    metrics.add_db_connection_hold_ns(hold_ns);
    if out.is_ok() {
        metrics.add_db_execute_ns(hold_ns);
    }
    out
}

async fn exec_mysql_acquired(pool: &MySqlPool, sql: &str, params: &[Value]) -> Result<u64> {
    let conn = pool.acquire().await?;
    let out = {
        let mut conn = conn;
        exec_mysql_conn(&mut conn, sql, params).await
    };
    out
}

async fn exec_mysql_conn(
    conn: &mut PoolConnection<sqlx::MySql>,
    sql: &str,
    params: &[Value],
) -> Result<u64> {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for p in params {
        q = bind_mysql(q, p)?;
    }
    let r = q.execute(conn.as_mut()).await?;
    Ok(r.rows_affected())
}

fn bind_mysql<'q>(
    q: sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments>,
    p: &Value,
) -> Result<sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments>> {
    Ok(match p {
        Value::Null => q.bind(Option::<String>::None),
        Value::Bool(b) => q.bind(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                q.bind(i)
            } else if let Some(f) = n.as_f64() {
                q.bind(f)
            } else {
                q.bind(n.to_string())
            }
        }
        Value::String(s) => q.bind(s.clone()),
        Value::Array(_) | Value::Object(_) => q.bind(p.to_string()),
    })
}

fn bytes_to_json_value(bytes: Vec<u8>) -> Value {
    Value::Array(
        bytes
            .into_iter()
            .map(|b| Value::Number((b as u64).into()))
            .collect(),
    )
}

fn split_sql_statements(sql: &str, driver: DatabaseDriver) -> Vec<String> {
    let sql = sql.trim_start_matches('\u{feff}');
    let mysql = matches!(driver, DatabaseDriver::Mysql);
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut current = String::new();
    let mut index = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut dollar_tag: Option<Vec<char>> = None;

    while index < chars.len() {
        let ch = chars[index];

        if let Some(tag) = dollar_tag.clone() {
            if ch == '$' {
                let mut end = index + 1;
                let mut matches_tag = true;
                for expected in &tag {
                    if chars.get(end) != Some(expected) {
                        matches_tag = false;
                        break;
                    }
                    end += 1;
                }
                if matches_tag && chars.get(end) == Some(&'$') {
                    for value in &chars[index..=end] {
                        current.push(*value);
                    }
                    dollar_tag = None;
                    index = end + 1;
                    continue;
                }
            }
            current.push(ch);
            index += 1;
            continue;
        }

        if in_line_comment {
            current.push(ch);
            if ch == '\n' {
                in_line_comment = false;
            }
            index += 1;
            continue;
        }
        if in_block_comment {
            current.push(ch);
            if ch == '*' && chars.get(index + 1) == Some(&'/') {
                current.push('/');
                index += 2;
                in_block_comment = false;
                continue;
            }
            index += 1;
            continue;
        }

        match ch {
            '\'' if !in_double && !in_backtick => {
                in_single = !in_single;
                current.push(ch);
                if in_single && mysql && chars.get(index + 1) == Some(&'\\') {
                    current.push('\\');
                    if let Some(next) = chars.get(index + 2) {
                        current.push(*next);
                    }
                    index += 3;
                    continue;
                }
            }
            '\\' if in_single && mysql => {
                current.push(ch);
                if let Some(next) = chars.get(index + 1) {
                    current.push(*next);
                    index += 2;
                    continue;
                }
            }
            '"' if !in_single && !in_backtick => {
                in_double = !in_double;
                current.push(ch);
            }
            '`' if mysql && !in_single && !in_double => {
                in_backtick = !in_backtick;
                current.push(ch);
            }
            '#' if mysql && !in_single && !in_double && !in_backtick => {
                current.push(ch);
                in_line_comment = true;
            }
            '-' if !in_single
                && !in_double
                && !in_backtick
                && chars.get(index + 1) == Some(&'-') =>
            {
                current.push('-');
                current.push('-');
                index += 2;
                in_line_comment = true;
                continue;
            }
            '/' if !in_single
                && !in_double
                && !in_backtick
                && chars.get(index + 1) == Some(&'*') =>
            {
                current.push('/');
                current.push('*');
                index += 2;
                in_block_comment = true;
                continue;
            }
            '$' if !in_single && !in_double && !in_backtick => {
                if let Some(end) = dollar_tag_end(&chars, index) {
                    for value in &chars[index..=end] {
                        current.push(*value);
                    }
                    dollar_tag = Some(chars[index + 1..end].to_vec());
                    index = end + 1;
                    continue;
                }
                current.push(ch);
            }
            ';' if !in_single && !in_double && !in_backtick => {
                let statement = current.trim();
                if !statement.is_empty() {
                    out.push(statement.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
        index += 1;
    }

    let statement = current.trim();
    if !statement.is_empty() {
        out.push(statement.to_string());
    }

    out
}

fn dollar_tag_end(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start) != Some(&'$') {
        return None;
    }
    let mut end = start + 1;
    while let Some(ch) = chars.get(end) {
        if *ch == '$' {
            let tag = &chars[start + 1..end];
            if tag.is_empty() || tag[0].is_ascii_alphabetic() || tag[0] == '_' {
                return Some(end);
            }
            return None;
        }
        if !(ch.is_ascii_alphanumeric() || *ch == '_') || end - start > 64 {
            return None;
        }
        end += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{has_transaction_control, requires_no_transaction, split_sql_statements};
    use bolt_core::DatabaseDriver;

    #[test]
    fn splitter_ignores_a_utf8_bom() {
        let statements =
            split_sql_statements("\u{feff}CREATE TABLE t (id INT);", DatabaseDriver::Postgres);
        assert_eq!(statements, vec!["CREATE TABLE t (id INT)"]);
    }

    #[test]
    fn splitter_keeps_postgres_dollar_quoted_bodies_together() {
        let sql = "CREATE FUNCTION f() RETURNS void AS $$ BEGIN PERFORM 1; END; $$ LANGUAGE plpgsql;\nSELECT 1;";
        let statements = split_sql_statements(sql, DatabaseDriver::Postgres);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].contains("PERFORM 1; END;"));
    }

    #[test]
    fn splitter_handles_mysql_escaped_quotes_and_comments() {
        let sql = "INSERT INTO t VALUES ('it\\'s; fine'); # comment ;\nSELECT 2;";
        let statements = split_sql_statements(sql, DatabaseDriver::Mysql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].contains("it\\'s; fine"));
    }

    #[test]
    fn transaction_control_is_detected() {
        assert!(has_transaction_control("BEGIN;"));
        assert!(has_transaction_control("  START TRANSACTION"));
        assert!(has_transaction_control("ROLLBACK"));
        assert!(!has_transaction_control("SELECT 1"));
        assert!(requires_no_transaction(
            "CREATE INDEX CONCURRENTLY idx ON t (id)"
        ));
        assert!(requires_no_transaction(
            "-- note\nCREATE INDEX CONCURRENTLY idx ON t (id)"
        ));
        assert!(requires_no_transaction("VACUUM"));
        assert!(!requires_no_transaction("CREATE TABLE t (id INTEGER)"));
    }

    #[tokio::test]
    async fn sqlite_blob_expressions_map_to_byte_arrays() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:")
            .await
            .expect("open sqlite");
        let row = sqlx::query("SELECT X'0001FF' AS data")
            .fetch_one(&pool)
            .await
            .expect("query blob");
        let json = super::sqlite_row_to_json(&row).expect("convert row");
        assert_eq!(json["data"], serde_json::json!([0, 1, 255]));
    }
}
