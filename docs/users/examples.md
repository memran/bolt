# Examples

## hello-world

The `examples/hello-world` directory contains a minimal Bolt application demonstrating the core framework features.

### Directory Layout

```
examples/hello-world/
├── app/
│   ├── app.lua                     -- Entry point, not_found, loads routes
│   └── middleware/
│       └── stamp.lua               -- Auto-loaded middleware
├── config/
│   └── app.lua                     -- Config.app.greeting from env
├── routes/
│   ├── web.lua                     -- Page routes with middleware
│   └── api.lua                     -- JSON routes and file upload
├── resources/
│   └── views/
│       ├── home.html               -- Home page template
│       ├── session-demo.html       -- Session demo page
│       ├── file-api.html           -- Dedicated file API demo page
│       ├── upload-success.html      -- Upload result template
│       └── errors/
│           └── 404.html            -- Custom 404 template
├── public/                          -- Static asset root
├── storage/
│   └── logs/                        -- Log output
├── bolt.toml                        -- Production config
├── bolt.dev.toml                    -- Development config
├── bolt.bench.toml                  -- Benchmark config
└── .env.example                     -- Environment template
```

### Entry Point

`app/app.lua` registers a custom 404 handler and loads the route files:

```lua
not_found(function(req)
    return status(404).view("errors/404.html", {
        title = "Page not found",
        method = req.method,
        path = req.path,
    })
end)

require("routes.web")
require("routes.api")
```

### Web Routes

`routes/web.lua` demonstrates route registration, controller handlers, path parameters, named routes, and middleware:

```lua
route:get("/", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return view("home.html", {
        title = greeting,
        message = "Middleware trace: " .. req.trace .. " and the view rendered on the server.",
        greeting = greeting,
    })
end, "home.index"):middleware({ "stamp" }):name("home")

route:get("/hello/:name", function(req)
    local greeting = Config.app.greeting or "Hello"
    return text(greeting .. ", " .. req.trace .. ", " .. req.params.name)
end, "hello.show"):middleware({ "stamp" }):name("hello")

route:get("/json", function(req)
    Log:info("user signed in", {
        user_id = 42,
        source = "hello-world",
    })
    return json({
        message = "Hello, World!",
        trace = req.trace,
    })
end, "json.show")
```

### API Routes

`routes/api.lua` demonstrates JSON APIs, file upload processing, and a dedicated file API demo page at `/file-api`:

```lua
route:get("/api/ping", function(req)
    return json({
        ok = true,
        greeting = Config.app.greeting or "Bolt Hello World",
        trace = req.trace,
    })
end, "api.ping"):middleware({ "stamp" }):name("ping")

route:post("/upload", function(req)
    local file = req:file("avatar")
    if not file then
        return status(400):json({ error = "avatar file is required" })
    end

    local upload_dir = "uploads"
    Public:ensure_dir(upload_dir)
    local stored_path = Path:join(upload_dir, file.filename)
    Public:put(stored_path, file.body)

    local file_url = asset(stored_path)
    local content_type = file.content_type
    local is_image = content_type and string.sub(content_type, 1, 6) == "image/"

    return view("upload-success.html", {
        title = "Upload complete",
        greeting = Config.app.greeting or "Bolt Hello World",
        filename = file.filename,
        file_url = file_url,
        file_path = stored_path,
        content_type = content_type or "unknown",
        size = file.size,
        is_image = is_image,
        trace = req.trace,
    })
end, "upload.store"):middleware({ "stamp" }):name("upload")
```

The same route file also includes a full file API demo that exercises `File`, `Storage`, `Public`, and `Path` in one request:

```lua
route:post("/file-api/demo", function(req)
    local demo_root = "demo/file-api"
    local demo_name = "bolt-file-demo.txt"
    local demo_text = "Bolt file api demo"
    local File = File or Storage

    File:ensure_dir(demo_root)
    Storage:ensure_dir(demo_root)
    Public:ensure_dir(demo_root)

    local app_file = Path:join(demo_root, demo_name)
    local storage_file = Path:join(demo_root, "storage-" .. demo_name)
    local public_file = Path:join(demo_root, "public-" .. demo_name)

    File:put(app_file, demo_text)
    Storage:put(storage_file, demo_text)
    Public:put(public_file, demo_text)

    local copied_file = File:copy(app_file, Path:join(demo_root, "copy-" .. demo_name))
    local moved_file = Storage:move(storage_file, Path:join(demo_root, "moved-" .. demo_name))
    local public_copy = Public:copy(public_file, Path:join(demo_root, "copy-public-" .. demo_name))

    return json({
        ok = true,
        demo = {
            file = {
                exists = File:exists(app_file),
                read = File:get(app_file),
                size = File:size(app_file),
                mime_type = File:mime_type(app_file),
                last_modified = File:last_modified(app_file),
                copy_exists = File:exists(copied_file),
            },
            storage = {
                moved_exists = Storage:exists(moved_file),
                read = Storage:get(moved_file),
                size = Storage:size(moved_file),
                mime_type = Storage:mime_type(moved_file),
                last_modified = Storage:last_modified(moved_file),
            },
            public = {
                exists = Public:exists(public_file),
                read = Public:get(public_file),
                size = Public:size(public_file),
                mime_type = Public:mime_type(public_file),
                last_modified = Public:last_modified(public_file),
                copy_exists = Public:exists(public_copy),
                url = asset(public_file),
            },
        },
    })
end, "file.api.demo")
```

### Helper Pages

The hello-world example also includes a dedicated page for each helper family:

- `/helpers/arr`
- `/helpers/str`
- `/helpers/collection`
- `/helpers/security`
- `/helpers/url`
- `/helpers/number`
- `/helpers/date`
- `/helpers/validation`
- `/helpers/finder`
- `/helpers/http`

Each page shows one focused Lua example and the resulting output so you can see how the helper is meant to be used in a route or controller.

### Internal Metrics Dashboard

The hello-world example includes a lightweight admin page at `/metrics-dashboard` that reads from:

- `GET /__bolt/metrics` (requires `server.metrics = true`; enabled in the hello-world configs)
- `GET /__bolt/health`

It shows:

- total requests
- per-route requests and errors
- average route latency
- slowest route summary
- highest-error route summary
- router time
- middleware time
- request parse time
- JSON encode and decode time
- Lua execution time and real Lua time
- response build time
- session load and save time
- session load and save counts
- template time
- queue dispatch time
- cache time, cache get time, and cache get average
- cache get and set counts
- DB query count, DB avg ms, DB pool wait ms, DB execute ms, DB connection hold ms, and Lua DB bridge wait ms
- worker count
- Lua VM count

### Database Benchmark

The hello-world benchmark suite includes `GET /db-rust`, `GET /db-lua`, and `GET /bench/db` for database probing. `GET /db-rust` executes the query in Rust, `GET /db-lua` uses the benchmark Rust DB facade from Lua, and `GET /bench/db` remains the SQLite-first benchmark probe. Use the Rust vs Lua pair to see whether the wait is in the pool or in the Lua bridge.

### Cache Demo

The hello-world example now includes a `/cache-demo` page and a Redis profile at `examples/hello-world/bolt.redis.toml`. Use `REDIS_URL` and `cargo run --manifest-path ..\\..\\crates\\bolt-cli\\Cargo.toml -- run --profile redis` to run the shared cache against Redis or Valkey.

### Session Demo

The hello-world example includes a dedicated `/session-demo` page that shows `Session:set()`, `Session:get()`, `Session:forget()`, and `Session:all()` in a single flow.

### Middleware

`app/middleware/stamp.lua` shows the simplest middleware pattern — a function that mutates the request and calls `next`:

```lua
return function(req, next)
    req.trace = (req.trace or "") .. "[stamp]"
    return next(req)
end
```

### Running

```bash
# From the workspace root:
cargo run -p bolt-cli -- dev --root examples/hello-world

# Or from the example directory:
cd examples/hello-world
bolt dev
```

### Environment

Copy `.env.example` to `.env` to configure the greeting:

```env
BOLT_HELLO_GREETING="Custom Greeting"
```
