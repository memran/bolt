# Queues and Scheduled Tasks

## Job Queues

The `queue` global provides a simple in-process job queue for background processing.

### queue.push(name, data)

Push a job onto a named queue:

```lua
queue.push("send_email", {
    to = "user@example.com",
    subject = "Welcome!",
    body = "Thanks for signing up.",
})
```

The job data is a Lua table that gets serialized as JSON and delivered to the consumer.

### queue.consume(name, handler)

Register a handler that processes jobs from the named queue:

```lua
queue.consume("send_email", function(job)
    Log:info("sending email", job)
    -- job = { to = "user@example.com", subject = "Welcome!", body = "..." }
end)
```

Consumers run in background tokio tasks. They receive jobs as Lua tables with the same structure that was pushed.

### Complete Example

```lua
-- Register the consumer at boot (in app/app.lua or routes/console.lua)
queue.consume("process_image", function(job)
    Log:info("processing image", { path = job.path })
    -- image processing logic here
end)

-- Push a job from a route handler
Route:post("/upload", function(req)
    local file = req:file("image")
    Storage:ensure_dir("uploads")
    local path = Path:join("uploads", file.filename)
    Storage:put(path, file.body)

    queue.push("process_image", { path = path, size = file.size })

    return json({ ok = true, path = path })
end)
```

### Notes

- Queues are **in-process and in-memory**. Jobs are lost if the process stops.
- Each named queue supports one consumer at a time. Calling `consume` again replaces the previous consumer.
- Jobs are processed sequentially within a queue. There is no parallel processing or retry logic yet.
- Background consumers and scheduled tasks are installed once for the process (on the primary Lua VM), so registering them at boot works with multiple workers.
- `queue.push` raises a Lua error when no consumer is registered or the bounded queue (1024 jobs) is full. Check the result if you need to handle backpressure.

## Scheduled Tasks

The `every()` function registers a recurring task that runs on a timer.

### every(spec, handler)

```lua
every("5s", function()
    Log:info("health check tick")
end)

every("10m", function()
    Log:info("cleanup old sessions")
end)

every("1h", function()
    Log:info("daily report generation")
end)
```

### Duration Format

| Suffix | Unit | Example |
|--------|------|---------|
| `s` | seconds | `"30s"`, `"5s"` |
| `m` | minutes | `"10m"`, `"1m"` |
| `h` | hours | `"1h"`, `"24h"` |

### Complete Example

```lua
-- app/app.lua or routes/console.lua

every("1m", function()
    Log:info("scheduled: cleanup expired sessions")
    DB:execute("DELETE FROM sessions WHERE expires_at < datetime('now')")
end)

every("5m", function()
    Log:info("scheduled: generate analytics snapshot")
    local count = DB:query_one("SELECT COUNT(*) as count FROM active_users")
    Cache:set("analytics_active_users", count.count)
end)
```

### Notes

- Scheduled tasks run in background tokio tasks.
- If a task panics or errors, the timer stops for that task.
- Tasks continue running across requests — they are not tied to the request lifecycle.
- When the server shuts down, all background tasks are aborted.
