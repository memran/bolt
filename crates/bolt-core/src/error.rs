use anyhow::Error as AnyError;
use std::error::Error as StdError;
use std::fmt::Write as _;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BoltError {
    #[error("config error: {0}")]
    ConfigError(#[source] AnyError),
    #[error("lua error: {0}")]
    LuaError(#[source] AnyError),
    #[error("route error: {0}")]
    RouteError(#[source] AnyError),
    #[error("database error: {0}")]
    DbError(#[source] AnyError),
    #[error("cache error: {0}")]
    CacheError(#[source] AnyError),
    #[error("view error: {0}")]
    ViewError(#[source] AnyError),
    #[error("validation error: {0}")]
    ValidationError(#[source] AnyError),
    #[error("http error: {0}")]
    HttpError(#[source] AnyError),
    #[error("io error: {0}")]
    IoError(#[source] AnyError),
}

pub type ConfigError = BoltError;

impl BoltError {
    pub fn config(err: impl Into<AnyError>) -> Self {
        Self::ConfigError(err.into())
    }

    pub fn lua(err: impl Into<AnyError>) -> Self {
        Self::LuaError(err.into())
    }

    pub fn route(err: impl Into<AnyError>) -> Self {
        Self::RouteError(err.into())
    }

    pub fn db(err: impl Into<AnyError>) -> Self {
        Self::DbError(err.into())
    }

    pub fn cache(err: impl Into<AnyError>) -> Self {
        Self::CacheError(err.into())
    }

    pub fn view(err: impl Into<AnyError>) -> Self {
        Self::ViewError(err.into())
    }

    pub fn validation(err: impl Into<AnyError>) -> Self {
        Self::ValidationError(err.into())
    }

    pub fn http(err: impl Into<AnyError>) -> Self {
        Self::HttpError(err.into())
    }

    pub fn io(err: impl Into<AnyError>) -> Self {
        Self::IoError(err.into())
    }

    pub fn with_context(self, context: impl Into<String>) -> Self {
        let context = context.into();
        match self {
            Self::ConfigError(err) => Self::ConfigError(err.context(context)),
            Self::LuaError(err) => Self::LuaError(err.context(context)),
            Self::RouteError(err) => Self::RouteError(err.context(context)),
            Self::DbError(err) => Self::DbError(err.context(context)),
            Self::CacheError(err) => Self::CacheError(err.context(context)),
            Self::ViewError(err) => Self::ViewError(err.context(context)),
            Self::ValidationError(err) => Self::ValidationError(err.context(context)),
            Self::HttpError(err) => Self::HttpError(err.context(context)),
            Self::IoError(err) => Self::IoError(err.context(context)),
        }
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(&mut out, "{self}");
        let mut source = self.source();
        while let Some(err) = source {
            let _ = writeln!(&mut out, "caused by: {err}");
            source = err.source();
        }
        out.trim_end().to_string()
    }
}
