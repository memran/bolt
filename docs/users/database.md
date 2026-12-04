# Database

The `DB` global provides raw SQL access and a fluent query builder. The database driver and connection URL are configured in `bolt.toml`.

## Configuration

```toml
[database]
driver = "sqlite"            # sqlite, postgres, or mysql
url_env = "DATABASE_URL"     # env var holding the connection string
```

The `.env` file:

```env
DATABASE_URL=storage/db.sqlite    # SQLite
DATABASE_URL=postgres://user:pass@localhost/db  # PostgreSQL
DATABASE_URL=mysql://user:pass@localhost/db     # MySQL
```

## Raw SQL

### DB:query(sql, params)

Execute a SELECT query and return all matching rows as an array of tables.

```lua
local users = DB:query("SELECT * FROM users WHERE active = ?", { true })
-- returns { { id = 1, name = "Alice" }, { id = 2, name = "Bob" } }

local posts = DB:query("SELECT id, title FROM posts ORDER BY created_at DESC")
```

Parameters use `?` placeholders. Pass values as a Lua table (array or object).

### DB:query_one(sql, params)

Execute a SELECT query and return the first row, or `nil` if no match.

```lua
local user = DB:query_one("SELECT * FROM users WHERE id = ?", { id })
if not user then
    return status(404):json({ error = "user not found" })
end
return json(user)
```

### DB:execute(sql, params)

Execute an INSERT, UPDATE, or DELETE statement. Returns the number of affected rows.

```lua
local affected = DB:execute("UPDATE users SET name = ? WHERE id = ?", { "New Name", 42 })
Log:info("updated", { rows = affected })

DB:execute("INSERT INTO users (name, email) VALUES (?, ?)", { "Alice", "alice@example.com" })
```

## Query Builder

`DB:table(name)` returns a fluent query builder for the given table.

### Basic Usage

```lua
local builder = DB:table("users")
local users = builder:get()        -- SELECT * FROM users
local first = builder:first()      -- SELECT * FROM users LIMIT 1
local user = builder:find(42)      -- SELECT * FROM users WHERE id = 42 LIMIT 1
```

### Select Columns

```lua
local users = DB:table("users")
    :select({ "id", "name", "email" })
    :get()
```

### Where Clauses

```lua
-- WHERE column = value
local users = DB:table("users")
    :where("active", true)
    :get()

-- Multiple WHEREs are AND'd
local users = DB:table("users")
    :where("active", true)
    :where("role", "admin")
    :get()

-- WHERE IN
local users = DB:table("users")
    :where_in("id", { 1, 2, 3 })
    :get()
```

### Ordering

```lua
local users = DB:table("users")
    :order_by("created_at", "desc")
    :get()
```

### Limit and Offset

```lua
local users = DB:table("users")
    :where("active", true)
    :order_by("created_at", "desc")
    :limit(10)
    :offset(20)
    :get()
```

### Insert

```lua
local affected = DB:table("users"):insert({
    name = "Alice",
    email = "alice@example.com",
})
```

### Update

```lua
local affected = DB:table("users")
    :where("id", 42)
    :update({ name = "New Name" })
```

### Delete

```lua
local affected = DB:table("users")
    :where("id", 42)
    :delete()
```

### Query Cache

The builder supports result caching using `:cache(ttl_seconds)`:

```lua
local users = DB:table("users")
    :where("active", true)
    :cache(60)          -- cache for 60 seconds
    :get()
```

Only `get()` results are cached. Cached queries bypass the database entirely on subsequent calls within the TTL.

## Pagination

`paginate(per_page)` returns a paginated result set with metadata:

```lua
local result = DB:table("posts")
    :where("published", true)
    :order_by("created_at", "desc")
    :paginate(15)

-- result.data       → array of rows
-- result.total      → total matching rows
-- result.per_page   → rows per page (15)
-- result.page       → current page number
-- result.last_page  → total pages
-- result.has_more   → boolean, true if more pages exist
```

Paginated results read both the data rows and the total count in a single round-trip. Use `offset(n)` before `paginate()` to skip rows for deeper pages:

```lua
local result = DB:table("posts")
    :where("published", true)
    :offset(30)
    :paginate(15)
-- page = 3, offset 30 with 15 per page
```

## Transactions

`DB:transaction(fn)` runs a callback with a transaction-scoped database handle. The transaction is committed on success and rolled back on error.

```lua
db:transaction(function(tx)
    tx:execute("UPDATE accounts SET balance = balance - ? WHERE id = ?", { 100, 1 })
    tx:execute("UPDATE accounts SET balance = balance + ? WHERE id = ?", { 100, 2 })
end)
```

Within the callback, use the `tx` argument for all database operations. It supports the same `query`, `query_one`, `execute`, and `table` methods as `DB`.

If the callback raises an error, the transaction is automatically rolled back. If it succeeds, the transaction is committed.

## API Reference

### DB

| Method | Signature | Description |
|--------|-----------|-------------|
| `query` | `DB:query(sql, params?)` | Execute SELECT, return all rows |
| `query_one` | `DB:query_one(sql, params?)` | Execute SELECT, return first row or nil |
| `execute` | `DB:execute(sql, params?)` | Execute INSERT/UPDATE/DELETE, return affected count |
| `table` | `DB:table(name)` | Get a query builder for the given table |
| `transaction` | `DB:transaction(fn)` | Run callback in a DB transaction |

### Query Builder

| Method | Signature | Description |
|--------|-----------|-------------|
| `select` | `builder:select(columns)` | Set SELECT columns |
| `where` | `builder:where(column, value)` | Add WHERE clause |
| `where_in` | `builder:where_in(column, values)` | Add WHERE IN clause |
| `order_by` | `builder:order_by(column, direction)` | Add ORDER BY clause |
| `limit` | `builder:limit(n)` | Set LIMIT |
| `offset` | `builder:offset(n)` | Set OFFSET |
| `cache` | `builder:cache(ttl)` | Cache results for TTL seconds |
| `get` | `builder:get()` | Execute and return all rows |
| `first` | `builder:first()` | Execute and return first row or nil |
| `find` | `builder:find(id)` | Find by id (WHERE id = ?) |
| `insert` | `builder:insert(data)` | Insert a row, return affected count |
| `update` | `builder:update(data)` | Update matching rows, return affected count |
| `delete` | `builder:delete()` | Delete matching rows, return affected count |
| `paginate` | `builder:paginate(per_page)` | Paginate results |

All mutating methods (`where`, `select`, `order_by`, etc.) return the builder for chaining.
