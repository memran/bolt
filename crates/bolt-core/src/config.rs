use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub app: AppSection,
    #[serde(default)]
    pub server: ServerSection,
    #[serde(default)]
    pub database: DatabaseSection,
    #[serde(default)]
    pub session: Option<SessionSection>,
    #[serde(default)]
    pub cache: CacheSection,
    #[serde(default)]
    pub lua: LuaSection,
    #[serde(default)]
    pub views: ViewsSection,
    #[serde(default)]
    pub logging: LoggingSection,
    /// Static file serving (`[static]` in bolt.toml).
    #[serde(default, rename = "static")]
    pub static_files: StaticSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSection {
    pub name: String,
    #[serde(default = "default_env")]
    pub env: String,
}

fn default_env() -> String {
    "dev".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSection {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub workers: WorkerCount,
    #[serde(default)]
    pub benchmark: bool,
    #[serde(default = "default_trace_http")]
    pub trace_http: bool,
    #[serde(default)]
    pub zero_lua_ping: bool,
    /// Serve `/__bolt/metrics`. Disabled by default to avoid exposing internals.
    #[serde(default)]
    pub metrics: bool,
    /// Trust `X-Forwarded-For` / `X-Real-IP` from the connecting peer.
    #[serde(default)]
    pub trust_proxy: bool,
    /// Number of trusted reverse proxies in front of Bolt. Used to pick the
    /// client address from the right side of `X-Forwarded-For`.
    #[serde(default = "default_trusted_proxy_hops")]
    pub trusted_proxy_hops: usize,
}

impl Default for ServerSection {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            workers: WorkerCount::default(),
            benchmark: false,
            trace_http: default_trace_http(),
            zero_lua_ping: false,
            metrics: false,
            trust_proxy: false,
            trusted_proxy_hops: default_trusted_proxy_hops(),
        }
    }
}

fn default_host() -> String {
    "127.0.0.1".into()
}

fn default_port() -> u16 {
    3000
}

fn default_trace_http() -> bool {
    false
}

fn default_trusted_proxy_hops() -> usize {
    1
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionDriver {
    Memory,
    Sqlite,
    Postgres,
    Redis,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CacheDriver {
    Memory,
    Redis,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheSection {
    #[serde(default = "default_cache_driver")]
    pub driver: CacheDriver,
    #[serde(default = "default_cache_url_env")]
    pub url_env: String,
    #[serde(default = "default_cache_namespace")]
    pub namespace: String,
    #[serde(default = "default_cache_ttl_seconds")]
    pub default_ttl_seconds: u64,
}

fn default_cache_driver() -> CacheDriver {
    CacheDriver::Memory
}

fn default_cache_url_env() -> String {
    "REDIS_URL".into()
}

fn default_cache_namespace() -> String {
    "bolt:cache".into()
}

fn default_cache_ttl_seconds() -> u64 {
    3600
}

impl Default for CacheSection {
    fn default() -> Self {
        Self {
            driver: default_cache_driver(),
            url_env: default_cache_url_env(),
            namespace: default_cache_namespace(),
            default_ttl_seconds: default_cache_ttl_seconds(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSection {
    #[serde(default = "default_session_driver")]
    pub driver: SessionDriver,
    #[serde(default = "default_session_cookie_name")]
    pub cookie_name: String,
    #[serde(default = "default_session_lifetime_minutes")]
    pub lifetime_minutes: u64,
    #[serde(default = "default_session_secure")]
    pub secure: bool,
    #[serde(default = "default_session_http_only")]
    pub http_only: bool,
    #[serde(default = "default_session_same_site")]
    pub same_site: String,
}

fn default_session_driver() -> SessionDriver {
    SessionDriver::Memory
}

fn default_session_cookie_name() -> String {
    "bolt_session".into()
}

fn default_session_lifetime_minutes() -> u64 {
    120
}

fn default_session_secure() -> bool {
    true
}

fn default_session_http_only() -> bool {
    true
}

fn default_session_same_site() -> String {
    "Lax".into()
}

impl Default for SessionSection {
    fn default() -> Self {
        Self {
            driver: default_session_driver(),
            cookie_name: default_session_cookie_name(),
            lifetime_minutes: default_session_lifetime_minutes(),
            secure: default_session_secure(),
            http_only: default_session_http_only(),
            same_site: default_session_same_site(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseDriver {
    #[default]
    Postgres,
    Sqlite,
    #[serde(alias = "mariadb", alias = "mysqldb")]
    Mysql,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseSection {
    #[serde(default)]
    pub driver: DatabaseDriver,
    #[serde(default = "default_url_env")]
    pub url_env: String,
    #[serde(default)]
    pub pool_size: PoolSize,
}

fn default_url_env() -> String {
    "DATABASE_URL".into()
}

impl Default for DatabaseSection {
    fn default() -> Self {
        Self {
            driver: DatabaseDriver::Postgres,
            url_env: default_url_env(),
            pool_size: PoolSize::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LuaSection {
    #[serde(default = "default_lua_vm_per_worker")]
    pub vm_per_worker: bool,
    #[serde(default = "default_lua_preload")]
    pub preload: bool,
    #[serde(default = "default_lua_hot_reload")]
    pub hot_reload: bool,
    #[serde(default = "default_lua_max_execution_ms")]
    pub max_execution_ms: u64,
    #[serde(default = "default_lua_request_dump")]
    pub request_dump: bool,
    #[serde(default = "default_lua_pretty_stack")]
    pub pretty_stack: bool,
}

fn default_lua_vm_per_worker() -> bool {
    true
}

fn default_lua_preload() -> bool {
    true
}

fn default_lua_hot_reload() -> bool {
    false
}

fn default_lua_max_execution_ms() -> u64 {
    50
}

fn default_lua_request_dump() -> bool {
    false
}

fn default_lua_pretty_stack() -> bool {
    true
}

impl Default for LuaSection {
    fn default() -> Self {
        Self {
            vm_per_worker: default_lua_vm_per_worker(),
            preload: default_lua_preload(),
            hot_reload: default_lua_hot_reload(),
            max_execution_ms: default_lua_max_execution_ms(),
            request_dump: default_lua_request_dump(),
            pretty_stack: default_lua_pretty_stack(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum WorkerCount {
    Auto(AutoSetting),
    Fixed(usize),
}

impl Default for WorkerCount {
    fn default() -> Self {
        Self::Auto(AutoSetting)
    }
}

impl WorkerCount {
    pub fn resolve(&self) -> usize {
        match self {
            Self::Auto(_) => std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            Self::Fixed(v) => (*v).max(1),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum PoolSize {
    Auto(AutoSetting),
    Fixed(usize),
}

impl Default for PoolSize {
    fn default() -> Self {
        Self::Auto(AutoSetting)
    }
}

impl PoolSize {
    pub fn resolve(&self, workers: usize) -> usize {
        match self {
            Self::Auto(_) => workers.max(1) * 2,
            Self::Fixed(v) => (*v).max(1),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct AutoSetting;

impl<'de> Deserialize<'de> for AutoSetting {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct AutoVisitor;

        impl<'de> serde::de::Visitor<'de> for AutoVisitor {
            type Value = AutoSetting;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(r#"the string "auto""#)
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                if v.eq_ignore_ascii_case("auto") {
                    Ok(AutoSetting)
                } else {
                    Err(E::custom(r#"expected "auto""#))
                }
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                self.visit_str(&v)
            }
        }

        deserializer.deserialize_any(AutoVisitor)
    }
}

impl<'de> Deserialize<'de> for WorkerCount {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawWorkerCount {
            Auto(AutoSetting),
            Fixed(usize),
        }

        match RawWorkerCount::deserialize(deserializer)? {
            RawWorkerCount::Auto(v) => Ok(Self::Auto(v)),
            RawWorkerCount::Fixed(v) => Ok(Self::Fixed(v)),
        }
    }
}

impl<'de> Deserialize<'de> for PoolSize {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawPoolSize {
            Auto(AutoSetting),
            Fixed(usize),
        }

        match RawPoolSize::deserialize(deserializer)? {
            RawPoolSize::Auto(v) => Ok(Self::Auto(v)),
            RawPoolSize::Fixed(v) => Ok(Self::Fixed(v)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewsSection {
    #[serde(default = "default_views_path")]
    pub path: String,
}

fn default_views_path() -> String {
    "app/views".into()
}

impl Default for ViewsSection {
    fn default() -> Self {
        Self {
            path: default_views_path(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticSection {
    #[serde(default = "default_static_prefix")]
    pub prefix: String,
    #[serde(default = "default_static_dir")]
    pub dir: String,
}

fn default_static_prefix() -> String {
    "/assets".into()
}

fn default_static_dir() -> String {
    "app/public".into()
}

impl Default for StaticSection {
    fn default() -> Self {
        Self {
            prefix: default_static_prefix(),
            dir: default_static_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingSection {
    #[serde(default = "default_log_filter")]
    pub filter: String,
    #[serde(default)]
    pub format: LogFormat,
    #[serde(default = "default_log_file")]
    pub file: String,
    #[serde(default = "default_log_rotate_max_bytes")]
    pub rotate_max_bytes: u64,
    #[serde(default = "default_sensitive_keys")]
    pub redact: Vec<String>,
}

fn default_log_filter() -> String {
    "info".into()
}

fn default_log_file() -> String {
    "storage/logs/bolt.log".into()
}

fn default_log_rotate_max_bytes() -> u64 {
    10 * 1024 * 1024
}

fn default_sensitive_keys() -> Vec<String> {
    vec![
        "password".into(),
        "secret".into(),
        "token".into(),
        "api_key".into(),
        "apikey".into(),
        "authorization".into(),
        "cookie".into(),
        "set_cookie".into(),
        "session".into(),
        "auth".into(),
    ]
}

impl Default for LoggingSection {
    fn default() -> Self {
        Self {
            filter: default_log_filter(),
            format: LogFormat::default(),
            file: default_log_file(),
            rotate_max_bytes: default_log_rotate_max_bytes(),
            redact: default_sensitive_keys(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    Plain,
    Json,
    Csv,
    #[serde(alias = "key-value", alias = "keyvalue")]
    KeyValue,
    Clf,
}

impl Default for LogFormat {
    fn default() -> Self {
        Self::Plain
    }
}

impl AppConfig {
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, crate::ConfigError> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            let message = if e.kind() == ErrorKind::NotFound {
                format!(
                    "failed to read config file {}. No Bolt project was found in this directory. Run `bolt new <app-name>` to initialize a project, or create a bolt.toml file here.",
                    path.display()
                )
            } else {
                format!("failed to read config file {}", path.display())
            };
            crate::BoltError::config(anyhow::Error::new(e).context(message))
        })?;
        let value: toml::Value = toml::from_str(&raw).map_err(|e| {
            crate::BoltError::config(
                anyhow::Error::new(e)
                    .context(format!("failed to parse config file {}", path.display())),
            )
        })?;
        warn_unknown_config_keys(&value, path);
        value.try_into().map_err(|e| {
            crate::BoltError::config(anyhow::Error::new(e).context(format!(
                "failed to deserialize config file {}",
                path.display()
            )))
        })
    }

    pub fn load_from_root(root: &Path, profile: Option<&str>) -> Result<Self, crate::ConfigError> {
        let path = config_path_for_root(root, profile);
        Self::load_from_path(&path)
    }

    pub fn database_url(&self) -> anyhow::Result<String> {
        let key = &self.database.url_env;
        std::env::var(key).map_err(|_| {
            anyhow::anyhow!(
                "environment variable {} is not set (required for database)",
                key
            )
        })
    }
}

fn warn_unknown_config_keys(value: &toml::Value, path: &Path) {
    let Some(root) = value.as_table() else {
        return;
    };

    let known_top = BTreeSet::from([
        "app", "server", "database", "session", "cache", "lua", "views", "logging", "static",
    ]);

    for key in root.keys() {
        if !known_top.contains(key.as_str()) {
            tracing::warn!(
                target = "bolt.config",
                file = %path.display(),
                key = %key,
                "ignoring unknown top-level config key"
            );
        }
    }

    warn_table_keys(path, root.get("app"), "app", &["name", "env"]);
    warn_table_keys(
        path,
        root.get("server"),
        "server",
        &[
            "host",
            "port",
            "workers",
            "benchmark",
            "trace_http",
            "zero_lua_ping",
            "metrics",
            "trust_proxy",
            "trusted_proxy_hops",
        ],
    );
    warn_table_keys(
        path,
        root.get("database"),
        "database",
        &["driver", "url_env", "pool_size"],
    );
    warn_table_keys(
        path,
        root.get("session"),
        "session",
        &[
            "driver",
            "cookie_name",
            "lifetime_minutes",
            "secure",
            "http_only",
            "same_site",
        ],
    );
    warn_table_keys(
        path,
        root.get("cache"),
        "cache",
        &["driver", "url_env", "namespace", "default_ttl_seconds"],
    );
    warn_table_keys(
        path,
        root.get("lua"),
        "lua",
        &[
            "vm_per_worker",
            "preload",
            "hot_reload",
            "max_execution_ms",
            "request_dump",
            "pretty_stack",
        ],
    );
    warn_table_keys(path, root.get("views"), "views", &["path"]);
    warn_table_keys(
        path,
        root.get("logging"),
        "logging",
        &["filter", "format", "file", "rotate_max_bytes", "redact"],
    );
    warn_table_keys(path, root.get("static"), "static", &["prefix", "dir"]);
}

fn warn_table_keys(path: &Path, value: Option<&toml::Value>, section: &str, known: &[&str]) {
    let Some(table) = value.and_then(|v| v.as_table()) else {
        return;
    };
    let known: BTreeSet<&str> = known.iter().copied().collect();
    for key in table.keys() {
        if !known.contains(key.as_str()) {
            tracing::warn!(
                target = "bolt.config",
                file = %path.display(),
                section = %section,
                key = %key,
                "ignoring unknown config key"
            );
        }
    }
}

pub fn config_path_for_root(root: &Path, profile: Option<&str>) -> PathBuf {
    let profile = profile.map(normalize_profile_name).or_else(|| {
        std::env::var("BOLT_PROFILE")
            .ok()
            .map(|value| normalize_profile_name(&value))
    });

    match profile.as_deref() {
        None | Some("prod") | Some("production") => root.join("bolt.toml"),
        Some("dev") => profile_path(root, "bolt.dev.toml"),
        Some("bench") | Some("benchmark") => profile_path(root, "bolt.bench.toml"),
        Some(other) => {
            let file_name = format!("bolt.{other}.toml");
            profile_path(root, &file_name)
        }
    }
}

fn normalize_profile_name(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn profile_path(root: &Path, file_name: &str) -> PathBuf {
    let candidate = root.join(file_name);
    if candidate.is_file() {
        candidate
    } else {
        root.join("bolt.toml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn server_host_defaults_to_localhost() {
        let config = ServerSection::default();
        assert_eq!(config.host, "127.0.0.1");
    }

    #[test]
    fn server_workers_deserializes_from_toml() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bolt-core-config-{unique}"));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("bolt.toml");
        std::fs::write(
            &path,
            r#"
[app]
name = "demo"

[server]
workers = 4
"#,
        )
        .expect("write config");

        let config = AppConfig::load_from_path(&path).expect("load config");
        assert_eq!(config.server.workers.resolve(), 4);
    }

    #[test]
    fn server_workers_defaults_to_auto() {
        let config = ServerSection::default();
        assert!(matches!(config.workers, WorkerCount::Auto(_)));
        assert!(config.workers.resolve() >= 1);
    }

    #[test]
    fn database_pool_size_defaults_to_auto() {
        let config = DatabaseSection::default();
        assert!(matches!(config.pool_size, PoolSize::Auto(_)));
        assert_eq!(config.pool_size.resolve(4), 8);
    }

    #[test]
    fn mariadb_alias_deserializes_to_mysql_driver() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bolt-core-config-mysql-{unique}"));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("bolt.toml");
        std::fs::write(
            &path,
            r#"
[app]
name = "demo"

[database]
driver = "mariadb"
"#,
        )
        .expect("write config");

        let config = AppConfig::load_from_path(&path).expect("load config");
        assert_eq!(config.database.driver, DatabaseDriver::Mysql);
    }

    #[test]
    fn config_path_uses_profile_specific_file_when_present() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bolt-core-config-profile-{unique}"));
        std::fs::create_dir_all(&root).expect("create temp dir");
        std::fs::write(
            root.join("bolt.toml"),
            r#"
[app]
name = "demo"
"#,
        )
        .expect("write prod config");
        std::fs::write(
            root.join("bolt.dev.toml"),
            r#"
[app]
name = "demo"
"#,
        )
        .expect("write dev config");
        std::fs::write(
            root.join("bolt.bench.toml"),
            r#"
[app]
name = "demo"
"#,
        )
        .expect("write bench config");

        assert_eq!(
            config_path_for_root(&root, Some("dev")),
            root.join("bolt.dev.toml")
        );
        assert_eq!(
            config_path_for_root(&root, Some("bench")),
            root.join("bolt.bench.toml")
        );
        assert_eq!(
            config_path_for_root(&root, Some("prod")),
            root.join("bolt.toml")
        );
    }

    #[test]
    fn missing_config_file_suggests_project_initialization() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bolt-core-config-missing-{unique}"));
        std::fs::create_dir_all(&root).expect("create temp dir");
        let path = root.join("bolt.toml");

        let err = AppConfig::load_from_path(&path).expect_err("missing config should fail");
        let report = err.report();
        assert!(report.contains("No Bolt project was found in this directory"));
        assert!(report.contains("bolt new <app-name>"));
    }
}
