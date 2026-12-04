# Helpers

Reference of all global functions and tables available in Lua scripts.

## Response Functions

| Function | Signature | Description |
|----------|-----------|-------------|
| `text` | `text(body)` | Plain text response (200) |
| `json` | `json(value)` | JSON response (200) |
| `html` | `html(body)` | HTML response (200) |
| `view` | `view(name, data)` | Rendered template response (200) |
| `redirect` | `redirect(url)` | Redirect response (302) |
| `status` | `status(code)` | Status code builder |
| `not_found` | `not_found(handler)` | Register 404 handler |
| `middleware` | `middleware(fn)` or `middleware(name, fn)` | Register middleware |

## Response Table

| Method | Signature | Description |
|--------|-----------|-------------|
| `Response:text` | `Response:text(body, status?)` | Plain text |
| `Response:json` | `Response:json(value, status?)` | JSON |
| `Response:html` | `Response:html(body, status?)` | HTML |
| `Response:redirect` | `Response:redirect(url)` | Redirect |
| `Response:not_found` | `Response:not_found(message?)` | 404 |
| `Response:download` | `Response:download(path)` | File download |
| `Response:view` | `Response:view(name, data)` | Rendered template |
| `Response:status` | `Response:status(code)` | Status builder |

## Route Table

| Method | Signature | Description |
|--------|-----------|-------------|
| `Route:get` | `Route:get(path, handler, source?)` | GET route |
| `Route:post` | `Route:post(path, handler, source?)` | POST route |
| `Route:put` | `Route:put(path, handler, source?)` | PUT route |
| `Route:delete` | `Route:delete(path, handler, source?)` | DELETE route |

Route methods return a builder with:

| Method | Signature | Description |
|--------|-----------|-------------|
| `:name` | `route:name(name)` | Assign a route name |
| `:middleware` | `route:middleware({ names })` | Attach middleware |

## DB Table

| Method | Signature | Description |
|--------|-----------|-------------|
| `DB:query` | `DB:query(sql, params?)` | SELECT all rows |
| `DB:query_one` | `DB:query_one(sql, params?)` | SELECT first row |
| `DB:execute` | `DB:execute(sql, params?)` | INSERT/UPDATE/DELETE |
| `DB:table` | `DB:table(name)` | Query builder |
| `DB:transaction` | `DB:transaction(fn)` | Transaction |

## Cache Table

| Method | Signature | Description |
|--------|-----------|-------------|
| `Cache:get` | `Cache:get(key)` | Get value |
| `Cache:set` | `Cache:set(key, value)` | Set value |
| `Cache:remember` | `Cache:remember(key, ttl, callback)` | Get or compute value |
| `Cache:delete` | `Cache:delete(key)` | Delete key |
| `Cache:del` | `Cache:del(key)` | Delete key (alias) |
| `Cache:has` | `Cache:has(key)` | Check existence |
| `Cache:flush` | `Cache:flush()` | Clear all cached entries |

## Log Table

| Method | Signature | Description |
|--------|-----------|-------------|
| `Log:info` | `Log:info(message, context?)` | Info level |
| `Log:warn` | `Log:warn(message, context?)` | Warn level |
| `Log:error` | `Log:error(message, context?)` | Error level |
| `Log:debug` | `Log:debug(message, context?)` | Debug level |
| `Log:exception` | `Log:exception(message, context?)` | Error (exception style) |

## Utility Facades

These facades follow a Laravel-like shape and are available as both uppercase and lowercase globals.

### Arr

| Method | Signature | Description |
|--------|-----------|-------------|
| `Arr:wrap` | `Arr:wrap(value)` | Wrap a value in an array |
| `Arr:first` | `Arr:first(array, default?)` | First item |
| `Arr:last` | `Arr:last(array, default?)` | Last item |
| `Arr:get` | `Arr:get(array, index, default?)` | 1-based index lookup |
| `Arr:has` | `Arr:has(array, value)` | Check membership |
| `Arr:pluck` | `Arr:pluck(array, key)` | Extract a field from each table item |
| `Arr:flatten` | `Arr:flatten(array)` | Flatten nested arrays |

### Str

| Method | Signature | Description |
|--------|-----------|-------------|
| `Str:lower` | `Str:lower(value)` | Lowercase |
| `Str:upper` | `Str:upper(value)` | Uppercase |
| `Str:trim` | `Str:trim(value)` | Trim whitespace |
| `Str:contains` | `Str:contains(value, needle)` | Substring check |
| `Str:starts_with` | `Str:starts_with(value, prefix)` | Prefix check |
| `Str:ends_with` | `Str:ends_with(value, suffix)` | Suffix check |
| `Str:replace` | `Str:replace(value, from, to)` | Replace substrings |
| `Str:limit` | `Str:limit(value, length, suffix?)` | Truncate with suffix |
| `Str:snake` | `Str:snake(value)` | Convert to snake_case |
| `Str:camel` | `Str:camel(value)` | Convert to camelCase |
| `Str:studly` | `Str:studly(value)` | Convert to StudlyCase |
| `Str:kebab` | `Str:kebab(value)` | Convert to kebab-case |
| `Str:slug` | `Str:slug(value)` | Alias of kebab-case |

### Collection

| Method | Signature | Description |
|--------|-----------|-------------|
| `Collection:make` | `Collection:make(value)` | Build a collection from an array or value |
| `Collection:from` | `Collection:from(value)` | Alias of `make` |
| `Collection:empty` | `Collection:empty()` | Create an empty collection |

Collection instances expose:

| Method | Signature | Description |
|--------|-----------|-------------|
| `:all` | `collection:all()` | Return a plain array |
| `:count` | `collection:count()` | Number of items |
| `:first` | `collection:first(default?)` | First item |
| `:last` | `collection:last(default?)` | Last item |
| `:push` | `collection:push(value)` | Append in place |
| `:prepend` | `collection:prepend(value)` | Return a new collection with value first |
| `:map` | `collection:map(fn)` | Transform items |
| `:filter` | `collection:filter(fn)` | Keep matching items |
| `:contains` | `collection:contains(value)` | Check membership |
| `:pluck` | `collection:pluck(key)` | Extract a field from each row |

### Security

| Method | Signature | Description |
|--------|-----------|-------------|
| `Security:hash` | `Security:hash(value)` | SHA-256 hash |
| `Security:verify` | `Security:verify(value, digest)` | Verify SHA-256 hash |
| `Security:sign` | `Security:sign(value, secret)` | HMAC-SHA256 signature |
| `Security:verify_signed` | `Security:verify_signed(value, secret, signature)` | Verify HMAC signature |
| `Security:token` | `Security:token()` | Random token |
| `Security:uuid` | `Security:uuid()` | Random UUID |

### Url

| Method | Signature | Description |
|--------|-----------|-------------|
| `Url:join` | `Url:join(base, path)` | Join a base URL and path |
| `Url:encode` | `Url:encode(value)` | URL encode |
| `Url:decode` | `Url:decode(value)` | URL decode |
| `Url:query` | `Url:query(params)` | Build query string |
| `Url:with_query` | `Url:with_query(base, params)` | Append query string |

### Number

| Method | Signature | Description |
|--------|-----------|-------------|
| `Number:clamp` | `Number:clamp(value, min, max)` | Clamp to range |
| `Number:round` | `Number:round(value, precision?)` | Round to precision |
| `Number:format` | `Number:format(value, precision?)` | Format with separators |
| `Number:currency` | `Number:currency(value, symbol?, precision?)` | Currency formatting |
| `Number:percentage` | `Number:percentage(value, precision?)` | Percentage formatting |
| `Number:ordinal` | `Number:ordinal(value)` | Ordinal suffix formatting |

### Date

| Method | Signature | Description |
|--------|-----------|-------------|
| `Date:now` | `Date:now()` | Current time in RFC3339 |
| `Date:today` | `Date:today()` | Current date |
| `Date:parse` | `Date:parse(value)` | Parse RFC3339 or common date strings |
| `Date:format` | `Date:format(value, pattern?)` | Format a parsed date |
| `Date:add_days` | `Date:add_days(value, days)` | Add calendar days |

### Validation

| Method | Signature | Description |
|--------|-----------|-------------|
| `Validation:validate` | `Validation:validate(input, rules)` | Validate a table against rules |

### Finder

| Method | Signature | Description |
|--------|-----------|-------------|
| `Finder:files` | `Finder:files(root, pattern?)` | List files under a root |
| `Finder:dirs` | `Finder:dirs(root, pattern?)` | List directories under a root |
| `Finder:first` | `Finder:first(root, pattern?)` | First matching file |
| `Finder:exists` | `Finder:exists(path)` | Check whether a path exists |

### Http

| Method | Signature | Description |
|--------|-----------|-------------|
| `Http:request` | `Http:request(method, url, options?)` | Make an HTTP request |
| `Http:get` | `Http:get(url, options?)` | GET request |
| `Http:post` | `Http:post(url, options?)` | POST request |
| `Http:put` | `Http:put(url, options?)` | PUT request |
| `Http:patch` | `Http:patch(url, options?)` | PATCH request |
| `Http:delete` | `Http:delete(url, options?)` | DELETE request |
| `Http:head` | `Http:head(url, options?)` | HEAD request |

The HTTP client is intentionally lightweight and supports both `http://` and `https://` URLs. Request bodies and responses are capped at 16 MiB, methods and header values are validated, and `Host`, `Content-Length`, `Transfer-Encoding`, and `Connection` are managed by Bolt.

Calls are synchronous: one outbound request occupies the calling Lua worker until it completes. The default timeout is 5 seconds; pass `timeout = milliseconds` to lower it. Size `server.workers` for the number of simultaneous external calls the app should support.

Private, loopback, link-local, multicast, and other reserved addresses are blocked by default to prevent SSRF. Pass `allow_private = true` in the options table when the app intentionally calls an internal service:

```lua
local res = Http:get("http://127.0.0.1:9000/health", { allow_private = true, timeout = 2000 })
```

## Session and Auth

| Global | Methods |
|--------|---------|
| `Session` | `get(key)`, `set(key, value)`, `forget(key)`, `all()` |
| `Auth` | `check()`, `user()`, `login(user)`, `logout()` |

## Storage and Path

| Global | Methods |
|--------|---------|
| `Storage` | `put(path, bytes)`, `get(path)`, `exists(path)`, `delete(path)`, `copy(source, target)`, `move(source, target)`, `size(path)`, `mime_type(path)`, `last_modified(path)`, `ensure_dir(path)` |
| `Public` | `put(path, bytes)`, `get(path)`, `exists(path)`, `delete(path)`, `copy(source, target)`, `move(source, target)`, `size(path)`, `mime_type(path)`, `last_modified(path)`, `ensure_dir(path)` |
| `File` | `put(path, bytes)`, `get(path)`, `exists(path)`, `delete(path)`, `copy(source, target)`, `move(source, target)`, `size(path)`, `mime_type(path)`, `last_modified(path)`, `ensure_dir(path)` |
| `Path` | `join(...)`, `basename(path)`, `dirname(path)`, `ext(path)` |

## Environment

| Global | Methods |
|--------|---------|
| `Env` | `get(key, default?)`, `has(key)` |

## Configuration

| Global | Description |
|--------|-------------|
| `Config` | Merged config from `config/*.lua` files |
| `config` | Alias for Config |

## Asset Helpers

| Function | Signature | Description |
|----------|-----------|-------------|
| `css` | `css(path)` | `<link>` tag for stylesheet |
| `js` | `js(path)` | `<script>` tag for JavaScript |
| `asset` | `asset(path)` | Asset URL with prefix |

## Queue

| Method | Signature | Description |
|--------|-----------|-------------|
| `queue.push` | `queue.push(name, data)` | Push a job |
| `queue.consume` | `queue.consume(name, handler)` | Register consumer |

## Scheduled Tasks

| Function | Signature | Description |
|----------|-----------|-------------|
| `every` | `every(spec, handler)` | Register recurring task |

## Validation

| Function | Signature | Description |
|----------|-----------|-------------|
| `validate` | `validate(input, rules)` | Validate a table against rules |

## Config and Env

| Global | Alias | Purpose |
|--------|-------|---------|
| `Config` | `config` | App configuration table |
| `Env` | `env` | Environment variable access |

## App

| Global | Method | Description |
|--------|--------|-------------|
| `app` | `serve(port?)` | Override the server port |
