use anyhow::{Context, Result};
use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::Value as JsonValue;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions},
    Row,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{
    collections::HashMap,
    sync::{Mutex, RwLock},
};
use uuid::Uuid;

const MAX_MEMORY_SESSIONS: usize = 100_000;
const HIDDEN_SESSION_KEY: &str = "_bolt_session";
pub const SESSION_LOADER_KEY: &str = "_bolt_session_loader";
const SQLITE_SESSION_DB: &str = "storage/sessions.sqlite";

#[derive(Clone, Debug, PartialEq)]
pub struct SessionContext {
    pub id: String,
    pub data: JsonValue,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    pub cookie_name: String,
    pub lifetime_minutes: u64,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: String,
}

#[derive(Clone)]
pub struct SessionRuntime {
    pub config: SessionConfig,
    pub store: SessionStore,
}

#[derive(Clone)]
pub enum SessionStore {
    Memory {
        base: PathBuf,
        sessions: Arc<RwLock<HashMap<String, MemorySession>>>,
        lifetime_minutes: u64,
        signing_key: Arc<Mutex<Option<Vec<u8>>>>,
    },
    Sqlite {
        base: PathBuf,
        pool: Arc<SqlitePool>,
        lifetime_minutes: u64,
        signing_key: Arc<Mutex<Option<Vec<u8>>>>,
    },
}

#[derive(Clone, Debug)]
pub struct MemorySession {
    data: JsonValue,
    updated_at: SystemTime,
}

impl SessionStore {
    pub fn new_memory(base: PathBuf, lifetime_minutes: u64) -> Self {
        Self::Memory {
            base,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            lifetime_minutes,
            signing_key: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn new_sqlite(base: PathBuf, lifetime_minutes: u64) -> Result<Self> {
        let db_path = base.join(SQLITE_SESSION_DB);
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create session directory {}", parent.display()))?;
        }
        let url = format!("sqlite://{}", db_path.to_string_lossy().replace('\\', "/"));
        let options = SqliteConnectOptions::from_str(&url)?.create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS bolt_sessions (
                id TEXT PRIMARY KEY,
                data TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            )
            "#,
        )
        .execute(&pool)
        .await?;
        Ok(Self::Sqlite {
            base,
            pool: Arc::new(pool),
            lifetime_minutes,
            signing_key: Arc::new(Mutex::new(None)),
        })
    }

    pub fn create(&self) -> Result<String> {
        Ok(new_session_id())
    }

    #[allow(dead_code)]
    pub async fn set(&self, id: &str, data: JsonValue) -> Result<()> {
        let session = SessionContext {
            id: id.to_string(),
            data,
            dirty: false,
        };
        self.persist(&session).await
    }

    pub async fn get(&self, id: &str) -> Result<Option<JsonValue>> {
        match self {
            SessionStore::Memory {
                sessions,
                lifetime_minutes,
                ..
            } => {
                let mut guard = sessions
                    .write()
                    .map_err(|e| anyhow::anyhow!("session lock poisoned: {e}"))?;
                if let Some(session) = guard.get(id).cloned() {
                    if session_is_expired(session.updated_at, *lifetime_minutes) {
                        guard.remove(id);
                        return Ok(None);
                    }
                    Ok(Some(session.data))
                } else {
                    Ok(None)
                }
            }
            SessionStore::Sqlite {
                pool,
                lifetime_minutes,
                ..
            } => {
                let row = sqlx::query("SELECT data, updated_at FROM bolt_sessions WHERE id = ?")
                    .bind(id)
                    .fetch_optional(pool.as_ref())
                    .await?;
                let Some(row) = row else {
                    return Ok(None);
                };
                let updated_at: i64 = row.try_get("updated_at")?;
                let updated_at = SystemTime::UNIX_EPOCH + Duration::from_secs(updated_at as u64);
                if session_is_expired(updated_at, *lifetime_minutes) {
                    let _ = sqlx::query("DELETE FROM bolt_sessions WHERE id = ?")
                        .bind(id)
                        .execute(pool.as_ref())
                        .await;
                    return Ok(None);
                }
                let raw: String = row.try_get("data")?;
                let data =
                    serde_json::from_str(&raw).with_context(|| format!("parse session {}", id))?;
                Ok(Some(data))
            }
        }
    }

    pub async fn load_or_create(&self, cookie: Option<&str>) -> Result<SessionContext> {
        if let Some(cookie) = cookie {
            if let Some(id) = self.unsign_cookie(cookie)? {
                if let Some(data) = self.get(&id).await? {
                    return Ok(SessionContext {
                        id,
                        data,
                        dirty: false,
                    });
                }
            }
        }

        Ok(SessionContext {
            id: self.create()?,
            data: JsonValue::Object(serde_json::Map::new()),
            dirty: true,
        })
    }

    pub async fn persist(&self, session: &SessionContext) -> Result<()> {
        match self {
            SessionStore::Memory {
                sessions,
                lifetime_minutes,
                ..
            } => {
                let mut guard = sessions
                    .write()
                    .map_err(|e| anyhow::anyhow!("session lock poisoned: {e}"))?;
                if !guard.contains_key(&session.id) && guard.len() >= MAX_MEMORY_SESSIONS {
                    guard.retain(|_, stored| {
                        !session_is_expired(stored.updated_at, *lifetime_minutes)
                    });
                    if guard.len() >= MAX_MEMORY_SESSIONS {
                        if let Some(key) = guard.keys().next().cloned() {
                            guard.remove(&key);
                        }
                    }
                }
                guard.insert(
                    session.id.clone(),
                    MemorySession {
                        data: session.data.clone(),
                        updated_at: SystemTime::now(),
                    },
                );
                Ok(())
            }
            SessionStore::Sqlite { pool, .. } => {
                let raw = serde_json::to_string(&session.data)
                    .with_context(|| format!("serialize session {}", session.id))?;
                let updated_at = system_time_secs(SystemTime::now())?;
                sqlx::query(
                    r#"
                    INSERT INTO bolt_sessions (id, data, updated_at)
                    VALUES (?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        data = excluded.data,
                        updated_at = excluded.updated_at
                    "#,
                )
                .bind(&session.id)
                .bind(raw)
                .bind(updated_at)
                .execute(pool.as_ref())
                .await?;
                Ok(())
            }
        }
    }

    pub async fn cleanup_expired(&self) -> Result<usize> {
        match self {
            SessionStore::Memory {
                sessions,
                lifetime_minutes,
                ..
            } => {
                let mut guard = sessions
                    .write()
                    .map_err(|e| anyhow::anyhow!("session lock poisoned: {e}"))?;
                let expired: Vec<String> = guard
                    .iter()
                    .filter(|(_, session)| {
                        session_is_expired(session.updated_at, *lifetime_minutes)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                let removed = expired.len();
                for id in expired {
                    guard.remove(&id);
                }
                Ok(removed)
            }
            SessionStore::Sqlite {
                pool,
                lifetime_minutes,
                ..
            } => {
                let lifetime_seconds =
                    lifetime_minutes.saturating_mul(60).min(i64::MAX as u64) as i64;
                let cutoff = system_time_secs(SystemTime::now())?.saturating_sub(lifetime_seconds);
                let result = sqlx::query("DELETE FROM bolt_sessions WHERE updated_at < ?")
                    .bind(cutoff)
                    .execute(pool.as_ref())
                    .await?;
                Ok(result.rows_affected() as usize)
            }
        }
    }

    #[allow(dead_code)]
    pub async fn clear(&self, id: &str) -> Result<()> {
        match self {
            SessionStore::Memory { sessions, .. } => {
                let mut guard = sessions
                    .write()
                    .map_err(|e| anyhow::anyhow!("session lock poisoned: {e}"))?;
                guard.remove(id);
                Ok(())
            }
            SessionStore::Sqlite { pool, .. } => {
                sqlx::query("DELETE FROM bolt_sessions WHERE id = ?")
                    .bind(id)
                    .execute(pool.as_ref())
                    .await?;
                Ok(())
            }
        }
    }

    pub fn sign_cookie(&self, id: &str) -> Result<String> {
        let key = self.signing_key()?;
        let sig = sign_hex(&key, id.as_bytes());
        Ok(format!("{id}.{sig}"))
    }

    fn unsign_cookie(&self, cookie: &str) -> Result<Option<String>> {
        let Some((id, sig)) = cookie.rsplit_once('.') else {
            return Ok(None);
        };
        let key = self.signing_key()?;
        if verify_hex(&key, id.as_bytes(), sig) {
            Ok(Some(id.to_string()))
        } else {
            Ok(None)
        }
    }

    fn signing_key(&self) -> Result<Vec<u8>> {
        let cache = match self {
            SessionStore::Memory { signing_key, .. } | SessionStore::Sqlite { signing_key, .. } => {
                signing_key
            }
        };
        let mut guard = cache
            .lock()
            .map_err(|e| anyhow::anyhow!("session key lock poisoned: {e}"))?;
        if let Some(key) = guard.as_ref() {
            return Ok(key.clone());
        }
        let key = self.load_or_create_signing_key()?;
        *guard = Some(key.clone());
        Ok(key)
    }

    fn load_or_create_signing_key(&self) -> Result<Vec<u8>> {
        let path = self.base().join("storage/session.key");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create session secret directory {}", parent.display()))?;
        }

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        match options.open(&path) {
            Ok(mut file) => {
                let secret = new_session_secret();
                file.write_all(secret.as_bytes())
                    .with_context(|| format!("write session secret {}", path.display()))?;
                file.flush()
                    .with_context(|| format!("flush session secret {}", path.display()))?;
                return Ok(secret.into_bytes());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("create session secret {}", path.display()));
            }
        }

        if fs::symlink_metadata(&path)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(anyhow::anyhow!(
                "session secret {} must not be a symlink",
                path.display()
            ));
        }

        let secret =
            fs::read(&path).with_context(|| format!("read session secret {}", path.display()))?;
        if secret.is_empty() {
            return Err(anyhow::anyhow!(
                "session secret {} is empty; delete it and restart",
                path.display()
            ));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .with_context(|| format!("inspect session secret {}", path.display()))?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                    .with_context(|| format!("restrict session secret {}", path.display()))?;
            }
        }

        Ok(secret)
    }

    fn base(&self) -> &PathBuf {
        match self {
            SessionStore::Memory { base, .. } | SessionStore::Sqlite { base, .. } => base,
        }
    }
}

pub fn install_session_state(lua: &Lua, session: &SessionContext) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set("id", session.id.clone())?;
    t.set("dirty", session.dirty)?;
    t.set("data", lua.to_value(&session.data)?)?;
    lua.globals().set(HIDDEN_SESSION_KEY, t)?;
    Ok(())
}

#[allow(dead_code)]
pub fn read_session_state(lua: &Lua) -> mlua::Result<Option<SessionContext>> {
    let globals = lua.globals();
    let session: Option<Table> = globals.get(HIDDEN_SESSION_KEY)?;
    let Some(session) = session else {
        if let Ok(loader) = globals.get::<mlua::Function>(SESSION_LOADER_KEY) {
            let _ = loader.call::<()>(());
        }
        let session: Option<Table> = globals.get(HIDDEN_SESSION_KEY)?;
        let Some(session) = session else {
            return Ok(None);
        };
        let id: String = session.get("id")?;
        let dirty: bool = session.get("dirty")?;
        let data: Value = session.get("data")?;
        let data: JsonValue = lua.from_value(data)?;
        return Ok(Some(SessionContext { id, data, dirty }));
    };

    let id: String = session.get("id")?;
    let dirty: bool = session.get("dirty")?;
    let data: Value = session.get("data")?;
    let data: JsonValue = lua.from_value(data)?;
    Ok(Some(SessionContext { id, data, dirty }))
}

pub fn peek_session_state(lua: &Lua) -> mlua::Result<Option<SessionContext>> {
    let globals = lua.globals();
    let session: Option<Table> = globals.get(HIDDEN_SESSION_KEY)?;
    let Some(session) = session else {
        return Ok(None);
    };

    let id: String = session.get("id")?;
    let dirty: bool = session.get("dirty")?;
    let data: Value = session.get("data")?;
    let data: JsonValue = lua.from_value(data)?;
    Ok(Some(SessionContext { id, data, dirty }))
}

#[allow(dead_code)]
pub fn clear_session_state(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(HIDDEN_SESSION_KEY, Value::Nil)?;
    Ok(())
}

fn session_is_expired(updated_at: SystemTime, lifetime_minutes: u64) -> bool {
    if lifetime_minutes == 0 {
        return true;
    }
    let ttl = Duration::from_secs(lifetime_minutes.saturating_mul(60));
    match SystemTime::now().duration_since(updated_at) {
        Ok(age) => age >= ttl,
        Err(_) => false,
    }
}

fn system_time_secs(time: SystemTime) -> Result<i64> {
    Ok(time
        .duration_since(UNIX_EPOCH)
        .map_err(|e| anyhow::anyhow!(e))?
        .as_secs() as i64)
}

fn new_session_id() -> String {
    Uuid::new_v4().simple().to_string()
}

fn new_session_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn sign_hex(key: &[u8], message: &[u8]) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(message);
    let bytes = mac.finalize().into_bytes();
    hex_encode(&bytes)
}

fn verify_hex(key: &[u8], message: &[u8], signature: &str) -> bool {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    let Some(signature) = hex_decode(signature) else {
        return false;
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(message);
    mac.verify_slice(&signature).is_ok()
}

fn hex_decode(input: &str) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::SessionStore;
    use serde_json::json;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_root(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
    }

    #[test]
    fn session_store_round_trips_payload() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let root = unique_temp_root("bolt-http-session-store");
        let store = SessionStore::new_memory(root.clone(), 7);
        let id = store.create().expect("create session");
        rt.block_on(async {
            store
                .set(&id, json!({ "user_id": 42 }))
                .await
                .expect("save session");
        });
        let loaded = rt
            .block_on(async { store.get(&id).await.expect("load session") })
            .expect("session exists");
        assert_eq!(loaded["user_id"], 42);

        let signed_cookie = store.sign_cookie(&id).expect("sign cookie");
        assert!(signed_cookie.contains('.'));

        let loaded = rt
            .block_on(async { store.load_or_create(Some(&signed_cookie)).await })
            .expect("load from signed cookie");
        assert_eq!(loaded.id, id);
        assert_eq!(loaded.data["user_id"], 42);
    }

    #[test]
    fn tampered_cookie_falls_back_to_new_session() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let root = unique_temp_root("bolt-http-session-tamper");
        let store = SessionStore::new_memory(root.clone(), 7);
        let id = store.create().expect("create session");
        let signed_cookie = store.sign_cookie(&id).expect("sign cookie");
        let tampered = format!("{signed_cookie}x");

        let session = rt
            .block_on(async { store.load_or_create(Some(&tampered)).await })
            .expect("load tampered cookie");
        assert_ne!(session.id, id);
        assert!(session.dirty);
    }

    #[test]
    fn session_store_clear_removes_payload() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let root = unique_temp_root("bolt-http-session-clear");
        let store = SessionStore::new_memory(root.clone(), 7);
        let id = store.create().expect("create session");
        rt.block_on(async {
            store
                .set(&id, json!({ "user_id": 42 }))
                .await
                .expect("save session");
            store.clear(&id).await.expect("clear session");
        });
        assert!(rt
            .block_on(async { store.get(&id).await.expect("load session") })
            .is_none());
    }

    #[test]
    fn cleanup_expired_removes_old_session_entries() {
        let rt = tokio::runtime::Runtime::new().expect("create runtime");
        let root = unique_temp_root("bolt-http-session-cleanup");
        let store = SessionStore::new_memory(root.clone(), 0);
        let id = store.create().expect("create session");
        rt.block_on(async {
            store
                .set(&id, json!({ "user_id": 42 }))
                .await
                .expect("save session");
        });
        let removed =
            rt.block_on(async { store.cleanup_expired().await.expect("cleanup expired") });
        assert_eq!(removed, 1);
        assert!(rt
            .block_on(async { store.get(&id).await.expect("load session") })
            .is_none());
    }
}
