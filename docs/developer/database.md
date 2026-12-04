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

Result mapping notes:

- `query_one` uses a single-row fetch rather than loading the full result set.
- PostgreSQL `NUMERIC` and MySQL `DECIMAL` values are returned as strings so money and high-precision values are not rounded through `f64`.
- PostgreSQL `BYTEA` and SQLite `BLOB` values are returned as arrays of byte values. MySQL/MariaDB BLOB values that are valid UTF-8 are returned as strings; other binary values become byte arrays.
- PostgreSQL `UUID` values are returned as strings.
- PostgreSQL `TIMESTAMPTZ`, `TIMESTAMP`, `DATE`, and `TIME` values and MySQL `DATETIME`, `DATE`, and `TIME` values are returned as strings.
- MySQL `JSON` columns are parsed into tables. MariaDB stores JSON as `LONGTEXT`, so those values are returned as JSON strings.
- `query` is capped at 100,000 rows and returns an error beyond that; use `LIMIT` and pagination for large tables.
