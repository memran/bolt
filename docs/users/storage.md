# File Storage

Bolt exposes Rust-backed local-disk storage APIs to Lua. Three filesystem facades are available: `Storage` for private files, `Public` for publicly accessible files, and `File` for app-root operations in a Laravel-style API. All three share the same underlying file helper behavior, which keeps copy/move/delete/metadata handling consistent.

## Storage API

`Storage` operates on the `storage/` directory. All paths are resolved relative to this root. Directory traversal is blocked — paths with `..` or absolute components are rejected.

| Method | Signature | Description |
|--------|-----------|-------------|
| `put` | `Storage:put(path, bytes)` | Write bytes to a file |
| `get` | `Storage:get(path)` | Read file contents as a string |
| `exists` | `Storage:exists(path)` | Check if a file exists |
| `delete` | `Storage:delete(path)` | Delete a file or directory |
| `copy` | `Storage:copy(source, target)` | Copy a file or directory |
| `move` | `Storage:move(source, target)` | Move a file or directory |
| `size` | `Storage:size(path)` | Get file size in bytes |
| `mime_type` | `Storage:mime_type(path)` | Guess the MIME type from the filename |
| `last_modified` | `Storage:last_modified(path)` | Get the last modified timestamp |
| `ensure_dir` | `Storage:ensure_dir(path)` | Create a directory (recursively) |

Both `Storage` and `storage` globals point to the same table.

## Public API

`Public` has the same methods as `Storage` but writes to the `public/` directory. Files in `public/` are served directly by the static file server at the configured asset prefix.

| Method | Signature | Description |
|--------|-----------|-------------|
| `put` | `Public:put(path, bytes)` | Write bytes to public/ |
| `get` | `Public:get(path)` | Read file from public/ |
| `exists` | `Public:exists(path)` | Check if file exists in public/ |
| `delete` | `Public:delete(path)` | Delete from public/ |
| `copy` | `Public:copy(source, target)` | Copy a file or directory |
| `move` | `Public:move(source, target)` | Move a file or directory |
| `size` | `Public:size(path)` | Get file size in bytes |
| `mime_type` | `Public:mime_type(path)` | Guess the MIME type from the filename |
| `last_modified` | `Public:last_modified(path)` | Get the last modified timestamp |
| `ensure_dir` | `Public:ensure_dir(path)` | Create directory in public/ |

## File API

`File` works relative to the app root. Use it when you want to work with project files outside `storage/` and `public/`.

| Method | Signature | Description |
|--------|-----------|-------------|
| `put` | `File:put(path, bytes)` | Write bytes to a file under the app root |
| `get` | `File:get(path)` | Read file contents as a string |
| `exists` | `File:exists(path)` | Check if a file exists |
| `delete` | `File:delete(path)` | Delete a file or directory |
| `copy` | `File:copy(source, target)` | Copy a file or directory |
| `move` | `File:move(source, target)` | Move a file or directory |
| `size` | `File:size(path)` | Get file size in bytes |
| `mime_type` | `File:mime_type(path)` | Guess the MIME type from the filename |
| `last_modified` | `File:last_modified(path)` | Get the last modified timestamp |
| `ensure_dir` | `File:ensure_dir(path)` | Create a directory (recursively) |

## Path API

`Path` provides filesystem path utilities:

| Method | Signature | Description |
|--------|-----------|-------------|
| `join` | `Path:join(...)` | Join path components |
| `basename` | `Path:basename(path)` | Get the filename from a path |
| `dirname` | `Path:dirname(path)` | Get the parent directory |
| `ext` | `Path:ext(path)` | Get the file extension |

## Upload Example

```lua
Route:post("/upload", function(req)
    local file = req:file("avatar")
    if not file then
        return status(400):json({ error = "avatar file is required" })
    end

    Storage:ensure_dir("uploads")
    local stored_path = Path:join("uploads", file.filename)
    Storage:put(stored_path, file.body)

    return json({
        ok = true,
        path = stored_path,
        size = file.size,
    })
end)
```

## File Delete Example

```lua
Route:post("/public-upload/delete", function(req)
    local file_path = req:input("file_path")
    if not file_path then
        return status(400):json({ error = "file_path is required" })
    end

    local File = File or Public
    local deleted = File:delete(Path:join("public", file_path))
    if not deleted then
        return status(404):json({ error = "file not found" })
    end

    return json({ ok = true })
end)
```

## Full File API Demo

This route exercises the complete file facade in one place:

```lua
Route:post("/file-api/demo", function(req)
    local demo_root = "demo/file-api"
    local demo_name = "bolt-file-demo.txt"
    local demo_text = "Bolt file api demo"
    local File = File or Storage

    File:ensure_dir(demo_root)
    Storage:ensure_dir(demo_root)
    Public:ensure_dir(demo_root)

    local app_file = Path:join(demo_root, demo_name)
    local storage_file = Path:join(demo_root, "storage-" .. demo_name)
    local public_file = Path:join(demo_root, "public-" .. demo_name)

    File:put(app_file, demo_text)
    Storage:put(storage_file, demo_text)
    Public:put(public_file, demo_text)

    local copied_file = File:copy(app_file, Path:join(demo_root, "copy-" .. demo_name))
    local moved_file = Storage:move(storage_file, Path:join(demo_root, "moved-" .. demo_name))
    local public_copy = Public:copy(public_file, Path:join(demo_root, "copy-public-" .. demo_name))

    local result = {
        file = {
            exists = File:exists(app_file),
            read = File:get(app_file),
            size = File:size(app_file),
            mime_type = File:mime_type(app_file),
            last_modified = File:last_modified(app_file),
            copy_exists = File:exists(copied_file),
        },
        storage = {
            moved_exists = Storage:exists(moved_file),
            read = Storage:get(moved_file),
            size = Storage:size(moved_file),
            mime_type = Storage:mime_type(moved_file),
            last_modified = Storage:last_modified(moved_file),
        },
        public = {
            exists = Public:exists(public_file),
            read = Public:get(public_file),
            size = Public:size(public_file),
            mime_type = Public:mime_type(public_file),
            last_modified = Public:last_modified(public_file),
            copy_exists = Public:exists(public_copy),
            url = asset(public_file),
        },
    }

    File:delete(copied_file)
    File:delete(app_file)
    Storage:delete(moved_file)
    Public:delete(public_file)
    Public:delete(public_copy)
    File:delete(demo_root)
    Storage:delete(demo_root)
    Public:delete(demo_root)

    return json({ ok = true, demo = result })
end)
```

## Public Upload Example

For files that should be publicly accessible at the static URL prefix:

```lua
Route:post("/public-upload", function(req)
    local file = req:file("avatar")
    if not file then
        return status(400):json({ error = "file required" })
    end

    Public:ensure_dir("uploads")
    local stored_path = Path:join("uploads", file.filename)
    Public:put(stored_path, file.body)

    local file_url = asset(stored_path)
    return json({
        ok = true,
        url = file_url,
    })
end)
```

## Download Example

`Response:download(path)` is restricted to `storage/` and `public/`, rejects
absolute and parent paths, protects the session key/database, and caps files at
64 MiB.

```lua
Route:get("/download/:file", function(req)
    local filepath = Path:join("uploads", req.params.file)
    if not Storage:exists(filepath) then
        return status(404):json({ error = "file not found" })
    end
    return Response:download(filepath)
end)
```

## Reading Files

```lua
local data = Storage:get("config.json")
if data then
    local config = require("lib.json").parse(data)
end
```
