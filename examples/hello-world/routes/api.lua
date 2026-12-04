route:get("/api/ping", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return json({
        ok = true,
        greeting = greeting,
        trace = req.trace,
    })
end, "api.ping"):middleware({ "stamp" }):name("ping")

route:get("/api/ping-redis", function(req)
    cache:set("ping-redis", "redis pong", 60)
    return json({
        ok = true,
        message = "pong",
        data = cache:get("ping-redis"),
    })
end, "api.ping.redis"):name("ping-redis")


route:get("/api/ping-lua", function(req)
    return json({
        ok = true,
        message = "pong",
        source = "lua",
    })
end, "api.ping.lua"):name("ping-lua")

route:post("/upload", function(req)
    local file = req:file("avatar")
    if not file then
        return status(400):json({
            error = "avatar file is required",
        })
    end

    local upload_dir = "uploads"
    Public:ensure_dir(upload_dir)
    local stored_path = Path:join(upload_dir, file.filename)
    Public:put(stored_path, file.body)

    local file_url = asset(stored_path)
    local content_type = type(file) == "table" and file.content_type or nil
    local is_image = type(content_type) == "string" and string.sub(content_type, 1, 6) == "image/"

    return view("upload-success.html", {
        title = "Upload complete",
        greeting = Config.app.greeting or "Bolt Hello World",
        filename = file.filename,
        file_name = file.name,
        file_url = file_url,
        file_path = stored_path,
        content_type = content_type or "unknown",
        size = file.size,
        is_image = is_image,
        trace = req.trace,
    })
end, "upload.store"):middleware({ "stamp" }):name("upload")

route:post("/upload/delete", function(req)
    local file_path = req:input("file_path")
    if type(file_path) ~= "string" or file_path == "" then
        return status(400):json({
            error = "file_path is required",
        })
    end

    local deleted = Public:delete(file_path)
    if not deleted then
        return status(404):json({
            error = "file not found",
        })
    end

    return view("upload-deleted.html", {
        title = "Upload removed",
        greeting = Config.app.greeting or "Bolt Hello World",
        filename = file_path,
        trace = req.trace,
    })
end, "upload.delete"):middleware({ "stamp" }):name("upload.delete")

route:post("/file-api/demo", function(req)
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
        trace = req.trace,
        file = {
            path = app_file,
            exists = File:exists(app_file),
            read = File:get(app_file),
            size = File:size(app_file),
            mime_type = File:mime_type(app_file),
            last_modified = File:last_modified(app_file),
            copy = copied_file,
            copy_exists = File:exists(copied_file),
        },
        storage = {
            path = storage_file,
            exists_after_move = Storage:exists(storage_file),
            moved_to = moved_file,
            moved_exists = Storage:exists(moved_file),
            read = Storage:get(moved_file),
            size = Storage:size(moved_file),
            mime_type = Storage:mime_type(moved_file),
            last_modified = Storage:last_modified(moved_file),
        },
        public = {
            path = public_file,
            exists = Public:exists(public_file),
            read = Public:get(public_file),
            size = Public:size(public_file),
            mime_type = Public:mime_type(public_file),
            last_modified = Public:last_modified(public_file),
            copy = public_copy,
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

    return json({
        ok = true,
        demo = result,
    })
end, "file.api.demo"):middleware({ "stamp" }):name("file.api.demo")
