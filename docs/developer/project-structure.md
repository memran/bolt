# Project Structure

Generated apps use this layout:

```text
myapp/
  bolt.toml
  app/
    app.lua
    controllers/
    services/
    repositories/
    middleware/
    jobs/
    events/
    policies/
    commands/
  routes/
    web.lua
    api.lua
    console.lua
  resources/
    views/
  config/
    app.lua
    database.lua
    cache.lua
  storage/
    logs/
    cache/
  public/
    css/
    js/
    images/
```

Legacy `app/routes.lua` is still supported for compatibility, but new apps should use `routes/web.lua` and `routes/api.lua`.

