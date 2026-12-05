# Configuration

Bolt supports three profile config files at the app root:

- `bolt.toml` for production defaults
- `bolt.dev.toml` for development
- `bolt.bench.toml` for benchmark runs

`BOLT_PROFILE` is primarily useful for commands that opt into profile selection explicitly. `bolt run` uses the production profile, and `bolt dev` uses the development profile.

By default, `server.trace_http` is `false` so production runs stay lean unless you enable request tracing explicitly.

```toml
[app]
name = "myapp"
env = "dev"

[server]
host = "127.0.0.1"
port = 3000
workers = "auto"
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
driver = "memory"
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = false
http_only = true
same_site = "Lax"

[cache]
driver = "memory"
url_env = "REDIS_URL"
namespace = "bolt:cache"
default_ttl_seconds = 3600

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

`driver` can be `postgres`, `sqlite`, `mysql`, or `mariadb`/`mysqldb` as a MySQL alias.

`server.metrics` exposes `/__bolt/metrics`; it defaults to `false` and is enabled automatically in benchmark mode. `server.trust_proxy` makes `req:ip()` read `X-Forwarded-For`/`X-Real-IP`; leave it `false` unless Bolt is only reachable through a trusted reverse proxy. When enabled, `server.trusted_proxy_hops` controls how many entries are skipped from the right of `X-Forwarded-For` (default `1`).

Current MVP support covers loading the selected profile config, reading the server config, selecting the view directory, sizing the Lua runtime pool, configuring logging, and wiring the static prefix/dir.

The worker model is intentionally bounded:

- `server.workers = "auto"` resolves to `available_parallelism()`
- `database.pool_size = "auto"` resolves to `workers * 2`
- `lua.vm_per_worker = true` gives each runtime lane its own long-lived Lua state
- request-time Lua work uses cached handlers loaded at boot
- `[cache].driver = "redis"` switches the Lua cache facade to a shared Redis/Valkey-backed store

## Environment

Lua can read process environment variables through `Env:get("KEY")` or `env:get("KEY")`.

```lua
local greeting = Env:get("BOLT_HELLO_GREETING", "Bolt")
```

Use `.env` for local development. Bolt loads it automatically at startup when present.

## Lua Config

Bolt auto-loads Lua config files from `config/` during app boot and exposes them on `Config`.

Convention:

- `config/app.lua` -> `Config.app`
- `config/database.lua` -> `Config.database`
- `config/cache.lua` -> `Config.cache`

Example:

```lua
-- config/app.lua
return {
    greeting = Env:get("BOLT_HELLO_GREETING", "Bolt Hello World"),
}
```

Use it in app code:

```lua
return View:render("home.html", {
    title = Config.app.greeting,
})
```
