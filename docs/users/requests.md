# Requests

The request object is passed as the first argument to every route handler and middleware function.

## Properties

Access request metadata as table fields:

| Property | Type | Description |
|----------|------|-------------|
| `req.method` | string | HTTP method (`GET`, `POST`, `PUT`, `DELETE`) |
| `req.path` | string | Request path (`/users/42`) |
| `req.params` | table | Route parameters (`{ id = "42" }`) |
| `req.query` | table | Query string parameters (`{ page = "3" }`) |
| `req.headers` | table | Request headers |
| `req:body()` | string | Raw request body, loaded on demand |

```lua
Route:get("/users/:id", function(req)
    Log:info("request", {
        method = req.method,
        path = req.path,
        user_id = req.params.id,
    })
    return text("User " .. req.params.id)
end)
```

## Methods

### req:param(name)

Returns a route parameter value, or `nil` if not found.

```lua
local id = req:param("id")
local slug = req:param("slug")
```

Equivalent to `req.params[name]`.

### req:query(name)

Returns a query string value, or `nil` if not found.

```lua
local page = req:query("page")       -- GET /users?page=3 → "3"
local sort = req:query("sort")       -- GET /users?sort=name → "name"
```

The `req.query` table is also callable, so both forms work:

```lua
req.query.page    -- direct access
req:query("page") -- method access
```

### req:input(name)

Searches for a value across route params, query string, multipart form fields, URL-encoded form fields, and JSON body, loading the body only when needed. Returns the first match or `nil`.

```lua
local name = req:input("name")
```

This is the most convenient way to read user-supplied input regardless of how it was sent.

### req:json()

Parses the request body as JSON and returns the result as a Lua table. The body is read only when this method is called. Raises an error if the body is not valid JSON.

```lua
local data = req:json()
return json({ received = data.name })
```

### req:text()

Returns the raw request body as a string. The body is read only when this method is called.

```lua
local raw = req:text()
```

### req:header(name)

Returns a request header value (case-insensitive), or `nil`.

```lua
local content_type = req:header("content-type")
local accept = req:header("Accept")
```

### req:cookie(name)

Returns a cookie value, or `nil`.

```lua
local session = req:cookie("bolt_session")
```

### req:method()

Returns the HTTP method string. Same as `req.method`.

```lua
local m = req:method()  -- "GET", "POST", etc.
```

### req:path()

Returns the request path string. Same as `req.path`.

```lua
local p = req:path()    -- "/users/42"
```

### req:url()

Returns the full URL including query string.

```lua
local u = req:url()     -- "/users/42?page=3"
```

### req:ip()

Returns the connecting socket IP address, or `nil` when it is unavailable. Proxy
headers are ignored by default. If Bolt runs behind a trusted reverse proxy, set
`server.trust_proxy = true`; only then does `req:ip()` use the `X-Forwarded-For`
chain (or `X-Real-Ip`). `server.trusted_proxy_hops` (default `1`) selects the
client entry from the right of the chain, so a client-supplied header cannot
override the address appended by your proxy. Never enable this when clients can
reach Bolt directly, because those headers are spoofable.

```lua
local ip = req:ip()
```

### req:file(name)

Returns a file table for a multipart file upload, or `nil` if no file was uploaded with that name. Multipart parsing happens only when this method is called.

```lua
local file = req:file("avatar")
if file then
    Log:info("upload", { filename = file.filename, size = file.size })
    Storage:ensure_dir("uploads")
    Storage:put(Path:join("uploads", file.filename), file.body)
end
```

`req:file()` gives you the uploaded payload, while `File`, `Storage`, and `Public` handle where that payload is written.

```lua
local file = req:file("avatar")
if not file then
    return status(400):json({ error = "avatar file is required" })
end

File:ensure_dir("uploads")
local stored_path = Path:join("uploads", file.filename)
File:put(stored_path, file.body)

return json({
    ok = true,
    path = stored_path,
    size = file.size,
    mime_type = File:mime_type(stored_path),
})
```

Use `Storage` for private files under `storage/`, `Public` for public assets under `public/`, and `File` for app-root file operations.

The returned file table contains:

| Field | Type | Description |
|-------|------|-------------|
| `name` | string | Form field name |
| `filename` | string | Client-side filename |
| `content_type` | string or nil | MIME type |
| `body` | string | File bytes |
| `size` | number | File size in bytes |

### req:all()

Returns a table containing `method`, `path`, `params`, `query`, `headers`, and `body` in a single snapshot. Calling it loads the body if it has not already been read.

```lua
local data = req:all()
```

### req:validate(rules)

Validates the JSON request body against the given rules. Returns a table with `ok` and `errors`.

```lua
local v = req:validate({
    name = "required|string|min:3",
    email = "required|email",
})
if not v.ok then
    return status(422):json({ errors = v.errors })
end
```

See [Validation](validation.md) for the full rules reference.

## Property vs Method

Some request data is available both as properties and as methods:

| Property | Method equivalent |
|----------|-------------------|
| `req.method` | `req:method()` |
| `req.path` | `req:path()` |
| `req.params.id` | `req:param("id")` |
| `req.query.page` | `req:query("page")` |

The method forms are slightly more forgiving with case and provide `nil` instead of raising errors for missing keys.
