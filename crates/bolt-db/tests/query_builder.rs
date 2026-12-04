use bolt_core::DatabaseDriver;
use bolt_db::{compile_delete, compile_insert, compile_select, compile_update, QuerySpec};
use serde_json::json;

#[test]
fn compiles_select_for_sqlite_with_bind_parameters() {
    let spec = QuerySpec::new("users")
        .select(["id", "name", "email"])
        .where_eq("status", json!("active"))
        .where_in("role", vec![json!("admin"), json!("editor")])
        .order_by("id", "desc")
        .limit(10)
        .offset(20);

    let compiled = compile_select(DatabaseDriver::Sqlite, &spec).expect("compile select");

    assert_eq!(
        compiled.sql,
        r#"SELECT "id", "name", "email" FROM "users" WHERE "status" = ? AND "role" IN (?, ?) ORDER BY "id" DESC LIMIT ? OFFSET ?"#,
    );
    assert_eq!(
        compiled.params,
        vec![
            json!("active"),
            json!("admin"),
            json!("editor"),
            json!(10),
            json!(20),
        ]
    );
}

#[test]
fn compiles_insert_for_postgres_with_returning_id() {
    let compiled = compile_insert(
        DatabaseDriver::Postgres,
        "users",
        serde_json::json!({
            "name": "Ada",
            "email": "ada@example.test"
        }),
    )
    .expect("compile insert");

    assert_eq!(
        compiled.sql,
        r#"INSERT INTO "users" ("email", "name") VALUES ($1, $2)"#,
    );
    assert_eq!(
        compiled.params,
        vec![json!("ada@example.test"), json!("Ada")]
    );
}

#[test]
fn compiles_update_for_mysql_with_where_clause() {
    let spec = QuerySpec::new("users").where_eq("id", json!(7));
    let compiled = compile_update(
        DatabaseDriver::Mysql,
        &spec,
        serde_json::json!({"name": "Grace"}),
    )
    .expect("compile update");

    assert_eq!(
        compiled.sql,
        r#"UPDATE `users` SET `name` = ? WHERE `id` = ?"#,
    );
    assert_eq!(compiled.params, vec![json!("Grace"), json!(7)]);
}

#[test]
fn compiles_delete_for_mariadb_alias() {
    let spec = QuerySpec::new("users").where_eq("id", json!(3));
    let compiled = compile_delete(DatabaseDriver::Mysql, &spec).expect("compile delete");

    assert_eq!(compiled.sql, r#"DELETE FROM `users` WHERE `id` = ?"#);
    assert_eq!(compiled.params, vec![json!(3)]);
}
