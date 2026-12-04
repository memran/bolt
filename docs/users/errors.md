# Error Handling

## Custom 404 Pages

Use `not_found(handler)` to customise the response when no route matches:

```lua
not_found(function(req)
    return status(404):view("errors/404.html", {
        title = "Page not found",
        method = req.method,
        path = req.path,
    })
end)
```

The handler receives a request table (without route params) and must return a response. It is registered in `app/app.lua`:

```lua
-- app/app.lua
not_found(function(req)
    return status(404):json({ error = "route not found" })
end)

require("routes.web")
require("routes.api")
```

### Fallback Behaviour

If no `not_found` hook is registered, Bolt:

1. Tries to render `resources/views/errors/404.html` if the template exists and the request accepts HTML
2. Falls back to a built-in HTML 404 page for browser requests
3. Returns JSON `{ "error": "not found" }` for API requests

## Runtime Errors

Errors during route execution are handled differently depending on the environment.

### Dev Mode (`app.env = "dev"`)

In development, Bolt returns a detailed error page:

- **HTML requests**: A styled page showing the error message, Lua traceback, route context, request method, path, and status code
- **Non-HTML requests**: Plain text error report with the full error chain and traceback

### Production Mode (`app.env = "prod"`)

In production, Bolt logs the full error through `tracing` and returns a safe response:

- **All requests**: JSON `{ "error": "internal server error" }`

The error is logged with the route context for debugging:

```
ERROR bolt.http: while executing route GET /users (controllers.users.index): ...
```

## Error Types

Bolt uses a unified `BoltError` type internally. The main variants are communicated through the Lua API as standard Lua errors.

```lua
-- Runtime error in handler:
Route:get("/fail", function(req)
    error("something went wrong")  -- caught by Bolt, returned as 500
end)

-- JSON parse error:
local data = req:json()  -- raises error if body is not valid JSON
```

## Error Responses

For explicit error responses in your handlers, use status codes:

```lua
-- 400 Bad Request
return status(400):json({ error = "invalid input" })

-- 401 Unauthorized
return status(401):json({ error = "authentication required" })

-- 403 Forbidden
return status(403):view("errors/403.html", { title = "Forbidden" })

-- 404 Not Found
return status(404):text("user not found")

-- 422 Unprocessable Entity
local v = req:validate({ name = "required" })
if not v.ok then
    return status(422):json({ errors = v.errors })
end

-- 500 Server Error
return status(500):json({ error = "internal error" })
```

## Response:not_found()

A shorthand for 404 responses:

```lua
return Response:not_found()
return Response:not_found("User not found")
```
