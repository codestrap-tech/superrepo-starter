use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read as _, Write as _},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use agent_client_protocol::AcpAgentConfig;
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::plain_errors::{file_cause, short_path};

pub const OFFICIAL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

#[derive(Debug, Clone)]
pub struct Registry {
    pub url: String,
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Agent {
    pub id: &'static str,
    pub name: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Progress {
    Downloading(Option<u8>),
    Unpacking,
}

#[derive(Deserialize)]
struct Index {
    agents: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Entry {
    version: String,
    distribution: Distribution,
}

#[derive(Deserialize)]
struct Distribution {
    #[serde(default)]
    binary: BTreeMap<String, Binary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Binary {
    archive: String,
    sha256: Option<String>,
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
struct Launch {
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Debug)]
pub struct Installed {
    pub version: semver::Version,
    config: AcpAgentConfig,
}

impl Installed {
    fn read(dir: &Path, version: semver::Version) -> Option<Self> {
        let launch: Launch = serde_json::from_slice(&fs::read(dir.join(LAUNCH)).ok()?).ok()?;
        let program = inside(&dir.join(FILES), &launch.cmd)?;
        Some(Self {
            version,
            config: AcpAgentConfig::new(program)
                .args(launch.args)
                .envs(launch.env),
        })
    }

    pub fn config(&self) -> AcpAgentConfig {
        self.config.clone()
    }
}

const FILES: &str = "files";
const LAUNCH: &str = "launch.json";
const PARTIAL: &str = ".partial-";

impl Registry {
    pub fn standard() -> Self {
        Self {
            url: OFFICIAL.to_owned(),
            root: dirs::data_dir().map(|dir| dir.join("mallard").join("agents")),
        }
    }

    pub fn installed(&self, agent: Agent) -> Option<Installed> {
        let dir = self.root.as_ref()?.join(agent.id);
        fs::read_dir(&dir)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let version = semver::Version::parse(entry.file_name().to_str()?).ok()?;
                Installed::read(&entry.path(), version)
            })
            .max_by(|a, b| a.version.cmp(&b.version))
    }

    pub fn prepare(
        &self,
        agent: Agent,
        mut progress: impl FnMut(Progress),
        mut keep_going: impl FnMut() -> bool,
    ) -> Result<Option<Installed>> {
        let name = agent.name;
        let root = self.root.as_ref().with_context(|| {
            format!("Couldn’t locate your data folder to install {name}’s ACP adapter. Choose Custom command to run one you’ve installed.")
        })?;
        let installed = self.installed(agent);
        let wait = if installed.is_some() { 3 } else { 20 };
        let entry = match self.entry(agent, Duration::from_secs(wait)) {
            Ok(entry) => entry,
            Err(e) => return installed.map(Some).ok_or(e),
        };
        let version = semver::Version::parse(&entry.version).ok();
        if let Some(current) = &installed
            && version.as_ref().is_some_and(|v| &current.version >= v)
        {
            return Ok(installed);
        }
        let result = (|| {
            let version = version.with_context(|| {
                format!(
                    "The ACP registry lists {name} with an unreadable version. Try again later."
                )
            })?;
            let Some(binary) = entry.distribution.binary.get(&platform()) else {
                bail!(
                    "The ACP registry has no {name} adapter for this computer ({}). Choose Custom command to run one you’ve installed.",
                    platform()
                );
            };
            install(
                &root.join(agent.id),
                name,
                &version,
                binary,
                &mut progress,
                &mut keep_going,
            )
        })();
        match (result, installed) {
            (Ok(new), _) => Ok(new),
            (Err(_), Some(installed)) => Ok(Some(installed)),
            (Err(e), None) => Err(e),
        }
    }

    fn entry(&self, agent: Agent, wait: Duration) -> Result<Entry> {
        let name = agent.name;
        let offline = || {
            anyhow!(
                "Couldn’t reach the ACP registry to install {name}’s adapter. Check your internet connection and send the question again."
            )
        };
        let index: Index = ureq::get(&self.url)
            .config()
            .timeout_global(Some(wait))
            .build()
            .call()
            .map_err(|_| offline())?
            .body_mut()
            .read_json()
            .map_err(|_| offline())?;
        let entry = index
            .agents
            .into_iter()
            .find(|e| e["id"] == agent.id)
            .with_context(|| format!("The ACP registry no longer lists {name}. Choose Custom command to run its adapter."))?;
        serde_json::from_value(entry).map_err(|_| {
            anyhow!("The ACP registry’s entry for {name} isn’t readable. Try again later.")
        })
    }
}

pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let libc = if cfg!(target_env = "musl") {
        "-musl"
    } else {
        ""
    };
    format!("{os}-{}{libc}", std::env::consts::ARCH)
}

fn inside(files: &Path, cmd: &str) -> Option<PathBuf> {
    let program = files.join(relative(cmd).ok()?);
    let resolved = program.canonicalize().ok()?;
    (resolved.is_file() && resolved.starts_with(files.canonicalize().ok()?)).then_some(program)
}

fn relative(cmd: &str) -> Result<PathBuf> {
    let path = Path::new(cmd);
    anyhow::ensure!(
        path.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            && path.file_name().is_some(),
        "The ACP registry gave an agent command outside its archive: {cmd}"
    );
    Ok(path
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect())
}

fn install(
    dir: &Path,
    name: &str,
    version: &semver::Version,
    binary: &Binary,
    progress: &mut impl FnMut(Progress),
    keep_going: &mut impl FnMut() -> bool,
) -> Result<Option<Installed>> {
    let place = |e: io::Error| {
        anyhow!(
            "Couldn’t install {name}’s ACP adapter in {}. {}",
            short_path(dir),
            file_cause(&e)
        )
    };
    relative(&binary.cmd)?;
    let Some(sha256) = &binary.sha256 else {
        bail!(
            "The ACP registry lists no checksum for {name}’s adapter, so Mallard didn’t install it. Try again later."
        );
    };
    fs::create_dir_all(dir).map_err(place)?;
    clear_partial(dir);
    let work = tempfile::Builder::new()
        .prefix(PARTIAL)
        .tempdir_in(dir)
        .map_err(place)?;
    let archive = work.path().join("archive");
    let Some(digest) = download(&binary.archive, &archive, name, progress, keep_going)? else {
        return Ok(None);
    };
    if !digest.eq_ignore_ascii_case(sha256.trim()) {
        bail!(
            "{name}’s ACP adapter didn’t match the registry’s checksum, so Mallard didn’t install it. Send the question again to retry."
        );
    }
    progress(Progress::Unpacking);
    if !keep_going() {
        return Ok(None);
    }
    let files = work.path().join(FILES);
    unpack(&binary.archive, &archive, &files).map_err(|e| {
        anyhow!(
            "Couldn’t unpack {name}’s ACP adapter. {}",
            file_cause(e.as_ref())
        )
    })?;
    fs::remove_file(&archive).map_err(place)?;
    if inside(&files, &binary.cmd).is_none() {
        let cmd = &binary.cmd;
        if fs::symlink_metadata(files.join(relative(cmd)?)).is_ok() {
            bail!(
                "{name}’s ACP adapter starts {cmd}, which leads outside its archive, so Mallard didn’t install it. Try again later."
            );
        }
        bail!("{name}’s ACP adapter archive has no {cmd}. Try again later.");
    }
    let launch = Launch {
        cmd: binary.cmd.clone(),
        args: binary.args.clone(),
        env: binary.env.clone(),
    };
    fs::write(work.path().join(LAUNCH), serde_json::to_vec(&launch)?).map_err(place)?;
    let target = dir.join(version.to_string());
    let work = work.keep();
    let installed = match fs::rename(&work, &target) {
        Ok(()) => Installed::read(&target, version.clone()),
        Err(e) => match Installed::read(&target, version.clone()) {
            Some(theirs) => {
                _ = fs::remove_dir_all(&work);
                Some(theirs)
            }
            None => {
                _ = fs::remove_dir_all(&target);
                let renamed = fs::rename(&work, &target);
                if renamed.is_err() {
                    _ = fs::remove_dir_all(&work);
                }
                renamed.map_err(|_| place(e))?;
                Installed::read(&target, version.clone())
            }
        },
    };
    let installed = installed
        .with_context(|| format!("{name}’s ACP adapter was removed while installing. Send the question again to reinstall it."))?;
    remove_superseded(dir, version);
    Ok(Some(installed))
}

fn remove_superseded(dir: &Path, version: &semver::Version) {
    let older: Vec<(semver::Version, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let v = semver::Version::parse(entry.file_name().to_str()?).ok()?;
            (&v < version).then(|| (v, entry.path()))
        })
        .collect();
    let previous = older.iter().map(|(v, _)| v).max().cloned();
    for (v, path) in older {
        if Some(&v) != previous.as_ref() {
            _ = fs::remove_dir_all(path);
        }
    }
}

fn clear_partial(dir: &Path) {
    let stale = Duration::from_secs(60 * 60);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > stale);
        if old && entry.file_name().to_string_lossy().starts_with(PARTIAL) {
            _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn download(
    url: &str,
    path: &Path,
    name: &str,
    progress: &mut impl FnMut(Progress),
    keep_going: &mut impl FnMut() -> bool,
) -> Result<Option<String>> {
    let failed = || {
        anyhow!(
            "Couldn’t download {name}’s ACP adapter. Check your internet connection and send the question again."
        )
    };
    let mut response = ureq::get(url)
        .config()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build()
        .call()
        .map_err(|_| failed())?;
    let total = response.body().content_length().filter(|&n| n > 0);
    let mut reader = response.body_mut().as_reader();
    let mut file = fs::File::create(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut done = 0u64;
    let mut shown = None;
    loop {
        let n = reader.read(&mut buf).map_err(|_| failed())?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])?;
        done += n as u64;
        let percent = total.map(|t| (done.min(t) * 100 / t) as u8);
        if shown != Some(percent) {
            shown = Some(percent);
            progress(Progress::Downloading(percent));
        }
        if !keep_going() {
            return Ok(None);
        }
    }
    if total.is_some_and(|t| t != done) {
        return Err(failed());
    }
    file.sync_all()?;
    Ok(Some(
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

fn unpack(url: &str, archive: &Path, into: &Path) -> Result<()> {
    let file = fs::File::open(archive)?;
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if path.ends_with(".zip") {
        zip::ZipArchive::new(file)?.extract(into)?;
    } else if path.ends_with(".tar.gz") || path.ends_with(".tgz") {
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(into)?;
    } else {
        bail!("Mallard can’t unpack this archive type.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_stay_inside_the_archive() {
        assert_eq!(
            relative("./claude-agent-acp").unwrap(),
            Path::new("claude-agent-acp")
        );
        assert_eq!(relative("bin/agent").unwrap(), Path::new("bin/agent"));
        for cmd in ["../agent", "/bin/sh", "bin/../../agent", "."] {
            assert!(relative(cmd).is_err(), "{cmd}");
        }
    }

    #[test]
    fn a_tar_gz_archive_unpacks_with_its_executable_bit() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("agent.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                fs::File::create(&archive).unwrap(),
                flate2::Compression::fast(),
            );
            let mut tar = tar::Builder::new(gz);
            let mut header = tar::Header::new_gnu();
            header.set_size(2);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "agent", &b"hi"[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let into = dir.path().join("files");
        unpack("https://example.test/agent.tar.gz", &archive, &into).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(into.join("agent"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
    }
}
