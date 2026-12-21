use serde_json::Value;
use std::{path::PathBuf, process::Command};

pub fn binary() -> PathBuf {
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "-p",
            "mallard-client",
            "--bin",
            "mallard",
            "--message-format=json",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    String::from_utf8(build.stdout)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| {
            (v["target"]["name"] == "mallard")
                .then(|| v["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .unwrap()
}
