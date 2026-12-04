use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const QUEUE_CAPACITY: usize = 1024;

#[derive(Clone)]
pub struct JobQueue {
    inner: Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>,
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
        let Some(tx) = tx else {
            anyhow::bail!("queue {name} has no active consumer");
        };
        tx.try_send(job).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => {
                anyhow::anyhow!("queue {name} is full (capacity {QUEUE_CAPACITY})")
            }
            mpsc::error::TrySendError::Closed(_) => {
                anyhow::anyhow!("queue {name} consumer closed")
            }
        })
    }

    /// Spawn a consumer task; replaces any previous consumer for this queue name.
    pub fn consume<F, Fut>(
        &self,
        name: &str,
        runtime: &tokio::runtime::Handle,
        mut worker: F,
    ) -> anyhow::Result<tokio::task::JoinHandle<()>>
    where
        F: FnMut(Value) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let (tx, mut rx) = mpsc::channel::<Value>(QUEUE_CAPACITY);
        {
            let mut g = self
                .inner
                .lock()
                .map_err(|e| anyhow::anyhow!("queue lock poisoned: {e}"))?;
            g.insert(name.to_string(), tx);
        }
        let qname = name.to_string();
        let h = runtime.spawn(async move {
            while let Some(job) = rx.recv().await {
                worker(job).await;
                tracing::debug!(queue = %qname, "job processed");
            }
        });
        Ok(h)
    }
}
