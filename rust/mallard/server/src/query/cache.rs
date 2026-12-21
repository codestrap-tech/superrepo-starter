use std::sync::Arc;

use moka::future::Cache;

use mallard_protocol::ResultRows;

#[derive(Clone)]
pub struct ResultCache {
    inner: Cache<CacheKey, Arc<Cached>>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CacheKey {
    pub sql_hash: [u8; 32],
    pub params_hash: [u8; 32],
    pub snapshot: i64,
}

impl CacheKey {
    pub fn new(sql: &str, params: &[serde_json::Value], snapshot: i64) -> Self {
        let params = serde_json::to_vec(params).expect("JSON values serialize");
        Self {
            sql_hash: *blake3::hash(sql.as_bytes()).as_bytes(),
            params_hash: *blake3::hash(&params).as_bytes(),
            snapshot,
        }
    }
}

pub struct Cached {
    pub rows: ResultRows,
    pub bytes: usize,
}

impl ResultCache {
    pub fn new(max_bytes: u64) -> Self {
        let inner = Cache::builder()
            .max_capacity(max_bytes)
            .weigher(|_, cached: &Arc<Cached>| u32::try_from(cached.bytes).unwrap_or(u32::MAX))
            .build();
        Self { inner }
    }

    pub async fn get(&self, key: &CacheKey) -> Option<Arc<Cached>> {
        self.inner.get(key).await
    }

    pub async fn insert(&self, key: CacheKey, cached: Cached) {
        self.inner.insert(key, Arc::new(cached)).await;
    }
}
