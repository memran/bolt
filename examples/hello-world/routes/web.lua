local function helper_page(req, spec, extra)
    local greeting = Config.app.greeting or "Bolt Hello World"
    local results = (extra and extra.results) or spec.results(req)
    local data = {
        title = spec.title .. " helpers",
        helper = spec.title,
        badge = spec.badge,
        summary = spec.summary,
        description = spec.description,
        code = spec.code,
        results = results,
        note = spec.note,
        trace = req.trace,
        greeting = greeting,
        back_href = "/",
        back_label = "Back home",
        source = spec.source,
        action_href = extra and extra.action_href or nil,
        action_label = extra and extra.action_label or nil,
    }

    if extra then
        for key, value in pairs(extra) do
            data[key] = value
        end
    end

    return view("helper-page.html", data)
end

route:get("/", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return view("home.html", {
        title = greeting,
        message = "Middleware trace: " .. req.trace .. " and the view rendered on the server.",
        greeting = greeting,
    })
end, "home.index"):middleware({ "stamp" }):name("home")

route:get("/hello/:name", function(req)
    local greeting = Config.app.greeting or "Hello"
    return text(greeting .. ", " .. req.trace .. ", " .. req.params.name)
end, "hello.show"):middleware({ "stamp" }):name("hello")

route:get("/json", function(req)
    Log:info("user signed in", {
        user_id = 42,
        source = "hello-world",
    })
    return json({
        message = "Hello, World!",
        trace = req.trace,
    })
end, "json.show")

route:get("/cache-demo", function(req)
    local cache_key = "cache-demo:counter"
    local current = Cache:get(cache_key) or 0
    if current == nil then
        Cache:set(cache_key, current + 1, 3600)
    end
 
    return json({
        message = "Cache Counter",
        current = current,
    })

end, "cache.demo.page"):middleware({ "stamp" }):name("cache-demo")

route:get("/file-api", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return view("file-api.html", {
        title = "File API",
        greeting = greeting,
        trace = req.trace,
    })
end, "file.api.page"):middleware({ "stamp" }):name("file-api")

route:get("/views-demo", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return view("views-demo.html", {
        title = "Views Demo",
        greeting = greeting,
        trace = req.trace,
        product_name = "Bolt business engine",
        subtitle = "Built on Tera templates with inheritance, macros, and filters.",
        optional_text = nil,
        channel_label = "business views",
        release_label = "template reuse",
        filtered_title = "BOLT BUSINESS ENGINE",
        fallback_value = "fallback",
        custom_headline = "fast business templates",
        headline_prefix = "Bolt: ",
        banner_text = "fast business templates",
    })
end, "views.demo.page"):middleware({ "stamp" }):name("views-demo")

route:get("/session-demo", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    local theme = Session:get("theme") or "light"
    local favorite = Session:get("favorite") or "Bolt"
    local visits = Session:get("visits") or 0
    local flash = Session:get("flash")

    return view("session-demo.html", {
        title = "Session Demo",
        greeting = greeting,
        trace = req.trace,
        theme = theme,
        favorite = favorite,
        visits = visits,
        flash = flash,
        session_all = Session:all(),
        session_keys = {
            "theme",
            "favorite",
            "visits",
        },
        code = [[
Session:set("theme", "dark")
Session:set("favorite", "Bolt")
Session:set("flash", "Session updated")
local theme = Session:get("theme")
local all = Session:all()
        ]],
    })
end, "session.demo.page"):middleware({ "stamp" }):name("session-demo")

route:post("/session-demo/save", function(req)
    local theme = req:input("theme") or "dark"
    local favorite = req:input("favorite") or "Bolt"
    local note = req:input("note") or "Session updated"
    local visits = (Session:get("visits") or 0) + 1

    Session:set("theme", theme)
    Session:set("favorite", favorite)
    Session:set("flash", note)
    Session:set("visits", visits)

    return view("session-demo.html", {
        title = "Session Demo",
        greeting = Config.app.greeting or "Bolt Hello World",
        trace = req.trace,
        theme = Session:get("theme"),
        favorite = Session:get("favorite"),
        visits = Session:get("visits") or visits,
        flash = Session:get("flash"),
        session_all = Session:all(),
        session_keys = {
            "theme",
            "favorite",
            "visits",
        },
        code = [[
Session:set("theme", "dark")
Session:set("favorite", "Bolt")
Session:set("flash", "Session updated")
local theme = Session:get("theme")
local all = Session:all()
        ]],
        message = "Session saved",
    })
end, "session.demo.save"):middleware({ "stamp" }):name("session-demo.save")

route:post("/session-demo/clear", function(req)
    Session:forget("theme")
    Session:forget("favorite")
    Session:forget("flash")
    Session:forget("visits")

    return view("session-demo.html", {
        title = "Session Demo",
        greeting = Config.app.greeting or "Bolt Hello World",
        trace = req.trace,
        theme = Session:get("theme") or "light",
        favorite = Session:get("favorite") or "Bolt",
        visits = Session:get("visits") or 0,
        flash = Session:get("flash"),
        session_all = Session:all(),
        session_keys = {
            "theme",
            "favorite",
            "visits",
        },
        code = [[
Session:set("theme", "dark")
Session:set("favorite", "Bolt")
Session:set("flash", "Session updated")
local theme = Session:get("theme")
local all = Session:all()
        ]],
        message = "Session cleared",
    })
end, "session.demo.clear"):middleware({ "stamp" }):name("session-demo.clear")

route:get("/benchmark", function(req)
    local greeting = Config.app.greeting or "Bolt Hello World"
    return view("benchmark.html", {
        title = "Benchmark",
        greeting = greeting,
        trace = req.trace,
        benchmark_mode = (Config.app.env or ""):lower() == "bench",
    })
end, "benchmark.page"):name("benchmark")

route:get("/metrics-dashboard", function(req)
    return view("metrics-dashboard.html", {
        title = "Metrics dashboard",
        greeting = Config.app.greeting or "Bolt Hello World",
        trace = req.trace,
    })
end, "metrics.dashboard"):name("metrics-dashboard")

route:get("/bench/template", function(req)
    return view("benchmark-template.html", {
        title = "Benchmark template",
        greeting = Config.app.greeting or "Bolt Hello World",
        trace = req.trace,
        payload = {
            name = "Bolt",
            mode = "template",
        },
    })
end, "benchmark.template"):name("bench.template")

route:get("/bench/cache", function(req)
    local cache_key = "benchmark:counter"
    local current = Cache:get(cache_key) or 0
    Cache:set(cache_key, current + 1)
    return json({
        ok = true,
        layer = "cache",
        count = Cache:get(cache_key),
    })
end, "benchmark.cache"):name("bench.cache")

route:get("/bench/file", function(req)
    local path = Path:join("storage", "benchmark.txt")
    File:put(path, "benchmark")
    local size = File:size(path)
    local mime = File:mime_type(path)
    File:delete(path)
    return json({
        ok = true,
        layer = "file",
        size = size,
        mime_type = mime,
    })
end, "benchmark.file"):name("bench.file")

local function db_lua_probe(req)
    local ok, row_or_error = pcall(function()
        return RustDB:query_one("SELECT '1' AS value", {})
    end)
    local driver = (Config.database and Config.database.driver) or "sqlite"
    local error_text = ok and nil or tostring(row_or_error)

    if not ok then
        local setup_hint = "Set DATABASE_URL=storage/db.sqlite in .env and restart the app."
        return status(503):json({
            ok = false,
            layer = "db",
            driver = driver,
            error = error_text,
            setup = setup_hint,
        })
    end

    return json({
        ok = true,
        layer = "db",
        source = "lua",
        driver = driver,
        value = row_or_error and row_or_error.value or nil,
    })
end

route:get("/bench/db", db_lua_probe, "benchmark.db"):name("bench.db")
route:get("/db-lua", db_lua_probe, "benchmark.db.lua"):name("db-lua")

local helper_pages = {
    {
        path = "/helpers/arr",
        name = "helpers.arr",
        title = "Arr",
        badge = "Array helpers",
        summary = "Work with Lua arrays without writing noisy loops.",
        description = "Use Arr for small, predictable array transforms and lookups.",
        code = [[
local wrapped = Arr:wrap("Bolt")
local first = Arr:first({ "Bolt", "Rust" })
local names = Arr:pluck({
    { name = "Ada" },
    { name = "Grace" },
}, "name")
        ]],
        results = function()
            local wrapped = Arr:wrap("Bolt")
            local names = Arr:pluck({
                { name = "Ada" },
                { name = "Grace" },
            }, "name")

            return {
                { label = "Wrapped", value = table.concat(wrapped, ", ") },
                { label = "First", value = Arr:first({ "Bolt", "Rust" }) },
                { label = "Last", value = Arr:last({ "Bolt", "Rust" }) },
                { label = "Plucked", value = table.concat(names, ", ") },
            }
        end,
        note = "Arr keeps list operations small and explicit.",
        source = "helpers.arr",
    },
    {
        path = "/helpers/str",
        name = "helpers.str",
        title = "Str",
        badge = "String helpers",
        summary = "Normalize, trim, slice, and format text safely.",
        description = "Use Str when you want concise string transforms in Lua.",
        code = [[
local lowered = Str:lower("Bolt Framework")
local slug = Str:slug("Bolt Framework")
local limited = Str:limit("blazing fast runtime", 12)
        ]],
        results = function()
            return {
                { label = "Lower", value = Str:lower("Bolt Framework") },
                { label = "Slug", value = Str:slug("Bolt Framework") },
                { label = "Limit", value = Str:limit("blazing fast runtime", 12) },
                { label = "Snake", value = Str:snake("Bolt Framework") },
            }
        end,
        note = "Str is useful when building labels, slugs, and user-facing text.",
        source = "helpers.str",
    },
    {
        path = "/helpers/collection",
        name = "helpers.collection",
        title = "Collection",
        badge = "Collection helpers",
        summary = "Chain simple transformations over a list.",
        description = "Use Collection for fluent map/filter style data shaping.",
        code = [[
local items = Collection:from({ 1, 2, 3, 4 })
    :map(function(value)
        return value * 2
    end)
    :filter(function(value)
        return value >= 4
    end)
        ]],
        results = function()
            local values = Collection:from({ 1, 2, 3, 4 })
                :map(function(value)
                    return value * 2
                end)
                :filter(function(value)
                    return value >= 4
                end)

            return {
                { label = "Count", value = tostring(values:count()) },
                { label = "First", value = tostring(values:first()) },
                { label = "Last", value = tostring(values:last()) },
                { label = "All", value = table.concat(values:all(), ", ") },
            }
        end,
        note = "Collections are useful when you want a fluent data pipeline.",
        source = "helpers.collection",
    },
    {
        path = "/helpers/security",
        name = "helpers.security",
        title = "Security",
        badge = "Hash helpers",
        summary = "Hash, sign, and verify values with a small API.",
        description = "Use Security for token generation and simple integrity checks.",
        code = [[
local hash = Security:hash("bolt")
local signed = Security:sign("bolt", "secret")
local ok = Security:verify_signed("bolt", "secret", signed)
        ]],
        results = function()
            local hash = Security:hash("bolt")
            local signed = Security:sign("bolt", "secret")
            return {
                { label = "Hash", value = string.sub(hash, 1, 16) .. "..." },
                { label = "Verified", value = tostring(Security:verify("bolt", hash)) },
                { label = "Signed", value = string.sub(signed, 1, 16) .. "..." },
                { label = "Signature ok", value = tostring(Security:verify_signed("bolt", "secret", signed)) },
            }
        end,
        note = "Security helpers are deterministic for the same input and secret.",
        source = "helpers.security",
    },
    {
        path = "/helpers/url",
        name = "helpers.url",
        title = "Url",
        badge = "URL helpers",
        summary = "Build query strings and normalize links.",
        description = "Use Url to join paths and safely compose query parameters.",
        code = [[
local joined = Url:join("https://bolt.dev", "/docs")
local next_url = Url:with_query(joined, {
    page = 2,
    sort = "recent",
})
        ]],
        results = function()
            local joined = Url:join("https://bolt.dev", "/docs")
            return {
                { label = "Join", value = joined },
                { label = "Query", value = Url:with_query(joined, { page = 2, sort = "recent" }) },
                { label = "Encode", value = Url:encode("Bolt Framework") },
                { label = "Decode", value = Url:decode("Bolt%20Framework") },
            }
        end,
        note = "Url keeps route and query building consistent across the app.",
        source = "helpers.url",
    },
    {
        path = "/helpers/number",
        name = "helpers.number",
        title = "Number",
        badge = "Number helpers",
        summary = "Clamp, round, and format numbers for display.",
        description = "Use Number for currency, percentages, ordinals, and general formatting.",
        code = [[
local currency = Number:currency(1234.5, "$", 2)
local percent = Number:percentage(0.725, 1)
local ordinal = Number:ordinal(42)
        ]],
        results = function()
            return {
                { label = "Clamp", value = tostring(Number:clamp(18, 1, 10)) },
                { label = "Round", value = tostring(Number:round(12.345, 2)) },
                { label = "Currency", value = Number:currency(1234.5, "$", 2) },
                { label = "Percentage", value = Number:percentage(0.725, 1) },
                { label = "Ordinal", value = Number:ordinal(42) },
            }
        end,
        note = "Number keeps presentation logic out of templates.",
        source = "helpers.number",
    },
    {
        path = "/helpers/date",
        name = "helpers.date",
        title = "Date",
        badge = "Date helpers",
        summary = "Parse and format dates without pulling in app code.",
        description = "Use Date for simple parsing, formatting, and offsetting.",
        code = [[
local parsed = Date:parse("2024-01-02")
local formatted = Date:format(parsed)
local next_week = Date:add_days("2024-01-02", 7)
        ]],
        results = function()
            local parsed = Date:parse("2024-01-02")
            return {
                { label = "Now", value = Date:now() },
                { label = "Today", value = Date:today() },
                { label = "Parsed", value = Date:format(parsed) },
                { label = "Plus 7 days", value = Date:add_days("2024-01-02", 7) },
            }
        end,
        note = "Date accepts RFC3339, YYYY-MM-DD, and common datetime formats.",
        source = "helpers.date",
    },
    {
        path = "/helpers/validation",
        name = "helpers.validation",
        title = "Validation",
        badge = "Validation helpers",
        summary = "Validate Lua tables with small, readable rules.",
        description = "Use Validation when you want the same rule engine behind validate() and req:validate().",
        code = [[
local ok = Validation:validate({
    name = "Ada",
}, {
    name = "required|string|min:3",
    email = "required|email",
})
        ]],
        results = function()
            local passed = Validation:validate({
                name = "Ada",
                email = "ada@example.test",
            }, {
                name = "required|string|min:3",
                email = "required|email",
            })

            local failed = Validation:validate({
                name = "Al",
            }, {
                name = "required|string|min:3",
                email = "required|email",
            })

            return {
                { label = "Passes", value = tostring(passed.ok) },
                { label = "Fails", value = tostring(failed.ok) },
                { label = "Name error", value = failed.errors.name or "none" },
                { label = "Email error", value = failed.errors.email or "none" },
            }
        end,
        note = "Validation returns a compact ok/errors structure for controllers.",
        source = "helpers.validation",
    },
    {
        path = "/helpers/finder",
        name = "helpers.finder",
        title = "Finder",
        badge = "Finder helpers",
        summary = "Discover files and directories relative to the app root.",
        description = "Use Finder when you need path discovery without manual recursion.",
        code = [=[
local files = Finder:files("resources/views", [[\.html$]])
local exists = Finder:exists("routes/web.lua")
        ]=],
        results = function()
            local files = Finder:files("resources/views", [[\.html$]])
            local dirs = Finder:dirs("resources", nil)
            return {
                { label = "Files", value = tostring(#files) },
                { label = "First file", value = files[1] or "none" },
                { label = "Dirs", value = tostring(#dirs) },
                { label = "Routes exist", value = tostring(Finder:exists("routes/web.lua")) },
            }
        end,
        note = "Finder always resolves paths relative to the app root.",
        source = "helpers.finder",
    },
    {
        path = "/helpers/http",
        name = "helpers.http",
        title = "Http",
        badge = "HTTP client",
        summary = "Make outgoing HTTP requests from Lua.",
        description = "Use Http for simple internal calls and service requests over HTTP or HTTPS.",
        code = [[
local response = Http:get("http://127.0.0.1:3000/api/ping")
local body = response.body
        ]],
        results = function()
            return {
                { label = "Status", value = "click Run request to execute" },
                { label = "OK", value = "the page stays responsive" },
                { label = "Content-Type", value = "application/json" },
                { label = "Body", value = '{"message":"bolt"}' },
            }
        end,
        note = "The client supports both http:// and https:// URLs. Add a timeout when calling slow endpoints.",
        source = "helpers.http",
        action_href = "/helpers/http/run",
        action_label = "Run request",
    },
}

for _, page in ipairs(helper_pages) do
    local spec = page
    route:get(spec.path, function(req)
        return helper_page(req, spec)
    end, spec.source):middleware({ "stamp" }):name(spec.name)
end

route:post("/helpers/http/run", function(req)
    local response = Http:get("https://example.com", {
        timeout = 3000,
    })

    local http_spec = helper_pages[#helper_pages]
    return helper_page(req, http_spec, {
        results = {
            { label = "Status", value = tostring(response.status) },
            { label = "OK", value = tostring(response.ok) },
            { label = "Content-Type", value = response.headers["content-type"] or response.headers["Content-Type"] or "unknown" },
            { label = "Body", value = response.body:sub(1, 240) },
        },
        action_href = "/helpers/http/run",
        action_label = "Run request",
    })
end, "helpers.http.run"):middleware({ "stamp" })
