# Middleware

Middleware are functions that run before your route handler. They receive the request and a `next` function, and must return the result of `next(req)`.

## Anatomy of a Middleware

```lua
return function(req, next)
    -- pre-processing
    req.trace = (req.trace or "") .. "[auth]"

    -- call the next middleware (or the route handler)
    local response = next(req)

    -- post-processing
    return response
end
```

The middleware **must** call `next(req)` to continue the chain. The request table can be mutated before passing it downstream.

## Global Middleware

### Inline Registration

```lua
middleware(function(req, next)
    Log:info(req.method .. " " .. req.path)
    return next(req)
end)
```

This registers an unnamed middleware that runs on **every** request before any route handler.

### Auto-loaded Modules

Files placed in `app/middleware/` are automatically loaded during boot and registered by module name. They are available for use by name in route middleware.

`app/middleware/stamp.lua`:

```lua
return function(req, next)
    req.trace = (req.trace or "") .. "[stamp]"
    return next(req)
end
```

The module name becomes the middleware name (e.g., `stamp`).

### Named Registration

```lua
middleware("log", function(req, next)
    Log:info(req.method .. " " .. req.path)
    return next(req)
end)
```

Named middleware can also return a table with `name` and `handle` fields:

```lua
return {
    name = "my-middleware",
    handle = function(req, next)
        req.trace = (req.trace or "") .. "[my]"
        return next(req)
    end,
}
```

### middleware() API

| Form | Description |
|------|-------------|
| `middleware(fn)` | Register an inline global middleware function |
| `middleware(name, fn)` | Register a named middleware function |
| `middleware({ name = "x", handle = fn })` | Register with table definition |

Global middleware registered via `middleware(fn)` runs on every route. Named middleware only runs when attached to a route.

## Route Middleware

Attach middleware to individual routes using `:middleware()`:

```lua
Route:get("/admin", AdminController.index)
    :middleware({ "auth", "admin" })
```

The `:middleware()` method accepts:

- **String names** referring to named middleware: `{ "auth" }`
- **Inline functions**: `{ function(req, next) ... end }`
- **Tables with `name` or `handle`**: `{ { name = "auth" }, { handle = fn } }`
- **Mixed arrays**: `{ "auth", fn, { handle = fn } }`

## Execution Order

1. Global middleware (registered with `middleware(fn)`) — runs first, in registration order
2. Route middleware (attached with `:middleware()`) — runs second, in array order
3. Route handler — runs last

```lua
middleware(function(req, next)
    req.trace = "global "
    return next(req)
end)

Route:get("/hello", function(req)
    return text(req.trace)
end):middleware({ "stamp" })
-- req.trace = "global [stamp]"
```

## Example: Logging Middleware

```lua
-- app/middleware/request_log.lua
return function(req, next)
    local start = os.clock()
    local response = next(req)
    local elapsed = os.clock() - start
    Log:info("request", {
        method = req.method,
        path = req.path,
        elapsed = elapsed,
    })
    return response
end
```

```lua
-- routes/web.lua
Route:get("/slow", SlowController.index):middleware({ "request_log" })
```
