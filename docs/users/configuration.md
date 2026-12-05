# Configuration

## Config Profiles

Bolt looks for profile-specific config files at the app root:

- `bolt.toml` for production defaults
- `bolt.dev.toml` for development
- `bolt.bench.toml` for benchmark runs

`bolt run` uses `bolt.toml` by default, `bolt dev` uses `bolt.dev.toml`, and benchmark runs use `bolt.bench.toml`.

If `BOLT_PROFILE` is set, Bolt tries the matching profile file first for commands that opt into profile selection, and falls back to `bolt.toml` when it is missing.

The production config still lives in `bolt.toml`, so existing apps continue to work.

### `bolt.toml`

The `bolt.toml` file configures the production server, database, and view engine.

```toml
[app]
name = "myapp"
env = "prod"

[server]
host = "127.0.0.1"
port = 3000
workers = "auto"
benchmark = false
trace_http = false
zero_lua_ping = false
metrics = false
trust_proxy = false
trusted_proxy_hops = 1

[lua]
vm_per_worker = true
preload = true
hot_reload = false
max_execution_ms = 50
request_dump = false
pretty_stack = true

[session]
driver = "sqlite"
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = true
http_only = true
same_site = "Lax"

[database]
driver = "sqlite"
url_env = "DATABASE_URL"
pool_size = "auto"

[views]
path = "resources/views"

[logging]
filter = "info"
format = "plain"
file = "storage/logs/bolt.log"
rotate_max_bytes = 10485760
redact = ["password", "token", "secret"]

[static]
prefix = "/assets"
dir = "public"
```

### Configuration Reference

| Key | Description | Default |
|-----|-------------|---------|
| `app.name` | Application name | `"bolt"` |
| `app.env` | Environment (`dev`, `prod`, or `bench`) | `"dev"` |
| `server.host` | Bind address | `"127.0.0.1"` |
| `server.port` | Bind port | `3000` |
| `server.workers` | Lua runtime count | CPU count |
| `server.benchmark` | Convenience switch for benchmark-safe defaults | `false` |
| `server.trace_http` | Enable HTTP trace middleware | `false` |
| `server.zero_lua_ping` | Serve `/api/ping` from Rust for benchmarks | `false` |
| `server.metrics` | Serve `/__bolt/metrics` | `false` |
| `server.trust_proxy` | Trust `X-Forwarded-For` / `X-Real-IP` for `req:ip()` | `false` |
| `server.trusted_proxy_hops` | Number of trusted proxies used to read `X-Forwarded-For` from the right | `1` |
| `lua.vm_per_worker` | Prefer one Lua VM lane per worker | `true` |
| `lua.preload` | Preload Lua app/modules at boot | `true` |
| `lua.hot_reload` | Enable dev file watching/restart | `false` |
| `lua.max_execution_ms` | Maximum wall-clock time for a Lua job before it is interrupted; `0` disables the limit | `50` |
| `lua.request_dump` | Emit request dumps in debug mode | `false` |
| `lua.pretty_stack` | Render pretty dev stack pages | `true` |
| `session.driver` | Session backend (`memory`, `sqlite`) | `memory` in dev, `sqlite` otherwise |
| `session.cookie_name` | Session cookie name | `"bolt_session"` |
| `session.lifetime_minutes` | Session lifetime in minutes | `120` |
| `session.secure` | Mark session cookie Secure | `false` in dev, `true` otherwise |
| `session.http_only` | Mark session cookie HttpOnly | `true` |
| `session.same_site` | Session cookie SameSite policy | `"Lax"` |
| `database.driver` | Database driver (`sqlite`, `postgres`, `mysql`) | — |
| `database.url_env` | Env var name holding the connection URL | — |
| `database.pool_size` | SQLx pool size | `workers * 2` |
| `views.path` | Template directory | `"resources/views"` |
| `logging.filter` | `tracing` filter directives | `"info"` |
| `logging.format` | Log format (`plain`, `json`, `csv`, `key_value`, `clf`) | `"plain"` |
| `logging.file` | Log file path relative to the app root | `"storage/logs/bolt.log"` |
| `logging.rotate_max_bytes` | Max file size before rotation | `10485760` |
| `logging.redact` | Keys to mask in structured log context | common sensitive names |
| `static.prefix` | URL prefix for static files | `"/assets"` |
| `static.dir` | Static file directory | `"public"` |

Bolt binds to `127.0.0.1` by default, so the server is only reachable from the same machine. Set `server.host = "0.0.0.0"` when Bolt runs in a container or must accept connections from other hosts.

For production runs, `server.workers = "auto"` is the default. Set `server.trace_http = true` only when you want request-level tracing.

If you want a zero-Lua comparison endpoint for `/api/ping`, set `server.zero_lua_ping = true`. That bypasses the Lua route handler and returns a Rust-generated JSON response.

The hello-world example also exposes `GET /api/ping-lua` as a pure Lua comparison route with no middleware, so you can measure the Lua route path separately from the Rust-only `GET /api/ping` benchmark route.

You can also set `server.benchmark = true` to flip the benchmark-safe defaults in one place. It disables HTTP tracing, enables the Rust `/api/ping`, `/db-rust`, and metrics endpoints, turns logging off, and suppresses Lua request dumps and pretty stack rendering. Outside benchmark mode, `/db-rust` is not registered and `/__bolt/metrics` is only available when `server.metrics = true`. Set `server.trust_proxy = true` only when a trusted reverse proxy is the only way clients can reach Bolt.

In benchmark mode Bolt also skips request session loading and persistence, so Lua route tests measure handler/runtime overhead instead of disk-backed session work. The metrics dashboard breaks DB work into query count, average ms, pool wait ms, execute ms, connection hold ms, and Lua DB bridge wait ms so you can see where the database cost lands. `db_pool_wait_ms_total` is the actual connection-pool wait; `lua_db_bridge_wait_ms_total` is the Lua-to-Rust DB call time for the benchmark bridge.

The hello-world benchmark suite includes `GET /db-rust`, `GET /db-lua`, `GET /bench/template`, `GET /bench/db`, `GET /bench/cache`, and `GET /bench/file` so you can isolate template rendering, database access, cache access, and filesystem work. Use `/db-rust` versus `/db-lua` to tell whether wait time is in the connection pool or in the Lua bridge. The database benchmark is intentionally SQLite-first in the example app, and you can reuse the same route later against PostgreSQL by switching the configured database driver. For the example app, copy `examples/hello-world/.env.example` to `.env` so `DATABASE_URL=storage/db.sqlite` is available before you hit `/bench/db`. The database pool now defaults to `workers * 2`, which gives the worker/Lua lanes more headroom under burst traffic, and the DB metrics are split into query count, average ms, pool wait ms, execute ms, connection hold ms, and Lua DB bridge wait ms.

### `bolt.dev.toml`

Use `bolt.dev.toml` for development-only settings such as verbose logging or hot-reload-friendly defaults. `bolt dev` loads this file automatically, and respects `lua.hot_reload` to decide whether to watch and restart or just run the dev profile in place.

### `bolt.bench.toml`

Use `bolt.bench.toml` for release benchmarks. `bolt run` can load it when `BOLT_PROFILE=bench` is set, and `bolt dev` never uses it.

## Config Global

The `Config` global is populated by all `.lua` files under the `config/` directory. Each file's return value is merged into `Config` using the file path as the key.

`config/app.lua`:

```lua
return {
    greeting = "Welcome to Bolt",
    debug = true,
}
```

This is accessible in your routes as `Config.app`:

```lua
route:get("/", function(req)
    return text(Config.app.greeting)  -- "Welcome to Bolt"
end)
```

Nested config directories create nested tables:

`config/database/connections.lua`:

```lua
return {
    sqlite = { path = "storage/db.sqlite" },
}
```

Access as `Config.database.connections.sqlite.path`.

Both `Config` and `config` globals point to the same table.

## Env Global

`Env` provides access to environment variables. Variables are loaded from `.env` automatically when present.

```lua
-- Get a value (with optional default)
local greeting = Env:get("BOLT_GREETING", "Hello")
local db_url   = Env:get("DATABASE_URL")

-- Check if a variable exists
if Env:has("SENTRY_DSN") then
    Log:info("Sentry configured")
end
```

### API

| Method | Signature | Description |
|--------|-----------|-------------|
| `get` | `Env:get(key, default?)` | Returns the env var value or `default` (or `nil`) |
| `has` | `Env:has(key)` | Returns `true` if the env var is set |

Both `Env` and `env` globals point to the same table.

## App Serve

The `app` global has a single method for overriding the server port at boot:

```lua
app:serve(port)       -- override to port number
app:serve(port, 8080) -- equivalent
```

This is useful when you want to conditionally set the port based on configuration:

```lua
app:serve(Config.app.port or 3000)
```
