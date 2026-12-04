Use sqlx.

Low-level compatibility API:

db:query(sql, params)
db:query_one(sql, params)
db:execute(sql, params)

Preferred query builder API:

DB:table(name)
query:select(columns)
query:where(column, value)
query:where_in(column, values)
query:order_by(column, direction)
query:limit(number)
query:offset(number)
query:get()
query:first()
query:find(id)
query:insert(data)
query:update(data)
query:delete()
query:paginate(per_page)
query:cache(ttl)
DB:transaction(function(tx) ... end)

Implementation guidance:

- PgPool from DATABASE_URL env
- Rust-owned connection pool
- safe parameterized queries
- Build SQL in Rust.
- Use parameterized queries only.
- Avoid SQL injection.
- Return Lua tables converted from serde_json::Value.
- Keep adapter abstraction
- Do NOT build a heavy ORM yet.
