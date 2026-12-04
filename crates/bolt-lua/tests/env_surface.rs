use bolt_lua::{LuaRuntime, RouteRegistry};
use std::path::PathBuf;
use std::sync::Arc;

fn test_runtime() -> LuaRuntime {
    let root = std::env::temp_dir().join("bolt-lua-env-surface");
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

#[test]
fn env_global_reads_process_environment() {
    std::env::set_var("BOLT_TEST_ENV_VALUE", "hello from env");
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let value: String = lua
        .load(
            r#"
            return Env:get("BOLT_TEST_ENV_VALUE")
        "#,
        )
        .eval()
        .expect("evaluate env lookup");

    assert_eq!(value, "hello from env");
}

#[test]
fn env_alias_reads_process_environment() {
    std::env::set_var("BOLT_TEST_ENV_VALUE", "hello from env");
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");
    let value: String = lua
        .load(
            r#"
            return env:get("BOLT_TEST_ENV_VALUE")
        "#,
        )
        .eval()
        .expect("evaluate env lookup");

    assert_eq!(value, "hello from env");
}
