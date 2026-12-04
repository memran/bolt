# Validation

Validation is available through the `validate()` global function and the `req:validate()` method.

## validate(input, rules)

Validates a Lua table against a set of rules:

```lua
local v = validate(req:json(), {
    name = "required|string|min:3",
    email = "required|email",
    age = "required|min:1|max:150",
})

if not v.ok then
    return status(422):json({ errors = v.errors })
end

-- proceed with validated data
return json({ ok = true })
```

### Return Value

Returns a table with:

| Field | Type | Description |
|-------|------|-------------|
| `ok` | boolean | `true` if all rules passed |
| `errors` | table | Field-level error messages |

```lua
-- When validation fails:
{ ok = false, errors = { name = "name is required", email = "email must be a valid email" } }
```

## req:validate(rules)

Validates the JSON request body directly:

```lua
local v = req:validate({
    title = "required|string|min:5",
    body = "required|string|min:20",
})
```

Equivalent to `validate(req:json(), rules)`, except an empty or invalid JSON body returns `ok = false` with a `_base` error rather than silently validating an empty object.

## Supported Rules

| Rule | Description |
|------|-------------|
| `required` | Field must be present and not empty |
| `string` | Value must be a string |
| `email` | Value must match a basic email pattern |
| `min:N` | String must be at least N characters |
| `max:N` | String must be at most N characters |

Rules are separated by the pipe (`|`) character. Multiple rules are applied left to right. Unknown or malformed rules fail validation rather than being ignored.

```lua
validate(req:json(), {
    username = "required|string|min:3|max:50",
    bio = "string|max:500",
    website = "string",
})
```

## Error Messages

Error messages are auto-generated from the rule that failed:

| Rule | Message |
|------|---------|
| `required` | `{field} is required` |
| `string` | `{field} must be a string` |
| `email` | `{field} must be a valid email` |
| `min:N` | `{field} must be at least N characters` |
| `max:N` | `{field} must be at most N characters` |

Field names are used as-is from the input table keys.
