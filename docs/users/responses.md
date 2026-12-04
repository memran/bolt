# Responses

Every route handler and middleware must return a response. Bolt provides several ways to build responses.

## Response Table

The `Response` global (or lowercase `response`) provides named methods for building common response types:

| Method | Signature | Description |
|--------|-----------|-------------|
| `text` | `Response:text(body, status?)` | Plain text response |
| `json` | `Response:json(value, status?)` | JSON response |
| `html` | `Response:html(body, status?)` | HTML response |
| `redirect` | `Response:redirect(url)` | Redirect response |
| `not_found` | `Response:not_found(message?)` | 404 response |
| `download` | `Response:download(path)` | File download response |
| `view` | `Response:view(name, data)` | Rendered template response |
| `status` | `Response:status(code)` | Chainable status builder |

```lua
Route:get("/hello", function(req)
    return Response:text("Hello, Bolt!")
end)

Route:get("/user", function(req)
    return Response:json({ id = 1, name = "Bolt" })
end)

Route:get("/page", function(req)
    return Response:html("<h1>Hello</h1>")
end)

Route:get("/old", function(req)
    return Response:redirect("/new-location")
end)
```

## Status Codes

Use `Response:status(code)` to set a custom status code, then chain a body method:

```lua
return Response:status(201):json({ ok = true })
return Response:status(404):text("not found")
return Response:status(422):json({ error = "validation failed" })
return Response:status(500):html("<h1>Server Error</h1>")
return Response:status(403):view("errors/403.html", { title = "Forbidden" })
```

## Status Builder

The `status()` global function is a shorthand for `Response:status()`:

```lua
return status(404):json({ error = "not found" })
return status(201):text("created")
return status(422):json({ errors = v.errors })
return status(403):view("errors/403.html", { title = "Forbidden" })
```

Available chained methods on a status builder:

| Method | Signature | Description |
|--------|-----------|-------------|
| `text` | `status(n):text(body)` | Plain text with status |
| `json` | `status(n):json(value)` | JSON with status |
| `html` | `status(n):html(body)` | HTML with status |
| `view` | `status(n):view(name, data)` | Rendered template with status |

## Convenience Globals

Shortcut functions are available for simple responses:

```lua
return text("plain text")           -- 200 text/plain
return json({ ok = true })          -- 200 application/json
return html("<h1>Hello</h1>")       -- 200 text/html
return view("users/show.html", {    -- rendered template
    user = user,
})
return redirect("/login")           -- 302 redirect
```

These are equivalent to calling the `Response` methods without a status code.

## View Responses

`Response:view(name, data)` renders a Tera template and returns the HTML. The template name is relative to the views directory.

```lua
return Response:view("users/profile.html", {
    user = user,
    posts = posts,
})
```

Use with a custom status:

```lua
return status(404):view("errors/404.html", {
    title = "Not Found",
    path = req.path,
})
```

## Download Responses

`Response:download(path)` serves a file from the `storage/` or `public/` directory as a download. Paths outside those roots, including absolute paths and `..`, are rejected. Files are capped at 64 MiB.

```lua
Route:get("/download/:file", function(req)
    local filepath = Path:join("uploads", req.params.file)
    if not Storage:exists(filepath) then
        return status(404):text("file not found")
    end
    return Response:download(filepath)
end)
```

## Not Found Responses

`Response:not_found(message?)` returns a 404 response:

```lua
return Response:not_found()
return Response:not_found("User not found")
```

## How Responses Work

Every response is a Lua table with a `bolt_kind` field that tells Bolt how to interpret the body:

| bolt_kind | Body type | HTTP behavior |
|-----------|-----------|---------------|
| `text` | string | `text/plain` |
| `json` | table/value | `application/json` (serialized) |
| `html` | string | `text/html` |
| `view` | table with `template` + `data` | rendered via Tera |
| `redirect` | string (URL) | 302 redirect |
| `download` | string (path) | file download |

An optional `bolt_status` field overrides the HTTP status code.
