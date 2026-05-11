# Task 2 Session Store Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a file-backed session store with signed cookie ids and hidden request-lifecycle plumbing in `bolt-http`.

**Architecture:** Persist session payloads as JSON files under `storage/sessions/`, derive a signing key from `storage/session.key`, and keep the active request session in a hidden Lua global per worker. `bolt-http` will load session state before Lua dispatch, persist dirty state after dispatch, and set a signed cookie when a new session is created or updated.

**Tech Stack:** Rust, `mlua`, `serde_json`, `axum`, `hmac`, `sha2`, standard filesystem APIs.

---

### Task 1: Add failing session-store and lifecycle tests

**Files:**
- Create: `crates/bolt-http/src/session.rs`
- Modify: `crates/bolt-http/src/lib.rs`

- [ ] **Step 1: Write the failing test**

```rust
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
```

```rust
#[test]
fn dispatch_request_loads_and_persists_hidden_session_state() {
    // Load a signed cookie, mutate the hidden session table inside the handler,
    // and assert the updated payload is written back to disk.
}
```

- [ ] **Step 2: Run the failing test**

Run: `cargo test -p bolt-http session_store_round_trips_payload`
Expected: FAIL because `SessionStore` does not exist yet.

Run: `cargo test -p bolt-http dispatch_request_loads_and_persists_hidden_session_state`
Expected: FAIL because the session plumbing does not exist yet.

### Task 2: Implement the session store and request hook

**Files:**
- Create: `crates/bolt-http/src/session.rs`
- Modify: `crates/bolt-http/src/lib.rs`
- Modify: `crates/bolt-http/src/response.rs`

- [ ] **Step 3: Implement the minimal code**

```rust
pub struct SessionStore {
    root: PathBuf,
}

pub struct SessionContext {
    pub id: String,
    pub data: JsonValue,
    pub dirty: bool,
}

impl SessionStore {
    pub fn new(root: PathBuf) -> Self;
    pub fn create(&self) -> Result<String>;
    pub fn set(&self, id: &str, data: JsonValue) -> Result<()>;
    pub fn get(&self, id: &str) -> Result<Option<JsonValue>>;
    pub fn load_or_create(&self, cookie: Option<&str>) -> Result<SessionContext>;
    pub fn persist(&self, session: &SessionContext) -> Result<()>;
    pub fn clear(&self, id: &str) -> Result<()>;
    pub fn sign_cookie(&self, id: &str) -> Result<String>;
}
```

```rust
// In dispatch_request:
// 1. Read the session cookie using Config.session.cookie_name.
// 2. Load or create the session from storage.
// 3. Install the session into hidden runtime state.
// 4. Run the handler.
// 5. Persist dirty session state.
// 6. Add Set-Cookie when the session is new or dirty.
```

- [ ] **Step 4: Run the tests**

Run: `cargo test -p bolt-http session_store_round_trips_payload`
Expected: PASS.

Run: `cargo test -p bolt-http dispatch_request_loads_and_persists_hidden_session_state`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/bolt-http/src/session.rs crates/bolt-http/src/lib.rs crates/bolt-http/src/response.rs docs/superpowers/plans/2026-05-12-task-2-session-store.md
git commit -m "feat: add file-backed session store"
```
