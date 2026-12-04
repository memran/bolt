//! Tera template engine integration with Bolt view helpers.

use anyhow::{Context, Result};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use tera::{
    Context as TeraContext, Filter, Function, Result as TeraResult, Tera, Value as TeraValue,
};

#[derive(Clone)]
pub struct ViewEngine {
    inner: Arc<RwLock<Tera>>,
    custom_filters: Arc<RwLock<Vec<(String, Arc<dyn Filter + Send + Sync>)>>>,
    custom_functions: Arc<RwLock<Vec<(String, Arc<dyn Function + Send + Sync>)>>>,
    static_prefix: String,
}

impl ViewEngine {
    pub fn new(views_dir: &Path, static_prefix: impl Into<String>) -> Result<Self> {
        let custom_filters = Arc::new(RwLock::new(Vec::new()));
        let custom_functions = Arc::new(RwLock::new(Vec::new()));
        let inner = Arc::new(RwLock::new(build_tera(
            views_dir,
            &custom_filters,
            &custom_functions,
        )?));
        Ok(Self {
            inner,
            custom_filters,
            custom_functions,
            static_prefix: static_prefix.into(),
        })
    }

    /// Reload templates from disk (dev / hot reload).
    pub fn reload(&self, views_dir: &Path) -> Result<()> {
        let tera = build_tera(views_dir, &self.custom_filters, &self.custom_functions)?;
        *self
            .inner
            .write()
            .map_err(|e| anyhow::anyhow!("tera lock poisoned: {e}"))? = tera;
        Ok(())
    }

    pub fn register_filter<F>(&self, name: impl Into<String>, filter: F) -> Result<()>
    where
        F: Filter + Send + Sync + 'static,
    {
        let name = name.into();
        let filter: Arc<dyn Filter + Send + Sync> = Arc::new(filter);
        {
            let mut filters = self
                .custom_filters
                .write()
                .map_err(|e| anyhow::anyhow!("tera filter registry poisoned: {e}"))?;
            filters.retain(|(existing, _)| existing != &name);
            filters.push((name.clone(), filter.clone()));
        }
        self.inner
            .write()
            .map_err(|e| anyhow::anyhow!("tera lock poisoned: {e}"))?
            .register_filter(&name, SharedFilter(filter));
        Ok(())
    }

    pub fn register_function<F>(&self, name: impl Into<String>, function: F) -> Result<()>
    where
        F: Function + Send + Sync + 'static,
    {
        let name = name.into();
        let function: Arc<dyn Function + Send + Sync> = Arc::new(function);
        {
            let mut functions = self
                .custom_functions
                .write()
                .map_err(|e| anyhow::anyhow!("tera function registry poisoned: {e}"))?;
            functions.retain(|(existing, _)| existing != &name);
            functions.push((name.clone(), function.clone()));
        }
        self.inner
            .write()
            .map_err(|e| anyhow::anyhow!("tera lock poisoned: {e}"))?
            .register_function(&name, SharedFunction(function));
        Ok(())
    }

    pub fn render_named(&self, name: &str, data: serde_json::Value) -> Result<String> {
        let engine = self
            .inner
            .read()
            .map_err(|e| anyhow::anyhow!("tera lock poisoned: {e}"))?;
        let mut ctx = TeraContext::new();
        ctx.insert("data", &data);
        let html = engine
            .render(name, &ctx)
            .with_context(|| format!("failed to render template {name}"))?;
        Ok(html)
    }

    pub fn static_prefix(&self) -> &str {
        &self.static_prefix
    }
}

fn register_helpers(tera: &mut Tera) {
    // Helpers are injected per-render via `data` in bolt-lua; Tera functions registered here
    // use closure that reads bolt_static_prefix from context — we pass prefix in render path instead.
    let _ = tera;
}

fn build_tera(
    views_dir: &Path,
    custom_filters: &Arc<RwLock<Vec<(String, Arc<dyn Filter + Send + Sync>)>>>,
    custom_functions: &Arc<RwLock<Vec<(String, Arc<dyn Function + Send + Sync>)>>>,
) -> Result<Tera> {
    let glob = views_dir.join("**/*").to_string_lossy().replace('\\', "/");
    let mut tera = Tera::new(&glob)
        .with_context(|| format!("failed to load Tera templates from {}", views_dir.display()))?;
    tera.autoescape_on(vec!["html", "htm", "xml"]);
    register_helpers(&mut tera);
    let filters = custom_filters
        .read()
        .map_err(|e| anyhow::anyhow!("tera filter registry poisoned: {e}"))?;
    for (name, filter) in filters.iter() {
        tera.register_filter(name, SharedFilter(filter.clone()));
    }
    let functions = custom_functions
        .read()
        .map_err(|e| anyhow::anyhow!("tera function registry poisoned: {e}"))?;
    for (name, function) in functions.iter() {
        tera.register_function(name, SharedFunction(function.clone()));
    }
    Ok(tera)
}

#[derive(Clone)]
struct SharedFilter(Arc<dyn Filter + Send + Sync>);

impl Filter for SharedFilter {
    fn filter(
        &self,
        value: &TeraValue,
        args: &HashMap<String, JsonValue>,
    ) -> TeraResult<TeraValue> {
        self.0.filter(value, args)
    }

    fn is_safe(&self) -> bool {
        self.0.is_safe()
    }
}

#[derive(Clone)]
struct SharedFunction(Arc<dyn Function + Send + Sync>);

impl Function for SharedFunction {
    fn call(&self, args: &HashMap<String, JsonValue>) -> TeraResult<TeraValue> {
        self.0.call(args)
    }

    fn is_safe(&self) -> bool {
        self.0.is_safe()
    }
}

/// Build HTML link/script tags for assets (used from Rust when composing responses).
pub fn asset_tag(static_prefix: &str, path: &str) -> String {
    let path = path.trim_start_matches('/');
    format!("{}/{}", static_prefix.trim_end_matches('/'), path)
}
