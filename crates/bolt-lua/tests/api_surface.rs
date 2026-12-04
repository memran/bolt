use bolt_core::{AppConfig, BoltMetrics};
use bolt_db::DbPool;
use bolt_lua::{LuaRuntime, RouteRegistry};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn test_runtime() -> LuaRuntime {
    let root = std::env::temp_dir().join("bolt-lua-api-surface");
    let views = root.join("views");
    std::fs::create_dir_all(&views).expect("create temp views dir");
    std::fs::write(
        views.join("sample.html"),
        r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
    )
    .expect("write template");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None).expect("create runtime")
}

fn unique_temp_root(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time went backwards")
        .as_nanos();
    std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
}

fn sqlite_db_pool(root: &std::path::Path) -> Arc<DbPool> {
    let db_path = root.join("bolt.db");
    let env_key = format!(
        "BOLT_TEST_DB_URL_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos()
    );
    let url = format!("sqlite://{}?mode=rwc", db_path.to_string_lossy());
    std::env::set_var(&env_key, url);

    std::fs::write(
        root.join("bolt.toml"),
        format!(
            r#"
[app]
name = "demo"

[database]
driver = "sqlite"
url_env = "{env_key}"
"#
        ),
    )
    .expect("write config");

    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let cfg = AppConfig::load_from_path(&root.join("bolt.toml")).expect("load config");
            DbPool::connect(&cfg).await.expect("connect sqlite db")
        })
}

#[test]
fn registers_canonical_globals_and_aliases() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let globals = lua.globals();

    assert!(matches!(
        globals.get::<mlua::Value>("Route"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("route"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("DB"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("db"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Cache"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("cache"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("View"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("view"),
        Ok(mlua::Value::Function(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Response"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("response"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Storage"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("storage"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Public"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("public"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("File"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("file"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Path"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("path"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("not_found"),
        Ok(mlua::Value::Function(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Session"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("session"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("Auth"),
        Ok(mlua::Value::Table(_))
    ));
    assert!(matches!(
        globals.get::<mlua::Value>("auth"),
        Ok(mlua::Value::Table(_))
    ));
}

#[test]
fn utility_facades_expose_laravel_style_helpers() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let port = listener.local_addr().expect("listener addr").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        let mut request = Vec::new();
        let mut buf = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = std::io::Read::read(&mut stream, &mut buf).expect("read request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buf[..read]);
        }
        std::io::Write::write_all(
            &mut stream,
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok",
        )
        .expect("write response");
        std::io::Write::flush(&mut stream).expect("flush response");
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });

    let script = format!(
        r#"
        local http = Http:get("http://127.0.0.1:{port}/ping", {{ allow_private = true }})
        local date = Date:parse("2024-01-02")
        local validation = Validation:validate({{ name = "Ada" }}, {{ name = "required|string" }})

        return {{
            arr_first = Arr:first({{ "a", "b" }}),
            str_slug = Str:slug("Hello Bolt"),
            collection_count = Collection:from({{ 1, 2, 3 }}):count(),
            security_ok = Security:verify("bolt", Security:hash("bolt")),
            url_query = Url:with_query("https://example.test/path", {{ page = 2 }}),
            number_currency = Number:currency(12.5, "$", 2),
            date_value = Date:format(date),
            validation_ok = validation.ok,
            finder_exists = Finder:exists("views"),
            http_body = http.body,
        }}
    "#
    );

    let result: mlua::Table = lua.load(&script).eval().expect("evaluate utility facades");
    server.join().expect("join test server");

    assert_eq!(result.get::<String>("arr_first").expect("arr first"), "a");
    assert_eq!(
        result.get::<String>("str_slug").expect("slug"),
        "hello-bolt"
    );
    assert_eq!(
        result
            .get::<i64>("collection_count")
            .expect("collection count"),
        3
    );
    assert!(result.get::<bool>("security_ok").expect("security"));
    assert_eq!(
        result.get::<String>("url_query").expect("url query"),
        "https://example.test/path?page=2"
    );
    assert_eq!(
        result.get::<String>("number_currency").expect("currency"),
        "$12.50"
    );
    assert_eq!(
        result.get::<String>("date_value").expect("date value"),
        "2024-01-02 00:00:00"
    );
    assert!(result.get::<bool>("validation_ok").expect("validation"));
    assert!(result.get::<bool>("finder_exists").expect("finder"));
    assert_eq!(result.get::<String>("http_body").expect("http"), "ok");
}

#[test]
fn views_can_register_custom_filters_from_lua() {
    let root = unique_temp_root("bolt-lua-view-filter");
    let app = root.join("app");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("app.lua"),
        r#"
        View:filter("shout", function(value)
            return string.upper(tostring(value or ""))
        end)
        View:filter("prefix", function(value, args)
            local prefix = "Bolt: "
            if args and args.prefix ~= nil then
                prefix = tostring(args.prefix)
            end
            return prefix .. tostring(value or "")
        end)
        View:register_function("headline_banner", function(args)
            local prefix = "Bolt: "
            local text = ""
            if args then
                if args.prefix ~= nil then
                    prefix = tostring(args.prefix)
                end
                if args.text ~= nil then
                    text = tostring(args.text)
                end
            end
            return prefix .. string.upper(text)
        end)
        return {}
    "#,
    )
    .expect("write app entry");
    std::fs::write(
        views.join("sample.html"),
        r#"
        {{ data.title | shout }}
        {{ data.title | prefix(prefix="Bolt: ") }}
        {{ headline_banner(text="bolt", prefix="Bolt: ") }}
    "#,
    )
    .expect("write template");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let rendered: String = runtime
        .with_lua(|lua| {
            let rendered: String = lua
                .load(
                    r#"
                    return View:render("sample.html", { title = "bolt" }).body
                "#,
                )
                .eval()?;
            Ok(rendered)
        })
        .expect("render template");

    let normalized = rendered
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    assert_eq!(normalized, "BOLT\nBolt: bolt\nBolt: BOLT");
}

#[test]
fn storage_and_path_helpers_round_trip_files() {
    let root = unique_temp_root("bolt-lua-storage-surface");
    let app = root.join("app");
    let views = root.join("views");
    let public = root.join("public");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::create_dir_all(&public).expect("create public dir");
    std::fs::write(app.join("app.lua"), r#"return {}"#).expect("write app entry");
    std::fs::write(
        views.join("sample.html"),
        r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
    )
    .expect("write template");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let lua = runtime.lua.lock().expect("lua lock");
    let joined: String = lua
        .load(r#"return Path:join("uploads", "avatar.bin")"#)
        .eval()
        .expect("join path");
    assert!(joined.ends_with("uploads/avatar.bin") || joined.ends_with("uploads\\avatar.bin"));

    let stored: String = lua
        .load(
            r#"
            Storage:ensure_dir("uploads")
            return Storage:put(Path:join("uploads", "avatar.bin"), "hello")
        "#,
        )
        .eval()
        .expect("store file");
    assert!(stored.ends_with("uploads/avatar.bin") || stored.ends_with("uploads\\avatar.bin"));

    let body: String = lua
        .load(r#"return Storage:get("uploads/avatar.bin")"#)
        .eval()
        .expect("read file");
    assert_eq!(body, "hello");

    assert!(root
        .join("storage")
        .join("uploads")
        .join("avatar.bin")
        .exists());

    let public_written: String = lua
        .load(
            r#"
            return Public:put(Path:join("uploads", "asset.txt"), "world")
        "#,
        )
        .eval()
        .expect("write public file");
    assert!(
        public_written.ends_with("uploads/asset.txt")
            || public_written.ends_with("uploads\\asset.txt")
    );

    let public_body: String = lua
        .load(r#"return Public:get("uploads/asset.txt")"#)
        .eval()
        .expect("read public file");
    assert_eq!(public_body, "world");
    assert!(root
        .join("public")
        .join("uploads")
        .join("asset.txt")
        .exists());

    let file_written: String = lua
        .load(
            r#"
            File:ensure_dir("tmp")
            return File:put(Path:join("tmp", "note.txt"), "hello file")
        "#,
        )
        .eval()
        .expect("write app-root file");
    assert!(file_written.ends_with("tmp/note.txt") || file_written.ends_with("tmp\\note.txt"));

    let file_body: String = lua
        .load(r#"return File:get("tmp/note.txt")"#)
        .eval()
        .expect("read app-root file");
    assert_eq!(file_body, "hello file");

    let file_size: u64 = lua
        .load(r#"return File:size("tmp/note.txt")"#)
        .eval()
        .expect("file size");
    assert_eq!(file_size, 10);

    let file_mime: String = lua
        .load(r#"return File:mime_type("tmp/note.txt")"#)
        .eval()
        .expect("file mime type");
    assert_eq!(file_mime, "text/plain");

    let file_modified: String = lua
        .load(r#"return File:last_modified("tmp/note.txt")"#)
        .eval()
        .expect("file last modified");
    assert!(!file_modified.is_empty());
    assert!(file_modified.contains('T'));

    let copied_path: String = lua
        .load(r#"return File:copy("tmp/note.txt", "tmp/note-copy.txt")"#)
        .eval()
        .expect("copy app-root file");
    assert!(
        copied_path.ends_with("tmp/note-copy.txt") || copied_path.ends_with("tmp\\note-copy.txt")
    );
    assert_eq!(
        lua.load(r#"return File:get("tmp/note-copy.txt")"#)
            .eval::<String>()
            .expect("read copied file"),
        "hello file"
    );

    let moved_path: String = lua
        .load(r#"return File:move("tmp/note-copy.txt", "tmp/moved/note.txt")"#)
        .eval()
        .expect("move app-root file");
    assert!(
        moved_path.ends_with("tmp/moved/note.txt") || moved_path.ends_with("tmp\\moved\\note.txt")
    );
    assert!(!root.join("tmp").join("note-copy.txt").exists());
    assert_eq!(
        lua.load(r#"return File:get("tmp/moved/note.txt")"#)
            .eval::<String>()
            .expect("read moved file"),
        "hello file"
    );

    let file_deleted: bool = lua
        .load(r#"return File:delete("tmp/note.txt")"#)
        .eval()
        .expect("delete app-root file");
    assert!(file_deleted);
    assert!(lua
        .load(r#"return File:delete("tmp/moved")"#)
        .eval::<bool>()
        .expect("delete moved dir"));
    assert!(!root.join("tmp").join("note.txt").exists());
}

#[test]
fn response_status_chain_returns_statused_response() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let value: mlua::Value = lua
        .load(
            r#"
            return status(404):json({ error = "missing" })
        "#,
        )
        .eval()
        .expect("evaluate response");

    let table = match value {
        mlua::Value::Table(table) => table,
        other => panic!("expected table, got {other:?}"),
    };

    assert_eq!(table.get::<String>("bolt_kind").expect("kind"), "json");
    assert_eq!(table.get::<u16>("bolt_status").expect("status"), 404);
}

#[test]
fn session_and_auth_globals_support_basic_lifecycle() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let config: mlua::Table = lua.globals().get("Config").expect("config");
    let auth_config = lua.create_table().expect("auth config");
    auth_config
        .set(
            "user_lookup",
            lua.create_function(|lua, user_id: mlua::Value| {
                let user = lua.create_table()?;
                user.set("id", user_id)?;
                user.set("name", "Ada")?;
                Ok(user)
            })
            .expect("lookup hook"),
        )
        .expect("set lookup hook");
    config
        .set("auth", auth_config)
        .expect("install auth config");

    let session = lua.create_table().expect("session table");
    session.set("id", "session-1").expect("session id");
    session.set("dirty", false).expect("dirty flag");
    session
        .set("data", lua.create_table().expect("session data"))
        .expect("session data");
    lua.globals()
        .set("_bolt_session", session)
        .expect("install session state");

    let result: mlua::Table = lua
        .load(
            r#"
            Session:set("theme", "dark")
            Session:set("prefs", { nested = { mode = "dark" } })
            local snapshot = Session:all()
            local user = { id = 7, name = "Ada" }
            Auth:login(user)

            local prefs = Session:get("prefs")
            prefs.nested.mode = "light"

            local check_before = Auth:check() == true
            local looked_up = Auth:user()
            local user_lookup = looked_up ~= nil and looked_up.name == "Ada" and looked_up.id == 7
            looked_up.name = "Mallory"
            local second_lookup = Auth:user()
            local user_lookup_detached = second_lookup ~= nil and second_lookup.name == "Ada"
            local session_get = Session:get("theme") == "dark"
            local session_all = snapshot.theme == "dark"
            local session_all_nested = snapshot.prefs.nested.mode == "dark"
            local session_isolated = Session:get("prefs").nested.mode == "dark"
            local auth_hidden = Session:all().__bolt_auth == nil and Session:get("__bolt_auth") == nil
            Session:forget("theme")
            local theme_after_forget = Session:get("theme") == nil
            Auth:logout()

            return {
                check_before = check_before,
                user_lookup = user_lookup,
                user_lookup_detached = user_lookup_detached,
                session_get = session_get,
                session_all = session_all,
                session_all_nested = session_all_nested,
                session_isolated = session_isolated,
                auth_hidden = auth_hidden,
                theme_after_forget = theme_after_forget,
                theme_cleared = Session:get("theme") == nil,
                auth_cleared = Auth:check() == false,
                auth_user_cleared = Auth:user() == nil,
            }
        "#,
        )
        .eval::<mlua::Table>()
        .expect("evaluate session auth lifecycle");

    let checks = [
        "check_before",
        "user_lookup",
        "user_lookup_detached",
        "session_get",
        "session_all",
        "session_all_nested",
        "session_isolated",
        "auth_hidden",
        "theme_cleared",
        "auth_cleared",
        "auth_user_cleared",
    ];
    for check in checks {
        assert!(
            result.get::<bool>(check).expect(check),
            "failed check: {check}"
        );
    }

    let session: mlua::Table = lua.globals().get("_bolt_session").expect("session");
    assert!(session.get::<bool>("dirty").expect("dirty flag"));
}

#[test]
fn session_and_auth_mutators_flip_dirty_flag_individually() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let session = lua.create_table().expect("session table");
    session.set("id", "session-2").expect("session id");
    session.set("dirty", false).expect("dirty flag");
    session
        .set("data", lua.create_table().expect("session data"))
        .expect("session data");
    lua.globals()
        .set("_bolt_session", session)
        .expect("install session state");

    let ok = lua
        .load(
            r#"
            local session = _bolt_session

            session.dirty = false
            Session:set("theme", "dark")
            local after_set = session.dirty == true

            session.dirty = false
            Session:forget("theme")
            local after_forget = session.dirty == true

            session.dirty = false
            Auth:login({ id = 42 })
            local after_login = session.dirty == true

            session.dirty = false
            Auth:logout()
            local after_logout = session.dirty == true

            return after_set and after_forget and after_login and after_logout
        "#,
        )
        .eval::<bool>()
        .expect("evaluate dirty lifecycle");

    assert!(ok);
}

#[test]
fn session_and_auth_reads_do_not_flip_dirty_flag() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let session = lua.create_table().expect("session table");
    session.set("id", "session-4").expect("session id");
    session.set("dirty", false).expect("dirty flag");
    let data = lua.create_table().expect("session data");
    data.set("theme", "dark").expect("theme");
    session.set("data", data).expect("session data");
    lua.globals()
        .set("_bolt_session", session)
        .expect("install session state");

    let ok = lua
        .load(
            r#"
            local session = _bolt_session

            session.dirty = false
            local after_get = Session:get("theme") == "dark" and session.dirty == false

            session.dirty = false
            local snapshot = Session:all()
            local after_all = snapshot.theme == "dark" and session.dirty == false

            session.dirty = false
            local after_check = Auth:check() == false and session.dirty == false

            session.dirty = false
            local after_user = Auth:user() == nil and session.dirty == false

            return after_get and after_all and after_check and after_user
        "#,
        )
        .eval::<bool>()
        .expect("evaluate read lifecycle");

    assert!(ok);
}

#[test]
fn auth_user_defaults_to_nil_without_lookup_hook() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let session = lua.create_table().expect("session table");
    session.set("id", "session-3").expect("session id");
    session.set("dirty", false).expect("dirty flag");
    session
        .set("data", lua.create_table().expect("session data"))
        .expect("session data");
    lua.globals()
        .set("_bolt_session", session)
        .expect("install session state");

    let ok = lua
        .load(
            r#"
            Auth:login({ id = 7, name = "Ada" })
            return Auth:check() == true and Auth:user() == nil
        "#,
        )
        .eval::<bool>()
        .expect("evaluate auth fallback");

    assert!(ok);
}

#[test]
fn setup_paths_resolves_app_namespace_and_routes_namespace() {
    let root = std::env::temp_dir().join("bolt-lua-paths");
    let app = root.join("app/controllers");
    let routes = root.join("routes");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&routes).expect("create routes dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("sample.lua"),
        r#"
        local Sample = {}
        function Sample.value()
            return 42
        end
        return Sample
    "#,
    )
    .expect("write app module");
    std::fs::write(
        routes.join("sample.lua"),
        r#"
        return { value = 7 }
    "#,
    )
    .expect("write route module");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");

    let lua = runtime.lua.lock().expect("lua lock");
    let app_module: mlua::Table = lua
        .load(r#"return require("app.controllers.sample")"#)
        .eval()
        .expect("require app module");
    let app_value_fn: mlua::Function = app_module.get("value").expect("app value function");
    let app_value: i32 = app_value_fn.call(()).expect("call app value");
    assert_eq!(app_value, 42);

    let route_module: mlua::Table = lua
        .load(r#"return require("routes.sample")"#)
        .eval()
        .expect("require route module");
    assert_eq!(route_module.get::<i32>("value").expect("route value"), 7);
}

#[test]
fn route_builder_supports_middleware_chaining_and_names() {
    let root = std::env::temp_dir().join("bolt-lua-route-builder");
    let app = root.join("app");
    let routes = root.join("routes");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&routes).expect("create routes dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("app.lua"),
        r#"
        middleware(function(req, next)
            req.trace = (req.trace or "") .. "g"
            return next(req)
        end)

        Route:get("/hello", function(req)
            req.trace = req.trace .. "h"
            return text(req.trace)
        end):middleware(function(req, next)
            req.trace = req.trace .. "r"
            return next(req)
        end):name("hello")
    "#,
    )
    .expect("write app entry");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let routes = runtime.routes.list();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].name.as_deref(), Some("hello"));
    assert_eq!(routes[0].middleware_count, 1);

    let (handler_idx, _) = runtime
        .routes
        .match_route(bolt_lua::RouteMethod::Get, "/hello")
        .expect("match route");

    let lua = runtime.lua.lock().expect("lua lock");
    let req = lua.create_table().expect("request table");
    req.set("trace", "").expect("trace");
    let metrics = BoltMetrics::new();
    let value = bolt_lua::run_handler_chain(&lua, mlua::Value::Table(req), handler_idx, metrics)
        .expect("run handler chain");

    let table = match value {
        mlua::Value::Table(table) => table,
        other => panic!("expected table, got {other:?}"),
    };
    assert_eq!(table.get::<String>("bolt_kind").expect("kind"), "text");
    assert_eq!(table.get::<String>("body").expect("body"), "grh");
}

#[test]
fn route_builder_resolves_named_middleware() {
    let root = std::env::temp_dir().join("bolt-lua-named-middleware");
    let app = root.join("app");
    let routes = root.join("routes");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&routes).expect("create routes dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("app.lua"),
        r#"
        middleware("auth", function(req, next)
            req.trace = (req.trace or "") .. "a"
            return next(req)
        end)

        Route:get("/secure", function(req)
            req.trace = req.trace .. "h"
            return text(req.trace)
        end):middleware({"auth"})
    "#,
    )
    .expect("write app entry");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let routes = runtime.routes.list();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].middleware_count, 1);

    let (handler_idx, _) = runtime
        .routes
        .match_route(bolt_lua::RouteMethod::Get, "/secure")
        .expect("match route");

    let lua = runtime.lua.lock().expect("lua lock");
    let req = lua.create_table().expect("request table");
    req.set("trace", "").expect("trace");
    let metrics = BoltMetrics::new();
    let value = bolt_lua::run_handler_chain(&lua, mlua::Value::Table(req), handler_idx, metrics)
        .expect("run handler chain");

    let table = match value {
        mlua::Value::Table(table) => table,
        other => panic!("expected table, got {other:?}"),
    };
    assert_eq!(table.get::<String>("body").expect("body"), "ah");
}

#[test]
fn app_boot_auto_loads_middleware_modules_from_app_folder() {
    let root = std::env::temp_dir().join("bolt-lua-auto-middleware");
    let app = root.join("app");
    let middleware = app.join("middleware");
    let routes = root.join("routes");
    let views = root.join("views");
    std::fs::create_dir_all(&middleware).expect("create middleware dir");
    std::fs::create_dir_all(&routes).expect("create routes dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("app.lua"),
        r#"
        require("routes.web")
    "#,
    )
    .expect("write app entry");
    std::fs::write(
        middleware.join("stamp.lua"),
        r#"
        return function(req, next)
            req.trace = (req.trace or "") .. "m"
            return next(req)
        end
    "#,
    )
    .expect("write middleware module");
    std::fs::write(
        routes.join("web.lua"),
        r#"
        Route:get("/hello", function(req)
            req.trace = req.trace .. "h"
            return text(req.trace)
        end, "hello.index"):middleware({ "stamp" })
    "#,
    )
    .expect("write route module");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let (handler_idx, _) = runtime
        .routes
        .match_route(bolt_lua::RouteMethod::Get, "/hello")
        .expect("match route");
    let lua = runtime.lua.lock().expect("lua lock");
    let req = lua.create_table().expect("request table");
    req.set("trace", "").expect("trace");
    let metrics = BoltMetrics::new();
    let value = bolt_lua::run_handler_chain(&lua, mlua::Value::Table(req), handler_idx, metrics)
        .expect("run handler chain");
    let table = match value {
        mlua::Value::Table(table) => table,
        other => panic!("expected table, got {other:?}"),
    };
    assert_eq!(table.get::<String>("body").expect("body"), "mh");
}

#[test]
fn app_boot_matches_dynamic_hello_route_parameters() {
    let root = std::env::temp_dir().join("bolt-lua-dynamic-hello");
    let app = root.join("app");
    let routes = root.join("routes");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&routes).expect("create routes dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        app.join("app.lua"),
        r#"
        require("routes.web")
    "#,
    )
    .expect("write app entry");
    std::fs::write(
        routes.join("web.lua"),
        r#"
        Route:get("/hello/:name", function(req)
            return text("hello " .. req.params.name)
        end, "hello.show")
    "#,
    )
    .expect("write route module");

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let (handler_idx, params) = runtime
        .routes
        .match_route(bolt_lua::RouteMethod::Get, "/hello/emran")
        .expect("match route");
    assert_eq!(params.get("name").map(String::as_str), Some("emran"));

    let lua = runtime.lua.lock().expect("lua lock");
    let req = lua.create_table().expect("request table");
    let params_tbl = lua.create_table().expect("params table");
    params_tbl.set("name", "emran").expect("set route param");
    req.set("params", params_tbl).expect("set params");
    let metrics = BoltMetrics::new();
    let value = bolt_lua::run_handler_chain(&lua, mlua::Value::Table(req), handler_idx, metrics)
        .expect("run handler chain");
    let table = match value {
        mlua::Value::Table(table) => table,
        other => panic!("expected table, got {other:?}"),
    };
    assert_eq!(table.get::<String>("body").expect("body"), "hello emran");
}

#[test]
fn db_query_builder_executes_against_sqlite() {
    let root = unique_temp_root("bolt-lua-db-builder");
    let app = root.join("app");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(app.join("app.lua"), r#"return {}"#).expect("write app entry");
    std::fs::write(
        views.join("sample.html"),
        r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
    )
    .expect("write template");

    let db = sqlite_db_pool(&root);
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            db.execute_script(
                r#"
                CREATE TABLE users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    email TEXT NOT NULL,
                    status TEXT NOT NULL
                );
                INSERT INTO users (name, email, status) VALUES
                    ('Ada', 'ada@example.test', 'active'),
                    ('Grace', 'grace@example.test', 'active'),
                    ('Linus', 'linus@example.test', 'inactive');
            "#,
            )
            .await
            .expect("seed db");
        });

    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, Some(db))
        .expect("create runtime");
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let lua = runtime.lua.lock().expect("lua lock");
    let rows: mlua::Table = lua
        .load(
            r#"
            return DB:table("users")
                :select({"id", "name", "email"})
                :where("status", "active")
                :order_by("id", "desc")
                :limit(1)
                :get()
        "#,
        )
        .eval()
        .expect("run query builder");
    let first: mlua::Table = rows.get(1).expect("first row");
    assert_eq!(first.get::<String>("name").expect("name"), "Grace");
    assert_eq!(
        first.get::<String>("email").expect("email"),
        "grace@example.test"
    );

    lua.load(
        r#"
        DB:transaction(function(tx)
            tx:table("users"):insert({
                name = "Barbara",
                email = "barbara@example.test",
                status = "active",
            })
        end)
    "#,
    )
    .exec()
    .expect("run transaction");

    let inserted: mlua::Value = lua
        .load(
            r#"
            return DB:table("users")
                :where("email", "barbara@example.test")
                :first()
        "#,
        )
        .eval()
        .expect("query inserted row");
    assert!(matches!(inserted, mlua::Value::Table(_)));
}
