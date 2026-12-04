# CLI

Implemented commands:

- `bolt new <name>` - scaffold a pure Bolt app directory with `bolt.toml`, `bolt.dev.toml`, `bolt.bench.toml`, `app/`, `routes/`, `config/`, `resources/`, `storage/`, and `public/`; refuses an existing non-empty directory
- `bolt run` - start the server using the selected profile config
- `bolt run --daemon` - start the server in the background and write a pid file under `storage/`
- `bolt start` - start the daemonized server
- `bolt stop` - stop the daemonized server
- `bolt restart` - stop and start the daemonized server again
- `bolt reload` - restart the daemonized server to pick up code changes
- `bolt dev` - start the server with file watching/restart using `bolt.dev.toml` when `lua.hot_reload = true`
- `bolt routes` - print registered routes
- `bolt check` - load config and Lua routes without starting the server
- `bolt migrate` - apply SQL files from `migrations/` or `schema.sql`, recording applied files in `_bolt_migrations`; each script runs on one connection and is wrapped in a transaction unless it contains explicit transaction control or a statement that cannot run in a transaction (for example `CREATE INDEX CONCURRENTLY` or `VACUUM`)
- `bolt custom <name>` - run `app/commands/<name>.lua`

`bolt migrate` records applied filenames in `_bolt_migrations`. PostgreSQL and SQLite scripts are wrapped in a transaction; MySQL/MariaDB DDL is implicitly committed by the server, so keep destructive schema changes and data changes in separate migrations.
