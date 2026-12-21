use std::{sync::Arc, time::Duration};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::ReadDefaults;

#[derive(Clone)]
pub struct Limits {
    slots: Arc<Semaphore>,
    defaults: ReadDefaults,
}

#[derive(Clone, Copy, Debug)]
pub struct ReadLimits {
    pub timeout: Duration,
    pub max_rows: u32,
    pub max_bytes: usize,
}

impl Limits {
    pub fn new(defaults: ReadDefaults) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(defaults.concurrent_reads)),
            defaults,
        }
    }

    pub fn for_request(&self, max_rows: Option<u32>, max_bytes: Option<usize>) -> ReadLimits {
        ReadLimits {
            timeout: self.defaults.timeout,
            max_rows: max_rows.map_or(self.defaults.max_rows, |m| m.min(self.defaults.max_rows)),
            max_bytes: max_bytes
                .unwrap_or(self.defaults.max_bytes)
                .min(self.defaults.max_bytes),
        }
    }

    pub async fn slot(&self) -> OwnedSemaphorePermit {
        self.slots
            .clone()
            .acquire_owned()
            .await
            .expect("the read semaphore is never closed")
    }
}
