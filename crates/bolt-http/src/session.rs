use anyhow::{Context, Result};
use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::Value as JsonValue;
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

const HIDDEN_SESSION_KEY: &str = "_bolt_session";

#[derive(Clone, Debug, PartialEq)]
pub struct SessionContext {
    pub id: String,
    pub data: JsonValue,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    pub cookie_name: String,
    pub path: String,
    pub ttl_days: u64,
}

#[derive(Clone, Debug)]
pub struct SessionStore {
    root: PathBuf,
}

impl SessionStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn create(&self) -> Result<String> {
        Ok(new_session_id())
    }

    #[allow(dead_code)]
    pub fn set(&self, id: &str, data: JsonValue) -> Result<()> {
        let session = SessionContext {
            id: id.to_string(),
            data,
            dirty: false,
        };
        self.persist(&session)
    }

    pub fn get(&self, id: &str) -> Result<Option<JsonValue>> {
        let path = self.session_path(id)?;
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("read session {}", path.display()))?;
        let data = serde_json::from_str(&raw)
            .with_context(|| format!("parse session {}", path.display()))?;
        Ok(Some(data))
    }

    pub fn load_or_create(&self, cookie: Option<&str>) -> Result<SessionContext> {
        if let Some(cookie) = cookie {
            if let Some(id) = self.unsign_cookie(cookie)? {
                if let Some(data) = self.get(&id)? {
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

    pub fn persist(&self, session: &SessionContext) -> Result<()> {
        let path = self.session_path(&session.id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create session directory {}", parent.display()))?;
        }
        let raw = serde_json::to_vec(&session.data)
            .with_context(|| format!("serialize session {}", session.id))?;
        fs::write(&path, raw).with_context(|| format!("write session {}", path.display()))?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn clear(&self, id: &str) -> Result<()> {
        let path = self.session_path(id)?;
        if path.exists() {
            fs::remove_file(&path).with_context(|| format!("remove session {}", path.display()))?;
        }
        Ok(())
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
        let expected = sign_hex(&key, id.as_bytes());
        if expected == sig {
            Ok(Some(id.to_string()))
        } else {
            Ok(None)
        }
    }

    fn session_path(&self, id: &str) -> Result<PathBuf> {
        validate_session_id(id)?;
        Ok(self.root.join(format!("{id}.json")))
    }

    fn signing_key_path(&self) -> PathBuf {
        self.root
            .parent()
            .map(|parent| parent.join("session.key"))
            .unwrap_or_else(|| self.root.join("session.key"))
    }

    fn signing_key(&self) -> Result<Vec<u8>> {
        let path = self.signing_key_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create session secret directory {}", parent.display()))?;
        }

        if !path.exists() {
            let secret = new_session_secret();
            fs::write(&path, secret.as_bytes())
                .with_context(|| format!("write session secret {}", path.display()))?;
            return Ok(secret.into_bytes());
        }

        let secret =
            fs::read(&path).with_context(|| format!("read session secret {}", path.display()))?;
        Ok(secret)
    }
}

pub fn read_session_config(lua: &Lua) -> mlua::Result<SessionConfig> {
    let globals = lua.globals();
    let config: Option<Table> = globals.get("Config")?;
    let session = config.and_then(|config| config.get::<Option<Table>>("session").ok().flatten());

    Ok(SessionConfig {
        cookie_name: session
            .as_ref()
            .and_then(|session| session.get::<Option<String>>("cookie_name").ok().flatten())
            .unwrap_or_else(|| "bolt_session".to_string()),
        path: session
            .as_ref()
            .and_then(|session| session.get::<Option<String>>("path").ok().flatten())
            .unwrap_or_else(|| "storage/sessions".to_string()),
        ttl_days: session
            .as_ref()
            .and_then(|session| session.get::<Option<u64>>("ttl_days").ok().flatten())
            .unwrap_or(7),
    })
}

pub fn install_session_state(lua: &Lua, session: &SessionContext) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.set("id", session.id.clone())?;
    t.set("dirty", session.dirty)?;
    t.set("data", lua.to_value(&session.data)?)?;
    lua.globals().set(HIDDEN_SESSION_KEY, t)?;
    Ok(())
}

pub fn read_session_state(lua: &Lua) -> mlua::Result<Option<SessionContext>> {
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

fn validate_session_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        anyhow::bail!("invalid session id");
    }
    Ok(())
}

fn new_session_id() -> String {
    Uuid::new_v4().simple().to_string()
}

fn new_session_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn sign_hex(key: &[u8], message: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(message);
    let bytes = mac.finalize().into_bytes();
    hex_encode(&bytes)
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
        let root = unique_temp_root("bolt-http-session-store");
        let store = SessionStore::new(root.join("storage/sessions"));
        let id = store.create().expect("create session");
        store
            .set(&id, json!({ "user_id": 42 }))
            .expect("save session");
        let loaded = store
            .get(&id)
            .expect("load session")
            .expect("session exists");
        assert_eq!(loaded["user_id"], 42);
    }

    #[test]
    fn session_store_clear_removes_payload() {
        let root = unique_temp_root("bolt-http-session-clear");
        let store = SessionStore::new(root.join("storage/sessions"));
        let id = store.create().expect("create session");
        store
            .set(&id, json!({ "user_id": 42 }))
            .expect("save session");
        store.clear(&id).expect("clear session");
        assert!(store.get(&id).expect("load session").is_none());
    }
}
