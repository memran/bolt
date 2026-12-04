# Architecture

## Directory Structure

A scaffolded Bolt app has this layout:

```
myapp/
├── app/
│   ├── app.lua              ← Entry point, loads routes, registers not_found
│   └── middleware/
│       └── stamp.lua         ← Auto-loaded middleware modules
├── config/
│   ├── app.lua               ← Config.app table values
│   └── auth.lua              ← Auth user lookup hook
├── routes/
│   ├── web.lua               ← Web routes
│   ├── api.lua               ← API routes
│   └── console.lua           ← Console routes
├── resources/
│   └── views/                ← Tera templates
├── public/                   ← Static files (served at /assets/)
├── storage/                  ← File storage root (logs, uploads)
│   └── logs/
│       └── bolt.log
├── bolt.toml                 ← Production config
├── bolt.dev.toml             ← Development config
├── bolt.bench.toml           ← Benchmark config
└── .env                      ← Environment variables (loaded automatically)
```

## Request Lifecycle

1. **Bolt boots** — reads the selected profile config, creates Lua runtimes, loads config modules from `config/`
2. **`app/app.lua` loads** — registers `not_found()` handler, loads route files with `require()`
3. **Middleware auto-loads** — all `.lua` files under `app/middleware/` are registered by module name
4. **Request arrives** — axum matches the HTTP method + path against the route registry
5. **Middleware chain** — global middleware runs first, then route-specific middleware, then the handler
6. **Handler executes** — the Lua handler function receives the request table
7. **Response returned** — the handler returns a response table (text, json, html, view, redirect)
8. **Post-processing** — session is persisted, response is sent to the client

## Workers and Concurrency

Bolt creates one Lua runtime per worker (configured via `[server].workers` in `bolt.toml`). Each runtime has its own isolated Lua state. Requests are distributed round-robin across runtimes.

```toml
[server]
workers = 4   # defaults to number of CPU cores
```

Because each runtime is independent, **in-memory state is not shared** between workers. Use the database or the `Cache` API for shared state.

## Configuration

- `bolt.toml` / `bolt.dev.toml` / `bolt.bench.toml` — server, session, database, views, static file, and logging settings
- `.env` — environment variables (loaded automatically, no dotenv crate needed)
- `config/*.lua` — Lua config modules merged into the `Config` global table

See [Configuration](configuration.md) for details.
