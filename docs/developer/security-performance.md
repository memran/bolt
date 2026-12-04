# Security and Performance

## Security Model

Bolt keeps Rust in charge of the dangerous parts.

- No unrestricted `os.execute`
- No unrestricted filesystem access
- No direct DB connections from Lua
- No per-request Lua VM creation
- HTML output is escaped by the Rust template engine
- Static files are served by `tower-http`
- Default security response headers are applied at the HTTP layer

## Performance Notes

- A small pool of Lua runtimes per app process
- Route matching runs in Rust
- DB pools are Rust-owned
- Templates are compiled/rendered in Rust
- Static files are served directly by Rust middleware
