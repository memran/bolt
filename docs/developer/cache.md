# Cache

Bolt’s Lua cache facade is backed by a configurable driver:

- `memory`
- `redis`

The Redis path is compatible with Valkey because it speaks the Redis protocol.

## Lua API

- `Cache:get(key)`
- `Cache:set(key, value, ttl?)`
- `Cache:remember(key, ttl, callback)`
- `Cache:delete(key)`
- `Cache:flush()`

Lowercase `cache` remains available for compatibility.

## Config

```toml
[cache]
driver = "memory" # memory, redis
url_env = "REDIS_URL"
namespace = "bolt:cache"
default_ttl_seconds = 3600
```

Use `driver = "redis"` when you want a shared cache across workers or across multiple Bolt instances.
