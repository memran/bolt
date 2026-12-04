# Sessions and Auth

Bolt keeps sessions server-side and exposes a Lua API on top of the current request session.

## Session Configuration

Add a `[session]` section to `bolt.toml` to configure the session store:

```toml
[session]
driver = "sqlite" # memory, sqlite, postgres, redis
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = true
http_only = true
same_site = "Lax"
```

Bolt always loads a session profile with safe defaults. In development the default driver is `memory`, so no session file is created. In production the default driver is `sqlite`, which stores sessions in `storage/sessions.sqlite`.

Session data is stored separately from the signed cookie value. The cookie carries only the signed session id and the cookie flags you configure.

Supported drivers today:

- `memory` for development and ephemeral state
- `sqlite` for persistent sessions in a single local database file

`postgres` and `redis` are reserved for future session backends.

## Session API

| Method | Signature | Description |
|--------|-----------|-------------|
| `get` | `Session:get(key)` | Get a session value |
| `set` | `Session:set(key, value)` | Set a session value |
| `forget` | `Session:forget(key)` | Remove a session value |
| `all` | `Session:all()` | Get all session data (excluding auth) |

Both `Session` and `session` globals point to the same table.

```lua
-- Set session data
Session:set("theme", "dark")
Session:set("flash", "Profile updated")

-- Get session data
local theme = Session:get("theme")     -- "dark"
local flash = Session:get("flash")     -- "Profile updated"

-- Remove session data
Session:forget("flash")

-- Get all session data (excluding auth)
local all_data = Session:all()
```

## Auth API

The `Auth` global builds on top of the current session:

| Method | Signature | Description |
|--------|-----------|-------------|
| `check` | `Auth:check()` | Returns `true` if a user is signed in |
| `user` | `Auth:user()` | Returns the user record, or `nil` |
| `login` | `Auth:login(user)` | Sign in a user |
| `logout` | `Auth:logout()` | Sign out the current user |

Both `Auth` and `auth` globals point to the same table.

## Auth Configuration

To use `Auth:user()`, configure a user lookup function in `config/auth.lua`:

```lua
local UserService = require("services.user_service")

return {
    user_lookup = function(user_id)
        return UserService.find(user_id)
    end,
}
```

The `user_lookup` function receives the stored user id and must return a user record (a Lua table) or `nil`.

## Login Flow

`Auth:login(user)` stores the user's `id` field in the session. The user table must have an `id` field:

```lua
Route:post("/login", function(req)
    local data = req:json()
    local user = DB:query_one("SELECT * FROM users WHERE email = ?", { data.email })

    if not user then
        return status(401):json({ error = "invalid credentials" })
    end

    Auth:login(user)
    Session:set("flash", "Welcome back, " .. user.name)
    return json({ ok = true })
end)
```

## Complete Example

```lua
-- config/auth.lua
return {
    user_lookup = function(user_id)
        return DB:query_one("SELECT * FROM users WHERE id = ?", { user_id })
    end,
}
```

```lua
-- controllers/auth_controller.lua
local AuthController = {}

function AuthController.me(req)
    return json({
        signed_in = Auth:check(),
        user = Auth:user(),
        flash = Session:get("flash"),
    })
end

function AuthController.login(req)
    local data = req:json()
    local user = DB:query_one("SELECT * FROM users WHERE email = ?", { data.email })
    if not user then
        return status(401):json({ error = "invalid credentials" })
    end
    Auth:login(user)
    Session:set("flash", "Signed in")
    return json({ ok = true })
end

function AuthController.logout(req)
    Auth:logout()
    Session:forget("flash")
    return json({ ok = true })
end

return AuthController
```

```lua
-- routes/web.lua
local Auth = require("controllers.auth_controller")

Route:get("/me", Auth.me, "controllers.auth.me")
Route:post("/login", Auth.login, "controllers.auth.login")
Route:post("/logout", Auth.logout, "controllers.auth.logout")
```

The hello-world example also includes a dedicated `/session-demo` page that shows `Session:set()`, `Session:get()`, `Session:forget()`, and `Session:all()` with a live form.

## How It Works

1. The browser sends a signed session ID cookie with every request
2. Bolt loads the session data from the configured backend before the handler runs
3. Session writes are persisted after the handler returns
4. The auth record is stored in a hidden session key, invisible to `Session:all()` and `Session:get()`
5. If the response is an error, the session cookie is still set so that session mutations are not lost on failure
6. `memory` sessions stay in-process and are ideal for development
7. `sqlite` sessions persist across restarts and keep the data in one compact database file instead of a large JSON file tree
