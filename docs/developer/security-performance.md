# Security and Performance

## Security Model

Bolt keeps Rust in charge of the dangerous parts.

- No unrestricted `os.execute`
- No unrestricted filesystem access; file APIs reject root paths, traversal, and reserved session/database files
- `Response:download` is confined to `storage/` and `public/`, rejects reserved files, and caps downloads at 64 MiB
- No direct DB connections from Lua
- No per-request Lua VM creation
- HTML output is escaped by the Rust template engine
- Static files are served by `tower-http`
- Default security response headers are applied at the HTTP layer
- `Http` blocks private/reserved addresses by default, validates headers, and caps requests and responses at 16 MiB
- `req:ip()` uses the socket peer by default; proxy headers require `server.trust_proxy = true` and are read from the right of the chain using `server.trusted_proxy_hops`
- `/db-rust` is benchmark-only and `/__bolt/metrics` is opt-in

## Performance Notes

- A small pool of Lua runtimes per app process
- Route matching runs in Rust
- DB pools are Rust-owned
- Templates are compiled/rendered in Rust
- Static files are served directly by Rust middleware
- Outbound HTTP and Redis calls are time-bounded; each in-flight external call occupies one Lua worker, so size `server.workers` accordingly
