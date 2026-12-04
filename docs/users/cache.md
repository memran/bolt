# Cache

`Cache` provides a shared key-value store for caching data from Lua.

Bolt supports two cache backends:

- `memory` for local development and single-process use
- `redis` for shared caching across workers and instances

The Redis backend is Valkey-compatible because it uses the Redis protocol.

## API

| Method | Signature | Description |
|--------|-----------|-------------|
| `get` | `Cache:get(key)` | Retrieve a value, or `nil` if missing |
| `set` | `Cache:set(key, value)` | Store a value |
| `remember` | `Cache:remember(key, ttl, callback)` | Return cached value or compute and store it |
| `del` | `Cache:del(key)` | Delete a key |
| `delete` | `Cache:delete(key)` | Alias for `del` |
| `has` | `Cache:has(key)` | Check if a key exists |
| `flush` | `Cache:flush()` | Clear all cache entries for the active backend |

Both `Cache` and `cache` globals point to the same table.

## Basic Usage

```lua
Cache:set("greeting", "Hello, Bolt!")
local val = Cache:get("greeting")  -- "Hello, Bolt!"
```

## Cache for Expensive Operations

```lua
local function get_top_users()
    return Cache:remember("top_users", 300, function()
        return DB:query("SELECT * FROM users ORDER BY score DESC LIMIT 10")
    end)
end
```

## Checking Existence

```lua
if Cache:has("user_42_profile") then
    return Cache:get("user_42_profile")
end
```

## Deleting

```lua
Cache:delete("stale_data")
Cache:del("stale_data")    -- equivalent
```

## Remembering

```lua
local users = Cache:remember("top_users", 300, function()
    return DB:query("SELECT * FROM users ORDER BY score DESC LIMIT 10")
end)
```

## Notes

- `memory` keeps cache data in-process and shared across workers in the same Bolt server.
- `redis` shares cache across workers and across multiple Bolt instances.
- `redis://` and TLS `rediss://` URLs are supported. For self-signed test certificates, append `#insecure` to the URL; production deployments should use a trusted certificate.
- Redis/Valkey connections are sized from the configured worker count, so a 4-worker app opens at least 4 cache connections.
- Redis operations are synchronous per Lua worker and use 5-second connect/read/write timeouts, so an unavailable server cannot block a worker indefinitely.
- `Cache:flush()` uses `SCAN` rather than the blocking `KEYS` command.
- `Cache:remember()` accepts a TTL in seconds. If you omit the TTL, Bolt uses the configured default.

## Redis Example

The hello-world example includes a Redis-backed cache profile at `examples/hello-world/bolt.redis.toml`.

Run it with:

```powershell
$env:REDIS_URL="redis://127.0.0.1:6379"
cargo run --manifest-path ..\..\crates\bolt-cli\Cargo.toml -- run --profile redis
```

Then open `/cache-demo` to see the shared cache counter and the remembered value.
