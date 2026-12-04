# Lua Documentation

Bolt is a Rust-powered business web application engine. Rust handles the infrastructure; Lua handles fast-changing business logic. These docs cover the complete Lua scripting API for the business layer of your Bolt application.

## Learning Path

Start here if you are new to Bolt:

1. **[Getting Started](getting-started.md)** — installation, `bolt new`, your first route
2. **[Architecture](architecture.md)** — directory structure, request lifecycle, how Bolt boots
3. **[Configuration](configuration.md)** — profile configs, env vars, the `Config` global
4. **[Routing](routing.md)** — HTTP verb macros, path parameters, named routes, route middleware
5. **[Controllers](controllers.md)** — organising handler logic into Lua modules
6. **[Middleware](middleware.md)** — global middleware, named middleware, route-level middleware
7. **[Requests](requests.md)** — accessing input, params, query, headers, files, validation
8. **[Responses](responses.md)** — `Response` builders, status codes, views, JSON, streaming
9. **[Views](views.md)** — Tera templates, asset helpers (`css`, `js`, `asset`), `View:render`
10. **[Validation](validation.md)** — rule strings, `validate()`, `req:validate()`

## Database

11. **[Database](database.md)** — raw SQL, query builder with `where`/`order_by`/`limit`, transactions, pagination

## Going Deeper

12. **[Sessions and Auth](sessions-auth.md)** — session data, authentication, login/logout flow
13. **[Cache](cache.md)** — in-memory key-value cache
14. **[File Storage](storage.md)** — `Storage`, `Public`, `File`, and `Path` APIs for disk I/O
15. **[Logging](logging.md)** — structured logging with `Log`
16. **[Error Handling](errors.md)** — `not_found` hooks, error pages, dev vs production
17. **[Queues and Scheduled Tasks](queues.md)** — job queues, background workers, `every()` timers
18. **[Helpers](helpers.md)** — `Arr`, `Str`, `Collection`, `Security`, `Url`, `Number`, `Date`, `Validation`, `Finder`, `Http`, `Env`, `app.serve`

## Examples

19. **[Examples](examples.md)** — walkthrough of `examples/hello-world`
