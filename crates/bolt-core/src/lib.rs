//! Core configuration and types for Bolt.

pub mod filesystem;
pub mod logging;
pub mod metrics;

mod config;
mod error;

pub use config::{
    config_path_for_root, AppConfig, AutoSetting, CacheDriver, CacheSection, DatabaseDriver,
    DatabaseSection, LuaSection, PoolSize, ServerSection, SessionDriver, SessionSection,
    WorkerCount,
};
pub use error::{BoltError, ConfigError};
pub use metrics::{BoltMetrics, MetricRouteSnapshot, MetricSnapshot, RouteDescriptor};
