use axum::http::Method;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RouteMethod {
    Get,
    Post,
    Put,
    Delete,
}

impl RouteMethod {
    pub fn as_axum(&self) -> Method {
        match self {
            RouteMethod::Get => Method::GET,
            RouteMethod::Post => Method::POST,
            RouteMethod::Put => Method::PUT,
            RouteMethod::Delete => Method::DELETE,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            RouteMethod::Get => "GET",
            RouteMethod::Post => "POST",
            RouteMethod::Put => "PUT",
            RouteMethod::Delete => "DELETE",
        }
    }
}

/// One registered route; handler is looked up by index in Lua `_bolt.handlers`.
#[derive(Clone)]
pub struct RegisteredRoute {
    pub method: RouteMethod,
    /// Axum/matchit style path, e.g. `/users/{id}`
    pub pattern: String,
    pub handler_index: usize,
    /// Lua module path for `bolt routes` output, e.g. `controllers.user_controller.show`
    pub source: String,
    pub name: Option<String>,
    pub middleware_count: usize,
}

#[derive(Clone, Default)]
pub struct RouteRegistry {
    inner: Arc<RwLock<Vec<RegisteredRoute>>>,
    /// matchit router per method
    trees: Arc<RwLock<HashMap<RouteMethod, matchit::Router<usize>>>>,
}

impl RouteRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(Vec::new())),
            trees: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn from_routes(routes: Vec<RegisteredRoute>) -> Self {
        let registry = Self::new();
        if let Ok(mut inner) = registry.inner.write() {
            inner.extend(routes.clone());
        }
        if let Ok(mut trees) = registry.trees.write() {
            for route in routes {
                let router = trees
                    .entry(route.method)
                    .or_insert_with(matchit::Router::new);
                let _ = router.insert(route.pattern, route.handler_index);
            }
        }
        registry
    }

    pub fn replace_routes(&self, routes: Vec<RegisteredRoute>) {
        self.clear();
        for route in routes {
            let _ = self.register(
                route.method,
                route.pattern,
                route.handler_index,
                route.source,
            );
            if let Some(name) = route.name {
                let _ = self.set_name(route.handler_index, name);
            }
            let _ = self.set_middleware_count(route.handler_index, route.middleware_count);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.write() {
            g.clear();
        }
        if let Ok(mut t) = self.trees.write() {
            t.clear();
        }
    }

    pub fn register(
        &self,
        method: RouteMethod,
        pattern: String,
        handler_index: usize,
        source: String,
    ) -> anyhow::Result<()> {
        let mut routes = self
            .inner
            .write()
            .map_err(|e| anyhow::anyhow!("route registry poisoned: {e}"))?;
        routes.push(RegisteredRoute {
            method,
            pattern: pattern.clone(),
            handler_index,
            source,
            name: None,
            middleware_count: 0,
        });
        drop(routes);

        let mut trees = self
            .trees
            .write()
            .map_err(|e| anyhow::anyhow!("route tree poisoned: {e}"))?;
        let router = trees.entry(method).or_insert_with(matchit::Router::new);
        router
            .insert(pattern, handler_index)
            .map_err(|e| anyhow::anyhow!("duplicate route: {e}"))?;
        Ok(())
    }

    pub fn set_name(&self, handler_index: usize, name: String) -> anyhow::Result<()> {
        let mut routes = self
            .inner
            .write()
            .map_err(|e| anyhow::anyhow!("route registry poisoned: {e}"))?;
        let route = routes
            .iter_mut()
            .find(|route| route.handler_index == handler_index)
            .ok_or_else(|| anyhow::anyhow!("route handler {handler_index} not found"))?;
        route.name = Some(name);
        Ok(())
    }

    pub fn set_middleware_count(
        &self,
        handler_index: usize,
        middleware_count: usize,
    ) -> anyhow::Result<()> {
        let mut routes = self
            .inner
            .write()
            .map_err(|e| anyhow::anyhow!("route registry poisoned: {e}"))?;
        let route = routes
            .iter_mut()
            .find(|route| route.handler_index == handler_index)
            .ok_or_else(|| anyhow::anyhow!("route handler {handler_index} not found"))?;
        route.middleware_count = middleware_count;
        Ok(())
    }

    pub fn routes_snapshot(&self) -> Vec<RegisteredRoute> {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn list(&self) -> Vec<RegisteredRoute> {
        self.routes_snapshot()
    }

    /// Look up one route by handler index without cloning the whole route table.
    pub fn route_for_handler(&self, handler_index: usize) -> Option<RegisteredRoute> {
        self.inner
            .read()
            .ok()?
            .iter()
            .find(|route| route.handler_index == handler_index)
            .cloned()
    }

    pub fn match_route(
        &self,
        method: RouteMethod,
        path: &str,
    ) -> Option<(usize, std::collections::HashMap<String, String>)> {
        let trees = self.trees.read().ok()?;
        let router = trees.get(&method)?;
        let m = router.at(path).ok()?;
        let mut params = std::collections::HashMap::new();
        for (k, v) in m.params.iter() {
            params.insert(k.to_string(), percent_decode(v));
        }
        Some((*m.value, params))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_returns_registered_routes() {
        let registry = RouteRegistry::new();
        registry
            .register(
                RouteMethod::Get,
                "/users/{id}".to_string(),
                7,
                "controllers.user.show".to_string(),
            )
            .expect("register route");
        registry
            .set_name(7, "users.show".to_string())
            .expect("set name");
        registry
            .set_middleware_count(7, 2)
            .expect("set middleware count");

        let routes = registry.list();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].method, RouteMethod::Get);
        assert_eq!(routes[0].pattern, "/users/{id}");
        assert_eq!(routes[0].handler_index, 7);
        assert_eq!(routes[0].source, "controllers.user.show");
        assert_eq!(routes[0].name.as_deref(), Some("users.show"));
        assert_eq!(routes[0].middleware_count, 2);
    }

    #[test]
    fn route_params_are_percent_decoded() {
        let registry = RouteRegistry::new();
        registry
            .register(
                RouteMethod::Get,
                "/users/{name}".to_string(),
                1,
                "users.show".to_string(),
            )
            .expect("register route");

        let (_, params) = registry
            .match_route(RouteMethod::Get, "/users/Ada%20Lovelace")
            .expect("match route");
        assert_eq!(params.get("name").map(String::as_str), Some("Ada Lovelace"));
    }
}
