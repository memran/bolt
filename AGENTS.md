# Repository Guidelines

Bolt is a Rust workspace that serves Lua business apps. Rust owns HTTP, views, database, cache, logging, and CLI/dev plumbing; Lua owns routes, controllers, middleware, validation, and business logic. Start with `docs/README.md`; developer notes live in `docs/developer/` and the user-facing API docs in `docs/users/`.

## Workspace and entrypoints

- `crates/bolt-http` — Axum server and Lua dispatch. `run_project` in `src/lib.rs` is the boot path. Native endpoints such as `/__bolt/health`, `/__bolt/metrics`, and benchmark routes are registered in `build_router`; all unmatched requests fall through to Lua. Add native endpoints there, before the fallback.
- `crates/bolt-lua` — mlua (vendored Lua 5.4), Lua globals/helpers, route registry, cache, storage, session/auth facades. `LuaRuntimePool` starts one OS thread plus one Lua VM per worker and dispatches requests round-robin. Each VM boots `app/app.lua` independently, so Lua globals and VM state are per-VM. The memory `Cache` is process-wide (shared `Arc`) across workers; use Redis or the database across processes. Most Lua API plumbing is centralized in `src/runtime.rs` (`register_globals`).
- `crates/bolt-core` — `AppConfig` schema/loading (`config.rs`), logging, metrics, filesystem safety.
- `crates/bolt-db` — SQLx pool for Postgres/SQLite/MySQL plus the Rust-side query builder (`src/query.rs`).
- `crates/bolt-view` — Tera views; `crates/bolt-dev` — filesystem watcher; `crates/bolt-cli` — the `bolt` binary; `crates/bolt` — embeddable library only (no binary).
- `examples/hello-world` is a runnable Bolt app directory, not a workspace crate. Do not run `cargo run -p hello-world`; run the CLI from that directory.

## Commands

- `cargo check` / `cargo test --workspace` — compile / full test suite. Tests use temp directories and SQLite; no external DB or Redis is required. `mlua` vendors Lua 5.4, so no system Lua is needed.
- Single test: `cargo test -p bolt-lua --test api_surface route_builder_supports_middleware_chaining_and_names`.
- `cargo fmt --all`; `cargo clippy --workspace --all-targets`. There is no pre-commit, rustfmt, or clippy config. GitHub Actions only handles Pages and releases.
- Scaffold: `cargo run -p bolt-cli -- new myapp`. This creates a plain app directory, not a Cargo crate.
- From an app root, run `cargo run -p bolt-cli -- check|routes|run|dev|migrate|custom <name>`. The CLI treats the current directory as the app root (it does not search upward). `cargo install --path crates/bolt-cli` installs the `bolt` binary.
- Example app: `cd examples/hello-world && cargo run -p bolt-cli -- check` (or `run` / `dev`).

## Config and runtime gotchas

- Profiles: `bolt.toml` (prod), `bolt.dev.toml` (dev), `bolt.bench.toml` (bench). A missing profile file silently falls back to `bolt.toml`.
- `bolt run` defaults to prod. `BOLT_PROFILE` is only honored when no explicit profile is passed (`check`, `routes`, `migrate`, `bolt::run`). With `lua.hot_reload = true`, `bolt dev` respawns `bolt run` without `--profile`, so current code loads prod in that branch; the no-watcher branch uses the dev config.
- `.env` is loaded at server boot; Lua reads values with `Env:get("KEY")` or `env:get("KEY")`.
- Unknown TOML keys only warn. When adding config fields, update `warn_unknown_config_keys` in `crates/bolt-core/src/config.rs` and the TOML strings written by `bolt new`.
- Config defaults are `views.path = "app/views"` and `static.dir = "app/public"`; scaffolded apps override these to `resources/views` and `public`.
- `lua.max_execution_ms` is enforced with a Lua instruction hook; `lua.preload` is still parsed but not enforced. Session drivers `postgres`/`redis` and an unavailable Redis cache fall back to in-memory stores with a warning.
- `bolt migrate` executes every `migrations/*.sql` sorted by filename, or `schema.sql` when no SQL migrations exist. There is no applied-migration tracking; do not re-run blindly.
- `bolt dev` restarts the child process on changes; it does not hot-swap Lua or templates. `ViewEngine::reload` exists, but the watcher does not call it.

## Lua app conventions

- Entry is `app/app.lua`; it usually calls `require("routes.web")` and `require("routes.api")`. `setup_paths` adds the project root, `app/`, and `routes/` to `package.path`, so both `require("app.controllers.home")` and `require("routes.web")` work.
- All `config/*.lua` files are auto-loaded into `Config.<filename>`. All `app/middleware/*.lua` files are auto-registered by filename when they return a function, or by `{ name = ..., handle = ... }`.
- Routes use `route:get("/hello/:name", handler, "source")`; `route` and `Route` are aliases. Chain `:middleware({ "stamp" })` and `:name("route.name")`. `app:serve(port)` overrides `[server].port`.
- Handlers return `text()`, `json()`, `html()`, `view()`, `redirect()`, `download()`, or a `status(n):...` builder. Templates receive handler data under `data` (`{{ data.title }}`); `asset("css/app.css")` prefixes `[static].prefix`.
- Preserve the capitalized/lowercase global aliases (`Route`/`route`, `Cache`/`cache`, `View`/`view`, etc.) when adding APIs. `crates/bolt-lua/tests/api_surface.rs` asserts the exposed surface. The memory cache is shared across workers in one process; use Redis or the database across processes.

## Publishing

- The static site lives in `site/` and is deployed to GitHub Pages by `.github/workflows/pages.yml` on pushes to `main` or `master` that touch `site/**`.
- Pushing a `v*` tag runs `.github/workflows/release.yml`, which builds `bolt-cli` for Linux x86_64/aarch64, macOS Intel/Apple Silicon, and Windows x86_64, then publishes archives plus `SHA256SUMS` to the GitHub release.
- `site/install.sh` and `site/install.ps1` download the latest (or `BOLT_VERSION`) archive for the detected platform. Keep their target names and asset naming in sync with the release workflow.
- The Pages workflow rewrites `memran/bolt` to the actual repository slug before deploying, so forks keep working install links. A fresh fork must enable Pages once (Settings → Pages → Source: GitHub Actions); the default workflow token cannot create the Pages site.

## Change map

- Config field: `bolt-core/src/config.rs` (defaults and unknown-key allowlist) plus the scaffold TOMLs in `bolt-cli/src/main.rs`.
- Lua global/helper: `bolt-lua/src/runtime.rs` (`register_globals`) with integration coverage in `bolt-lua/tests/api_surface.rs`.
- Native HTTP route: `bolt-http/src/lib.rs` `build_router`, before the Lua fallback.
- SQL/query builder: `bolt-db/src/query.rs`; `bolt-db/tests/query_builder.rs` asserts driver-specific quoting and placeholders (Postgres `$n`, MySQL backticks, SQLite `?`).
- Scaffold layout: `bolt-cli/src/main.rs`; its unit test asserts the exact files and that no `Cargo.toml`/`src` is created.
- Docs: `docs/developer/` and `docs/users/`. Root `session.md` and `Sqlx.md` are design notes, not current API docs.
- Release/site metadata: version in `Cargo.toml`, repo slug in `Cargo.toml` and `site/`, install target matrix in `.github/workflows/release.yml` and the two install scripts.
