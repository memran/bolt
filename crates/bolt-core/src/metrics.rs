use serde::Serialize;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub struct BoltMetrics {
    total_requests: AtomicU64,
    router_ns: AtomicU64,
    middleware_ns: AtomicU64,
    middleware_before_ns: AtomicU64,
    middleware_after_ns: AtomicU64,
    request_parse_ns: AtomicU64,
    json_encode_ns: AtomicU64,
    json_decode_ns: AtomicU64,
    lua_exec_ns: AtomicU64,
    lua_handler_ns: AtomicU64,
    response_build_ns: AtomicU64,
    session_load_ns: AtomicU64,
    session_save_ns: AtomicU64,
    session_load_count: AtomicU64,
    session_save_count: AtomicU64,
    template_ns: AtomicU64,
    queue_dispatch_ns: AtomicU64,
    cache_ns: AtomicU64,
    cache_get_ns: AtomicU64,
    cache_get_count: AtomicU64,
    cache_set_count: AtomicU64,
    db_query_count: AtomicU64,
    lua_db_bridge_ns: AtomicU64,
    db_pool_wait_ns: AtomicU64,
    db_connection_hold_ns: AtomicU64,
    db_execute_ns: AtomicU64,
    worker_count: AtomicUsize,
    lua_vm_count: AtomicUsize,
    routes: OnceLock<Arc<Vec<RouteMetricSlot>>>,
}

#[derive(Default)]
pub struct RouteMetricSlot {
    descriptor: Option<RouteDescriptor>,
    requests: AtomicU64,
    errors: AtomicU64,
    latency_ns: AtomicU64,
}

#[derive(Clone, Serialize)]
pub struct RouteDescriptor {
    pub handler_index: usize,
    pub method: String,
    pub path: String,
    pub source: String,
    pub name: Option<String>,
}

#[derive(Serialize)]
pub struct MetricRouteSnapshot {
    pub handler_index: usize,
    pub method: String,
    pub path: String,
    pub source: String,
    pub name: Option<String>,
    pub requests: u64,
    pub errors: u64,
    pub avg_latency_ms: f64,
}

#[derive(Serialize)]
pub struct MetricSnapshot {
    pub total_requests: u64,
    pub worker_count: usize,
    pub lua_vm_count: usize,
    pub router_ms_total: f64,
    pub middleware_ms_total: f64,
    pub middleware_before_ms_total: f64,
    pub middleware_after_ms_total: f64,
    pub request_parse_ms_total: f64,
    pub json_encode_ms_total: f64,
    pub json_decode_ms_total: f64,
    pub lua_exec_ms_total: f64,
    pub lua_handler_ms_total: f64,
    pub response_build_ms_total: f64,
    pub session_load_ms_total: f64,
    pub session_save_ms_total: f64,
    pub session_load_count: u64,
    pub session_save_count: u64,
    pub template_ms_total: f64,
    pub queue_dispatch_ms_total: f64,
    pub cache_ms_total: f64,
    pub cache_get_ms_total: f64,
    pub cache_get_avg_ms_total: f64,
    pub cache_get_count: u64,
    pub cache_set_count: u64,
    pub db_query_count: u64,
    pub lua_db_bridge_wait_ms_total: f64,
    pub db_avg_ms_total: f64,
    pub db_pool_wait_ms_total: f64,
    pub db_execute_ms_total: f64,
    pub db_connection_hold_ms_total: f64,
    pub lua_real_ms_total: f64,
    pub routes: Vec<MetricRouteSnapshot>,
}

impl BoltMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_worker_count(&self, workers: usize) {
        self.worker_count.store(workers, Ordering::Relaxed);
    }

    pub fn set_lua_vm_count(&self, count: usize) {
        self.lua_vm_count.store(count, Ordering::Relaxed);
    }

    pub fn worker_count(&self) -> usize {
        self.worker_count.load(Ordering::Relaxed)
    }

    pub fn lua_vm_count(&self) -> usize {
        self.lua_vm_count.load(Ordering::Relaxed)
    }

    pub fn install_routes(&self, routes: &[RouteDescriptor]) {
        let max = routes.iter().map(|r| r.handler_index).max().unwrap_or(0);
        let mut slots = Vec::with_capacity(max.saturating_add(1));
        slots.resize_with(max.saturating_add(1), RouteMetricSlot::default);
        for route in routes {
            if let Some(slot) = slots.get_mut(route.handler_index) {
                slot.descriptor = Some(RouteDescriptor {
                    handler_index: route.handler_index,
                    method: route.method.as_str().to_string(),
                    path: route.path.clone(),
                    source: route.source.clone(),
                    name: route.name.clone(),
                });
            }
        }
        let _ = self.routes.set(Arc::new(slots));
    }

    pub fn record_request(&self) {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_router_ns(&self, ns: u64) {
        self.router_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_middleware_ns(&self, ns: u64) {
        self.middleware_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_middleware_before_ns(&self, ns: u64) {
        self.middleware_before_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_middleware_after_ns(&self, ns: u64) {
        self.middleware_after_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_request_parse_ns(&self, ns: u64) {
        self.request_parse_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_json_encode_ns(&self, ns: u64) {
        self.json_encode_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_json_decode_ns(&self, ns: u64) {
        self.json_decode_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn record_route(&self, handler_idx: usize, latency_ns: u64, error: bool) {
        let Some(routes) = self.routes.get() else {
            return;
        };
        let Some(slot) = routes.get(handler_idx) else {
            return;
        };
        slot.requests.fetch_add(1, Ordering::Relaxed);
        slot.latency_ns.fetch_add(latency_ns, Ordering::Relaxed);
        if error {
            slot.errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn add_lua_ns(&self, ns: u64) {
        self.lua_exec_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_lua_handler_ns(&self, ns: u64) {
        self.lua_handler_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_response_build_ns(&self, ns: u64) {
        self.response_build_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_session_load_ns(&self, ns: u64) {
        self.session_load_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_session_load_count(&self) {
        self.session_load_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_session_save_ns(&self, ns: u64) {
        self.session_save_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_session_save_count(&self) {
        self.session_save_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_template_ns(&self, ns: u64) {
        self.template_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_queue_dispatch_ns(&self, ns: u64) {
        self.queue_dispatch_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_cache_ns(&self, ns: u64) {
        self.cache_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_cache_get_ns(&self, ns: u64) {
        self.cache_get_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_cache_get_count(&self) {
        self.cache_get_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_cache_set_count(&self) {
        self.cache_set_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_db_query_count(&self) {
        self.db_query_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_lua_db_bridge_ns(&self, ns: u64) {
        self.lua_db_bridge_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_db_pool_wait_ns(&self, ns: u64) {
        self.db_pool_wait_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_db_connection_hold_ns(&self, ns: u64) {
        self.db_connection_hold_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn add_db_execute_ns(&self, ns: u64) {
        self.db_execute_ns.fetch_add(ns, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricSnapshot {
        let routes = self
            .routes
            .get()
            .map(|slots| {
                slots
                    .iter()
                    .filter_map(|slot| {
                        let descriptor = slot.descriptor.as_ref()?;
                        let requests = slot.requests.load(Ordering::Relaxed);
                        let latency_ns = slot.latency_ns.load(Ordering::Relaxed);
                        let errors = slot.errors.load(Ordering::Relaxed);
                        Some(MetricRouteSnapshot {
                            handler_index: descriptor.handler_index,
                            method: descriptor.method.clone(),
                            path: descriptor.path.clone(),
                            source: descriptor.source.clone(),
                            name: descriptor.name.clone(),
                            requests,
                            errors,
                            avg_latency_ms: if requests == 0 {
                                0.0
                            } else {
                                (latency_ns as f64 / requests as f64) / 1_000_000.0
                            },
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        MetricSnapshot {
            total_requests: self.total_requests.load(Ordering::Relaxed),
            worker_count: self.worker_count(),
            lua_vm_count: self.lua_vm_count(),
            router_ms_total: self.router_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            middleware_ms_total: self.middleware_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            middleware_before_ms_total: self.middleware_before_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            middleware_after_ms_total: self.middleware_after_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            request_parse_ms_total: self.request_parse_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            json_encode_ms_total: self.json_encode_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            json_decode_ms_total: self.json_decode_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            lua_exec_ms_total: self.lua_exec_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            lua_handler_ms_total: self.lua_handler_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            response_build_ms_total: self.response_build_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            session_load_ms_total: self.session_load_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            session_save_ms_total: self.session_save_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            session_load_count: self.session_load_count.load(Ordering::Relaxed),
            session_save_count: self.session_save_count.load(Ordering::Relaxed),
            template_ms_total: self.template_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            queue_dispatch_ms_total: self.queue_dispatch_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            cache_ms_total: self.cache_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            cache_get_ms_total: self.cache_get_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            cache_get_avg_ms_total: {
                let count = self.cache_get_count.load(Ordering::Relaxed);
                if count == 0 {
                    0.0
                } else {
                    (self.cache_get_ns.load(Ordering::Relaxed) as f64 / count as f64) / 1_000_000.0
                }
            },
            cache_get_count: self.cache_get_count.load(Ordering::Relaxed),
            cache_set_count: self.cache_set_count.load(Ordering::Relaxed),
            db_query_count: self.db_query_count.load(Ordering::Relaxed),
            lua_db_bridge_wait_ms_total: self.lua_db_bridge_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            db_avg_ms_total: {
                let count = self.db_query_count.load(Ordering::Relaxed);
                if count == 0 {
                    0.0
                } else {
                    (self.db_execute_ns.load(Ordering::Relaxed) as f64 / count as f64) / 1_000_000.0
                }
            },
            db_pool_wait_ms_total: self.db_pool_wait_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            db_connection_hold_ms_total: self.db_connection_hold_ns.load(Ordering::Relaxed) as f64
                / 1_000_000.0,
            db_execute_ms_total: self.db_execute_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            lua_real_ms_total: {
                let lua = self.lua_handler_ns.load(Ordering::Relaxed) as f64 / 1_000_000.0;
                let subtract = (self.cache_ns.load(Ordering::Relaxed)
                    + self.db_execute_ns.load(Ordering::Relaxed)
                    + self.session_load_ns.load(Ordering::Relaxed)
                    + self.session_save_ns.load(Ordering::Relaxed))
                    as f64
                    / 1_000_000.0;
                (lua - subtract).max(0.0)
            },
            routes,
        }
    }
}
