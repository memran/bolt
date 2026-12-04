# Routing

## Defining Routes

Use the `Route` or `route` global to register routes. Four HTTP methods are supported:

```lua
Route:get("/", handler, "source.label")
Route:post("/users", handler, "source.label")
Route:put("/users/:id", handler, "source.label")
Route:delete("/users/:id", handler, "source.label")
```

The third argument is an optional source label used by `bolt routes` for route listing. It does not affect routing behaviour.

```lua
Route:get("/", function(req)
    return text("home")
end, "home.index")
```

### Method Reference

| Method | Signature | Description |
|--------|-----------|-------------|
| `get` | `Route:get(path, handler, source?)` | Register a GET route |
| `post` | `Route:post(path, handler, source?)` | Register a POST route |
| `put` | `Route:put(path, handler, source?)` | Register a PUT route |
| `delete` | `Route:delete(path, handler, source?)` | Register a DELETE route |

Both `Route` and `route` are the same object. All examples use `Route:` but `route:` works identically.

## Path Parameters

Use `:name` syntax in route patterns:

```lua
Route:get("/users/:id", function(req)
    return text("User " .. req.params.id)
end)
```

Internally `:id` is converted to matchit's `{id}` syntax. Parameters are available as `req.params.<name>`.

Multiple parameters:

```lua
Route:get("/posts/:year/:slug", function(req)
    return text(req.params.year .. ": " .. req.params.slug)
end)
```

## Named Routes

Assign a name to a route using the chained `:name()` method:

```lua
Route:get("/users/:id", UserController.show, "controllers.user.show")
    :name("users.show")
```

Names are returned by `bolt routes` and are reserved for future URL generation.

## Route Middleware

Attach middleware to individual routes with the chained `:middleware()` method:

```lua
Route:get("/dashboard", DashboardController.index)
    :middleware({ "auth", "logging" })

Route:get("/admin", AdminController.index)
    :middleware({ "auth", function(req, next)
        Log:info("admin access")
        return next(req)
    end})
```

Route middleware names refer to functions registered by `middleware(name, func)` or functions auto-loaded from `app/middleware/`. Inline functions and tables with `handle` fields are also supported.

See [Middleware](middleware.md) for details.

## Chaining

Route methods return a route builder table, enabling fluent chaining:

```lua
Route:get("/dashboard", DashboardController.index, "controllers.dashboard.index")
    :middleware({ "auth" })
    :name("dashboard")
```

The order of chained calls does not matter — `:name()` and `:middleware()` can be called in any order.

## Route Listing

View all registered routes with the CLI:

```bash
bolt routes
```

Output includes method, pattern, handler source, name, and middleware count.

## Route File Organisation

By convention, routes are defined in `routes/web.lua` and `routes/api.lua`, loaded from `app/app.lua`:

```lua
-- app/app.lua
not_found(function(req)
    return status(404):view("errors/404.html", {
        title = "Page not found",
        method = req.method,
        path = req.path,
    })
end)

require("routes.web")
require("routes.api")
```

There is no automatic prefixing or grouping yet — those are planned for a future release.

## 404 Handling

Customise the not-found response with `not_found()`:

```lua
not_found(function(req)
    return status(404):json({ error = "not found" })
end)
```

If no hook is registered, Bolt tries `resources/views/errors/404.html`, then falls back to a built-in page.
