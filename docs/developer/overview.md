# Overview

Bolt is a web framework where Rust owns infrastructure and Lua owns application logic.

- Rust owns HTTP, routing, template rendering, database access, cache, static files, logging, and runtime plumbing.
- Lua owns routes, controllers, services, validation, middleware, jobs, and business workflows.
- Bolt owns the developer experience: project scaffolding, route inspection, checks, dev mode, and a compact API surface.

Bolt is not:

- a transpiler
- a new programming language
- a TypeScript compiler
- a custom syntax experiment

## Architecture

```text
Client -> Axum -> Bolt HTTP bridge -> Lua runtime pool
                          -> SQLx pool
                          -> Tera views
                          -> tower-http static files
```

The server keeps a small pool of Lua runtimes per app process instead of creating a VM per request. That keeps bridge calls low, gives better parallelism, and still matches the Rust-owned infrastructure model.

## Workspace

This repository is a Cargo workspace with these crates:

- `bolt-core`
- `bolt-http`
- `bolt-lua`
- `bolt-view`
- `bolt-db`
- `bolt-dev`
- `bolt-cli`
- `bolt`
