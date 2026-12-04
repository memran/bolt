# Controllers

Controllers are plain Lua modules that return a table of handler functions.

## Defining a Controller

```lua
-- app/controllers/user_controller.lua
local UserController = {}

function UserController.index(req)
    local users = DB:query("SELECT * FROM users")
    return json(users)
end

function UserController.show(req)
    local id = req.params.id
    local user = DB:query_one("SELECT * FROM users WHERE id = ?", { id })
    if not user then
        return status(404):json({ error = "user not found" })
    end
    return json(user)
end

function UserController.create(req)
    local data = req:json()
    DB:execute("INSERT INTO users (name, email) VALUES (?, ?)", { data.name, data.email })
    return status(201):json({ ok = true })
end

return UserController
```

## Routing to Controllers

```lua
local UserController = require("app.controllers.user_controller")

Route:get("/users", UserController.index, "controllers.user_controller.index")
Route:get("/users/:id", UserController.show, "controllers.user_controller.show")
Route:post("/users", UserController.create, "controllers.user_controller.create")
```

The recommended module path pattern is `app.controllers.<name>_controller`.

## Controller Pattern

Each handler receives a single `req` (request) table and returns a response table. Controllers have no magic behaviour — they are regular Lua tables with function values.

```lua
function UserController.show(req)
    local id = req.params.id
    local user = DB:query_one("SELECT * FROM users WHERE id = ?", { id })
    if not user then
        return status(404):json({ error = "not found" })
    end
    return json(user)
end
```

## Organising Controllers

```
app/
├── controllers/
│   ├── user_controller.lua
│   ├── post_controller.lua
│   ├── admin/
│   │   ├── dashboard_controller.lua
│   │   └── settings_controller.lua
│   └── api/
│       └── v1/
│           └── user_controller.lua
```

Deeply nested controllers are required by their full module path:

```lua
local AdminDashboard = require("app.controllers.admin.dashboard_controller")
```
