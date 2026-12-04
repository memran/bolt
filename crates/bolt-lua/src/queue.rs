use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Clone)]
pub struct JobQueue {
    inner: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>>,
}

impl Default for JobQueue {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl JobQueue {
    pub fn push(&self, name: &str, job: Value) -> anyhow::Result<()> {
        let tx = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("queue lock poisoned: {e}"))?
            .get(name)
            .cloned();
        if let Some(tx) = tx {
            tx.send(job)
                .map_err(|_| anyhow::anyhow!("queue consumer closed"))?;
        } else {
            tracing::warn!(queue = %name, "push to queue with no active consumer; job dropped");
        }
        Ok(())
    }

    /// Spawn a consumer task; replaces any previous consumer for this queue name.
    pub fn consume(
        &self,
        name: &str,
        mut worker: impl FnMut(Value) + Send + 'static,
    ) -> anyhow::Result<tokio::task::JoinHandle<()>> {
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        {
            let mut g = self
                .inner
                .lock()
                .map_err(|e| anyhow::anyhow!("queue lock poisoned: {e}"))?;
            g.insert(name.to_string(), tx);
        }
        let qname = name.to_string();
        let h = tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                worker(job);
                tracing::debug!(queue = %qname, "job processed");
            }
        });
        Ok(h)
    }
}
