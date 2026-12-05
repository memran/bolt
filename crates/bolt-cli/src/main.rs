use anyhow::{Context, Result};
use bolt_core::{AppConfig, DatabaseDriver};
use bolt_db::DbPool;
use bolt_lua::{CacheStore, LuaRuntimePool};
use bolt_view::ViewEngine;
use clap::{Parser, Subcommand};
mod daemon;
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "bolt", version, about = "Bolt — Rust-powered Lua web framework", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new Bolt application skeleton
    New { name: String },
    /// Run the server using the selected profile config
    Run {
        #[arg(long)]
        daemon: bool,
        #[arg(long)]
        profile: Option<String>,
    },
    /// Start the production server in daemon mode
    Start,
    /// Stop the daemon server
    Stop,
    /// Restart the daemon server
    Restart,
    /// Reload the daemon server
    Reload,
    /// Internal foreground server command used by daemon mode
    #[command(hide = true)]
    Serve,
    /// Dev server with filesystem reload (restarts runtime on change)
    Dev,
    /// List registered HTTP routes
    Routes,
    /// Load app Lua and report errors
    Check,
    /// Apply SQL migrations from `migrations/` or `schema.sql`
    Migrate,
    /// Run a custom Lua command from `app/commands/<name>.lua`
    Custom { name: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Commands::Run {
        daemon: false,
        profile: None,
    }) {
        Commands::New { name } => cmd_new(&name)?,
        Commands::Run { daemon, profile } => cmd_run(daemon, profile.as_deref()).await?,
        Commands::Start => cmd_start().await?,
        Commands::Stop => cmd_stop().await?,
        Commands::Restart => cmd_restart().await?,
        Commands::Reload => cmd_reload().await?,
        Commands::Serve => bolt_http::run_from_cwd(false, Some("prod")).await?,
        Commands::Dev => cmd_dev().await?,
        Commands::Routes => cmd_routes().await?,
        Commands::Check => cmd_check().await?,
        Commands::Migrate => cmd_migrate().await?,
        Commands::Custom { name } => cmd_custom(&name).await?,
    }
    Ok(())
}

fn project_root() -> Result<PathBuf> {
    std::env::current_dir().map_err(Into::into)
}

async fn cmd_run(daemon: bool, profile: Option<&str>) -> Result<()> {
    if daemon {
        start_daemon().await
    } else {
        let profile = profile.unwrap_or("prod");
        bolt_http::run_from_cwd(false, Some(profile)).await?;
        Ok(())
    }
}

async fn cmd_start() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("prod"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    let exe = std::env::current_exe().context("current_exe")?;
    daemon::start(&root, &exe).await
}

async fn cmd_stop() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("prod"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    daemon::stop(&root)
}

async fn cmd_restart() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("prod"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    let exe = std::env::current_exe().context("current_exe")?;
    daemon::restart(&root, &exe).await
}

async fn cmd_reload() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("prod"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    let exe = std::env::current_exe().context("current_exe")?;
    daemon::reload(&root, &exe).await
}

async fn start_daemon() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("prod"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    let exe = std::env::current_exe().context("current_exe")?;
    daemon::start(&root, &exe).await
}

fn validate_project_name(name: &str) -> Result<()> {
    let path = Path::new(name);
    if name.is_empty()
        || matches!(name, "." | "..")
        || path.components().count() != 1
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        anyhow::bail!("invalid project name {name:?}; use letters, numbers, '.', '_' or '-'");
    }
    Ok(())
}

fn cmd_new(name: &str) -> Result<()> {
    validate_project_name(name)?;
    let cwd = std::env::current_dir()?;
    let root = cwd.join(name);
    if root.exists() && fs::read_dir(&root)?.next().is_some() {
        anyhow::bail!(
            "target directory is not empty: {}; choose another name",
            root.display()
        );
    }
    scaffold_new_project(&root, name)?;
    println!("Created Bolt app at {}", root.display());
    Ok(())
}

fn scaffold_new_project(root: &Path, name: &str) -> Result<()> {
    validate_project_name(name)?;
    fs::create_dir_all(root.join("app/controllers"))?;
    fs::create_dir_all(root.join("app/services"))?;
    fs::create_dir_all(root.join("app/repositories"))?;
    fs::create_dir_all(root.join("app/middleware"))?;
    fs::create_dir_all(root.join("app/jobs"))?;
    fs::create_dir_all(root.join("app/events"))?;
    fs::create_dir_all(root.join("app/policies"))?;
    fs::create_dir_all(root.join("app/commands"))?;
    fs::create_dir_all(root.join("routes"))?;
    fs::create_dir_all(root.join("resources/views/layouts"))?;
    fs::create_dir_all(root.join("resources/views/users"))?;
    fs::create_dir_all(root.join("resources/views/errors"))?;
    fs::create_dir_all(root.join("public/css"))?;
    fs::create_dir_all(root.join("public/js"))?;
    fs::create_dir_all(root.join("public/images"))?;
    fs::create_dir_all(root.join("config"))?;
    fs::create_dir_all(root.join("storage/logs"))?;
    fs::create_dir_all(root.join("storage/cache"))?;
    fs::create_dir_all(root.join("migrations"))?;
    fs::create_dir_all(root.join("storage"))?;

    fs::write(
        root.join("bolt.toml"),
        format!(
            r#"[app]
name = "{name}"
env = "prod"

[server]
host = "127.0.0.1"
port = 3000
workers = "auto"
trace_http = false
zero_lua_ping = false
metrics = false
trust_proxy = false
trusted_proxy_hops = 1

[lua]
vm_per_worker = true
preload = true
hot_reload = false
max_execution_ms = 50
request_dump = false
pretty_stack = true

[session]
driver = "sqlite"
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = true
http_only = true
same_site = "Lax"

[cache]
driver = "memory"
url_env = "REDIS_URL"
namespace = "bolt:cache"
default_ttl_seconds = 3600

[database]
driver = "sqlite"
url_env = "DATABASE_URL"
pool_size = "auto"

[views]
path = "resources/views"

[logging]
filter = "info"
format = "plain"
file = "storage/logs/bolt.log"
rotate_max_bytes = 10485760
redact = ["password", "token", "secret"]

[static]
prefix = "/assets"
dir = "public"
"#
        ),
    )?;

    fs::write(
        root.join("bolt.dev.toml"),
        format!(
            r#"[app]
name = "{name}"
env = "dev"

[server]
host = "127.0.0.1"
port = 3000
workers = "auto"
trace_http = true
zero_lua_ping = false
metrics = false
trust_proxy = false
trusted_proxy_hops = 1

[lua]
vm_per_worker = true
preload = true
hot_reload = true
max_execution_ms = 50
request_dump = true
pretty_stack = true

[session]
driver = "memory"
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = false
http_only = true
same_site = "Lax"

[cache]
driver = "memory"
url_env = "REDIS_URL"
namespace = "bolt:cache"
default_ttl_seconds = 3600

[database]
driver = "sqlite"
url_env = "DATABASE_URL"
pool_size = "auto"

[views]
path = "resources/views"

[logging]
filter = "debug"
format = "plain"
file = "storage/logs/bolt.log"
rotate_max_bytes = 10485760
redact = ["password", "token", "secret"]

[static]
prefix = "/assets"
dir = "public"
"#
        ),
    )?;

    fs::write(
        root.join("bolt.bench.toml"),
        format!(
            r#"[app]
name = "{name}"
env = "bench"

[server]
host = "127.0.0.1"
port = 3000
workers = "auto"
benchmark = true
trace_http = false
zero_lua_ping = true
metrics = true
trust_proxy = false
trusted_proxy_hops = 1

[lua]
vm_per_worker = true
preload = true
hot_reload = false
max_execution_ms = 50
request_dump = false
pretty_stack = false

[session]
driver = "sqlite"
cookie_name = "bolt_session"
lifetime_minutes = 120
secure = true
http_only = true
same_site = "Lax"

[cache]
driver = "memory"
url_env = "REDIS_URL"
namespace = "bolt:cache"
default_ttl_seconds = 3600

[database]
driver = "sqlite"
url_env = "DATABASE_URL"
pool_size = "auto"

[views]
path = "resources/views"

[logging]
filter = "off"
format = "plain"
file = "storage/logs/bolt.log"
rotate_max_bytes = 10485760
redact = ["password", "token", "secret"]

[static]
prefix = "/assets"
dir = "public"
"#
        ),
    )?;

    fs::write(
        root.join(".env.example"),
        "DATABASE_URL=sqlite://data.db?mode=rwc\n",
    )?;

    fs::write(
        root.join("app/app.lua"),
        r#"require("routes.web")
require("routes.api")

app:serve(3000)
"#,
    )?;

    fs::write(
        root.join("routes/web.lua"),
        r#"local HomeController = require("app.controllers.home_controller")

route:get("/", HomeController.index, "controllers.home_controller.index")
"#,
    )?;

    fs::write(
        root.join("routes/api.lua"),
        r#"return {}
"#,
    )?;

    fs::write(
        root.join("routes/console.lua"),
        r#"return {}
"#,
    )?;

    fs::write(
        root.join("app/controllers/home_controller.lua"),
        r#"local HomeController = {}

function HomeController.index(req)
    return view("home.html", {
        title = "Bolt",
        message = "Welcome to Bolt",
    })
end

return HomeController
"#,
    )?;

    fs::write(
        root.join("resources/views/layouts/base.html"),
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <title>{{ data.title | default(value="Bolt") }}</title>
    <link rel="stylesheet" href="/assets/css/app.css">
</head>
<body>
    {% block content %}{% endblock %}
</body>
</html>
"#,
    )?;

    fs::write(
        root.join("resources/views/home.html"),
        r#"{% extends "layouts/base.html" %}
{% block content %}
<h1>{{ data.title }}</h1>
<p>{{ data.message }}</p>
{% endblock %}
"#,
    )?;

    fs::write(
        root.join("public/css/app.css"),
        r#"body {
    font-family: system-ui, sans-serif;
    max-width: 960px;
    margin: 0 auto;
    padding: 2rem;
}
"#,
    )?;

    fs::write(
        root.join("resources/views/errors/404.html"),
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <title>Not Found</title>
</head>
<body>
    <h1>Page not found</h1>
    <p>The requested route does not exist.</p>
</body>
</html>
"#,
    )?;

    fs::write(
        root.join("config/app.lua"),
        r#"return {}
"#,
    )?;

    fs::write(
        root.join("config/database.lua"),
        r#"return {}
"#,
    )?;

    fs::write(
        root.join("config/cache.lua"),
        r#"return {}
"#,
    )?;

    fs::write(root.join("storage/.gitkeep"), "")?;
    fs::write(root.join("storage/logs/.gitkeep"), "")?;
    fs::write(root.join("storage/cache/.gitkeep"), "")?;
    fs::write(root.join("public/.gitkeep"), "")?;
    fs::write(root.join("public/css/.gitkeep"), "")?;
    fs::write(root.join("public/js/.gitkeep"), "")?;
    fs::write(root.join("public/images/.gitkeep"), "")?;
    fs::write(
        root.join("app/commands/hello.lua"),
        r#"print("Hello from a Bolt custom command")
"#,
    )?;

    fs::write(root.join("app/commands/.gitkeep"), "")?;
    fs::write(root.join("migrations/.gitkeep"), "")?;
    fs::write(
        root.join(".gitignore"),
        "/.env\n/storage/*\n!/storage/.gitkeep\n!/storage/logs\n!/storage/logs/.gitkeep\n!/storage/cache\n!/storage/cache/.gitkeep\n/public/uploads/\n",
    )?;
    Ok(())
}

async fn cmd_dev() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, Some("dev"))?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    if !cfg.lua.hot_reload {
        bolt_http::run_from_cwd(true, Some("dev")).await?;
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let _watcher = bolt_dev::watch_app(&root, tx.clone())?;

    let exe = std::env::current_exe().context("current_exe")?;

    loop {
        tracing::info!("starting Bolt dev server…");
        let mut child = tokio::process::Command::new(&exe)
            .arg("run")
            .arg("--profile")
            .arg("dev")
            .current_dir(&root)
            .env("BOLT_PROFILE", "dev")
            .kill_on_drop(true)
            .spawn()
            .context("spawn bolt run")?;

        loop {
            if rx.recv_timeout(Duration::from_millis(500)).is_ok() {
                tracing::info!("change detected; reloading…");
                child.kill().await.ok();
                std::thread::sleep(Duration::from_millis(150));
                break;
            }
            if let Some(status) = child.try_wait()? {
                tracing::warn!("server exited early: {status}");
                break;
            }
        }
    }
}

fn migration_scripts(root: &Path) -> Result<Vec<PathBuf>> {
    let migrations_dir = root.join("migrations");
    let mut scripts = Vec::new();

    if migrations_dir.is_dir() {
        for entry in fs::read_dir(&migrations_dir)
            .with_context(|| format!("read {}", migrations_dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("sql") {
                scripts.push(path);
            }
        }
        scripts.sort_by_key(|p| {
            p.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        if !scripts.is_empty() {
            return Ok(scripts);
        }
    }

    let schema = root.join("schema.sql");
    if schema.is_file() {
        scripts.push(schema);
    }

    Ok(scripts)
}

async fn cmd_routes() -> Result<()> {
    let root = project_root()?;
    let rt = load_runtime(&root).await?;
    for r in rt.routes.list() {
        println!(
            "{:<7} {:<30} {}",
            r.method.as_str(),
            lua_style_path(&r.pattern),
            r.source
        );
    }
    Ok(())
}

fn lua_style_path(matchit_path: &str) -> String {
    if matchit_path == "/" {
        return "/".to_string();
    }
    let mut out = String::new();
    for seg in matchit_path.split('/') {
        if seg.is_empty() {
            continue;
        }
        out.push('/');
        if let Some(inner) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            out.push(':');
            out.push_str(inner);
        } else {
            out.push_str(seg);
        }
    }
    if out.is_empty() {
        "/".to_string()
    } else {
        out
    }
}

async fn cmd_check() -> Result<()> {
    let root = project_root()?;
    let cfg = AppConfig::load_from_root(&root, None)?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    cmd_routes().await?;
    tracing::info!("check OK");
    Ok(())
}

async fn cmd_migrate() -> Result<()> {
    let root = project_root()?;
    let _ = dotenvy::dotenv();
    let cfg = AppConfig::load_from_root(&root, None)?;
    bolt_core::logging::init(&root, Some(&cfg.logging)).context("initialize logging")?;
    let db = DbPool::connect(&cfg).await?;
    let scripts = migration_scripts(&root)?;
    if scripts.is_empty() {
        anyhow::bail!("no migrations found in migrations/ or schema.sql");
    }

    let driver = db.driver();
    db.execute_script(
        "CREATE TABLE IF NOT EXISTS _bolt_migrations (\
         name VARCHAR(255) PRIMARY KEY, applied_at VARCHAR(64) NOT NULL)",
    )
    .await
    .context("create migration ledger")?;
    let applied_rows = db
        .query_json("SELECT name FROM _bolt_migrations", &[])
        .await
        .context("read migration ledger")?;
    let applied: HashSet<String> = applied_rows
        .iter()
        .filter_map(|row| row.get("name").and_then(|value| value.as_str()))
        .map(str::to_string)
        .collect();

    for script in scripts {
        let name = script
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| anyhow::anyhow!("invalid migration file name: {}", script.display()))?
            .to_string();
        if applied.contains(&name) {
            tracing::info!("skipped {} (already applied)", script.display());
            continue;
        }
        let sql = fs::read_to_string(&script)
            .with_context(|| format!("read migration {}", script.display()))?;
        db.execute_script(&sql).await?;
        let insert = match driver {
            DatabaseDriver::Postgres => {
                "INSERT INTO _bolt_migrations (name, applied_at) VALUES ($1, $2)"
            }
            DatabaseDriver::Sqlite | DatabaseDriver::Mysql => {
                "INSERT INTO _bolt_migrations (name, applied_at) VALUES (?, ?)"
            }
        };
        db.execute(
            insert,
            &[json!(name), json!(chrono::Utc::now().to_rfc3339())],
        )
        .await
        .context("record applied migration")?;
        tracing::info!("applied {}", script.display());
    }
    Ok(())
}

async fn cmd_custom(name: &str) -> Result<()> {
    validate_project_name(name)?;
    let root = project_root()?;
    let rt = load_runtime(&root).await?;
    let name = name.to_string();
    let command_path = root
        .join("app")
        .join("commands")
        .join(format!("{name}.lua"));
    if !command_path.exists() {
        anyhow::bail!("custom command not found: {}", command_path.display());
    }

    let path = command_path.to_string_lossy().replace('\\', "/");
    rt.with_first_lua(move |lua| {
        let command = lua.create_table()?;
        command.set("name", name.clone())?;
        lua.globals().set("command", command)?;

        lua.load(format!(r#"assert(loadfile("{path}"))()"#))
            .set_name(format!("app/commands/{name}.lua"))
            .exec()
            .map_err(|e| anyhow::anyhow!(e.to_string()))
    })
    .await
    .with_context(|| format!("failed to run {}", command_path.display()))?;
    Ok(())
}

async fn load_runtime(root: &Path) -> Result<LuaRuntimePool> {
    let _ = dotenvy::dotenv();
    let cfg = AppConfig::load_from_root(root, None)?;
    bolt_core::logging::init(root, Some(&cfg.logging)).context("initialize logging")?;
    let views_dir = root.join(&cfg.views.path);
    let view = Arc::new(ViewEngine::new(
        &views_dir,
        format!("{}/", cfg.static_files.prefix.trim_end_matches('/')),
    )?);
    let db = DbPool::try_connect(&cfg).await;
    let workers = cfg.server.workers.resolve();
    let metrics = bolt_core::BoltMetrics::new();
    let cache = match CacheStore::from_section(&cfg.cache, workers) {
        Ok(cache) => Arc::new(cache),
        Err(err) => {
            tracing::warn!(
                target = "bolt.cache",
                error = %err,
                "cache backend unavailable, using in-memory cache"
            );
            let mut fallback = cfg.cache.clone();
            fallback.driver = bolt_core::CacheDriver::Memory;
            Arc::new(
                CacheStore::from_section_with_metrics(&fallback, metrics.clone(), workers)
                    .expect("memory cache fallback"),
            )
        }
    };
    let pool = LuaRuntimePool::new_with_metrics(
        workers,
        root.to_path_buf(),
        view,
        db,
        metrics,
        cache,
        cfg.lua.max_execution_ms,
    )?;
    pool.bootstrap(&root.join("app").join("app.lua")).await?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_project_root() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("bolt-cli-stage1-{unique}"))
    }

    #[test]
    fn scaffold_new_project_creates_preferred_layout() {
        let root = temp_project_root();
        fs::create_dir_all(&root).expect("create temp root");

        scaffold_new_project(&root, "demo").expect("scaffold project");

        assert!(root.join("bolt.toml").is_file());
        assert!(root.join("bolt.dev.toml").is_file());
        assert!(root.join("bolt.bench.toml").is_file());
        assert!(root.join("app/app.lua").is_file());
        assert!(root.join("app/controllers/home_controller.lua").is_file());
        assert!(root.join("routes/web.lua").is_file());
        assert!(root.join("routes/api.lua").is_file());
        assert!(root.join("routes/console.lua").is_file());
        assert!(root.join("resources/views/layouts/base.html").is_file());
        assert!(root.join("resources/views/home.html").is_file());
        assert!(root.join("resources/views/errors/404.html").is_file());
        assert!(root.join("config/app.lua").is_file());
        assert!(root.join("config/database.lua").is_file());
        assert!(root.join("config/cache.lua").is_file());
        assert!(root.join("storage/.gitkeep").is_file());
        assert!(root.join("storage/logs/.gitkeep").is_file());
        assert!(root.join("storage/cache/.gitkeep").is_file());
        assert!(root.join("public/.gitkeep").is_file());
        assert!(root.join("public/css/app.css").is_file());
        assert!(root.join(".env.example").is_file());
        assert!(root.join(".gitignore").is_file());
        assert!(!root.join("Cargo.toml").exists());
        assert!(!root.join("src").exists());
    }

    #[test]
    fn cli_defaults_to_run_when_no_subcommand_is_provided() {
        let cli = Cli::parse_from(["bolt"]);
        assert!(cli.command.is_none());
    }

    #[test]
    fn cli_accepts_daemon_flag_and_management_commands() {
        let run = Cli::parse_from(["bolt", "run", "--daemon"]);
        assert!(matches!(
            run.command,
            Some(Commands::Run { daemon: true, .. })
        ));

        let start = Cli::parse_from(["bolt", "start"]);
        assert!(matches!(start.command, Some(Commands::Start)));

        let stop = Cli::parse_from(["bolt", "stop"]);
        assert!(matches!(stop.command, Some(Commands::Stop)));

        let restart = Cli::parse_from(["bolt", "restart"]);
        assert!(matches!(restart.command, Some(Commands::Restart)));

        let reload = Cli::parse_from(["bolt", "reload"]);
        assert!(matches!(reload.command, Some(Commands::Reload)));
    }
}
