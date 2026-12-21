use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader, Write as _},
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use mallard_desktop::ask::agent_registry::{Registry, platform};
use serde_json::json;
use sha2::{Digest as _, Sha256};

#[derive(Clone)]
enum Body {
    Fixed(u16, Vec<u8>),
    Endless,
}

type Files = Arc<Mutex<HashMap<String, Body>>>;

pub struct FakeRegistry {
    url: String,
    files: Files,
    pub agents: PathBuf,
    _dir: tempfile::TempDir,
}

impl FakeRegistry {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let files = Files::default();
        let served = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let served = served.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap_or_default();
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                        line.clear();
                    }
                    let body = served
                        .lock()
                        .unwrap()
                        .get(&path)
                        .cloned()
                        .unwrap_or(Body::Fixed(404, vec![]));
                    let mut stream = reader.into_inner();
                    match body {
                        Body::Fixed(status, body) => {
                            _ = write!(
                                stream,
                                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            _ = stream.write_all(&body);
                        }
                        Body::Endless => {
                            _ = write!(stream, "HTTP/1.1 200 X\r\nConnection: close\r\n\r\n");
                            while stream.write_all(&[0; 1024]).is_ok() {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }
                    }
                });
            }
        });
        let dir = tempfile::tempdir().unwrap();
        Self {
            url,
            files,
            agents: dir.path().join("agents"),
            _dir: dir,
        }
    }

    pub fn registry(&self) -> Registry {
        Registry {
            url: format!("{}/registry.json", self.url),
            root: Some(self.agents.clone()),
        }
    }

    pub fn publish(&self, version: &str, args: &[String], tamper: bool) {
        let archive = archive();
        let sha256 = if tamper {
            "0".repeat(64)
        } else {
            sha256(&archive)
        };
        self.list(version, "zip", Body::Fixed(200, archive), &sha256, args);
    }

    pub fn publish_tar_gz(&self, version: &str, archive: Vec<u8>) {
        let sha256 = sha256(&archive);
        self.list(version, "tar.gz", Body::Fixed(200, archive), &sha256, &[]);
    }

    pub fn publish_endless(&self, version: &str) {
        self.list(version, "zip", Body::Endless, &"0".repeat(64), &[]);
    }

    fn list(&self, version: &str, kind: &str, archive: Body, sha256: &str, args: &[String]) {
        let name = format!("/claude-agent-acp-{version}.{kind}");
        let index = json!({
            "version": "1.0.0",
            "agents": [{
                "id": "unchecked-agent",
                "name": "Unchecked",
                "version": "2.0.0",
                "distribution": {
                    "binary": {
                        platform(): { "archive": format!("{}/unchecked.zip", self.url), "cmd": "./agent" }
                    }
                }
            }, {
                "id": "claude-acp",
                "name": "Claude Agent",
                "version": version,
                "distribution": {
                    "binary": {
                        platform(): {
                            "archive": format!("{}{name}", self.url),
                            "cmd": "./claude-agent-acp",
                            "args": args,
                            "sha256": sha256,
                        }
                    },
                    "npx": { "package": format!("@agentclientprotocol/claude-agent-acp@{version}") }
                }
            }]
        });
        let mut files = self.files.lock().unwrap();
        files.insert(name, archive);
        files.insert(
            "/registry.json".into(),
            Body::Fixed(200, index.to_string().into_bytes()),
        );
    }

    pub fn go_offline(&self) {
        self.files
            .lock()
            .unwrap()
            .insert("/registry.json".into(), Body::Fixed(503, vec![]));
    }

    pub fn installed(&self) -> Vec<String> {
        let mut versions: Vec<String> = std::fs::read_dir(self.agents.join("claude-acp"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| semver::Version::parse(name).is_ok())
            .collect();
        versions.sort();
        versions
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn archive() -> Vec<u8> {
    let script = format!(
        "#!/bin/sh\nexec {} \"$@\"\n",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/mallard-demo-agent"
        )
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    zip.start_file("claude-agent-acp", options).unwrap();
    zip.write_all(script.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}
