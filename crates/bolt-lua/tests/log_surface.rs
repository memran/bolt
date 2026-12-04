use bolt_lua::{LuaRuntime, RouteRegistry};
use std::path::PathBuf;
use std::sync::Arc;

fn test_runtime() -> LuaRuntime {
    let root = std::env::temp_dir().join("bolt-lua-log-surface");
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
fn logger_exposes_uppercase_alias_and_debug_context() {
    let runtime = test_runtime();
    let lua = runtime.lua.lock().expect("lua lock");

    let has_log = lua
        .load(
            r#"
            return Log ~= nil and log ~= nil and Log == log and Log.exception ~= nil
        "#,
        )
        .eval::<bool>()
        .expect("evaluate logger aliases");
    assert!(
        has_log,
        "Log alias should exist, match log, and expose exception"
    );

    lua.load(
        r#"
        Log:debug("logger smoke test", { user = "alice" })
    "#,
    )
    .exec()
    .expect("call debug with context");

    lua.load(
        r#"
        Log:exception("logger exception smoke test", { user = "alice" })
    "#,
    )
    .exec()
    .expect("call exception with context");
}
