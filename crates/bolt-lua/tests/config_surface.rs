use bolt_lua::{LuaRuntime, RouteRegistry};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION_CONFIG: &str = r#"
return {
    cookie_name = "bolt_session",
    path = "storage/sessions",
    ttl_days = 7,
}
"#;

fn unique_temp_root(prefix: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time went backwards")
        .as_nanos();
    std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
}

fn test_runtime() -> (LuaRuntime, PathBuf) {
    let root = unique_temp_root("bolt-lua-config-surface");
    let app = root.join("app");
    let config = root.join("config");
    let views = root.join("views");
    std::fs::create_dir_all(&app).expect("create app dir");
    std::fs::create_dir_all(&config).expect("create config dir");
    std::fs::create_dir_all(&views).expect("create views dir");
    std::fs::write(
        views.join("sample.html"),
        r#"<!DOCTYPE html><html><body>{{ data.message }}</body></html>"#,
    )
    .expect("write template");
    std::fs::write(app.join("app.lua"), r#"return {}"#).expect("write app entry");
    std::fs::write(
        config.join("app.lua"),
        r#"
        return {
            greeting = Env:get("BOLT_TEST_GREETING", "default greeting"),
        }
    "#,
    )
    .expect("write app config");
    std::fs::write(config.join("session.lua"), SESSION_CONFIG).expect("write session config");
    let view =
        Arc::new(bolt_view::ViewEngine::new(&views, "/assets/").expect("create view engine"));
    let runtime = LuaRuntime::new(PathBuf::from(&root), RouteRegistry::new(), view, None)
        .expect("create runtime");
    (runtime, root)
}

#[test]
fn config_global_is_loaded_from_lua_files() {
    std::env::set_var("BOLT_TEST_GREETING", "hello from config");
    let (runtime, root) = test_runtime();
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let lua = runtime.lua.lock().expect("lua lock");
    let greeting: String = lua
        .load(
            r#"
            return Config.app.greeting
        "#,
        )
        .eval()
        .expect("evaluate config greeting");
    assert_eq!(greeting, "hello from config");
}

#[test]
fn session_config_is_loaded_from_lua_files() {
    let (runtime, root) = test_runtime();
    runtime.setup_paths(&root.join("app")).expect("setup paths");
    runtime
        .load_app(&root.join("app").join("app.lua"))
        .expect("load app");

    let lua = runtime.lua.lock().expect("lua lock");
    assert!(lua
        .load(
            r#"
            return Config.session.cookie_name == "bolt_session"
               and Config.session.path == "storage/sessions"
               and Config.session.ttl_days == 7
        "#,
        )
        .eval::<bool>()
        .expect("evaluate session config"));
}
