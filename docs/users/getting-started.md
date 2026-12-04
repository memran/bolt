# Getting Started

## Installation

Bolt requires Rust 2021 edition. Lua 5.4 is vendored through `mlua` — no system Lua needed.

```bash
cargo install --path crates/bolt-cli
```

This installs the `bolt` CLI binary.

## Quickstart

```bash
cargo run -p bolt-cli -- new myapp
cd myapp
bolt run
```

`bolt new` scaffolds a Bolt app directory (not a Cargo crate). The app uses `bolt.toml` for production defaults, `bolt.dev.toml` for development, and `bolt.bench.toml` for benchmarks. Session settings now live in the `[session]` table inside those TOML files, plus Lua files for routes, controllers, and middleware.

## Running the App

| Command | Description |
|---------|-------------|
| `bolt run` | Start the production server |
| `bolt run --daemon` | Start the production server in the background |
| `bolt start` | Start the daemonized server |
| `bolt stop` | Stop the daemonized server |
| `bolt restart` | Restart the daemonized server |
| `bolt reload` | Reload the daemonized server |
| `bolt dev` | Start the dev server with file watching |
| `bolt routes` | List all registered routes |

`bolt dev` watches `app/`, `routes/`, `config/`, and `resources/views/` and restarts the runtime when any file changes.
`bolt reload` restarts the background server and is the production equivalent of a code reload.

## Your First Route

`routes/web.lua`:

```lua
route:get("/", function(req)
    return text("Hello, Bolt!")
end)
```

The `route` global and the `Route` global are the same object. Both lowercase and uppercase forms work throughout the framework:

```lua
Route:get("/", function(req)
    return text("Hello, Bolt!")
end)
```

## Your First Controller

`app/controllers/greeting_controller.lua`:

```lua
local GreetingController = {}

function GreetingController.hello(req)
    return json({ message = "Hello, Bolt!" })
end

return GreetingController
```

`routes/web.lua`:

```lua
local Greeting = require("app.controllers.greeting_controller")

Route:get("/hello", Greeting.hello, "controllers.greeting_controller.hello")
```

## Next Steps

- [Architecture](architecture.md) — understand the directory layout and request lifecycle
- [Routing](routing.md) — all the route registration methods
- [Controllers](controllers.md) — organising your handler code
