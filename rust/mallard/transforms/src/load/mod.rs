pub mod r2_source;
pub mod source_batch;
mod source_check;

use anyhow::{Context, bail};
use object_store::{aws::AmazonS3Builder, local::LocalFileSystem};
pub use r2_source::Source;
use std::{collections::HashMap, env, sync::Arc};

pub fn required_env(name: &str) -> anyhow::Result<String> {
    let value = env::var(name).map_err(|_| {
        anyhow::anyhow!(
            "{name} is missing or contains invalid UTF-8. Set it in the process environment."
        )
    })?;
    not_placeholder(name, value)
}

pub fn not_placeholder(name: &str, value: String) -> anyhow::Result<String> {
    if value == "[secret]" {
        bail!("{name} contains an ESC placeholder. Supply the resolved secret to the process.");
    }
    Ok(value)
}

pub fn r2_bucket(
    account_id: &str,
    bucket: &str,
    access_key_id: &str,
    secret_access_key: &str,
) -> object_store::Result<object_store::aws::AmazonS3> {
    AmazonS3Builder::new()
        .with_endpoint(format!("https://{account_id}.r2.cloudflarestorage.com"))
        .with_region("auto")
        .with_bucket_name(bucket)
        .with_access_key_id(access_key_id)
        .with_secret_access_key(secret_access_key)
        .build()
}

pub struct Sources {
    by_bucket: HashMap<String, Bucket>,
}

struct Bucket {
    connection: String,
    source: Source,
    r2: Option<R2Key>,
}

pub struct R2Key {
    pub account_id: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl Sources {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_vars(
            &env::vars_os()
                .filter_map(|(key, value)| {
                    let key = key.into_string().ok()?;
                    if !key.starts_with("MALLARD_R2_") && !key.starts_with("MALLARD_LOCAL_") {
                        return None;
                    }
                    Some((key, value.into_string().ok()?))
                })
                .collect(),
        )
    }

    fn from_vars(vars: &HashMap<String, String>) -> anyhow::Result<Self> {
        let names = |prefix: &str| -> Vec<String> {
            let mut names: Vec<String> = vars
                .keys()
                .filter_map(|key| {
                    key.strip_prefix(prefix)?
                        .strip_suffix("_BUCKET")
                        .map(str::to_owned)
                })
                .collect();
            names.sort();
            names
        };
        let var = |name: String| {
            let value = vars.get(&name).cloned().with_context(|| {
                format!("{name} is missing or contains invalid UTF-8. Set it in the process environment.")
            })?;
            not_placeholder(&name, value)
        };

        let mut sources = Self {
            by_bucket: HashMap::new(),
        };
        for name in names("MALLARD_R2_") {
            let bucket = var(format!("MALLARD_R2_{name}_BUCKET"))?;
            let key = R2Key {
                account_id: var(format!("MALLARD_R2_{name}_ACCOUNT_ID"))?,
                access_key_id: var(format!("MALLARD_R2_{name}_ACCESS_KEY_ID"))?,
                secret_access_key: var(format!("MALLARD_R2_{name}_SECRET_ACCESS_KEY"))?,
            };
            let store = r2_bucket(&key.account_id, &bucket, &key.access_key_id, &key.secret_access_key)
                .with_context(|| format!("Cannot configure R2 source {bucket}. Check its account ID, bucket and credentials"))?;
            let source = Source {
                store: Arc::new(store),
                uri_prefix: format!("r2://{bucket}/"),
            };
            sources.add(
                bucket,
                Bucket {
                    connection: name,
                    source,
                    r2: Some(key),
                },
            )?;
        }
        for name in names("MALLARD_LOCAL_") {
            let bucket = var(format!("MALLARD_LOCAL_{name}_BUCKET"))?;
            let path = std::path::PathBuf::from(var(format!("MALLARD_LOCAL_{name}_PATH"))?)
                .canonicalize()
                .with_context(|| format!("Cannot open the local source for {bucket}. Check MALLARD_LOCAL_{name}_PATH and \
                    its directory permissions"))?;
            let store = LocalFileSystem::new_with_prefix(&path)?;
            let source = Source {
                store: Arc::new(store),
                uri_prefix: format!("{}/", path.display()),
            };
            sources.add(
                bucket,
                Bucket {
                    connection: name,
                    source,
                    r2: None,
                },
            )?;
        }
        Ok(sources)
    }

    fn add(&mut self, bucket: String, entry: Bucket) -> anyhow::Result<()> {
        if self.by_bucket.contains_key(&bucket) {
            bail!(
                "Bucket {bucket} is configured more than once. Give each R2 or local source a \
                    distinct bucket name."
            );
        }
        if self
            .by_bucket
            .values()
            .any(|b| b.connection == entry.connection)
        {
            bail!(
                "Connection {} is configured as both an R2 and a local source. Keep only one of \
                    MALLARD_R2_{0}_BUCKET and MALLARD_LOCAL_{0}_BUCKET.",
                entry.connection
            );
        }
        self.by_bucket.insert(bucket, entry);
        Ok(())
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &str, &Source, Option<&R2Key>)> {
        self.by_bucket.iter().map(|(name, entry)| {
            (
                name.as_str(),
                entry.connection.as_str(),
                &entry.source,
                entry.r2.as_ref(),
            )
        })
    }
}
