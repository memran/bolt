# Database

Bolt uses SQLx and a Rust-owned pool.

Supported drivers:

- `postgres`
- `sqlite`
- `mysql`
- `mariadb` and `mysqldb` as aliases for `mysql`

Raw SQL API:

- `db:query(sql, params)`
- `db:query_one(sql, params)`
- `db:execute(sql, params)`

Query builder API:

- `DB:table(name)`
- `query:select(columns)`
- `query:where(column, value)`
- `query:where_in(column, values)`
- `query:order_by(column, direction)`
- `query:limit(number)`
- `query:offset(number)`
- `query:get()`
- `query:first()`
- `query:find(id)`
- `query:insert(data)`
- `query:update(data)`
- `query:delete()`
- `query:paginate(per_page)`
- `query:cache(ttl)`
- `DB:transaction(function(tx) ... end)`

Example:

```lua
local user = db:query_one(
    "SELECT id, name, email FROM users WHERE id = $1",
    { req.params.id }
)

local active_users = DB:table("users")
    :select({ "id", "name", "email" })
    :where("status", "active")
    :order_by("id", "desc")
    :get()
```

Query builder SQL is compiled in Rust and all values are bound as parameters.
