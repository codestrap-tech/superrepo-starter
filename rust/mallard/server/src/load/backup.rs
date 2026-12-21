use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Context;
use futures::TryStreamExt;
use object_store::{ObjectStore, buffered::BufWriter, path::Path as Key};
use tokio::io::AsyncWriteExt;

use crate::config::Config;

const EVERY: Duration = Duration::from_secs(3600);
const SETTLE: Duration = Duration::from_secs(600);

pub async fn run(config: Config, dumps: &Path) -> anyhow::Result<()> {
    let store: Arc<dyn ObjectStore> = Arc::new(bucket()?);
    loop {
        match pass(&store, &config.data_path, dumps).await {
            Ok(uploaded) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
                metrics::gauge!("mallard_backup_last_success_timestamp_seconds").set(now);
                metrics::counter!("mallard_backup_files_uploaded_total").increment(uploaded);
                tracing::info!(uploaded, "backup pass finished");
            }
            Err(err) => tracing::error!(error = format!("{err:#}"), "backup pass failed"),
        }
        tokio::select! {
            _ = tokio::time::sleep(EVERY) => {}
            _ = crate::query::shutdown() => return Ok(()),
        }
    }
}

fn bucket() -> anyhow::Result<impl ObjectStore> {
    let var = super::required_env;
    Ok(super::r2_bucket(
        &var("MALLARD_BACKUP_ACCOUNT_ID")?,
        &var("MALLARD_BACKUP_BUCKET")?,
        &var("MALLARD_BACKUP_ACCESS_KEY_ID")?,
        &var("MALLARD_BACKUP_SECRET_ACCESS_KEY")?,
    )?)
}

pub async fn pass(store: &Arc<dyn ObjectStore>, lake: &Path, dumps: &Path) -> anyhow::Result<u64> {
    let have: HashMap<String, u64> = store
        .list(None)
        .map_ok(|meta| (meta.location.to_string(), meta.size))
        .try_collect()
        .await
        .context("Cannot list the backup bucket. Check the backup endpoint and the key’s list permission")?;
    let mut uploaded = 0;
    for (root, prefix) in [(lake, "lake"), (dumps, "postgres")] {
        for (path, size) in settled_files(root)? {
            let relative = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            if prefix == "postgres" && !relative.ends_with(".dump") {
                continue;
            }
            let key = format!("{prefix}/{relative}");
            if have.get(&key) == Some(&size) {
                continue;
            }
            upload(store, &path, &key).await.with_context(|| {
                format!(
                    "Backup upload failed for {key}. Check connectivity and the key’s write \
                    permission before the next backup pass"
                )
            })?;
            uploaded += 1;
        }
    }
    Ok(uploaded)
}

fn settled_files(root: &Path) -> anyhow::Result<Vec<(PathBuf, u64)>> {
    let cutoff = SystemTime::now() - SETTLE;
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("Cannot read backup input directory {}. Check its mount and the backup process’s read permission", dir.display()))? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() && meta.modified()? < cutoff {
                files.push((entry.path(), meta.len()));
            }
        }
    }
    files.sort();
    Ok(files)
}

async fn upload(store: &Arc<dyn ObjectStore>, path: &Path, key: &str) -> anyhow::Result<()> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut writer = BufWriter::new(store.clone(), Key::from(key));
    tokio::io::copy(&mut file, &mut writer).await?;
    writer.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use object_store::{ObjectStoreExt, memory::InMemory};

    use super::*;

    fn write(path: &Path, text: &str, age: Duration) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    #[tokio::test]
    async fn uploads_settled_files_once_and_waits_for_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (lake, dumps) = (dir.path().join("lake"), dir.path().join("dumps"));
        let old = Duration::from_secs(3600);
        write(&lake.join("main/invoices/a.parquet"), "parquet a", old);
        write(
            &lake.join("main/invoices/b.parquet"),
            "still being written",
            Duration::ZERO,
        );
        write(&dumps.join("lake-2026-11-30.dump"), "dump", old);
        write(
            &dumps.join("lake-2026-11-30.dump.partial"),
            "half a dump",
            old,
        );
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());

        assert_eq!(pass(&store, &lake, &dumps).await.unwrap(), 2);
        let mut keys: Vec<String> = store
            .list(None)
            .map_ok(|meta| meta.location.to_string())
            .try_collect()
            .await
            .unwrap();
        keys.sort();
        assert_eq!(
            keys,
            [
                "lake/main/invoices/a.parquet",
                "postgres/lake-2026-11-30.dump"
            ]
        );
        let body = store
            .get(&Key::from("lake/main/invoices/a.parquet"))
            .await
            .unwrap();
        assert_eq!(body.bytes().await.unwrap().as_ref(), b"parquet a");

        assert_eq!(pass(&store, &lake, &dumps).await.unwrap(), 0);
        let file = std::fs::File::options()
            .write(true)
            .open(lake.join("main/invoices/b.parquet"))
            .unwrap();
        file.set_modified(SystemTime::now() - old).unwrap();
        assert_eq!(pass(&store, &lake, &dumps).await.unwrap(), 1);
    }
}
