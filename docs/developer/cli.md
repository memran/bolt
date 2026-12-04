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
- `bolt migrate` - apply SQL files from `migrations/` or `schema.sql`
- `bolt custom <name>` - run `app/commands/<name>.lua`
