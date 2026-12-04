# Logging

Bolt exposes structured logging backed by the `tracing` crate. Logs are written to the console and to `storage/logs/bolt.log` with automatic rotation.
The file sink uses the same shared filesystem backend as Bolt's file facades, so log path handling follows the same path rules as `File`, `Storage`, and `Public`.
For benchmarking, set `filter = "off"` in `bolt.bench.toml` so the logger stays initialized but emits nothing.

If a `[logging]` section is present in the selected profile config (`bolt.toml`, `bolt.dev.toml`, or `bolt.bench.toml`), Bolt uses it. Otherwise it falls back to sensible defaults:

- filter: `info`
- format: `plain`
- file: `storage/logs/bolt.log`
- rotation: `10 MiB`
- redact keys: common sensitive names such as `password`, `token`, `secret`, `api_key`, `authorization`, `cookie`, and `session`

Redaction also matches key variants such as `db_password`, `access_token`, and `client_secret`, and masks `key=value` / `key: value` assignments in free-text log messages. Structured values under configured keys are always replaced with `***`.

## Configuration

```toml
[logging]
filter = "info,bolt.http=warn"
format = "json"
file = "storage/logs/bolt.log"
rotate_max_bytes = 10485760
redact = ["password", "token", "secret"]
```

`filter` uses standard `tracing_subscriber` directives, so you can narrow noisy targets or raise specific modules to `warn` or `error`.

Supported output formats:

| Format | Value |
|--------|-------|
| Plain text | `plain` |
| JSON | `json` |
| CSV | `csv` |
| Key-value | `key_value` or `key-value` |
| Common Log Format | `clf` |

## API

| Method | Signature | Description |
|--------|-----------|-------------|
| `info` | `Log:info(message, context?)` | Informational message |
| `warn` | `Log:warn(message, context?)` | Warning message |
| `error` | `Log:error(message, context?)` | Error message |
| `debug` | `Log:debug(message, context?)` | Debug message |
| `exception` | `Log:exception(message, context?)` | Error-level (alias for exception-style logging) |

Both `Log` and `log` globals point to the same table.

## Basic Usage

```lua
Log:info("user signed in")
Log:warn("rate limit approaching")
Log:error("payment processing failed")
Log:debug("query executed in 12ms")
```

## Structured Context

The optional second argument is a Lua table that is serialized as JSON context:

```lua
Log:info("user signed in", {
    user_id = 42,
    source = "web",
    ip = req:ip(),
})

-- Output: user signed in | context={"ip":"127.0.0.1","source":"web","user_id":42}
```

Structured context values are redacted automatically when the keys match the configured sensitive-key list.

## Log File

Logs are written to `storage/logs/bolt.log`. When the file reaches 10 MiB, Bolt rolls it into a timestamped archive in the same directory and starts a fresh `bolt.log`.

```
storage/logs/
├── bolt.log
├── bolt.2025-01-15-103045.log
├── bolt.2025-01-14-091233.log
└── ... 
```

## Request Logging Middleware

A common pattern is to log every request using middleware:

```lua
-- app/middleware/request_log.lua
return function(req, next)
    local start = os.clock()
    local response = next(req)
    local elapsed = os.clock() - start
    Log:info("request completed", {
        method = req.method,
        path = req.path,
        status = response.bolt_status or 200,
        elapsed = string.format("%.4f", elapsed),
    })
    return response
end
```

```lua
Route:get("/slow", SlowController.index):middleware({ "request_log" })
```

## Exception Logging

Use `Log:exception(...)` for errors that should be logged at error level with a clear signal:

```lua
Log:exception("failed to process webhook", {
    webhook_id = wh.id,
    status = res.status,
})
```
