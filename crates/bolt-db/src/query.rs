use anyhow::{bail, Result};
use bolt_core::DatabaseDriver;
use once_cell::sync::Lazy;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

const MAX_QUERY_CACHE_ENTRIES: usize = 1_024;

static QUERY_CACHE: Lazy<RwLock<HashMap<String, CachedQuery>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

struct CachedQuery {
    expires_at: Instant,
    value: Value,
}

pub fn query_cache_get(key: &str) -> Option<Value> {
    let Ok(mut guard) = QUERY_CACHE.write() else {
        return None;
    };
    match guard.get(key) {
        Some(entry) if entry.expires_at > Instant::now() => Some(entry.value.clone()),
        Some(_) => {
            guard.remove(key);
            None
        }
        None => None,
    }
}

pub fn query_cache_set(key: String, ttl_secs: u64, value: Value) {
    if ttl_secs == 0 {
        return;
    }
    let Some(expires_at) = Instant::now().checked_add(Duration::from_secs(ttl_secs)) else {
        return;
    };
    if let Ok(mut guard) = QUERY_CACHE.write() {
        if !guard.contains_key(&key) && guard.len() >= MAX_QUERY_CACHE_ENTRIES {
            let now = Instant::now();
            guard.retain(|_, entry| entry.expires_at > now);
            if guard.len() >= MAX_QUERY_CACHE_ENTRIES {
                if let Some(oldest) = guard.keys().next().cloned() {
                    guard.remove(&oldest);
                }
            }
        }
        guard.insert(key, CachedQuery { expires_at, value });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WhereClause {
    Eq { column: String, value: Value },
    In { column: String, values: Vec<Value> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrderBy {
    pub column: String,
    pub direction: OrderDirection,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct QuerySpec {
    pub table: String,
    pub select_columns: Vec<String>,
    pub where_clauses: Vec<WhereClause>,
    pub order_bys: Vec<OrderBy>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub cache_ttl: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledQuery {
    pub sql: String,
    pub params: Vec<Value>,
}

impl QuerySpec {
    pub fn new(table: impl Into<String>) -> Self {
        Self {
            table: table.into(),
            ..Self::default()
        }
    }

    pub fn select<I, S>(mut self, columns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.select_columns = columns.into_iter().map(Into::into).collect();
        self
    }

    pub fn where_eq(mut self, column: impl Into<String>, value: Value) -> Self {
        self.where_clauses.push(WhereClause::Eq {
            column: column.into(),
            value,
        });
        self
    }

    pub fn where_in<I>(mut self, column: impl Into<String>, values: I) -> Self
    where
        I: IntoIterator<Item = Value>,
    {
        self.where_clauses.push(WhereClause::In {
            column: column.into(),
            values: values.into_iter().collect(),
        });
        self
    }

    pub fn order_by(mut self, column: impl Into<String>, direction: impl AsRef<str>) -> Self {
        let direction = match direction.as_ref().to_ascii_lowercase().as_str() {
            "asc" => OrderDirection::Asc,
            "desc" => OrderDirection::Desc,
            other => panic!("invalid order direction {other}"),
        };
        self.order_bys.push(OrderBy {
            column: column.into(),
            direction,
        });
        self
    }

    pub fn limit(mut self, value: u64) -> Self {
        self.limit = Some(value);
        self
    }

    pub fn offset(mut self, value: u64) -> Self {
        self.offset = Some(value);
        self
    }

    pub fn cache(mut self, ttl: u64) -> Self {
        self.cache_ttl = Some(ttl);
        self
    }
}

pub fn compile_select(driver: DatabaseDriver, spec: &QuerySpec) -> Result<CompiledQuery> {
    let mut params = Vec::new();
    let mut sql = format!(
        "SELECT {} FROM {}",
        select_columns_sql(driver, spec.select_columns.as_slice())?,
        quote_ident(driver, &spec.table)?
    );

    append_where_clause(driver, &mut sql, &mut params, &spec.where_clauses)?;
    append_order_by(driver, &mut sql, &spec.order_bys)?;
    append_limit_offset(driver, &mut sql, &mut params, spec.limit, spec.offset)?;

    Ok(CompiledQuery { sql, params })
}

pub fn compile_count(driver: DatabaseDriver, spec: &QuerySpec) -> Result<CompiledQuery> {
    let mut params = Vec::new();
    let mut sql = format!(
        "SELECT COUNT(*) AS count FROM {}",
        quote_ident(driver, &spec.table)?
    );
    append_where_clause(driver, &mut sql, &mut params, &spec.where_clauses)?;
    Ok(CompiledQuery { sql, params })
}

pub fn compile_insert(driver: DatabaseDriver, table: &str, data: Value) -> Result<CompiledQuery> {
    let mut params = Vec::new();
    let obj = data
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("insert data must be an object"))?;
    if obj.is_empty() {
        bail!("insert data cannot be empty");
    }

    let mut entries: Vec<_> = obj.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));

    let columns = entries
        .iter()
        .map(|(key, _)| quote_ident(driver, key))
        .collect::<Result<Vec<_>>>()?
        .join(", ");

    let values = entries
        .iter()
        .map(|(_, value)| {
            params.push((*value).clone());
            placeholder(driver, params.len())
        })
        .collect::<Vec<_>>()
        .join(", ");

    let sql = format!(
        "INSERT INTO {} ({columns}) VALUES ({values})",
        quote_ident(driver, table)?
    );

    Ok(CompiledQuery { sql, params })
}

pub fn compile_update(
    driver: DatabaseDriver,
    spec: &QuerySpec,
    data: Value,
) -> Result<CompiledQuery> {
    let mut params = Vec::new();
    let obj = data
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("update data must be an object"))?;
    if obj.is_empty() {
        bail!("update data cannot be empty");
    }
    if spec.where_clauses.is_empty() {
        bail!("update requires at least one where clause");
    }

    let mut entries: Vec<_> = obj.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));

    let assignments = entries
        .iter()
        .map(|(key, value)| {
            params.push((*value).clone());
            Ok::<_, anyhow::Error>(format!(
                "{} = {}",
                quote_ident(driver, key)?,
                placeholder(driver, params.len())
            ))
        })
        .collect::<Result<Vec<_>>>()?
        .join(", ");

    let mut sql = format!(
        "UPDATE {} SET {}",
        quote_ident(driver, &spec.table)?,
        assignments
    );
    append_where_clause(driver, &mut sql, &mut params, &spec.where_clauses)?;
    Ok(CompiledQuery { sql, params })
}

pub fn compile_delete(driver: DatabaseDriver, spec: &QuerySpec) -> Result<CompiledQuery> {
    let mut params = Vec::new();
    if spec.where_clauses.is_empty() {
        bail!("delete requires at least one where clause");
    }
    let mut sql = format!("DELETE FROM {}", quote_ident(driver, &spec.table)?);
    append_where_clause(driver, &mut sql, &mut params, &spec.where_clauses)?;
    Ok(CompiledQuery { sql, params })
}

fn select_columns_sql(driver: DatabaseDriver, columns: &[String]) -> Result<String> {
    if columns.is_empty() {
        return Ok("*".into());
    }
    if columns.len() == 1 && columns[0] == "*" {
        return Ok("*".into());
    }
    columns
        .iter()
        .map(|column| quote_ident(driver, column))
        .collect::<Result<Vec<_>>>()
        .map(|cols| cols.join(", "))
}

fn append_where_clause(
    driver: DatabaseDriver,
    sql: &mut String,
    params: &mut Vec<Value>,
    clauses: &[WhereClause],
) -> Result<()> {
    if clauses.is_empty() {
        return Ok(());
    }

    sql.push_str(" WHERE ");
    let mut rendered = Vec::with_capacity(clauses.len());
    for clause in clauses {
        rendered.push(match clause {
            WhereClause::Eq { column, value } => match value {
                Value::Null => format!("{} IS NULL", quote_ident(driver, column)?),
                _ => {
                    params.push(value.clone());
                    format!(
                        "{} = {}",
                        quote_ident(driver, column)?,
                        placeholder(driver, params.len())
                    )
                }
            },
            WhereClause::In { column, values } => {
                if values.is_empty() {
                    "1 = 0".to_string()
                } else {
                    let mut placeholders = Vec::with_capacity(values.len());
                    for value in values {
                        params.push(value.clone());
                        placeholders.push(placeholder(driver, params.len()));
                    }
                    format!(
                        "{} IN ({})",
                        quote_ident(driver, column)?,
                        placeholders.join(", ")
                    )
                }
            }
        });
    }

    sql.push_str(&rendered.join(" AND "));
    Ok(())
}

fn append_order_by(driver: DatabaseDriver, sql: &mut String, order_bys: &[OrderBy]) -> Result<()> {
    if order_bys.is_empty() {
        return Ok(());
    }

    let rendered = order_bys
        .iter()
        .map(|order| {
            let direction = match order.direction {
                OrderDirection::Asc => "ASC",
                OrderDirection::Desc => "DESC",
            };
            Ok::<_, anyhow::Error>(format!(
                "{} {}",
                quote_ident(driver, &order.column)?,
                direction
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    sql.push_str(" ORDER BY ");
    sql.push_str(&rendered.join(", "));
    Ok(())
}

fn append_limit_offset(
    driver: DatabaseDriver,
    sql: &mut String,
    params: &mut Vec<Value>,
    limit: Option<u64>,
    offset: Option<u64>,
) -> Result<()> {
    if let Some(limit) = limit {
        params.push(Value::from(limit));
        sql.push_str(" LIMIT ");
        sql.push_str(&placeholder(driver, params.len()));
    }
    if let Some(offset) = offset {
        params.push(Value::from(offset));
        sql.push_str(" OFFSET ");
        sql.push_str(&placeholder(driver, params.len()));
    }
    Ok(())
}

fn placeholder(driver: DatabaseDriver, idx: usize) -> String {
    match driver {
        DatabaseDriver::Postgres => format!("${idx}"),
        DatabaseDriver::Sqlite | DatabaseDriver::Mysql => "?".to_string(),
    }
}

fn quote_ident(driver: DatabaseDriver, ident: &str) -> Result<String> {
    if ident == "*" {
        return Ok("*".into());
    }

    let quote = match driver {
        DatabaseDriver::Postgres | DatabaseDriver::Sqlite => ('"', '"'),
        DatabaseDriver::Mysql => ('`', '`'),
    };

    let mut parts = Vec::new();
    for part in ident.split('.') {
        validate_ident(part)?;
        parts.push(format!("{}{}{}", quote.0, part, quote.1));
    }

    Ok(parts.join("."))
}

fn validate_ident(ident: &str) -> Result<()> {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        bail!("identifier cannot be empty");
    };
    if !(first == '_' || first.is_ascii_alphabetic()) {
        bail!("invalid identifier {ident:?}");
    }
    if !chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric()) {
        bail!("invalid identifier {ident:?}");
    }
    Ok(())
}
