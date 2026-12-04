//! SQLx-backed database pool for Bolt.

mod query;

use anyhow::Result;
use bolt_core::{AppConfig, BoltMetrics, DatabaseDriver};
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
        let rows = self.query_json(sql, params).await?;
        Ok(rows.into_iter().next())
    }

    pub async fn query_one_json_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
        params: &[Value],
    ) -> Result<Option<Value>> {
        let rows = self.query_json_with_metrics(metrics, sql, params).await?;
        Ok(rows.into_iter().next())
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
        for stmt in split_sql_statements(sql) {
            match self {
                DbPool::Postgres(p) => {
                    exec_pg_acquired(p, &stmt, &[]).await?;
                }
                DbPool::Sqlite(p) => {
                    exec_sqlite_acquired(p, &stmt, &[]).await?;
                }
                DbPool::Mysql(p) => {
                    exec_mysql_acquired(p, &stmt, &[]).await?;
                }
            }
        }
        Ok(())
    }

    pub async fn execute_script_with_metrics(
        &self,
        metrics: &BoltMetrics,
        sql: &str,
    ) -> Result<()> {
        for stmt in split_sql_statements(sql) {
            metrics.add_db_query_count();
            match self {
                DbPool::Postgres(pool) => {
                    exec_pg_acquired_with_metrics(pool, metrics, &stmt, &[]).await?;
                }
                DbPool::Sqlite(pool) => {
                    exec_sqlite_acquired_with_metrics(pool, metrics, &stmt, &[]).await?;
                }
                DbPool::Mysql(pool) => {
                    exec_mysql_acquired_with_metrics(pool, metrics, &stmt, &[]).await?;
                }
            }
        }
        Ok(())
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
            DbTransactionInner::Postgres(conn) => {
                sqlx::query(stmt).execute(conn.as_mut()).await.map(|_| ())
            }
            DbTransactionInner::Sqlite(conn) => {
                sqlx::query(stmt).execute(conn.as_mut()).await.map(|_| ())
            }
            DbTransactionInner::Mysql(conn) => {
                sqlx::query(stmt).execute(conn.as_mut()).await.map(|_| ())
            }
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
        "FLOAT4" | "FLOAT8" | "NUMERIC" => row
            .try_get::<Option<f64>, _>(i)?
            .and_then(|f| serde_json::Number::from_f64(f).map(Value::Number))
            .unwrap_or(Value::Null),
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "UUID" => row
            .try_get::<Option<String>, _>(i)?
            .map(Value::String)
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

async fn query_pg_conn(
    conn: &mut PoolConnection<sqlx::Postgres>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sql);
    for p in params {
        q = bind_pg(q, p)?;
    }
    let rows = q.fetch_all(conn.as_mut()).await?;
    rows.iter().map(row_to_json).collect()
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
    let mut q = sqlx::query(sql);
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
            "TEXT" | "BLOB" => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            _ => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
        };
        map.insert(name, v);
    }
    Ok(Value::Object(map))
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
            "FLOAT" | "DOUBLE" | "DECIMAL" => row
                .try_get::<Option<f64>, _>(i)?
                .and_then(|f| serde_json::Number::from_f64(f).map(Value::Number))
                .unwrap_or(Value::Null),
            "BOOL" | "BOOLEAN" => row
                .try_get::<Option<bool>, _>(i)?
                .map(Value::Bool)
                .unwrap_or(Value::Null),
            "TEXT" | "VARCHAR" | "CHAR" | "ENUM" | "SET" | "JSON" | "DATE" | "DATETIME"
            | "TIMESTAMP" => row
                .try_get::<Option<String>, _>(i)?
                .map(Value::String)
                .unwrap_or(Value::Null),
            "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "VARBINARY" | "BINARY" => {
                if let Ok(Some(bytes)) = row.try_get::<Option<Vec<u8>>, _>(i) {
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
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    p: &Value,
) -> Result<sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>> {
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

async fn query_sqlite_conn(
    conn: &mut PoolConnection<sqlx::Sqlite>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sql);
    for p in params {
        q = bind_sqlite(q, p)?;
    }
    let rows = q.fetch_all(conn.as_mut()).await?;
    rows.iter().map(sqlite_row_to_json).collect()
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
    let mut q = sqlx::query(sql);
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

async fn query_mysql_conn(
    conn: &mut PoolConnection<sqlx::MySql>,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Value>> {
    let mut q = sqlx::query(sql);
    for p in params {
        q = bind_mysql(q, p)?;
    }
    let rows = q.fetch_all(conn.as_mut()).await?;
    rows.iter().map(mysql_row_to_json).collect()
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
    let mut q = sqlx::query(sql);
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

fn split_sql_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = sql.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    while let Some(ch) = chars.next() {
        if in_line_comment {
            current.push(ch);
            if ch == '\n' {
                in_line_comment = false;
            }
            continue;
        }
        if in_block_comment {
            current.push(ch);
            if ch == '*' && chars.peek() == Some(&'/') {
                current.push('/');
                chars.next();
                in_block_comment = false;
            }
            continue;
        }

        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                current.push(ch);
            }
            '"' if !in_single => {
                in_double = !in_double;
                current.push(ch);
            }
            '-' if !in_single && !in_double && chars.peek() == Some(&'-') => {
                current.push(ch);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                in_line_comment = true;
            }
            '/' if !in_single && !in_double && chars.peek() == Some(&'*') => {
                current.push(ch);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                in_block_comment = true;
            }
            ';' if !in_single && !in_double => {
                let stmt = current.trim();
                if !stmt.is_empty() {
                    out.push(stmt.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }

    let stmt = current.trim();
    if !stmt.is_empty() {
        out.push(stmt.to_string());
    }

    out
}
