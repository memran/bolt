# Views

Bolt renders templates using Tera, a Rust template engine inspired by Jinja2 and Django templates.

## Template Location

Templates live under `resources/views/` by default. You can configure the path in `bolt.toml`:

```toml
[views]
path = "resources/views"
```

## Rendering Templates

Use `View:render(template, data)` or the global `view()` function:

```lua
return View:render("users/show.html", {
    user = user,
    posts = posts,
})

-- shorthand:
return view("users/show.html", {
    title = "User Profile",
    user = user,
})
```

Both `View:render()` and `view()` return a response table. In a route handler, just return it directly:

```lua
Route:get("/users/:id", function(req)
    local user = DB:query_one("SELECT * FROM users WHERE id = ?", { req.params.id })
    if not user then
        return status(404):text("user not found")
    end
    return view("users/show.html", { user = user })
end)
```

## Response:view()

The `Response:view()` method renders a template and returns an HTML response with status 200:

```lua
return Response:view("users/show.html", { user = user })
```

For custom status codes, use the status builder:

```lua
return status(404):view("errors/404.html", {
    title = "Not Found",
    path = req.path,
})
```

## Template Syntax

Bolt uses Tera templates. Here is a quick reference for the most common constructs:

```html
<!-- Variables -->
<h1>{{ title }}</h1>
<p>{{ user.name }}</p>

<!-- Filters -->
<p>{{ content | safe }}</p>
<p>{{ value | default(value="fallback") }}</p>

<!-- For loops -->
<ul>
{% for post in posts %}
    <li>{{ post.title }}</li>
{% endfor %}
</ul>

<!-- If conditions -->
{% if user %}
    <p>Welcome, {{ user.name }}</p>
{% else %}
    <a href="/login">Login</a>
{% endif %}
```

## Example: Extension, Macros, and Filters

The hello-world example includes a dedicated page at `/views-demo` that shows all three in one place:

- `views-demo.html` extends `layouts/base.html`
- `views-demo.html` imports `components/views-macros.html` as `ui`
- the page uses filters such as `upper`, `lower`, `trim`, and `default`

The route in `routes/web.lua` passes example data to the template so you can see the rendered result alongside the template snippets.

## Custom Filters

You can register a custom Tera filter from Lua during app boot:

```lua
View:filter("business_headline", function(value)
    return string.upper(tostring(value or ""))
end)

View:filter("headline_prefix", function(value, args)
    local prefix = "Bolt: "
    if args and args.prefix ~= nil then
        prefix = tostring(args.prefix)
    end
    return prefix .. string.upper(tostring(value or ""))
end)

View:register_function("headline_banner", function(args)
    local prefix = "Bolt: "
    local text = ""
    if args then
        if args.prefix ~= nil then
            prefix = tostring(args.prefix)
        end
        if args.text ~= nil then
            text = tostring(args.text)
        end
    end
    return prefix .. string.upper(text)
end)
```

After registration, the filter is available in any template:

```tera
{{ title | business_headline }}
{{ title | headline_prefix(prefix="Bolt: ") }}
{{ headline_banner(text="fast business templates", prefix="Bolt: ") }}
```

Bolt keeps the filter registration on the Rust side and exposes the boot-time hook through Lua so the app can define its own template helpers without editing the framework source.

Filter arguments are passed into Lua as a table, so you can read named parameters such as `args.prefix` and provide defaults when a template omits them.

Functions receive only the named argument table, so they are a good fit for computed snippets, labels, and reusable template fragments that do not depend on an input value.

## Asset Helpers

Three Lua functions help generate URLs for your static assets:

### css(path)

Returns a `<link>` tag with the correct asset prefix:

```lua
css("css/app.css")
-- <link rel="stylesheet" href="/assets/css/app.css">
```

### js(path)

Returns a `<script>` tag with the correct asset prefix:

```lua
js("js/app.js")
-- <script src="/assets/js/app.js"></script>
```

### asset(path)

Returns just the URL:

```lua
asset("css/app.css")
-- /assets/css/app.css
```

The asset prefix is configured in `bolt.toml`:

```toml
[static]
prefix = "/assets"     # default
dir = "public"          # default
```

Files placed in `public/` are served at the configured prefix.

## Static Configuration

In `bolt.toml`:

```toml
[static]
prefix = "/assets"
dir = "public"
```

Files in the `public/` directory are mapped to the URL prefix:

```
public/css/app.css  →  /assets/css/app.css
public/js/app.js    →  /assets/js/app.js
public/uploads/     →  /assets/uploads/
```
